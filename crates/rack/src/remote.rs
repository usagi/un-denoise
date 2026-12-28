use crate::link::{FAILED, Link, READY, RING, STARTING};
use std::{
    collections::VecDeque,
    ffi::OsString,
    io,
    os::windows::{io::AsRawHandle, process::CommandExt},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU32, Ordering::*},
    },
    thread,
    time::{Duration, Instant},
};
use undenoise_host::{Effect, HOP};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    Media::{timeBeginPeriod, timeEndPeriod},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        Threading::CREATE_NO_WINDOW,
    },
};

/// Longest wait for a plug-in within one hop of 10 ms. The voice model needs the rest.
const PATIENCE_MS: u32 = 3;
/// Loading may include a licence check or a large library.
const LOADING: Duration = Duration::from_secs(60);
/// No finished hop for this long means the plug-in hangs.
const HANGING: Duration = Duration::from_secs(2);
/// After this long without trouble, an earlier crash is forgiven.
const FORGIVEN: Duration = Duration::from_secs(300);
const GRACE: Duration = Duration::from_secs(2);
/// So many hops with a voice before and nothing after the plug-in mean that it swallows the voice.
const SWALLOWED: u32 = 200;
/// A voice before the plug-in is louder than this, and after it nothing is.
const VOICE: f32 = 0.03;
const NOTHING: f32 = 1e-4;
/// Hides the step where the sound switches from one source to another.
#[derive(Default)]
pub(crate) struct Ramp {
    last: f32,
    step: f32,
    left: usize,
}
impl Ramp {
    /// 5 ms.
    const LENGTH: usize = 240;

    /// Every hop goes through here. `switched` says that this one is the first from another source.
    pub(crate) fn pass(&mut self, sound: &mut [f32], switched: bool) {
        if switched {
            self.step = self.last - sound[0];
            self.left = Self::LENGTH;
        }
        for y in sound.iter_mut().take(self.left) {
            *y += self.step * self.left as f32 / Self::LENGTH as f32;
            self.left -= 1;
        }
        self.last = sound[sound.len() - 1];
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    Starting,
    Working,
    /// It crashed or hung once. The original sound passes meanwhile, or silence if guarded.
    Restarting(String),
    /// Out of the chain until it is opened again.
    Failed(String),
}

struct State {
    health: Health,
    link: Option<Arc<Link>>,
    ending: bool,
}

/// What a window may ask about a running stage, from any thread.
pub struct Monitor {
    state: Mutex<State>,
    changed: Condvar,
    /// Counts new links, so that the audio thread only looks when there is something to see.
    generation: AtomicU32,
    late: AtomicU32,
    guard: AtomicBool,
    swallowed: AtomicBool,
    finished: AtomicBool,
    reopen: AtomicBool,
}
/// What the last hop was.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Original,
    Plugin,
    Silence,
}

impl Monitor {
    fn new(health: Health, guard: bool) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                health,
                link: None,
                ending: false,
            }),
            changed: Condvar::new(),
            generation: AtomicU32::new(0),
            late: AtomicU32::new(0),
            guard: AtomicBool::new(guard),
            swallowed: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            reopen: AtomicBool::new(false),
        })
    }
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn set(&self, health: Health, link: Option<Arc<Link>>) {
        let mut state = self.lock();
        state.health = health;
        state.link = link;
        self.generation.fetch_add(1, Release);
    }
    pub fn health(&self) -> Health {
        self.lock().health.clone()
    }
    /// While on, silence takes the place of the original sound whenever the plug-in gives none.
    /// For plug-ins that hide whose voice it is.
    pub fn guard(&self, on: bool) {
        self.guard.store(on, Relaxed);
    }
    /// It works, but for some seconds a voice went in and nothing came out.
    pub fn swallowed(&self) -> bool {
        self.swallowed.load(Relaxed)
    }
    /// Hops that used the original sound or silence because the plug-in was not done in time.
    pub fn late(&self) -> u32 {
        self.late.load(Relaxed)
    }
    /// Bring the plug-in's own window to the front.
    pub fn show(&self) {
        if let Some(link) = &self.lock().link {
            link.show();
        }
    }
    pub(crate) fn editor_requested(&self) -> bool {
        self.lock().link.as_ref().is_some_and(|l| l.shown() != 0)
    }
    /// The last request for that window led to nothing.
    pub fn windowless(&self) -> bool {
        self.lock().link.as_ref().is_some_and(|l| l.windowless())
    }
}

/// A stage of the microphone path that runs in another process.
pub struct Remote {
    monitor: Arc<Monitor>,
    keeper: Option<thread::JoinHandle<()>>,
    generation: u32,
    link: Option<Arc<Link>>,
    /// The input, delayed as much as the plug-in delays it.
    dry: VecDeque<f32>,
    source: Source,
    /// Hops with a voice since the plug-in last gave a sound.
    lost: u32,
    ramp: Ramp,
    /// Samples given to the present process. Until they cover its delay it has nothing to say.
    fed: usize,
    pub(crate) wait_for_wet: bool,
}

impl Remote {
    /// Keeps its place in the chain, for a plug-in whose process cannot be started at all.
    pub(crate) fn dead(reason: String, guard: bool) -> Self {
        // SAFETY: paired with the call in `drop`.
        unsafe { timeBeginPeriod(1) };
        Self::with(Monitor::new(Health::Failed(reason), guard), None)
    }
    fn with(monitor: Arc<Monitor>, keeper: Option<thread::JoinHandle<()>>) -> Self {
        Self {
            monitor,
            keeper,
            generation: 0,
            link: None,
            dry: VecDeque::with_capacity(48_000 + HOP),
            source: Source::Original,
            lost: 0,
            ramp: Ramp::default(),
            fed: 0,
            wait_for_wet: false,
        }
    }

    /// Start `program` with `args`. Returns at once: the original sound passes until it is ready.
    /// With `guard`, silence takes its place, see [`Monitor::guard`].
    pub fn open(program: PathBuf, args: Vec<OsString>, guard: bool) -> io::Result<Self> {
        Self::open_after(program, args, guard, None)
    }
    pub(crate) fn open_after(
        program: PathBuf,
        args: Vec<OsString>,
        guard: bool,
        previous: Option<Arc<Monitor>>,
    ) -> io::Result<Self> {
        let monitor = Monitor::new(Health::Starting, guard);
        let job = Job::new()?;
        let watched = monitor.clone();
        let keeper = thread::Builder::new()
            .name("Plug-in".into())
            .spawn(move || {
                // Only the keeper waits for the outgoing editor to save.
                if let Some(old) = previous {
                    let until = Instant::now() + GRACE * 3;
                    while !old.finished.load(Acquire) {
                        if watched.lock().ending {
                            return;
                        }
                        if Instant::now() >= until {
                            return watched
                                .set(Health::Failed("Previous editor did not close".into()), None);
                        }
                        thread::sleep(Duration::from_millis(5));
                    }
                    watched.reopen.store(old.reopen.load(Acquire), Release);
                }
                keep(&watched, &job, &program, &args)
            })?;
        // The default clock tick of 15.6 ms is longer than a hop.
        // SAFETY: paired with the call in `drop`.
        unsafe { timeBeginPeriod(1) };
        Ok(Self::with(monitor, Some(keeper)))
    }

    pub fn monitor(&self) -> Arc<Monitor> {
        self.monitor.clone()
    }

    /// Take over a new connection without ever waiting for the other thread.
    fn refresh(&mut self) {
        let generation = self.monitor.generation.load(Acquire);
        if generation == self.generation {
            return;
        }
        if let Ok(state) = self.monitor.state.try_lock() {
            // The keeper holds the old link until this side has let go, so nothing is freed here.
            self.link = state.link.clone();
            self.generation = generation;
            self.fed = 0;
            self.lost = 0;
            self.monitor.swallowed.store(false, Relaxed);
            // Without a plug-in the delay stays, so that a restart does not move the sound.
            let Some(link) = &self.link else { return };
            let delay = (link.latency() as usize).min(48_000);
            // Keep the newest sound. Filling up with zeros would only be heard as a gap.
            while self.dry.len() > delay {
                self.dry.pop_front();
            }
            while self.dry.len() < delay {
                self.dry.push_front(0.);
            }
        }
    }
}

impl Remote {
    /// Notices a plug-in that lets nothing through, for example without its voice model.
    fn compare(&mut self, input: &[f32], output: &[f32]) {
        let above = |s: &[f32], limit| s.iter().any(|v| v.abs() > limit);
        if above(output, NOTHING) {
            self.lost = 0;
        } else if above(input, VOICE) {
            self.lost = self.lost.saturating_add(1);
        }
        let swallowed = self.lost >= SWALLOWED;
        if self.monitor.swallowed.load(Relaxed) != swallowed {
            self.monitor.swallowed.store(swallowed, Relaxed);
        }
    }
}

impl Effect for Remote {
    fn latency(&self) -> u32 {
        self.dry.len() as u32
    }

    fn process(&mut self, input: &[f32], output: &mut [f32]) -> io::Result<()> {
        self.refresh();
        let input: &[f32; HOP] = input
            .try_into()
            .map_err(|_| io::Error::other("whole hops only"))?;
        self.dry.extend(input);
        let wet = self.link.as_ref().is_some_and(|link| {
            // One that is already behind gets no second chance to hold up the sound.
            let limit = if link.owed() == 0 { PATIENCE_MS } else { 0 };
            let on_time = link.ask(input) && link.collect(output, limit);
            if !on_time {
                self.monitor.late.fetch_add(1, Relaxed);
            }
            on_time && self.fed >= self.dry.len() - HOP && output.iter().all(|v| v.is_finite())
        });
        self.fed = self.fed.saturating_add(HOP);
        // A replacement must establish its latency before any fallback.
        self.wait_for_wet &= !wet;
        let source = match wet {
            true => Source::Plugin,
            false if self.wait_for_wet || self.monitor.guard.load(Relaxed) => Source::Silence,
            false => Source::Original,
        };
        for (y, x) in output.iter_mut().zip(self.dry.drain(..HOP)) {
            match source {
                Source::Original => *y = x,
                Source::Silence => *y = 0.,
                Source::Plugin => {}
            }
        }
        if wet {
            self.compare(input, output);
        }
        if self.source == Source::Silence && source != Source::Silence {
            // Fade in from silence without adding a DC offset or overshooting.
            for (i, y) in output.iter_mut().take(Ramp::LENGTH).enumerate() {
                *y *= i as f32 / Ramp::LENGTH as f32;
            }
        }
        self.ramp.pass(output, source != self.source);
        self.source = source;
        Ok(())
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.link = None;
        self.monitor.lock().ending = true;
        self.monitor.changed.notify_all();
        if let Some(keeper) = self.keeper.take() {
            let _ = keeper.join();
        }
        // SAFETY: paired with the call in `open`.
        self.monitor.finished.store(true, Release);
        unsafe { timeEndPeriod(1) };
    }
}

/// Ends its processes when the service ends for any reason.
struct Job(HANDLE);
// SAFETY: a kernel handle, used by one thread at a time.
unsafe impl Send for Job {}
impl Job {
    fn new() -> io::Result<Self> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: a new object, owned at once.
        unsafe {
            let job = Self(CreateJobObjectW(None, None)?);
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )?;
            Ok(job)
        }
    }
    fn hold(&self, child: &Child) -> io::Result<()> {
        // SAFETY: both handles are open.
        Ok(unsafe { AssignProcessToJobObject(self.0, HANDLE(child.as_raw_handle())) }?)
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// How one process ended.
enum End {
    Asked,
    Broken(String),
    /// It said itself that it cannot work. Trying again would not help.
    Refused(String),
}

fn keep(monitor: &Monitor, job: &Job, program: &PathBuf, args: &[OsString]) {
    let mut trouble: Option<Instant> = None;
    loop {
        let reason = match watch(monitor, job, program, args) {
            Ok(End::Asked) => return,
            Ok(End::Refused(reason)) => return monitor.set(Health::Failed(reason), None),
            Ok(End::Broken(reason)) => reason,
            Err(e) => return monitor.set(Health::Failed(e.to_string()), None),
        };
        if trouble.is_some_and(|t| t.elapsed() < FORGIVEN) {
            return monitor.set(Health::Failed(reason), None);
        }
        trouble = Some(Instant::now());
    }
}

/// Run one process until it ends, hangs or is no longer wanted.
fn watch(monitor: &Monitor, job: &Job, program: &PathBuf, args: &[OsString]) -> io::Result<End> {
    let link = Arc::new(Link::create()?);
    let mut child = Command::new(program)
        .arg(link.text())
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()?;
    job.hold(&child)?;
    let began = Instant::now();
    let (mut announced, mut done, mut moved) = (false, 0, began);
    let end = loop {
        if let Some(status) = child.try_wait()? {
            break if link.state() == FAILED {
                End::Refused(link.failure())
            } else {
                End::Broken(format!("ended unexpectedly ({status})"))
            };
        }
        match link.state() {
            FAILED => break End::Refused(link.failure()),
            READY if !announced => {
                announced = true;
                moved = Instant::now();
                if monitor.reopen.swap(false, AcqRel) {
                    link.show();
                }
                monitor.set(Health::Working, Some(link.clone()));
            }
            STARTING if began.elapsed() > LOADING => {
                break End::Broken("did not start in time".into());
            }
            _ => {}
        }
        if link.owed() == 0 || link.done() != done {
            (done, moved) = (link.done(), Instant::now());
        } else if link.owed() >= RING && moved.elapsed() > HANGING {
            break End::Broken("stopped answering".into());
        }
        let state = monitor.lock();
        let (state, _) = monitor
            .changed
            .wait_timeout(state, Duration::from_millis(50))
            .unwrap_or_else(|e| e.into_inner());
        if state.ending {
            break End::Asked;
        }
    };
    // Take the link away before the process ends, so that the audio thread stops asking.
    match &end {
        End::Broken(reason) => monitor.set(Health::Restarting(reason.clone()), None),
        End::Refused(reason) => monitor.set(Health::Failed(reason.clone()), None),
        End::Asked => monitor.set(Health::Starting, None),
    }
    if matches!(end, End::Asked) {
        monitor.reopen.store(link.editor_open(), Release);
    }
    link.quit();
    let limit = Instant::now()
        + if matches!(end, End::Broken(_)) {
            Duration::ZERO
        } else {
            GRACE
        };
    while child.try_wait()?.is_none() {
        if Instant::now() >= limit {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    // Free the memory here, never on the audio thread. It lets go at its next hop, or has ended.
    let limit = Instant::now() + GRACE;
    while Arc::strong_count(&link) > 1 && Instant::now() < limit {
        thread::sleep(Duration::from_millis(5));
    }
    Ok(end)
}
