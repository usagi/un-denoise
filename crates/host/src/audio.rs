use super::{invalid, Effect, Reel, Scope, HOP};
use std::{
    io, ptr,
    sync::atomic::{
        AtomicBool, AtomicU32,
        Ordering::{Acquire, Relaxed, Release},
    },
    time::{Duration, Instant},
};
use windows::{
    core::{w, PWSTR},
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::{CloseHandle, HANDLE, RPC_E_CHANGED_MODE, WAIT_FAILED},
        Media::Audio::*,
        System::{
            Com::{
                StructuredStorage::{PropVariantClear, PropVariantToStringAlloc},
                *,
            },
            Threading::*,
        },
    },
};

#[derive(Clone, Debug)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub input: bool,
}

/// Both peaks are absolute f32 bit patterns. Poll with swap(0, Relaxed).
#[derive(Default)]
pub struct Controls {
    asio: AtomicU32,
    pub stop: AtomicBool,
    pub mute: AtomicBool,
    // Remember even a pulse entirely between two callbacks.
    discard_pending: AtomicBool,
    pub bypass: AtomicBool,
    pub running: AtomicBool,
    pub input_peak: AtomicU32,
    pub output_peak: AtomicU32,
    pub rendered: AtomicU32,
    /// Post-submit estimate in frames. High half internal, low half endpoint.
    pub queued: AtomicU32,
    pub reprimes: AtomicU32,
    pub recoveries: AtomicU32,
    pub backlog_guards: AtomicU32,
    pub peak_hop_us: AtomicU32,
    pub late_hops: AtomicU32,
    pub period_frames: AtomicU32,
    pub period_error: AtomicU32,
    pub safe_buffer: AtomicBool,
    /// WASAPI flags after the initial packet, not a lost sample count.
    pub capture_gaps: AtomicU32,
    pub scope: Scope,
    /// Keeps what was sent. Nothing is added while muted.
    pub reel: Reel,
    /// The same sound for the captions.
    pub ear: Reel,
    /// The microphone as it comes, without the delay of the processing. The second one is empty.
    pub tune: Reel,
    /// What is sent, for the shape of the mouth.
    pub lips: Reel,
}

impl Controls {
    pub fn check_asio(id: &str) -> io::Result<()> {
        super::asio::executable(id).map(drop)
    }
    pub fn arm_asio(&self) {
        self.asio.store(super::asio::ARMED, Release);
    }
    pub fn input_mode(&self) -> &'static str {
        match self.asio.load(Acquire) {
            1 => "asio_starting",
            2 => "asio",
            3 => "wasapi_fallback",
            4 => "wasapi_gap",
            _ => "wasapi",
        }
    }
    pub fn set_mute(&self, on: bool) {
        self.mute.store(on, Release);
        if on {
            self.discard_pending.store(true, Release);
        }
    }
}

struct Apartment(bool);
impl Apartment {
    fn enter() -> io::Result<Self> {
        let status = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if status == RPC_E_CHANGED_MODE {
            // UI enumeration may run in an existing STA. Do not uninitialize it.
            return Ok(Self(false));
        }
        status.ok().map_err(io::Error::other)?;
        Ok(Self(true))
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() }
        }
    }
}

// Windows allocates both IMMDevice IDs and property display strings.
unsafe fn owned_string(text: PWSTR) -> io::Result<String> {
    if text.is_null() {
        return Err(invalid("null device string"));
    }
    let result = text.to_string().map_err(io::Error::other);
    CoTaskMemFree(Some(text.0.cast()));
    result
}
fn endpoints(input: bool) -> io::Result<Vec<(String, IMMDevice)>> {
    unsafe {
        let e: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
        let list =
            e.EnumAudioEndpoints(if input { eCapture } else { eRender }, DEVICE_STATE_ACTIVE)?;
        let mut items = Vec::new();
        for i in 0..list.GetCount()? {
            let device = list.Item(i)?;
            let id = owned_string(device.GetId()?)?;
            items.push((id, device));
        }
        Ok(items)
    }
}
fn friendly(d: &IMMDevice) -> io::Result<String> {
    unsafe {
        let store = d.OpenPropertyStore(STGM_READ)?;
        let mut value = store.GetValue(&PKEY_Device_FriendlyName)?;
        let name = PropVariantToStringAlloc(&value);
        let _ = PropVariantClear(&mut value);
        owned_string(name?)
    }
}

mod notifications {
    use super::*;
    use windows::core::{Result, PCWSTR};
    #[windows::core::implement(IMMNotificationClient)]
    struct Listener(Box<dyn Fn(&str) + Send + Sync>);
    impl IMMNotificationClient_Impl for Listener_Impl {
        fn OnDeviceStateChanged(&self, id: &PCWSTR, state: DEVICE_STATE) -> Result<()> {
            if state == DEVICE_STATE_ACTIVE {
                self.OnDeviceAdded(id)?;
            }
            Ok(())
        }
        fn OnDeviceAdded(&self, id: &PCWSTR) -> Result<()> {
            if !id.is_null() {
                if let Ok(name) = unsafe { id.to_string() } {
                    (self.0)(&name);
                }
            }
            Ok(())
        }
        fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
            Ok(())
        }
        fn OnDefaultDeviceChanged(&self, _: EDataFlow, _: ERole, _: &PCWSTR) -> Result<()> {
            Ok(())
        }
        fn OnPropertyValueChanged(
            &self,
            _: &PCWSTR,
            _: &windows::Win32::Foundation::PROPERTYKEY,
        ) -> Result<()> {
            Ok(())
        }
    }
    struct Watch(
        IMMDeviceEnumerator,
        IMMNotificationClient,
        #[allow(dead_code)] Apartment,
    );
    impl Drop for Watch {
        fn drop(&mut self) {
            unsafe {
                let _ = self.0.UnregisterEndpointNotificationCallback(&self.1);
            }
        }
    }
    pub fn watch_devices(
        wake: Box<dyn Fn(&str) + Send + Sync>,
    ) -> io::Result<Box<dyn std::any::Any>> {
        let apt = Apartment::enter()?;
        let listener: IMMNotificationClient = Listener(wake).into();
        unsafe {
            let e: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
            e.RegisterEndpointNotificationCallback(&listener)?;
            Ok(Box::new(Watch(e, listener, apt)))
        }
    }
}
pub use notifications::watch_devices;
/// Check one endpoint ID without reading names or activating a stream.
pub fn available(id: &str, input: bool) -> io::Result<bool> {
    let _apt = Apartment::enter()?;
    // Bound to a local, so that the devices are released before COM ends.
    let list = endpoints(input)?;
    Ok(list.iter().any(|(x, _)| x == id))
}
/// Default playback and capture endpoints, each in console, multimedia and communications order.
pub fn default_roles() -> io::Result<Vec<Option<(String, String)>>> {
    let _apt = Apartment::enter()?;
    // SAFETY: this thread owns the apartment. GetId results use the COM allocator.
    unsafe {
        let e: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
        let mut out = Vec::new();
        for flow in [eRender, eCapture] {
            for role in [eConsole, eMultimedia, eCommunications] {
                match e.GetDefaultAudioEndpoint(flow, role) {
                    Ok(d) => out.push(Some((owned_string(d.GetId()?)?, friendly(&d)?))),
                    Err(err) if err.code().0 as u32 == 0x80070490 => out.push(None),
                    Err(err) => return Err(err.into()),
                }
            }
        }
        Ok(out)
    }
}
/// Enumerate active endpoint IDs without activating either audio stream.
pub fn devices() -> io::Result<Vec<Device>> {
    let _apt = Apartment::enter()?;
    let mut result = Vec::new();
    for input in [true, false] {
        for (id, d) in endpoints(input)? {
            let name = friendly(&d).unwrap_or_else(|_| id.clone());
            result.push(Device { id, name, input });
        }
    }
    Ok(result)
}

const RATE: u32 = 48000;
struct Event(HANDLE);
impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    /// A microphone, or the recording side of a virtual cable.
    Capture,
    Render,
    /// The sound that programs play on an output device.
    Loopback,
}
// Capacity is a safety margin for delayed reads. This does not set the
// engine period, nor should it increase the amount drained before rendering.
fn shared_capacity(way: Way, reserve_ms: Option<&str>) -> i64 {
    if way == Way::Capture && reserve_ms == Some("80") {
        800_000
    } else {
        370_000
    }
}

#[derive(Clone, Copy)]
enum PeriodRequest {
    Auto,
    Exact(u32),
}
impl PeriodRequest {
    fn select(self, default: u32, unit: u32, min: u32, max: u32) -> Option<u32> {
        if unit == 0 || min > max {
            return None;
        }
        let frames = match self {
            Self::Auto => {
                let target = 240.max(min);
                let candidate = target.div_ceil(unit).checked_mul(unit)?;
                if candidate >= default {
                    return None;
                }
                candidate
            }
            Self::Exact(n) => n,
        };
        ((1..=480).contains(&frames)
            && (min..=max).contains(&frames)
            && frames.is_multiple_of(unit))
        .then_some(frames)
    }
}
struct Session {
    drain_limit: u32,
    client: IAudioClient,
    size: u32,
    event: Event,
    period: u32,
    period_error: u32,
}
impl Session {
    fn open(id: &str, way: Way) -> io::Result<Self> {
        let (_, device) = endpoints(way == Way::Capture)?
            .into_iter()
            .find(|(x, _)| x == id)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "selected endpoint is unavailable")
            })?;
        let channels = if way == Way::Render { 2 } else { 1 };
        let format = WAVEFORMATEX {
            wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
            nChannels: channels,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 4 * channels as u32,
            nBlockAlign: 4 * channels,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        unsafe {
            let event = Event(CreateEventW(None, false, false, None)?);
            let client: IAudioClient = device.Activate(CLSCTX_INPROC_SERVER, None)?;
            let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_NOPERSIST
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
                | if way == Way::Loopback {
                    AUDCLNT_STREAMFLAGS_LOOPBACK
                } else {
                    0
                };
            // Explicit opt-in only. Never change a capture or loopback session.
            // A rejected shared period must not strand the normal audio path.
            let low = if way == Way::Render {
                std::env::var("UNDENOISE_RENDER_PERIOD")
                    .ok()
                    .and_then(|s| match s.as_str() {
                        "auto" => Some(PeriodRequest::Auto),
                        _ => s
                            .parse::<u32>()
                            .ok()
                            .filter(|p| (1..=480).contains(p))
                            .map(PeriodRequest::Exact),
                    })
            } else {
                None
            };
            let mut period_error = 0;
            let (client, period) = if let Some(request) = low {
                use windows::core::Interface;
                let attempt = (|| -> windows::core::Result<(IAudioClient, u32)> {
                    let c: IAudioClient3 = device.Activate(CLSCTX_INPROC_SERVER, None)?;
                    let mix = c.GetMixFormat()?;
                    let result = (|| {
                        let invalid = || {
                            windows::core::Error::from_hresult(
                                windows::Win32::Foundation::E_INVALIDARG,
                            )
                        };
                        if (*mix).nSamplesPerSec != RATE
                            || (*mix).nChannels != 2
                            || (*mix).wBitsPerSample != 32
                            || (*mix).nBlockAlign != 8
                        {
                            return Err(invalid());
                        }
                        if (*mix).wFormatTag == 65534 {
                            if (*mix).cbSize < 22 {
                                return Err(invalid());
                            }
                            // Copy before comparing: WAVEFORMATEXTENSIBLE is packed.
                            let guid = (*mix.cast::<WAVEFORMATEXTENSIBLE>()).SubFormat;
                            if guid
                                != windows::core::GUID::from_u128(
                                    0x00000003_0000_0010_8000_00aa00389b71,
                                )
                            {
                                return Err(invalid());
                            }
                        } else if (*mix).wFormatTag != 3 {
                            return Err(invalid());
                        }
                        let (mut default, mut unit, mut min, mut max) = (0, 0, 0, 0);
                        c.GetSharedModeEnginePeriod(
                            mix,
                            &mut default,
                            &mut unit,
                            &mut min,
                            &mut max,
                        )?;
                        let Some(frames) = request.select(default, unit, min, max) else {
                            return match request {
                                PeriodRequest::Auto => Ok(0),
                                PeriodRequest::Exact(_) => Err(invalid()),
                            };
                        };
                        c.InitializeSharedAudioStream(
                            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                            frames,
                            mix,
                            None,
                        )?;
                        Ok(frames)
                    })();
                    CoTaskMemFree(Some(mix.cast()));
                    Ok((c.cast()?, result?))
                })();
                match attempt {
                    Ok((_, 0)) => (client, 0),
                    Ok(pair) => pair,
                    Err(e) => {
                        period_error = e.code().0 as u32;
                        (client, 0)
                    }
                }
            } else {
                (client, 0)
            };
            let capacity = shared_capacity(
                way,
                std::env::var("UNDENOISE_CAPTURE_RESERVE_MS")
                    .ok()
                    .as_deref(),
            );
            if period == 0 {
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, capacity, 0, &format, None)?;
            }
            client.SetEventHandle(event.0)?;
            let size = client.GetBufferSize()?;
            if size == 0 || size > RATE {
                return Err(invalid("unexpected device buffer size"));
            }
            Ok(Self {
                drain_limit: if capacity == 800_000 {
                    size.min(RATE * 37 / 1000)
                } else {
                    size
                },
                client,
                size,
                event,
                period,
                period_error,
            })
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

struct Priority(HANDLE);
impl Drop for Priority {
    fn drop(&mut self) {
        unsafe {
            let _ = AvRevertMmThreadCharacteristics(self.0);
        }
    }
}
use std::collections::VecDeque;

struct PathState {
    dry: VecDeque<f32>,
    queue: VecDeque<f32>,
    fraction: f64,
    step: f64,
    reserve: usize,
    level: f64,
}
impl PathState {
    fn new(delay: u32) -> io::Result<Self> {
        if delay > RATE {
            return Err(invalid("processor latency exceeds one second"));
        }
        Ok(Self {
            dry: vec![0.; delay as usize].into(),
            queue: VecDeque::with_capacity(RATE as usize),
            fraction: 0.,
            step: 1.,
            reserve: HOP,
            level: 0.,
        })
    }
    fn muted(&mut self, controls: &Controls) -> bool {
        let muted = controls.mute.load(Acquire);
        if controls.discard_pending.load(Acquire) && controls.discard_pending.swap(false, Acquire) {
            // Keep clock alignment and the latency reserve, erase their samples.
            for v in self.queue.iter_mut().chain(&mut self.dry) {
                *v = 0.;
            }
        }
        muted
    }
    fn append(&mut self, input: &[f32], output: &[f32], controls: &Controls) -> io::Result<bool> {
        if self.queue.len() + input.len() > self.queue.capacity() {
            // At a full second of backlog, append may beat the stalled-device
            // watchdog by one packet. Reopen the same route in either case.
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "output queue overflow",
            ));
        }
        let bypass = controls.bypass.load(Relaxed);
        let mute = self.muted(controls);
        let mut peak = 0f32;
        let lead = self.dry.len();
        let pair = |(i, &y): (usize, &f32)| {
            let dry = if i < lead {
                self.dry[i]
            } else {
                input[i - lead]
            };
            match (mute, bypass) {
                (true, _) => (0., 0.),
                (_, true) => (dry, dry),
                _ => (dry, y),
            }
        };
        let pairs = || output[..input.len()].iter().enumerate().map(pair);
        controls.scope.write(pairs());
        if !mute {
            controls.reel.write(pairs());
            controls.ear.write(pairs());
            controls.lips.write(pairs());
            controls.tune.write(input.iter().map(|&x| (x, 0.)));
        }
        for (&x, &y) in input.iter().zip(output) {
            peak = peak.max(x.abs());
            let dry = if let Some(d) = self.dry.pop_front() {
                self.dry.push_back(if mute { 0. } else { x });
                d
            } else {
                x
            };
            self.queue.push_back(if mute {
                0.
            } else if bypass {
                dry
            } else {
                y
            });
        }
        controls.input_peak.fetch_max(peak.to_bits(), Relaxed);
        Ok(bypass)
    }
    fn renderable(&self, room: usize) -> usize {
        // One frame of lookahead for interpolation, one to round the
        // fractional cursor. Even at +1000 ppm no read can exceed the queue.
        room.min(self.queue.len().saturating_sub(2) * 1000 / 1001)
    }
    fn render(&mut self, buffer: &mut [f32], controls: &Controls) {
        let frames = buffer.len() / 2;
        // Low-pass the excess queue depth. Smoothly track small clock
        // differences without dropping or repeating a complete packet.
        self.level +=
            0.01 * (self.queue.len() as f64 - frames as f64 - self.reserve as f64 - self.level);
        self.step = 1. + (self.level / 480000.).clamp(-0.001, 0.001);
        let muted = self.muted(controls);
        let mut peak = 0f32;
        for stereo in buffer.as_chunks_mut::<2>().0 {
            let x = self.queue[0].clamp(-1., 1.);
            let y = self.queue[1].clamp(-1., 1.);
            let v = if muted {
                0.
            } else {
                (x + (y - x) * self.fraction as f32).clamp(-1., 1.)
            };
            stereo.fill(v);
            peak = peak.max(v.abs());
            self.fraction += self.step;
            while self.fraction >= 1. {
                self.queue.pop_front();
                self.fraction -= 1.;
            }
        }
        controls.output_peak.fetch_max(peak.to_bits(), Relaxed);
    }
}
// Before Start, submit the initial reserve in one write. Do not count
// padding from a stopped client as if it were already playing.
fn render_count(started: bool, available: usize, capacity: u32) -> usize {
    if started || available >= capacity.min(1440) as usize {
        available
    } else {
        0
    }
}

// After an underrun, buy headroom immediately. A smaller target merely
// stops new submissions until padding drains. PathState slowly consumes
// the resulting backlog at at most +1000 ppm, without skipping a packet.
struct Reserve {
    normal: u32,
    headroom: usize,
    retry: Option<Instant>,
    excess_since: Option<Instant>,
    cooldown: u64,
}
impl Reserve {
    fn new(capacity: u32, period: u32) -> Self {
        let tick = if period == 0 { HOP as u32 } else { period };
        let normal = capacity.min(2 * tick);
        Self {
            normal,
            headroom: HOP + tick as usize + 240 - normal as usize,
            retry: None,
            excess_since: None,
            cooldown: 30,
        }
    }
    fn refill(&mut self, now: Instant) {
        self.excess_since = None;
        self.retry = Some(now + Duration::from_secs(self.cooldown));
        self.cooldown = (self.cooldown * 2).min(300);
    }
    // Empty endpoint padding with *enough* audio to write used to escape
    // the underrun counter even as unsubmitted samples accumulated. Only
    // widen on persistent excess and an empty endpoint, never reset here.
    fn backlog(&mut self, now: Instant, padding: u32, pending: usize) -> bool {
        let budget = self.normal as usize + self.headroom;
        if self.retry.is_some() || pending + padding as usize <= budget + HOP {
            self.excess_since = None;
            return false;
        }
        let since = *self.excess_since.get_or_insert(now);
        // Two input hops distinguish a transient burst from sustained
        // starvation. Waiting a second can bank hundreds of ms of audio
        // that even the maximum clock correction drains only at 1 ms/s.
        padding == 0 && now.duration_since(since) >= Duration::from_millis(20)
    }
    fn restore(&mut self, now: Instant) -> bool {
        if self.retry.is_some_and(|deadline| now >= deadline) {
            self.retry = None;
            true
        } else {
            false
        }
    }
}

struct Running<'a>(&'a Controls);
impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.running.store(false, Relaxed);
    }
}
#[path = "record.rs"]
mod recording;
pub use recording::record;
#[path = "replay.rs"]
mod replay;
pub use replay::{default_output, play};

/// Explicitly opens two selected endpoints for live processing. Call from
/// a dedicated thread. Device loss ends the session; never reroutes to defaults.
pub fn run(
    open: impl FnOnce() -> io::Result<Box<dyn Effect>>,
    input_id: &str,
    output_id: &str,
    controls: &Controls,
) -> io::Result<()> {
    let none = |_: &[f32], _: &[f32], _, _, _| Ok(());
    run_inner(open, input_id, false, output_id, controls, none)
}
/// As `run`, with the sound that programs play on the output device `played_id` as the input.
pub fn run_played(
    open: impl FnOnce() -> io::Result<Box<dyn Effect>>,
    played_id: &str,
    output_id: &str,
    controls: &Controls,
) -> io::Result<()> {
    let none = |_: &[f32], _: &[f32], _, _, _| Ok(());
    run_inner(open, played_id, true, output_id, controls, none)
}

/// Silence on a device whose sound is read. Without any stream it would deliver no packets, which
/// looks like a stalled device.
struct Hum(Session, IAudioRenderClient);
impl Hum {
    fn start(id: &str) -> io::Result<Self> {
        let session = Session::open(id, Way::Render)?;
        let render = unsafe { session.client.GetService()? };
        let hum = Self(session, render);
        hum.fill()?;
        unsafe { hum.0.client.Start()? };
        Ok(hum)
    }
    fn fill(&self) -> io::Result<()> {
        unsafe {
            let n = self
                .0
                .size
                .saturating_sub(self.0.client.GetCurrentPadding()?);
            if n > 0 {
                self.1.GetBuffer(n)?;
                self.1
                    .ReleaseBuffer(n, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
            }
        }
        Ok(())
    }
}
fn run_inner(
    open: impl FnOnce() -> io::Result<Box<dyn Effect>>,
    input_id: &str,
    played: bool,
    output_id: &str,
    controls: &Controls,
    mut tap: impl FnMut(&[f32], &[f32], u32, bool, bool) -> io::Result<()>,
) -> io::Result<()> {
    if input_id.is_empty() || output_id.is_empty() || input_id == output_id {
        return Err(invalid("select separate input and output endpoints"));
    }
    if controls.stop.load(Relaxed) {
        return Ok(());
    }
    let _apt = Apartment::enter()?;
    let mut processor = open()?;
    let delay = processor.latency();
    let mut state = PathState::new(delay)?;
    let mut adapter = if !played
        && controls
            .asio
            .compare_exchange(super::asio::ARMED, super::asio::FALLBACK, Acquire, Relaxed)
            .is_ok()
    {
        super::asio::Input::open(input_id)
            .ok()
            .and_then(|mut a| a.prime(&controls.stop).then_some(a))
    } else {
        None
    };
    if controls.stop.load(Relaxed) {
        return Ok(());
    }
    let output = Session::open(output_id, Way::Render)?;
    let hum = played.then(|| Hum::start(input_id)).transpose()?;
    let way = if played { Way::Loopback } else { Way::Capture };
    let input = Session::open(input_id, way)?;
    let mut samples = vec![0f32; input.size as usize];
    // Devices may hand over odd amounts. Stages always get whole hops, which spares each of them
    // a buffer of its own. The output reserve covers the uneven arrival.
    let (mut hop, mut filled) = ([0f32; HOP], 0);
    let mut wet = [0f32; HOP];
    // Each successful GetBuffer has one matching ReleaseBuffer before the
    // corresponding COM interface is dropped. Never retain WASAPI pointers.
    unsafe {
        let capture: IAudioCaptureClient = input.client.GetService()?;
        let render: IAudioRenderClient = output.client.GetService()?;
        let _priority = Priority(AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut 0)?);
        let mut placement = if played {
            None
        } else {
            super::placement::Placement::configured()
        };
        let mut started = false;
        let mut reserve = Reserve::new(output.size, output.period);
        controls.period_error.store(output.period_error, Relaxed);
        controls.period_frames.store(output.period, Relaxed);
        let mut goal = reserve.normal;
        state.reserve = reserve.headroom;
        let mut first = true;
        let mut last_input = Instant::now();
        let mut last_output = last_input;
        input.client.Start()?;
        let _running = Running(controls);
        while !controls.stop.load(Relaxed) {
            let rc = WaitForMultipleObjects(&[input.event.0, output.event.0], false, 20);
            if rc == WAIT_FAILED {
                return Err(io::Error::last_os_error());
            }
            if controls.stop.load(Relaxed) {
                break;
            }
            // An auto-reset event may stand for multiple packets. Bound the
            // drain to one endpoint buffer so the render side cannot starve.
            let mut drained = 0;
            while drained < input.drain_limit && capture.GetNextPacketSize()? > 0 {
                if controls.stop.load(Relaxed) {
                    return Ok(());
                }
                let mut data = ptr::null_mut();
                let (mut n, mut flags) = (0, 0);
                capture.GetBuffer(&mut data, &mut n, &mut flags, None, None)?;
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                if n > input.size || n == 0 || (!silent && data.is_null()) {
                    capture.ReleaseBuffer(0)?;
                    return Err(io::Error::other("invalid capture packet"));
                }
                let block = &mut samples[..n as usize];
                let muted = controls.mute.load(Relaxed);
                if silent || muted {
                    block.fill(0.)
                } else {
                    ptr::copy_nonoverlapping(
                        data,
                        block.as_mut_ptr().cast::<u8>(),
                        block.len() * 4,
                    );
                }
                capture.ReleaseBuffer(n)?;
                drained += n;
                if !first && flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0 {
                    // The flag concerns the boundary before this valid packet.
                    controls.capture_gaps.fetch_add(1, Relaxed);
                }
                first = false;
                last_input = Instant::now();
                let mut rest = &block[..];
                while !rest.is_empty() {
                    let (part, later) = rest.split_at(rest.len().min(HOP - filled));
                    hop[filled..][..part.len()].copy_from_slice(part);
                    filled += part.len();
                    rest = later;
                    if filled == HOP {
                        filled = 0;
                        let begin = Instant::now();
                        if let Some(source) = &mut adapter {
                            let mode =
                                source.select(&mut hop, muted || controls.mute.load(Acquire));
                            controls.asio.store(mode, Release);
                        }
                        let cycles = placement.as_ref().and_then(|p| p.cycles());
                        processor.process(&hop, &mut wet)?;
                        if placement.as_mut().is_some_and(|p| !p.finish(cycles)) {
                            placement = None;
                        }
                        let us = begin.elapsed().as_micros().min(u32::MAX as u128) as u32;
                        controls.peak_hop_us.fetch_max(us, Relaxed);
                        if us > 10_000 {
                            controls.late_hops.fetch_add(1, Relaxed);
                        }
                        let bypass = state.append(&hop, &wet, controls)?;
                        tap(&hop, &wet, delay, muted, bypass)?;
                    }
                }
            }
            if let Some(hum) = &hum {
                hum.fill()?;
            }
            let pad = output.client.GetCurrentPadding()?;
            let now = Instant::now();
            if started
                && goal < output.size
                && reserve.backlog(now, pad, state.queue.len() + filled)
            {
                reserve.refill(now);
                goal = output.size;
                state.reserve = reserve.headroom.max(HOP);
                controls.safe_buffer.store(true, Relaxed);
                controls.backlog_guards.fetch_add(1, Relaxed);
            } else if started && pad > 0 && reserve.restore(now) {
                goal = reserve.normal;
                state.reserve = reserve.headroom;
                controls.recoveries.fetch_add(1, Relaxed);
                controls.safe_buffer.store(false, Relaxed);
            }
            let room = goal.saturating_sub(pad) as usize;
            let available = state.renderable(room);
            // An empty queue is a snapshot, not proof of lost samples. A
            // fresh packet can be submitted immediately at a period boundary.
            if started && pad == 0 && available < room.min(480) {
                output.client.Stop()?;
                output.client.Reset()?;
                controls.running.store(false, Relaxed);
                controls.reprimes.fetch_add(1, Relaxed);
                started = false;
                reserve.refill(Instant::now());
                controls.safe_buffer.store(true, Relaxed);
                goal = output.size;
                state.reserve = reserve.headroom.max(HOP);
                controls.queued.store(0, Relaxed);
                state.level = 0.;
                state.step = 1.;
            }
            // Reset invalidates both padding and the old available count.
            // Some drivers consume a full period immediately on Start.
            // Retain one input hop for that first render wake.
            let n = if !started && state.queue.len() < goal as usize + state.reserve + HOP {
                0
            } else {
                render_count(
                    started,
                    if started {
                        available
                    } else {
                        state.renderable(goal as usize)
                    },
                    goal,
                )
            };
            if controls.stop.load(Relaxed) {
                break;
            }
            if n > 0 {
                let data = render.GetBuffer(n as u32)?;
                if data.is_null() {
                    render.ReleaseBuffer(0, 0)?;
                    return Err(io::Error::other("null render buffer"));
                }
                let target = std::slice::from_raw_parts_mut(data.cast::<f32>(), n * 2);
                state.render(target, controls);
                render.ReleaseBuffer(n as u32, 0)?;
                let pending = state.queue.len() + filled;
                let submitted = pad as usize + n;
                let snapshot = if pending <= 65535 && submitted <= 65535 {
                    (pending as u32) << 16 | submitted as u32
                } else {
                    0
                };
                controls.queued.store(snapshot, Relaxed);
                controls.rendered.fetch_add(1, Relaxed);
                if !started {
                    output.client.Start()?;
                    controls.running.store(true, Relaxed);
                    started = true;
                }
                last_output = Instant::now();
            }
            if last_input.elapsed() > Duration::from_secs(1)
                || last_output.elapsed() > Duration::from_secs(1)
            {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "audio endpoint stalled",
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn availability_releases_endpoints_before_com() {
        // Reads IDs only. A machine without audio may return an error.
        for _ in 0..20 {
            for input in [true, false] {
                assert!(!available("absent", input).unwrap_or(false));
            }
        }
    }
    #[test]
    fn startup_and_recovery_wait_for_a_single_complete_reserve() {
        assert_eq!(render_count(false, 1439, 1776), 0);
        assert_eq!(render_count(false, 1440, 1776), 1440);
        assert_eq!(render_count(false, 480, 480), 480);
        assert_eq!(render_count(true, 240, 1776), 240);
    }
    #[test]
    fn dry_history_runs_while_wet_is_selected() {
        let c = Controls::default();
        let mut path = PathState::new(3).unwrap();
        path.append(&[0.2, 0.3], &[0.6, 0.7], &c).unwrap();
        c.bypass.store(true, Relaxed);
        path.append(&[0.4, 0.5, 0.6], &[1.; 3], &c).unwrap();
        assert_eq!(path.queue, [0.6, 0.7, 0., 0.2, 0.3]);
        assert_eq!(f32::from_bits(c.input_peak.load(Relaxed)), 0.6);
    }
    #[test]
    fn the_scope_sees_matched_input_and_the_sent_sound() {
        let c = Controls::default();
        c.scope.read(0);
        let mut path = PathState::new(3).unwrap();
        path.append(&[0.25, 0.5], &[0.1; 2], &c).unwrap();
        c.bypass.store(true, Relaxed);
        path.append(&[0.75; 6], &[0.1; 6], &c).unwrap();
        let q = |x: f32| (x * 32767.) as i16;
        let got: Vec<_> = c.scope.read(0).1;
        let input: Vec<_> = got.iter().map(|x| *x as i16).collect();
        let dry = [0., 0., 0., 0.25, 0.5, 0.75, 0.75, 0.75].map(q);
        assert_eq!(input, dry);
        let sent: Vec<_> = path.queue.iter().map(|x| q(*x)).collect();
        assert!(got.iter().zip(sent).all(|(x, y)| (x >> 16) as i16 == y));
    }
    #[test]
    fn the_tape_gets_what_was_sent_and_rests_while_muted() {
        let c = Controls::default();
        let tape = std::sync::Arc::new(crate::Tape::default());
        c.reel.load(Some(tape.clone()));
        let mut path = PathState::new(0).unwrap();
        path.append(&[1.; 8], &[0.5; 8], &c).unwrap();
        c.set_mute(true);
        path.append(&[0.; 8], &[0.; 8], &c).unwrap();
        let bars = tape.take().unwrap().bars(2);
        assert_eq!((tape.held(), bars), (8, [vec![255; 2], vec![127; 2]]));
    }
    #[test]
    fn mute_blocks_queued_and_new_audio() {
        let c = Controls::default();
        let mut path = PathState::new(0).unwrap();
        path.append(&[0.5; 8], &[1.; 8], &c).unwrap();
        c.set_mute(true);
        let mut out = [1.; 8];
        path.render(&mut out, &c);
        assert_eq!(out, [0.; 8]);
        assert_eq!(c.output_peak.load(Relaxed), 0);
        path.append(&[0.; 8], &[1.; 8], &c).unwrap();
        assert!(path.queue.iter().rev().take(8).all(|x| *x == 0.));
    }
    #[test]
    fn a_full_output_queue_triggers_the_device_retry_path() {
        let mut path = PathState::new(0).unwrap();
        let c = Controls::default();
        path.queue.resize(path.queue.capacity(), 0.);
        let err = path.append(&[0.; HOP], &[0.; HOP], &c).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn quick_unmute_does_not_replay_the_old_route() {
        let c = Controls::default();
        let mut path = PathState::new(HOP as u32).unwrap();
        path.append(&[0.4; HOP], &[0.2; HOP], &c).unwrap();
        c.set_mute(true);
        c.set_mute(false);
        let mut out = [1.; HOP];
        path.render(&mut out, &c);
        assert_eq!(out.iter().filter(|&&v| v != 0.).count(), 0);
        assert!(path.dry.iter().all(|&v| v == 0.));
        assert!(path.queue.iter().all(|&v| v == 0.));
    }

    #[test]
    fn mute_covers_every_render_sample_across_block_boundaries() {
        for frames in [120, 128, 441, 480, 512] {
            let c = Controls::default();
            let mut path = PathState::new(HOP as u32).unwrap();
            let mut buffer = vec![0.; 2 * frames];
            let mut peak = 0f32;
            for block in 0..80 {
                let muted = (12..48).contains(&block);
                while path.renderable(frames) < frames {
                    let wet: [f32; HOP] = std::array::from_fn(|i| 0.2 * (0.04 * i as f32).sin());
                    path.append(&[0.75; HOP], &wet, &c).unwrap();
                }
                if block == 12 || block == 48 {
                    c.set_mute(muted);
                }
                path.render(&mut buffer, &c);
                if muted {
                    assert!(buffer.iter().all(|&v| v == 0.));
                } else if block > 60 {
                    peak = buffer.iter().fold(peak, |p, v| p.max(v.abs()));
                }
            }
            assert!(peak > 0.19 && peak < 0.21);
        }
    }

    // Input is synthetic mono f32 output of the try_plugin example, never a microphone.
    #[test]
    #[ignore = "requires UN_DENOISE_TEST_WET with at least 2 s of processed synthetic audio"]
    fn mute_rendered_plugin_waveform() {
        let bytes = std::fs::read(std::env::var_os("UN_DENOISE_TEST_WET").unwrap()).unwrap();
        let (words, tail) = bytes.as_chunks::<4>();
        assert!(tail.is_empty() && words.len() >= 2 * RATE as usize);
        let samples: Vec<_> = words.iter().map(|b| f32::from_le_bytes(*b)).collect();
        assert!(samples.iter().all(|x| x.is_finite()));
        for frames in [120, 128, 441, 480, 512] {
            let c = Controls::default();
            let mut path = PathState::new(0).unwrap();
            let mut buffer = vec![0.; 2 * frames];
            let mut at = 0;
            let mut muted_samples = 0;
            let mut audible = false;
            let mut suppressed = false;
            for hop in samples.as_chunks::<HOP>().0 {
                path.append(&[0.; HOP], hop, &c).unwrap();
                while path.renderable(frames) == frames {
                    let mute = (at / 12000) % 2 == 1;
                    if c.mute.load(Relaxed) != mute {
                        c.set_mute(mute);
                    }
                    suppressed |= mute && path.queue.iter().take(frames).any(|v| v.abs() > 1e-5);
                    path.render(&mut buffer, &c);
                    if mute {
                        assert!(buffer.iter().all(|&v| v == 0.));
                        muted_samples += buffer.len();
                    } else {
                        audible |= buffer.iter().any(|v| v.abs() > 1e-5);
                    }
                    at += frames;
                }
            }
            assert!(audible && suppressed);
            println!("{frames} frames: {muted_samples} muted stereo samples checked");
        }
    }

    #[test]
    fn bounded_clock_tracking_keeps_stereo_in_sync() {
        let c = Controls::default();
        for reserve in [240, 480] {
            for drift in [-1isize, 1] {
                let mut path = PathState::new(0).unwrap();
                path.reserve = reserve;
                path.append(&[0.; 480][..reserve], &[0.25; 480][..reserve], &c)
                    .unwrap();
                let mut out = [0.; 960];
                for k in 0..3200 {
                    // One extra/missing input frame every ten hops, ~208 ppm.
                    let n = if k % 10 == 0 {
                        (480 + drift) as usize
                    } else {
                        480
                    };
                    path.append(&[0.; 481][..n], &[0.25; 481][..n], &c).unwrap();
                    assert_eq!(path.renderable(480), 480);
                    path.render(&mut out, &c);
                    assert!(out.iter().all(|x| *x == 0.25));
                }
                assert_eq!((path.step - 1.).signum(), drift as f64);
                assert!(path.queue.len().abs_diff(reserve) < 150);
            }
        }
    }
    #[test]
    fn queue_shortage_and_overflow_are_bounded() {
        let c = Controls::default();
        let mut path = PathState::new(0).unwrap();
        assert_eq!(path.renderable(480), 0);
        path.append(&[0.; 2], &[0.; 2], &c).unwrap();
        assert_eq!(path.renderable(480), 0);
        path.append(&[0.; 32], &[0.5; 32], &c).unwrap();
        assert_eq!(path.renderable(480), 31);
        assert_eq!(path.renderable(8), 8);
        let cap = path.queue.capacity();
        path.queue.resize(cap, 0.);
        assert!(path.append(&[0.25], &[0.25], &c).is_err());
        assert_eq!(path.queue.len(), cap);
        assert_eq!(path.queue.capacity(), cap);
    }
    #[test]
    fn stop_before_start_does_not_load_a_module() {
        let c = Controls::default();
        c.stop.store(true, Relaxed);
        run(|| unreachable!("opened"), "in", "out", &c).unwrap();
        assert!(!c.running.load(Relaxed));
    }
}

#[test]
fn reserve_returns_and_backs_off_after_repeated_starvation() {
    let mut b = Reserve::new(1776, 0);
    assert_eq!((b.normal, b.headroom), (960, 240));
    let t = Instant::now();
    b.refill(t);
    assert!(!b.restore(t + Duration::from_secs(29)));
    assert!(b.restore(t + Duration::from_secs(30)));
    assert!(!b.restore(t + Duration::from_secs(31)));
    b.refill(t + Duration::from_secs(32));
    assert!(!b.restore(t + Duration::from_secs(91)));
    assert!(b.restore(t + Duration::from_secs(92)));
    for _ in 0..10 {
        b.refill(t);
    }
    assert_eq!(b.cooldown, 300);
    let short = Reserve::new(256, 128);
    assert_eq!((short.normal, short.headroom), (256, 592));
}

#[test]
fn excess_reserve_drains_without_a_hard_cut() {
    let controls = Controls::default();
    let mut path = PathState::new(0).unwrap();
    path.reserve = 240;
    path.queue.extend(std::iter::repeat_n(0.25, 1296));
    let mut out = [0.; 960];
    for _ in 0..5000 {
        path.queue.extend(std::iter::repeat_n(0.25, HOP));
        assert_eq!(path.renderable(HOP), HOP);
        path.render(&mut out, &controls);
        assert!((1.0..=1.001).contains(&path.step));
        assert!(out.iter().all(|&x| x == 0.25));
    }
    assert!(path.queue.len().abs_diff(240) < 20);
}

#[test]
fn growing_backlog_with_no_reprime_is_detected() {
    let mut b = Reserve::new(1776, 0);
    let t = Instant::now();
    let sec = Duration::from_secs(1);
    assert!(!b.backlog(t, 0, 4000));
    assert!(!b.backlog(t + sec, 0, 600));
    assert!(!b.backlog(t + sec * 2, 0, 4000));
    assert!(!b.backlog(t + sec * 3, 480, 5000));
    assert!(b.backlog(t + sec * 4, 0, 5100));
    b.refill(t + sec * 4);
    assert!(!b.backlog(t + sec * 7, 0, 5200));
}

#[test]
fn auto_period_respects_device_quantum_and_avoids_fixed_streams() {
    use PeriodRequest::*;
    assert_eq!(Auto.select(480, 1, 128, 480), Some(240));
    assert_eq!(Auto.select(480, 48, 336, 480), Some(336));
    assert_eq!(Auto.select(480, 64, 128, 480), Some(256));
    assert_eq!(Auto.select(480, 480, 480, 480), None);
    assert_eq!(Auto.select(240, 1, 128, 240), None);
    assert_eq!(Auto.select(480, 0, 128, 480), None);
    assert_eq!(Exact(128).select(480, 1, 128, 480), Some(128));
    assert_eq!(Exact(241).select(480, 48, 144, 480), None);
}

#[test]
fn empty_endpoint_widens_only_after_two_hops_of_excess() {
    let mut b = Reserve::new(1776, 0);
    let t = Instant::now();
    let at = |ms| t + Duration::from_millis(ms);
    assert!(!b.backlog(t, 0, 1680));
    assert!(!b.backlog(at(10), 0, 1681));
    assert!(!b.backlog(at(29), 0, 2160));
    assert!(!b.backlog(at(30), 240, 2160));
    assert!(b.backlog(at(31), 0, 2400));
}

#[test]
fn extra_capture_space_does_not_change_render_or_loopback() {
    for way in [Way::Capture, Way::Render, Way::Loopback] {
        assert_eq!(shared_capacity(way, None), 370_000);
        assert_eq!(shared_capacity(way, Some("0")), 370_000);
    }
    assert_eq!(shared_capacity(Way::Capture, Some("80")), 800_000);
    assert_eq!(shared_capacity(Way::Render, Some("80")), 370_000);
    assert_eq!(shared_capacity(Way::Loopback, Some("80")), 370_000);
}
