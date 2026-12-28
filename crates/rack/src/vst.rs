//! One VST3 effect: loading, buses, parameters and settings.
use crate::objects::{Application, Changes, Edit, Handler, Memory};
use std::{
    fs, io, mem,
    path::Path,
    ptr,
    sync::{
        atomic::Ordering::Relaxed,
        mpsc::{Receiver, SyncSender, sync_channel},
    },
};
use undenoise_host::{Effect, HOP, Module};
use vst3::{
    ComPtr, ComWrapper,
    Steinberg::{Vst::*, *},
};

const RATE: f64 = 48_000.;
const MAGIC: &[u8; 8] = b"UNPLUG\0\x01";

fn fail(text: &'static str) -> io::Error {
    io::Error::other(text)
}
fn check(result: tresult, text: &'static str) -> io::Result<()> {
    if result == kResultOk {
        Ok(())
    } else {
        Err(fail(text))
    }
}

/// The controlling half. Lives on the main thread, like the plug-in's window.
/// Fields are released from top to bottom, the library last.
pub struct Plugin {
    links: Option<(ComPtr<IConnectionPoint>, ComPtr<IConnectionPoint>)>,
    pub controller: Option<ComPtr<IEditController>>,
    separate: bool,
    processor: ComPtr<IAudioProcessor>,
    component: ComPtr<IComponent>,
    handler: ComWrapper<Handler>,
    _application: ComWrapper<Application>,
    _factory: ComPtr<IPluginFactory>,
    _module: Module,
    class: TUID,
    pub name: String,
    /// What the plug-in reports back, for its own display.
    shown: Receiver<Edit>,
    audio: Option<(Receiver<Edit>, SyncSender<Edit>)>,
    active: bool,
}

/// The sounding half, for the audio thread.
pub struct Sound {
    processor: ComPtr<IAudioProcessor>,
    latency: u32,
    inputs: Vec<Bus>,
    outputs: Vec<Bus>,
    changes: ComWrapper<Changes>,
    reported: ComWrapper<Changes>,
    /// An edit that did not fit into the last hop.
    waiting: Option<Edit>,
    edits: Receiver<Edit>,
    shown: SyncSender<Edit>,
    context: ProcessContext,
}
// SAFETY: VST3 calls `process` on an audio thread while the controller lives on the main thread.
// Everything else in here is used by the audio thread only.
unsafe impl Send for Sound {}

struct Bus {
    channels: Vec<Vec<f32>>,
    pointers: Vec<*mut f32>,
}
impl Bus {
    fn new(channels: usize) -> Self {
        let mut channels = vec![vec![0f32; HOP]; channels];
        let pointers = channels.iter_mut().map(|c| c.as_mut_ptr()).collect();
        Self { channels, pointers }
    }
    fn buffers(&mut self, silent: bool) -> AudioBusBuffers {
        AudioBusBuffers {
            numChannels: self.channels.len() as i32,
            silenceFlags: if silent {
                (1u64 << self.channels.len().min(63)) - 1
            } else {
                0
            },
            __field0: AudioBusBuffers__type0 {
                channelBuffers32: self.pointers.as_mut_ptr(),
            },
        }
    }
}

fn text(raw: &[i8]) -> String {
    let bytes: Vec<u8> = raw
        .iter()
        .map(|&c| c as u8)
        .take_while(|&c| c != 0)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Some instruments take sound too, but answer a voice with silence.
fn instrument(kinds: &str) -> bool {
    let has = |kind| kinds.split('|').any(|k| k == kind);
    has("Instrument") && !has("Fx")
}

/// What a file says it holds, as an exit code. Asks its factory only and creates nothing.
pub fn kind(path: &Path) -> u32 {
    let Ok((module, factory)) = Module::load(path) else {
        return 1;
    };
    // SAFETY: a live factory on this thread.
    let code = match unsafe { choose(&factory) } {
        (Some(_), _) => 20,
        (None, true) => 21,
        (None, false) => 22,
    };
    // The process ends without unloading.
    mem::forget((factory, module));
    code
}

/// The first audio class that is not an instrument, and whether there were instruments.
unsafe fn choose(factory: &ComPtr<IPluginFactory>) -> (Option<PClassInfo>, bool) {
    let named = factory.cast::<IPluginFactory2>();
    let mut instruments = false;
    // SAFETY: plain structures that the factory fills in.
    unsafe {
        for i in 0..factory.countClasses() {
            let mut info: PClassInfo = mem::zeroed();
            if factory.getClassInfo(i, &mut info) != kResultOk
                || text(&info.category) != "Audio Module Class"
            {
                continue;
            }
            let mut more: PClassInfo2 = mem::zeroed();
            if named.as_ref().is_some_and(|f| {
                f.getClassInfo2(i, &mut more) == kResultOk && instrument(&text(&more.subCategories))
            }) {
                instruments = true;
                continue;
            }
            return (Some(info), instruments);
        }
    }
    (None, instruments)
}

impl Plugin {
    /// Loads and runs the native code of `path`.
    pub fn open(path: &Path) -> io::Result<Self> {
        let (module, factory) = Module::load(path)?;
        let application = ComWrapper::new(Application);
        let host = application
            .to_com_ptr::<IHostApplication>()
            .ok_or_else(|| fail("no host object"))?;
        // SAFETY: calls follow the order of the VST3 workflow, all on this thread. Each object is kept
        // in `Self` as long as the plug-in may use it.
        unsafe {
            if let Some(newer) = factory.cast::<IPluginFactory3>() {
                newer.setHostContext(host.as_ptr().cast());
            }
            let info = match choose(&factory) {
                (Some(info), _) => info,
                (None, true) => return Err(fail("this is an instrument, not a sound effect")),
                (None, false) => return Err(fail("this file holds no sound effect")),
            };
            let create = |class: *const i8, interface: *const i8| {
                let mut object = ptr::null_mut();
                let made = factory.createInstance(class, interface, &mut object) == kResultOk;
                made.then_some(object).filter(|o| !o.is_null())
            };
            let component = create(info.cid.as_ptr(), IComponent_iid.as_ptr())
                .and_then(|o| ComPtr::<IComponent>::from_raw(o.cast()))
                .ok_or_else(|| fail("the effect could not be created"))?;
            check(
                component.initialize(host.as_ptr().cast()),
                "the effect refused to start",
            )?;
            let processor = component
                .cast::<IAudioProcessor>()
                .ok_or_else(|| fail("this effect processes no sound"))?;

            let mut separate = false;
            let mut controller = component.cast::<IEditController>();
            if controller.is_none() {
                let mut class: TUID = mem::zeroed();
                if component.getControllerClassId(&mut class) == kResultOk {
                    controller = create(class.as_ptr(), IEditController_iid.as_ptr())
                        .and_then(|o| ComPtr::<IEditController>::from_raw(o.cast()))
                        .filter(|c| c.initialize(host.as_ptr().cast()) == kResultOk);
                    separate = controller.is_some();
                }
            }
            let (edits, incoming) = sync_channel(4096);
            let (outgoing, shown) = sync_channel(4096);
            let handler = ComWrapper::new(Handler {
                edits,
                changes: Default::default(),
            });
            let mut links = None;
            if let Some(controller) = &controller {
                if let Some(h) = handler.as_com_ref::<IComponentHandler>() {
                    controller.setComponentHandler(h.as_ptr());
                }
                if separate
                    && let (Some(a), Some(b)) = (
                        component.cast::<IConnectionPoint>(),
                        controller.cast::<IConnectionPoint>(),
                    )
                {
                    a.connect(b.as_ptr());
                    b.connect(a.as_ptr());
                    links = Some((a, b));
                }
            }
            let plugin = Self {
                links,
                controller,
                separate,
                processor,
                component,
                handler,
                _application: application,
                _factory: factory,
                _module: module,
                class: info.cid,
                name: text(&info.name),
                shown,
                audio: Some((incoming, outgoing)),
                active: false,
            };
            plugin.tell_controller();
            Ok(plugin)
        }
    }

    /// The controller shows what the component holds.
    fn tell_controller(&self) {
        if let Some(controller) = &self.controller {
            let state = ComWrapper::new(Memory::new(self.component_state()));
            if let Some(stream) = state.as_com_ref::<IBStream>() {
                // SAFETY: the stream outlives the call.
                unsafe { controller.setComponentState(stream.as_ptr()) };
            }
        }
    }

    fn component_state(&self) -> Vec<u8> {
        let state = ComWrapper::new(Memory::default());
        if let Some(stream) = state.as_com_ref::<IBStream>() {
            // SAFETY: the stream outlives the call.
            unsafe { self.component.getState(stream.as_ptr()) };
        }
        state.data.take()
    }

    /// Settings of both halves, with the class they belong to.
    pub fn state(&self) -> Vec<u8> {
        let own = ComWrapper::new(Memory::default());
        if let (Some(controller), Some(stream)) = (&self.controller, own.as_com_ref::<IBStream>()) {
            // SAFETY: the stream outlives the call.
            unsafe { controller.getState(stream.as_ptr()) };
        }
        let (sound, own) = (self.component_state(), own.data.take());
        let mut out = MAGIC.to_vec();
        out.extend(self.class.map(|c| c as u8));
        out.extend((sound.len() as u32).to_le_bytes());
        out.extend(sound);
        out.extend(own);
        out
    }

    /// Before `sound`. A file of another plug-in is refused.
    pub fn restore(&self, bytes: &[u8]) -> io::Result<()> {
        let damaged = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "the settings do not belong to this effect",
            )
        };
        let rest = bytes.strip_prefix(MAGIC).ok_or_else(damaged)?;
        let (class, rest) = rest.split_at_checked(16).ok_or_else(damaged)?;
        let (length, rest) = rest.split_at_checked(4).ok_or_else(damaged)?;
        let length = u32::from_le_bytes(length.try_into().expect("four bytes")) as usize;
        let (sound, own) = rest.split_at_checked(length).ok_or_else(damaged)?;
        if !class.iter().eq(self.class.map(|c| c as u8).iter()) {
            return Err(damaged());
        }
        let stream = |data: &[u8]| ComWrapper::new(Memory::new(data.to_vec()));
        let (a, b) = (stream(sound), stream(own));
        // SAFETY: both streams outlive the calls.
        unsafe {
            if let Some(s) = a.as_com_ref::<IBStream>() {
                self.component.setState(s.as_ptr());
            }
            self.tell_controller();
            if let (Some(controller), Some(s)) = (&self.controller, b.as_com_ref::<IBStream>())
                && !own.is_empty()
            {
                controller.setState(s.as_ptr());
            }
        }
        Ok(())
    }

    /// Prepare the buses and start. The result goes to the audio thread and must be dropped before `self`.
    pub fn sound(&mut self) -> io::Result<Sound> {
        let (edits, shown) = self.audio.take().ok_or_else(|| fail("already running"))?;
        let audio = MediaTypes_::kAudio as MediaType;
        let (input, output) = (
            BusDirections_::kInput as BusDirection,
            BusDirections_::kOutput as BusDirection,
        );
        // SAFETY: as in `open`.
        unsafe {
            let count = |direction| self.component.getBusCount(audio, direction).max(0) as usize;
            if count(input) == 0 || count(output) == 0 {
                return Err(fail("this effect needs a sound input and a sound output"));
            }
            // A microphone is mono. Many effects only offer stereo, so ask for that next.
            for layout in [SpeakerArr::kMono, SpeakerArr::kStereo] {
                let (mut a, mut b) = (
                    vec![SpeakerArr::kEmpty; count(input)],
                    vec![SpeakerArr::kEmpty; count(output)],
                );
                (a[0], b[0]) = (layout, layout);
                let (na, nb) = (a.len() as i32, b.len() as i32);
                if self
                    .processor
                    .setBusArrangements(a.as_mut_ptr(), na, b.as_mut_ptr(), nb)
                    == kResultOk
                {
                    break;
                }
            }
            let buses = |direction| -> Vec<Bus> {
                (0..count(direction))
                    .map(|i| {
                        let mut info: BusInfo = mem::zeroed();
                        let known = self
                            .component
                            .getBusInfo(audio, direction, i as i32, &mut info)
                            == kResultOk;
                        Bus::new(if known {
                            info.channelCount.clamp(0, 32) as usize
                        } else {
                            0
                        })
                    })
                    .collect()
            };
            let (inputs, outputs) = (buses(input), buses(output));
            if inputs[0].channels.is_empty() || outputs[0].channels.is_empty() {
                return Err(fail("this effect offers no usable channels"));
            }
            for direction in [input, output] {
                check(
                    self.component.activateBus(audio, direction, 0, 1),
                    "the effect refused its main channel",
                )?;
            }
            check(
                self.processor
                    .canProcessSampleSize(SymbolicSampleSizes_::kSample32),
                "this effect does not take 32-bit sound",
            )?;
            let mut setup = ProcessSetup {
                processMode: ProcessModes_::kRealtime,
                symbolicSampleSize: SymbolicSampleSizes_::kSample32,
                maxSamplesPerBlock: HOP as i32,
                sampleRate: RATE,
            };
            check(
                self.processor.setupProcessing(&mut setup),
                "the effect does not work at 48 kHz",
            )?;
            check(
                self.component.setActive(1),
                "the effect could not be switched on",
            )?;
            self.active = true;
            // Some effects return "not implemented" here and work all the same.
            self.processor.setProcessing(1);
            let mut context: ProcessContext = mem::zeroed();
            context.sampleRate = RATE;
            Ok(Sound {
                latency: self.processor.getLatencySamples(),
                processor: self.processor.clone(),
                inputs,
                outputs,
                changes: ComWrapper::new(Changes::default()),
                reported: ComWrapper::new(Changes::default()),
                waiting: None,
                edits,
                shown,
                context,
            })
        }
    }

    /// Counts what the user changed since the start.
    pub fn changes(&self) -> u32 {
        self.handler.changes.load(Relaxed)
    }

    /// Show the values that the sounding half reports, such as meters.
    pub fn follow(&self) {
        for (id, value) in self.shown.try_iter().take(4096) {
            if let Some(controller) = &self.controller {
                // SAFETY: called on the controller's own thread.
                unsafe { controller.setParamNormalized(id, value) };
            }
        }
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        // SAFETY: the reverse of `open` and `sound`, on the same thread, after the audio thread ended.
        unsafe {
            if self.active {
                self.processor.setProcessing(0);
                self.component.setActive(0);
            }
            if let Some((a, b)) = self.links.take() {
                a.disconnect(b.as_ptr());
                b.disconnect(a.as_ptr());
            }
            if let Some(controller) = self.controller.take() {
                controller.setComponentHandler(ptr::null_mut());
                if self.separate {
                    controller.terminate();
                }
            }
            self.component.terminate();
        }
    }
}

impl Effect for Sound {
    fn latency(&self) -> u32 {
        self.latency
    }

    fn process(&mut self, input: &[f32], output: &mut [f32]) -> io::Result<()> {
        self.changes.clear();
        self.reported.clear();
        while let Some(edit) = self.waiting.take().or_else(|| self.edits.try_recv().ok()) {
            if !self.changes.set(edit) {
                self.waiting = Some(edit);
                break;
            }
        }
        for channel in &mut self.inputs[0].channels {
            channel[..input.len()].copy_from_slice(input);
        }
        // Side inputs carry nothing. An effect may have written into them.
        for channel in self.inputs[1..].iter_mut().flat_map(|b| &mut b.channels) {
            channel.fill(0.);
        }
        // At most a handful of buses. The arrays live on the stack to avoid allocating.
        const MOST: usize = 16;
        // SAFETY: plain data for which zero is valid.
        let (mut a, mut b): ([AudioBusBuffers; MOST], [AudioBusBuffers; MOST]) =
            unsafe { mem::zeroed() };
        let (na, nb) = (self.inputs.len().min(MOST), self.outputs.len().min(MOST));
        for (i, (to, bus)) in a.iter_mut().zip(&mut self.inputs).enumerate() {
            *to = bus.buffers(i > 0);
        }
        for (to, bus) in b.iter_mut().zip(&mut self.outputs) {
            *to = bus.buffers(false);
        }
        // SAFETY: every pointer stays valid during the call, and each buffer holds `HOP` samples.
        let result = unsafe {
            let mut data: ProcessData = mem::zeroed();
            data.processMode = ProcessModes_::kRealtime;
            data.symbolicSampleSize = SymbolicSampleSizes_::kSample32;
            data.numSamples = input.len() as i32;
            data.numInputs = na as i32;
            data.numOutputs = nb as i32;
            data.inputs = a.as_mut_ptr();
            data.outputs = b.as_mut_ptr();
            data.processContext = &mut self.context;
            data.inputParameterChanges = self
                .changes
                .as_com_ref::<IParameterChanges>()
                .map_or(ptr::null_mut(), |c| c.as_ptr());
            data.outputParameterChanges = self
                .reported
                .as_com_ref::<IParameterChanges>()
                .map_or(ptr::null_mut(), |c| c.as_ptr());
            self.processor.process(&mut data)
        };
        check(result, "the effect failed while processing")?;
        self.context.projectTimeSamples += input.len() as i64;
        self.context.continousTimeSamples += input.len() as i64;
        let main = &self.outputs[0].channels;
        // Back to one channel: the first two are left and right.
        for (i, y) in output.iter_mut().enumerate() {
            *y = if let [left, right, ..] = &main[..] {
                0.5 * (left[i] + right[i])
            } else {
                main[0][i]
            };
        }
        if b[0].silenceFlags & 1 != 0 && (main.len() < 2 || b[0].silenceFlags & 2 != 0) {
            output.fill(0.);
        }
        for edit in self.reported.each() {
            let _ = self.shown.try_send(edit);
        }
        Ok(())
    }
}

/// Read earlier settings. A missing file means a first start.
pub fn load(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Replace the file in one step, so that a crash leaves the old or the new one.
pub fn save(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let part = path.with_extension("tmp");
    fs::write(&part, bytes)?;
    fs::rename(&part, path)
}

#[cfg(test)]
mod tests {
    use super::instrument;

    #[test]
    fn only_pure_instruments_are_turned_away() {
        assert!(instrument("Instrument|Synth"));
        assert!(!instrument("Fx|Instrument"));
        assert!(!instrument("Fx|EQ"));
        assert!(!instrument(""));
    }
}
