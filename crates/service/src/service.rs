use crate::{
    Family,
    avatar::{Link, Teller},
    caption::{Captions, Scribe},
    clean::Clean,
    midi,
    protocol::*,
    replay::Memory,
    settings::Settings,
    speech::{self, Speaker, Speech as Voicing},
    tune::Tuner,
};
use std::{
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};
use undenoise_bright::Strip;
use undenoise_host::{Controls, Effect, HOP, Player, Take};
use undenoise_rack::{Entry, Health, Monitor, Rack};

/// Audio devices and the blocking session. Tests replace this.
pub trait Backend: Send + Sync + 'static {
    fn watch(&self, _wake: Box<dyn Fn(&str) + Send + Sync>) -> Option<Box<dyn std::any::Any>> {
        None
    }
    fn devices(&self) -> io::Result<Vec<Device>>;
    /// Polled while waiting for a missing device.
    fn available(&self, id: &str, input: bool) -> io::Result<bool>;
    /// Returns after `controls.stop` or a failure.
    fn run(&self, route: &Route, controls: &Controls) -> io::Result<()>;
    /// Where external plug-ins run.
    fn rack(&self) -> Option<&Rack> {
        None
    }
    /// Takes effect at once, also for sessions opened later.
    fn brighten(&self, _amount: u32) {}
    fn shape_voice(&self, _controls: VoiceShape) {}
    /// Whether the noise removal rests. Takes effect at once, also for sessions opened later.
    fn rest(&self, _on: bool) {}
    /// Samples that processing adds between the microphone and the sent sound.
    fn delay(&self) -> u32 {
        0
    }
    /// The device that Windows uses for most programs.
    fn usual_output(&self) -> io::Result<Endpoint> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// Play for the person at this PC. Returns at the end, after `player.stop`, or on a failure.
    fn play(&self, _output: &str, _take: &Take, _player: &Player) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// Another one for the voices of the others. Its inputs are output devices.
    fn guest(&self) -> Option<Self>
    where
        Self: Sized,
    {
        None
    }
    /// What turns the sent voice into text.
    fn scribe(&self) -> Option<Scribe> {
        None
    }
    /// What lets another voice speak.
    fn speaker(&self) -> Option<Speaker> {
        None
    }
    /// What tells other apps the shape of the mouth.
    fn teller(&self) -> Option<Teller> {
        None
    }
    /// Opens the MIDI outputs of this PC.
    fn midi(&self) -> Option<midi::Open> {
        None
    }
    /// CPU time spent on audio since some fixed moment.
    fn cpu(&self) -> Duration {
        crate::process_cpu()
    }
}

/// The real devices, with the sound cleaned by one file: the product's own model, or a trusted
/// VST3 module for comparison.
pub struct Studio {
    processor: PathBuf,
    rack: Rack,
    /// Absent on the way that reads what programs play, not a microphone.
    scribe: Option<Scribe>,
    teller: Option<Teller>,
    speaker: Speaker,
    family: Arc<Family>,
    brightness: Arc<AtomicU64>,
    rest: Arc<AtomicBool>,
    delay: Arc<AtomicU32>,
}
impl Studio {
    /// Puts the calling process into a job to count the workers a module may start.
    /// `plugin` is the program that runs one external plug-in, `folder` keeps their settings.
    pub fn new(
        processor: PathBuf,
        plugin: PathBuf,
        folder: PathBuf,
        scribe: Scribe,
        speaker: Speaker,
        teller: Teller,
    ) -> io::Result<Self> {
        let family = Family::enter()?;
        let rack = Rack::new(plugin, folder);
        Ok(Self {
            processor,
            rack,
            scribe: Some(scribe),
            teller: Some(teller),
            speaker,
            family: Arc::new(family),
            brightness: Arc::default(),
            rest: Arc::default(),
            delay: Arc::default(),
        })
    }
}

/// One stage after another.
struct Whole {
    first: Box<dyn Effect>,
    rest: Box<dyn Effect>,
    between: [f32; HOP],
}
impl Effect for Whole {
    fn latency(&self) -> u32 {
        self.first.latency() + self.rest.latency()
    }
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> io::Result<()> {
        self.first.process(input, &mut self.between)?;
        self.rest.process(&self.between, output)
    }
}

/// Tells its delay, which follows the switches of the user, to other threads.
struct Told {
    whole: Whole,
    delay: Arc<AtomicU32>,
}
impl Effect for Told {
    fn latency(&self) -> u32 {
        self.whole.latency()
    }
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> io::Result<()> {
        self.whole.process(input, output)?;
        self.delay.store(self.whole.latency(), Relaxed);
        Ok(())
    }
}

/// DPDFNet2 as a stage of the microphone path.
///
/// Let the recurrent state evolve through ordinary pauses. Only exact digital
/// silence can suspend inference. A nonzero sample resumes it on the same hop.
struct Voice {
    model: undenoise_dpdf::Engine,
    /// Hops of complete silence so far.
    silent: u32,
}
/// First skipped hop, after five seconds at 10 ms per hop.
const SILENT: u32 = 501;
impl Voice {
    fn open(model: &Path) -> io::Result<Self> {
        let model = undenoise_dpdf::Engine::open(model)?;
        Ok(Self { model, silent: 0 })
    }
}
impl Effect for Voice {
    fn latency(&self) -> u32 {
        undenoise_dpdf::DELAY as u32
    }
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> io::Result<()> {
        let mut hop = [0f32; HOP];
        for (x, &v) in hop.iter_mut().zip(input) {
            *x = if v.is_finite() { v } else { 0. };
        }
        self.silent = if hop == [0.; HOP] {
            (self.silent + 1).min(SILENT)
        } else {
            0
        };
        if self.silent == SILENT {
            output.fill(0.);
        } else {
            output.copy_from_slice(&self.model.step(&hop)?);
        }
        Ok(())
    }
}

/// One coherent snapshot per hop, including fast changes from the UI.
struct Bright {
    effect: Strip,
    amount: Arc<AtomicU64>,
}
impl Effect for Bright {
    fn latency(&self) -> u32 {
        VoiceShape::unpack(self.amount.load(Relaxed)).latency() as u32
    }
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> io::Result<()> {
        let whole = |_| io::Error::other("not a whole hop");
        let input = input.try_into().map_err(whole)?;
        let output = output.try_into().map_err(whole)?;
        self.effect
            .process(input, output, VoiceShape::unpack(self.amount.load(Relaxed)));
        Ok(())
    }
}

impl Backend for Studio {
    fn watch(&self, wake: Box<dyn Fn(&str) + Send + Sync>) -> Option<Box<dyn std::any::Any>> {
        undenoise_host::watch_devices(wake)
            .map_err(|e| eprintln!("Device notifications unavailable, polling: {e}"))
            .ok()
    }
    fn rack(&self) -> Option<&Rack> {
        self.scribe.as_ref().map(|_| &self.rack)
    }
    fn guest(&self) -> Option<Self> {
        // The second way has no other one behind it.
        self.scribe.as_ref().map(|_| Self {
            processor: self.processor.clone(),
            rack: Rack::new(PathBuf::new(), PathBuf::new()),
            scribe: None,
            teller: None,
            speaker: Speaker::new(PathBuf::new()),
            family: self.family.clone(),
            brightness: Arc::default(),
            rest: Arc::default(),
            delay: Arc::default(),
        })
    }
    fn scribe(&self) -> Option<Scribe> {
        self.scribe.clone()
    }
    fn speaker(&self) -> Option<Speaker> {
        self.scribe.as_ref().map(|_| self.speaker.clone())
    }
    fn teller(&self) -> Option<Teller> {
        self.teller.clone()
    }
    fn midi(&self) -> Option<midi::Open> {
        self.scribe.as_ref().map(|_| midi::open as midi::Open)
    }
    fn brighten(&self, amount: u32) {
        self.shape_voice(VoiceShape::linked(amount));
    }
    fn shape_voice(&self, controls: VoiceShape) {
        self.brightness.store(controls.pack(), Relaxed);
    }
    fn rest(&self, on: bool) {
        self.rest.store(on, Relaxed);
    }
    fn delay(&self) -> u32 {
        self.delay.load(Relaxed)
    }
    fn usual_output(&self) -> io::Result<Endpoint> {
        let d = undenoise_host::default_output()?;
        Ok(Endpoint {
            id: d.id,
            name: d.name,
        })
    }
    fn play(&self, output: &str, take: &Take, player: &Player) -> io::Result<()> {
        undenoise_host::play(take, output, player)
    }
    fn cpu(&self) -> Duration {
        self.family.cpu().unwrap_or_else(|_| crate::process_cpu())
    }
    fn devices(&self) -> io::Result<Vec<Device>> {
        let list = undenoise_host::devices()?.into_iter().map(|d| Device {
            id: d.id,
            name: d.name,
            input: d.input,
        });
        Ok(if self.scribe.is_none() {
            both_ends(list)
        } else {
            list.collect()
        })
    }
    fn available(&self, id: &str, input: bool) -> io::Result<bool> {
        undenoise_host::available(id, input && self.scribe.is_some())
    }
    fn run(&self, route: &Route, controls: &Controls) -> io::Result<()> {
        if !self.processor.exists() {
            // NotFound is reserved for audio devices.
            return Err(io::Error::other(format!(
                "missing processor {}",
                self.processor.display()
            )));
        }
        if self.scribe.is_none() {
            return undenoise_host::run_played(
                || {
                    let voice = Voice::open(&self.processor)?;
                    Ok(Box::new(Clean::new(Box::new(voice), self.rest.clone())))
                },
                &route.input.id,
                &route.output.id,
                controls,
            );
        }
        undenoise_host::run(
            || {
                let whole = Whole {
                    first: Box::new(Whole {
                        first: self.speaker.stage(Box::new(Clean::new(
                            Box::new(Voice::open(&self.processor)?),
                            self.rest.clone(),
                        ))),
                        rest: Box::new(Bright {
                            effect: Strip::default(),
                            amount: self.brightness.clone(),
                        }),
                        between: [0.; HOP],
                    }),
                    rest: self.rack.stage(),
                    between: [0.; HOP],
                };
                Ok(Box::new(Told {
                    whole,
                    delay: self.delay.clone(),
                }))
            },
            &route.input.id,
            &route.output.id,
            controls,
        )
    }
}

/// Every output device, once as a place to read from and once as a place to play on.
pub fn both_ends(list: impl Iterator<Item = Device>) -> Vec<Device> {
    let outputs = list.filter(|d| !d.input);
    outputs
        .flat_map(|d| [true, false].map(|input| Device { input, ..d.clone() }))
        .collect()
}

/// Failures that end when the device comes back. Anything else needs the user.
fn recoverable(e: &io::Error) -> Option<Reason> {
    const INVALIDATED: u32 = 0x8889_0004;
    const IN_USE: u32 = 0x8889_000a;
    const CREATE_FAILED: u32 = 0x8889_000f;
    const SERVICE_NOT_RUNNING: u32 = 0x8889_0010;
    const RESOURCES_INVALIDATED: u32 = 0x8889_0026;
    match (e.kind(), e.raw_os_error().map(|c| c as u32)) {
        (io::ErrorKind::NotFound, _) => Some(Reason::DeviceMissing),
        (io::ErrorKind::TimedOut, _) => Some(Reason::DeviceStalled),
        (
            _,
            Some(
                INVALIDATED | IN_USE | CREATE_FAILED | SERVICE_NOT_RUNNING | RESOURCES_INVALIDATED,
            ),
        ) => Some(Reason::DeviceLost),
        _ => None,
    }
}

/// Each may cost a wait of a few milliseconds when it is late.
const MOST_PLUGINS: usize = 8;

fn condition(p: &Plugin, monitor: Option<&Monitor>) -> PluginStatus {
    let (condition, detail) = match monitor.map(|m| m.health()) {
        None => (Condition::Idle, None),
        Some(Health::Starting) => (Condition::Starting, None),
        Some(Health::Working) => (Condition::Working, None),
        Some(Health::Restarting(e)) => (Condition::Restarting, Some(e)),
        Some(Health::Failed(e)) => (Condition::Failed, Some(e)),
    };
    PluginStatus {
        plugin: p.clone(),
        condition,
        detail,
        late: monitor.map_or(0, |m| m.late()),
        swallowed: monitor.is_some_and(|m| m.swallowed()),
        windowless: monitor.is_some_and(|m| m.windowless()),
    }
}
fn find(list: &[Plugin], id: u32) -> Result<usize, String> {
    let at = list.iter().position(|p| p.id == id);
    at.ok_or_else(|| "no such plug-in".to_string())
}

const NO_TUNE: &str = "there is no MIDI here";
const NO_SPEECH: &str = "there is no other voice here";
const NO_CAPTIONS: &str = "there are no captions here";
const POLL: Duration = Duration::from_secs(1);
const SLOWEST_RETRY: Duration = Duration::from_secs(30);
/// A session this long counts as recovered and resets the retry delay.
const SETTLED: Duration = Duration::from_secs(10);

enum AutoStart {
    Captions,
    Speech,
}

struct Core {
    saved: Settings,
    path: PathBuf,
    settings_error: Option<String>,
    want: bool,
    asio_once: bool,
    quit: bool,
    /// A start request ends a retry delay.
    kick: bool,
    live: Option<Arc<Controls>>,
    problem: Option<Problem>,
    reconnects: u32,
    /// The plug-ins were started. They stay when the route closes.
    arranged: bool,
    /// The last removed plug-in and its place.
    removed: Option<(usize, Plugin)>,
    memory: Memory,
    captions: Option<Captions>,
    speech: Option<Voicing>,
    tuner: Option<Tuner>,
    link: Option<Link>,
    /// Only legacy auto-start requests have a completion action.
    auto_start: Option<AutoStart>,
    trial: Option<Arc<Player>>,
    trial_problem: Option<String>,
}
fn fits(key: Key, octaves: i8) -> bool {
    let from = match key {
        Key::All => 0,
        Key::Major { from } | Key::Minor { from } => from,
    };
    from < 12 && octaves.unsigned_abs() <= MOST_OCTAVES.unsigned_abs()
}
/// Says one sentence in the language that the voice is made for.
fn sample(voice: &undenoise_speak::Voice) -> &'static str {
    if voice_engine(voice, Engine::Light) == Some(Engine::ExactEnglish) {
        "Hello. This is how I sound."
    } else {
        "こんにちは。この声で話します。"
    }
}
impl Core {
    fn set_mute(&mut self, on: bool) {
        if let Some(c) = &self.live {
            c.set_mute(on);
        }
        if let Some(s) = &mut self.speech {
            // What was said before must not come out later.
            s.hush(on);
        }
        self.saved.mute = on;
    }
    // Called under the route lock, before the rack sees a change.
    fn protect_transition(&mut self) {
        if self.want || self.live.is_some() {
            self.set_mute(true);
        }
    }

    fn phase(&self) -> Phase {
        match &self.live {
            Some(c) if !self.want || c.stop.load(Relaxed) => Phase::Stopping,
            Some(c) if c.running.load(Relaxed) => Phase::Running,
            Some(_) => Phase::Starting,
            None if self.want && self.problem.is_some() => Phase::Waiting,
            None if self.want => Phase::Starting,
            None if self.problem.is_some() => Phase::Failed,
            None if self.saved.route.is_none() => Phase::Unset,
            None => Phase::Stopped,
        }
    }
    fn save(&mut self) {
        self.settings_error = self.saved.save(&self.path).err().map(|e| e.to_string());
    }
    fn entries(&self) -> Vec<Entry> {
        let entry = |p: &Plugin| Entry {
            id: p.id,
            plugin: p.path.clone(),
            on: p.on && !self.saved.plugins_rest,
            guard: p.guard,
        };
        self.saved.plugins.iter().map(entry).collect()
    }
    fn status(&self, cpu: Duration, delay: u32, rack: Option<&Rack>, consume: bool) -> Status {
        let phase = self.phase();
        let peak = |f: fn(&Controls) -> &std::sync::atomic::AtomicU32| {
            self.live.as_ref().map_or(0., |c| {
                f32::from_bits(if consume {
                    f(c).swap(0, Relaxed)
                } else {
                    f(c).load(Relaxed)
                })
            })
        };
        let count = |f: fn(&Controls) -> &std::sync::atomic::AtomicU32| {
            self.live.as_ref().map_or(0, |c| f(c).load(Relaxed))
        };
        let plugins: Vec<_> = (self.saved.plugins.iter())
            .map(|p| condition(p, rack.and_then(|r| r.monitor(p.id)).as_deref()))
            .collect();
        let held = plugins.iter().any(|p| {
            let works = matches!(p.condition, Condition::Working | Condition::Idle);
            p.plugin.guard && !works
        });
        Status {
            input_mode: self
                .live
                .as_ref()
                .map_or("wasapi", |c| c.input_mode())
                .into(),
            phase,
            problem: self.problem.clone(),
            route: self.saved.route.clone(),
            sound: self.saved.sound,
            mute: self.saved.mute,
            brightness: self.saved.brightness,
            shaping: self.saved.shaping,
            shaping_on: self.saved.shaping_on,
            plugins_on: !self.saved.plugins_rest,
            delivering: phase == Phase::Running && !self.saved.mute && !held,
            input_peak: peak(|c| &c.input_peak),
            output_peak: peak(|c| &c.output_peak),
            output_refills: count(|c| &c.reprimes),
            queued: match count(|c| &c.queued) {
                0 => None,
                q => Some([q >> 16, q & 65535]),
            },
            input_gaps: count(|c| &c.capture_gaps),
            reconnects: self.reconnects,
            cpu_ms: cpu.as_millis() as u64,
            delay: if self.live.is_some() { delay } else { 0 },
            settings_error: self.settings_error.clone(),
            plugins,
            removed_plugin: self.removed.as_ref().map(|(_, p)| p.name.clone()),
            replay: self.memory.status(self.saved.ears.clone()),
            guest: None,
            caption: (self.captions.as_ref()).map(|c| c.status(self.saved.caption)),
            speech: self.speech_status(),
            tune: self.tuner.as_ref().map(|t| t.status(self.saved.tune)),
            avatar: self
                .link
                .as_ref()
                .map(|l| l.status(self.saved.avatar, &self.saved.avatar_target)),
        }
    }
    fn speech_status(&self) -> Option<Speech> {
        let (speech, captions) = (self.speech.as_ref()?, self.captions.as_ref()?);
        let on = self.saved.speak;
        let deaf = !captions.present();
        let (mut stage, mut detail, waiting) = speech.status();
        if on {
            // Nobody listens, nobody speaks.
            match captions.stage() {
                (Some(Stage::Listening), _) => {}
                (Some(Stage::Starting), _) if stage != SpeechStage::Failed => {
                    stage = SpeechStage::Starting;
                }
                (Some(Stage::Starting), _) => {}
                (_, why) => (stage, detail) = (SpeechStage::Failed, why),
            }
        }
        Some(Speech {
            follow_voice: self.saved.follow_voice,
            on,
            voice: self.saved.voice.clone(),
            speed: self.saved.speed,
            stage,
            detail,
            deaf,
            waiting,
            speaking: speech.speaking(),
            heard: if on { captions.heard() } else { String::new() },
            trying: self.trial.is_some(),
            problem: self.trial_problem.clone(),
        })
    }
    /// The parts have arrived: go on with what the user wanted them for.
    fn after_fetch(&mut self) {
        if self.auto_start.is_some() && self.captions.as_ref().is_some_and(|c| c.fetched()) {
            match self.auto_start.take() {
                Some(AutoStart::Speech) => {
                    let _ = self.speak(true);
                }
                Some(AutoStart::Captions) => {
                    let _ = self.caption(true);
                }
                None => {}
            }
        }
    }
    fn fetch(&mut self, action: Option<AutoStart>) -> Result<(), String> {
        let captions = self.captions.as_mut().ok_or(NO_CAPTIONS)?;
        if captions.fetching() {
            return Err("speech recognition setup already running".into());
        }
        self.auto_start = None;
        captions.fetch()?;
        self.auto_start = action;
        Ok(())
    }
    fn match_voice(&mut self) {
        if !self.saved.follow_voice || self.saved.caption || self.saved.speak {
            return;
        }
        if let Some(c) = self.captions.as_mut()
            && !c.fetching()
            && let Some(engine) = self
                .saved
                .voice
                .as_ref()
                .and_then(|v| voice_engine(v, self.saved.caption_engine))
        {
            c.choose(engine);
            self.saved.caption_engine = engine;
        }
    }
    fn caption_by(&mut self, engine: Engine) -> Result<(), String> {
        let captions = self.captions.as_mut().ok_or(NO_CAPTIONS)?;
        if captions.fetching() {
            return Err("recognition download in progress".into());
        }
        self.saved.follow_voice = false;
        captions.choose(engine);
        self.saved.caption_engine = engine;
        self.saved.caption &= captions.present();
        // A voice that is wanted stays wanted, and says why it is silent.
        let result = self.listen();
        self.save();
        if self.saved.caption { result } else { Ok(()) }
    }
    fn caption(&mut self, on: bool) -> Result<(), String> {
        self.saved.caption = on;
        let result = self.listen();
        self.saved.caption &= result.is_ok();
        if !on {
            self.match_voice();
        }
        self.save();
        // Without captions, a failure is one of the other voice, which tells it itself.
        if on { result } else { Ok(()) }
    }
    /// One recogniser for whoever wants the words.
    fn listen(&mut self) -> Result<(), String> {
        let captions = self.captions.as_mut().ok_or(NO_CAPTIONS)?;
        let speak = self.saved.speak;
        let speech = self.speech.as_ref().filter(|_| speak);
        let result = captions.switch(self.saved.caption, speech.and_then(|s| s.line()));
        self.aim();
        result
    }
    /// The recogniser hears what is sent, but never another voice.
    fn aim(&self) {
        let tape = self.captions.as_ref().and_then(|c| c.tape());
        let (own, sent) = if self.saved.speak {
            (tape, None)
        } else {
            (None, tape)
        };
        if let Some(s) = &self.speech {
            s.mouth().ear.load(own);
        }
        if let Some(c) = &self.live {
            c.ear.load(sent);
            c.tune.load(self.tuner.as_ref().and_then(|t| t.tape()));
            c.lips.load(self.link.as_ref().and_then(|l| l.tape()));
        }
        if let Some(l) = &self.link {
            l.follow(self.live.clone());
        }
    }
    fn avatar(&mut self, on: bool) -> Result<(), String> {
        let link = self
            .link
            .as_mut()
            .ok_or("there is no link to avatars here")?;
        let result = link.switch(on, &self.saved.avatar_target);
        self.saved.avatar = on && result.is_ok();
        self.aim();
        self.save();
        result
    }
    fn tune(&mut self, on: bool) -> Result<(), String> {
        let tuner = self.tuner.as_mut().ok_or(NO_TUNE)?;
        let result = tuner.switch(on);
        self.saved.tune = on && result.is_ok();
        self.aim();
        self.save();
        result
    }
    fn tune_by(&mut self) -> Result<(), String> {
        self.tuner.as_ref().ok_or(NO_TUNE)?;
        self.tell_tuner();
        self.save();
        Ok(())
    }
    fn tell_tuner(&self) {
        let s = &self.saved;
        if let Some(t) = &self.tuner {
            t.want(s.tune_output.clone(), s.tune_key, s.tune_octaves);
        }
    }
    fn speak(&mut self, on: bool) -> Result<(), String> {
        let speech = self.speech.as_mut().ok_or(NO_SPEECH)?;
        if !on {
            self.saved.speak = false;
            speech.end();
            let _ = self.listen();
            // Last, so that no word of it is left when the own voice returns.
            if let Some(s) = &self.speech {
                s.mouth().replace(false);
            }
            self.match_voice();
            self.save();
            return Ok(());
        }
        let voice = self.saved.voice.clone().ok_or(NO_VOICE)?;
        if !self.saved.speak && !self.captions.as_ref().is_some_and(|c| c.present()) {
            return Err("the parts for captions are missing".into());
        }
        // From here on, silence is all that can go wrong.
        speech.mouth().replace(true);
        self.saved.speak = true;
        let begun = speech.begin(voice, self.saved.speed);
        self.save();
        begun?;
        self.listen()
    }
    fn manner(&self) {
        if let (Some(s), Some(voice)) = (&self.speech, &self.saved.voice) {
            s.manner(voice.clone(), self.saved.speed);
        }
    }
}

struct Shared<B> {
    backend: B,
    core: Mutex<Core>,
    changed: Condvar,
}
impl<B: Backend> Shared<B> {
    fn arrange(&self, core: &Core) -> io::Result<()> {
        self.backend
            .rack()
            .map_or(Ok(()), |r| r.arrange(&core.entries()))
    }
}
impl<B> Shared<B> {
    fn lock(&self) -> MutexGuard<'_, Core> {
        // Core holds plain values only, so a panicked holder leaves it usable.
        self.core.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The single owner of route, sound, mute and phase.
pub struct Service<B: Backend> {
    history: Mutex<std::collections::VecDeque<HealthSample>>,
    /// The same for the voices of the others, with settings of its own.
    guest: Option<Box<Service<B>>>,
    shared: Arc<Shared<B>>,
    worker: thread::JoinHandle<()>,
}
impl<B: Backend> Service<B> {
    /// `resume` reopens the saved route if the user had left it running.
    /// Otherwise no device is opened until a start request.
    pub fn new(backend: B, path: PathBuf, resume: bool) -> io::Result<Self> {
        let guest = match backend.guest() {
            Some(b) => {
                let path = path.with_extension("guest.json");
                Some(Box::new(Self::new(b, path, resume)?))
            }
            None => None,
        };
        let (mut saved, settings_error) = Settings::load(&path);
        let settings_error = settings_error.map(|e| format!("load: {e}"));
        saved.brightness = saved.brightness.min(MOST_BRIGHTNESS);
        if let Some(controls) = saved.shaping {
            if !controls.valid() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid voice controls",
                ));
            }
            saved.brightness = 0;
            backend.shape_voice(if saved.shaping_on {
                controls
            } else {
                VoiceShape::default()
            });
        } else {
            saved.shaping_on = false;
            backend.brighten(saved.brightness);
        }
        backend.rest(saved.sound == Sound::Original);
        saved.speed = saved.speed.clamp(SLOWEST, FASTEST);
        let captions = (backend.scribe()).map(|s| Captions::new(s, saved.caption_engine));
        let speech = backend.speaker().map(Voicing::new);
        let tuner = backend.midi().map(Tuner::new);
        let link = backend.teller().map(Link::new);
        if !fits(saved.tune_key, saved.tune_octaves) {
            (saved.tune_key, saved.tune_octaves) = (Key::All, 0);
        }
        if let Some(s) = &speech {
            // Before any device is opened.
            s.mouth().replace(saved.speak);
        }
        let mut memory = Memory::default();
        memory.keep(saved.remember);
        let mut core = Core {
            asio_once: false,
            want: resume && saved.run && saved.route.is_some(),
            saved,
            path,
            settings_error,
            quit: false,
            kick: false,
            live: None,
            problem: None,
            reconnects: 0,
            arranged: false,
            removed: None,
            memory,
            captions,
            speech,
            tuner,
            link,
            auto_start: None,
            trial: None,
            trial_problem: None,
        };
        if let Some(s) = &mut core.speech {
            s.hush(core.saved.mute);
        }
        // A failure shows in the status of each.
        let _ = if core.saved.speak {
            core.speak(true)
        } else if core.saved.caption {
            core.caption(true)
        } else {
            Ok(())
        };
        if core.link.is_some() && core.saved.avatar {
            let _ = core.avatar(true);
        }
        if core.tuner.is_some() {
            core.tell_tuner();
            if core.saved.tune {
                let _ = core.tune(true);
            }
        }
        let shared = Arc::new(Shared {
            backend,
            core: Mutex::new(core),
            changed: Condvar::new(),
        });
        let s = shared.clone();
        let worker = thread::Builder::new()
            .name("Audio".into())
            .spawn(move || work(&s))?;
        Ok(Self {
            history: Mutex::default(),
            guest,
            shared,
            worker,
        })
    }

    pub fn handle(&self, request: Request) -> Reply {
        let mut history = None;
        let mut devices = None;
        let mut scope = None;
        let result = match request {
            Request::Status => Ok(()),
            Request::History { before } => {
                let ring = self.history.lock().unwrap_or_else(|e| e.into_inner());
                let end = ring.partition_point(|s| s.sequence < before);
                history = Some(
                    ring.range(end.saturating_sub(32)..end)
                        .rev()
                        .cloned()
                        .collect(),
                );
                Ok(())
            }
            Request::Devices => self
                .shared
                .backend
                .devices()
                .map(|d| devices = Some(d))
                .map_err(|e| e.to_string()),
            Request::Scope { after } => {
                let live = self.shared.lock().live.clone();
                scope = live.map(|c| {
                    let (next, samples) = c.scope.read(after);
                    Wave::new(next, &samples)
                });
                Ok(())
            }
            Request::Start => self.start(None, false),
            Request::StartAsio => self.start(None, true),
            Request::StartRoute { input, output } => self
                .resolve(&input, &output)
                .and_then(|route| self.start(Some(route), false))
                .inspect(|()| {
                    if let Some(g) = &self.guest
                        && self.meets(&g.shared.lock().saved.route)
                    {
                        g.stop();
                    }
                }),
            Request::GuestRoute { from, to } => self.guest().and_then(|g| {
                let route = g.resolve(&from, &to)?;
                self.open_guest(g, Some(route))
            }),
            Request::Guest { clean } => self.guest().and_then(|g| {
                let sound = if clean { Sound::Voice } else { Sound::Original };
                g.sound(sound);
                if clean {
                    self.open_guest(g, None)
                } else {
                    Ok(())
                }
            }),
            Request::GuestStop => self.guest().map(|g| g.stop()),
            Request::Stop => {
                self.stop();
                Ok(())
            }
            Request::Mute { on } => {
                let mut g = self.shared.lock();
                g.set_mute(on);
                g.save();
                Ok(())
            }
            Request::Sound { sound } => {
                self.sound(sound);
                Ok(())
            }
            Request::ShapeVoice { controls, on } => {
                if !controls.valid() {
                    Err("voice control outside range".into())
                } else {
                    let mut g = self.shared.lock();
                    self.shared.backend.shape_voice(if on {
                        controls
                    } else {
                        VoiceShape::default()
                    });
                    g.saved.shaping = Some(controls);
                    g.saved.shaping_on = on;
                    g.saved.brightness = 0;
                    g.save();
                    Ok(())
                }
            }
            Request::Brighten { amount } if amount > MOST_BRIGHTNESS => {
                Err(format!("at most {MOST_BRIGHTNESS}"))
            }
            Request::Brighten { amount } => {
                let mut g = self.shared.lock();
                self.shared.backend.brighten(amount);
                g.saved.shaping = None;
                g.saved.shaping_on = false;
                g.saved.brightness = amount;
                g.save();
                Ok(())
            }
            Request::AddPlugin { path } => self.add(path),
            Request::RemovePlugin { id } => {
                let mut gone = None;
                let result = self.change(|list| {
                    let at = find(list, id)?;
                    gone = Some((at, list.remove(at)));
                    Ok(())
                });
                if gone.is_some() {
                    self.shared.lock().removed = gone;
                }
                result
            }
            Request::RestorePlugin => {
                let removed = self.shared.lock().removed.take();
                match removed {
                    Some((at, plugin)) => {
                        let kept = (at, plugin.clone());
                        let result = self.change(|list| {
                            if list.len() >= MOST_PLUGINS {
                                return Err(format!("at most {MOST_PLUGINS} plug-ins"));
                            }
                            list.insert(at.min(list.len()), plugin);
                            Ok(())
                        });
                        if result.is_err() {
                            self.shared.lock().removed = Some(kept);
                        }
                        result
                    }
                    None => Err("nothing to bring back".into()),
                }
            }
            Request::MovePlugin { id, to } => self.change(|list| {
                let at = find(list, id)?;
                let one = list.remove(at);
                list.insert(to.min(list.len()), one);
                Ok(())
            }),
            Request::SwitchPlugin { id, on } => self.change(|list| {
                let at = find(list, id)?;
                list[at].on = on;
                Ok(())
            }),
            Request::GuardPlugin { id, on } => self.change(|list| {
                let at = find(list, id)?;
                list[at].guard = on;
                Ok(())
            }),
            Request::SwitchPlugins { on } => {
                let mut g = self.shared.lock();
                if !on && !g.saved.plugins_rest && g.saved.plugins.iter().any(|p| p.on && p.guard) {
                    g.protect_transition();
                }
                g.saved.plugins_rest = !on;
                self.follow(&mut g)
            }
            Request::ShowPlugin { id } => {
                let rack = self.shared.backend.rack();
                match rack.and_then(|r| r.monitor(id)) {
                    Some(m) => {
                        m.show();
                        Ok(())
                    }
                    None => Err("the plug-in is not running".into()),
                }
            }
            Request::RetryPlugin { id } => match self.shared.backend.rack() {
                Some(r) => r.retry(id).map_err(|e| e.to_string()),
                None => Err("no plug-ins here".into()),
            },
            Request::Remember { on } => {
                let mut g = self.shared.lock();
                g.memory.keep(on);
                if let Some(c) = &g.live {
                    c.reel.load(g.memory.tape());
                }
                g.saved.remember = on;
                g.save();
                Ok(())
            }
            Request::Take => self.listen(|m| m.hold()),
            Request::Play { at } => self.listen(|m| m.place(at)),
            Request::Pause => {
                self.shared.lock().memory.pause();
                Ok(())
            }
            Request::Track { raw } => self.shared.lock().memory.track(raw),
            Request::HearOn { output } => self.hear_on(output),
            Request::Caption { on } => self.shared.lock().caption(on),
            Request::CaptionBy { engine } => self.shared.lock().caption_by(engine),
            Request::Speak { on } => self.shared.lock().speak(on),
            Request::FollowVoice => {
                let mut g = self.shared.lock();
                g.saved.follow_voice = true;
                g.match_voice();
                g.save();
                Ok(())
            }
            Request::SpeakBy { voice } => {
                let mut g = self.shared.lock();
                g.saved.voice = Some(voice);
                g.match_voice();
                g.trial_problem = None;
                g.manner();
                g.save();
                Ok(())
            }
            Request::SpeakSpeed { percent } if !(SLOWEST..=FASTEST).contains(&percent) => {
                Err(format!("from {SLOWEST} to {FASTEST}"))
            }
            Request::SpeakSpeed { percent } => {
                let mut g = self.shared.lock();
                g.saved.speed = percent;
                g.manner();
                g.save();
                Ok(())
            }
            Request::TryVoice { on } => self.try_voice(on, None),
            Request::PreviewVoice {
                output,
                confirm_shared,
            } => self.try_voice(true, Some((output, confirm_shared))),
            Request::AvatarTo { target } => {
                let mut g = self.shared.lock();
                if g.link.is_none() {
                    Err("avatar link unavailable".into())
                } else if g.saved.avatar {
                    Err("stop avatar output before changing targets".into())
                } else if !target.valid() {
                    Err("invalid dedicated UNMF key".into())
                } else {
                    let prior = std::mem::replace(&mut g.saved.avatar_target, target);
                    g.save();
                    if let Some(error) = g.settings_error.clone() {
                        g.saved.avatar_target = prior;
                        Err(error)
                    } else {
                        Ok(())
                    }
                }
            }
            Request::Avatar { on } => self.shared.lock().avatar(on),
            Request::Tune { on } => self.shared.lock().tune(on),
            Request::TuneTo { output } => {
                let mut g = self.shared.lock();
                g.saved.tune_output = output;
                g.tune_by()
            }
            Request::TuneBy { key, octaves } if !fits(key, octaves) => Err("no such key".into()),
            Request::TuneBy { key, octaves } => {
                let mut g = self.shared.lock();
                (g.saved.tune_key, g.saved.tune_octaves) = (key, octaves);
                g.tune_by()
            }
            Request::SaveTune { path } if !path.is_absolute() => {
                Err("the path must be absolute".into())
            }
            Request::SaveTune { path } => {
                let g = self.shared.lock();
                g.tuner
                    .as_ref()
                    .map_or(Err(NO_TUNE.into()), |t| t.save(&path))
            }
            Request::ForgetTune => {
                let g = self.shared.lock();
                g.tuner.iter().for_each(|t| t.forget());
                Ok(())
            }
            Request::PrepareSpeech => self.shared.lock().fetch(None),
            Request::FetchCaption { speak } => self.shared.lock().fetch(Some(if speak {
                AutoStart::Speech
            } else {
                AutoStart::Captions
            })),
            Request::Quit => {
                self.quit();
                Ok(())
            }
        };
        let consume = history.is_none();
        Reply {
            history,
            v: PROTOCOL,
            error: result.err(),
            status: {
                let backend = &self.shared.backend;
                let guest = self.guest.as_ref().filter(|_| consume).map(|g| g.brief());
                let mut core = self.shared.lock();
                core.after_fetch();
                let status = core.status(backend.cpu(), backend.delay(), backend.rack(), consume);
                Status { guest, ..status }
            },
            devices,
            scope,
        }
    }

    fn guest(&self) -> Result<&Self, String> {
        let guest = self.guest.as_deref();
        guest.ok_or_else(|| "there is no way for the other side here".into())
    }
    /// Whether one end of this way is where the user's own voice goes: the others would hear
    /// themselves, or the user would.
    fn meets(&self, way: &Option<Route>) -> bool {
        let own = self
            .shared
            .lock()
            .saved
            .route
            .as_ref()
            .map(|r| r.output.id.clone());
        let ends = way.iter().flat_map(|w| [&w.input.id, &w.output.id]);
        ends.into_iter().any(|id| Some(id) == own.as_ref())
    }
    fn open_guest(&self, guest: &Self, route: Option<Route>) -> Result<(), String> {
        let way = match route {
            Some(r) => Some(r),
            None => guest.shared.lock().saved.route.clone(),
        };
        if self.meets(&way) {
            return Err(OWN_OUTPUT.into());
        }
        if way.as_ref().is_some_and(|w| w.input.id == w.output.id) {
            return Err("both ends are the same device".into());
        }
        guest.start(way, false)
    }
    fn brief(&self) -> Guest {
        let s = self.shared.lock().status(Duration::ZERO, 0, None, true);
        Guest {
            phase: s.phase,
            problem: s.problem,
            route: s.route,
            clean: s.sound == Sound::Voice,
            peak: s.input_peak,
            refills: s.output_refills,
            gaps: s.input_gaps,
        }
    }
    fn stop(&self) {
        let mut g = self.shared.lock();
        g.asio_once = false;
        g.want = false;
        g.problem = None;
        if let Some(c) = &g.live {
            c.stop.store(true, Relaxed);
        }
        let muted = g.saved.mute;
        if let Some(s) = &mut g.speech {
            s.hush(muted);
        }
        g.saved.run = false;
        g.save();
        self.shared.changed.notify_all();
    }
    fn sound(&self, sound: Sound) {
        let mut g = self.shared.lock();
        self.shared.backend.rest(sound == Sound::Original);
        g.saved.sound = sound;
        g.save();
    }

    fn add(&self, path: PathBuf) -> Result<(), String> {
        let vst3 = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("vst3"));
        if !vst3 || !path.is_absolute() || !path.exists() {
            return Err("choose an existing .vst3 file".into());
        }
        let name = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let id = {
            let mut g = self.shared.lock();
            g.saved.next_plugin += 1;
            // Whoever adds one wants to hear it.
            g.saved.plugins_rest &= g.saved.plugins.len() >= MOST_PLUGINS;
            g.saved.next_plugin
        };
        self.change(|list| {
            if list.len() >= MOST_PLUGINS {
                return Err(format!("at most {MOST_PLUGINS} plug-ins"));
            }
            list.push(Plugin {
                id,
                path,
                name,
                on: true,
                guard: false,
            });
            Ok(())
        })
    }

    /// Edit the list, save it, and let the running chain follow.
    fn change(
        &self,
        edit: impl FnOnce(&mut Vec<Plugin>) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut g = self.shared.lock();
        let protected: Vec<_> = g
            .saved
            .plugins
            .iter()
            .filter(|p| p.on && p.guard && !g.saved.plugins_rest)
            .map(|p| p.id)
            .collect();
        edit(&mut g.saved.plugins)?;
        if protected.iter().any(|id| {
            !g.saved
                .plugins
                .iter()
                .any(|p| p.id == *id && p.on && p.guard)
        }) {
            g.protect_transition();
        }
        self.follow(&mut g)
    }
    /// Save the plug-ins and let the running chain have them.
    fn follow(&self, g: &mut Core) -> Result<(), String> {
        g.save();
        // Nothing runs before the first route is opened.
        if !g.arranged {
            return Ok(());
        }
        // Under the lock, so that two changes cannot arrive in the wrong order.
        self.shared.arrange(g).map_err(|e| e.to_string())
    }

    /// Never on the device that the voice goes to: others would hear it.
    fn ears(&self) -> Result<Endpoint, String> {
        let (chosen, route) = {
            let g = self.shared.lock();
            (g.saved.ears.clone(), g.saved.route.clone())
        };
        let ears = match chosen {
            Some(e) => e,
            None => (self.shared.backend.usual_output()).map_err(|e| e.to_string())?,
        };
        if route.is_some_and(|r| r.output.id == ears.id) {
            return Err(SAME_OUTPUT.into());
        }
        Ok(ears)
    }
    fn listen(&self, set: impl FnOnce(&mut Memory) -> Result<(), String>) -> Result<(), String> {
        let ears = self.ears()?;
        let mut g = self.shared.lock();
        if g.phase() == Phase::Stopping
            || g.saved
                .route
                .as_ref()
                .is_some_and(|r| r.output.id == ears.id)
        {
            return Err(SAME_OUTPUT.into());
        }
        set(&mut g.memory)?;
        let Some((take, player)) = g.memory.begin() else {
            return Ok(());
        };
        let shared = self.shared.clone();
        let started = thread::Builder::new().name("Replay".into()).spawn({
            let player = player.clone();
            move || loop {
                let run = AssertUnwindSafe(|| shared.backend.play(&ears.id, &take, &player));
                let result = catch_unwind(run)
                    .unwrap_or_else(|_| Err(io::Error::other("the replay panicked")));
                let mut g = shared.lock();
                // Asked to go on while it was ending.
                if result.is_ok() && player.waits() {
                    continue;
                }
                g.memory.ended(&player, result.err().map(|e| e.to_string()));
                return;
            }
        });
        if let Err(e) = &started {
            g.memory.ended(&player, Some(e.to_string()));
        }
        started.map(drop).map_err(|e| e.to_string())
    }
    /// Without the own microphone in between, so that a choice can be made in peace.
    fn try_voice(&self, on: bool, preview: Option<(String, bool)>) -> Result<(), String> {
        let (ears, confirmed) = if let Some((id, confirmed)) = preview {
            let e = self.output(id)?;
            if virtual_cable(&e.name) {
                return Err(SAME_OUTPUT.into());
            }
            (Some(e), confirmed)
        } else {
            (if on { Some(self.ears()?) } else { None }, false)
        };
        let mut g = self.shared.lock();
        if let Some(e) = &ears {
            let same = g.saved.route.as_ref().is_some_and(|r| r.output.id == e.id);
            if g.phase() == Phase::Stopping
                || confirmed != same
                || same && (g.want || g.phase() != Phase::Stopped)
            {
                return Err(SAME_OUTPUT.into());
            }
        }
        if let Some(player) = g.trial.take() {
            player.stop.store(true, Relaxed);
        }
        g.trial_problem = None;
        let Some(ears) = ears else { return Ok(()) };
        let program = g.speech.as_ref().ok_or(NO_SPEECH)?.program();
        let voice = g.saved.voice.clone().ok_or(NO_VOICE)?;
        let speed = g.saved.speed;
        let player = Arc::new(Player::default());
        g.trial = Some(player.clone());
        let shared = self.shared.clone();
        let started = thread::Builder::new().name("Sample".into()).spawn(move || {
            let text = sample(&voice);
            let run = AssertUnwindSafe(|| {
                let sound = speech::once(&program, voice, speed, text)?;
                if player.stop.load(Relaxed) {
                    return Ok(());
                }
                shared.backend.play(&ears.id, &Take::of(&sound), &player)
            });
            let result =
                catch_unwind(run).unwrap_or_else(|_| Err(io::Error::other("the sample panicked")));
            let mut g = shared.lock();
            // Another one may have begun.
            if g.trial.as_ref().is_some_and(|t| Arc::ptr_eq(t, &player)) {
                g.trial = None;
                g.trial_problem = result.err().map(|e| e.to_string());
            }
        });
        started.map(drop).map_err(|e| {
            g.trial = None;
            e.to_string()
        })
    }
    fn output(&self, id: String) -> Result<Endpoint, String> {
        let list = self.shared.backend.devices().map_err(|e| e.to_string())?;
        let found = list.into_iter().find(|d| d.id == id && !d.input);
        let d = found.ok_or_else(|| format!("unknown output device {id}"))?;
        Ok(Endpoint {
            id: d.id,
            name: d.name,
        })
    }
    fn hear_on(&self, output: Option<String>) -> Result<(), String> {
        let ears = output.map(|id| self.output(id)).transpose()?;
        let mut g = self.shared.lock();
        let sent = g.saved.route.as_ref().map(|r| &r.output.id);
        if ears.as_ref().is_some_and(|e| sent == Some(&e.id)) {
            return Err(SAME_OUTPUT.into());
        }
        g.memory.leave();
        g.saved.ears = ears;
        g.save();
        Ok(())
    }

    fn resolve(&self, input: &str, output: &str) -> Result<Route, String> {
        let list = self.shared.backend.devices().map_err(|e| e.to_string())?;
        let find = |id: &str, input: bool| {
            list.iter()
                .find(|d| d.id == id && d.input == input)
                .map(|d| Endpoint {
                    id: d.id.clone(),
                    name: d.name.clone(),
                })
                .ok_or_else(|| {
                    let kind = if input { "input" } else { "output" };
                    format!("unknown {kind} device {id}")
                })
        };
        Ok(Route {
            input: find(input, true)?,
            output: find(output, false)?,
        })
    }

    fn start(&self, route: Option<Route>, asio: bool) -> Result<(), String> {
        let mut g = self.shared.lock();
        if g.quit {
            return Err("the service is ending".into());
        }
        if asio {
            if g.want || g.live.is_some() {
                return Err("stop the active route before starting ASIO".into());
            }
            let saved = g
                .saved
                .route
                .as_ref()
                .ok_or("choose an input and an output first")?;
            Controls::check_asio(&saved.input.id).map_err(|e| e.to_string())?;
        }
        g.asio_once = asio;
        let replace = route.is_some() && route != g.saved.route;
        if let Some(route) = route {
            // The new output may be where the replay is heard.
            g.memory.leave();
            g.saved.route = Some(route);
        }
        if g.saved.route.is_none() {
            return Err("choose an input and an output first".into());
        }
        if (!g.want || replace)
            && let Some(player) = g.trial.take()
        {
            // The new output may be where it is heard.
            player.stop.store(true, Relaxed);
        }
        if replace && let Some(c) = &g.live {
            c.stop.store(true, Relaxed);
        }
        if !g.want || replace {
            g.reconnects = 0;
            g.problem = None;
        }
        g.want = true;
        // A live session on the same route has nothing to retry.
        g.kick = replace || g.live.is_none();
        g.saved.run = true;
        g.save();
        self.shared.changed.notify_all();
        Ok(())
    }

    /// Ends audio but keeps the saved start choice for the next launch.
    pub fn quit(&self) {
        if let Some(g) = &self.guest {
            g.quit();
        }
        let mut g = self.shared.lock();
        g.quit = true;
        g.memory.pause();
        g.captions = None;
        g.speech = None;
        g.tuner = None;
        g.link = None;
        if let Some(player) = g.trial.take() {
            player.stop.store(true, Relaxed);
        }
        g.asio_once = false;
        g.want = false;
        if let Some(c) = &g.live {
            c.stop.store(true, Relaxed);
        }
        self.shared.changed.notify_all();
    }

    /// Blocks until a quit request, then waits for the devices to close.
    /// False means a driver or plug-in did not return in time.
    pub fn wait(&self, limit: Duration) -> bool {
        let mut g = self.shared.lock();
        // This is the service's waiting thread. Never poll peaks, copy speech,
        // serialize a status or perform file I/O on the sound thread.
        let origin = Instant::now();
        let mut next = origin;
        while !g.quit {
            let now = Instant::now();
            if now >= next {
                let live = g.live.clone();
                let phase = g.phase();
                let reconnects = g.reconnects;
                drop(g);
                let read = |f: fn(&Controls) -> &AtomicU32| {
                    live.as_ref().map_or(0, |c| f(c).load(Relaxed))
                };
                let cpu_ms = self.shared.backend.cpu().as_millis() as u64;
                let delay = if live.is_some() {
                    self.shared.backend.delay()
                } else {
                    0
                };
                let mut ring = self.history.lock().unwrap_or_else(|e| e.into_inner());
                let sequence = ring.back().map_or(1, |s| s.sequence + 1);
                if ring.len() >= 17_280 {
                    ring.pop_front();
                }
                ring.push_back(HealthSample {
                    sequence,
                    elapsed_ms: now.duration_since(origin).as_millis() as u64,
                    unix_ms: std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis() as u64,
                    phase,
                    reconnects,
                    cpu_ms,
                    delay,
                    input_gaps: read(|c| &c.capture_gaps),
                    refills: read(|c| &c.reprimes),
                    recovery_attempts: read(|c| &c.recoveries),
                    backlog_guards: read(|c| &c.backlog_guards),
                    safe_buffer: live.as_ref().is_some_and(|c| c.safe_buffer.load(Relaxed)),
                    peak_hop_us: live.as_ref().map_or(0, |c| c.peak_hop_us.swap(0, Relaxed)),
                    over_10ms: read(|c| &c.late_hops),
                    period_frames: read(|c| &c.period_frames),
                    period_error: read(|c| &c.period_error),
                    queued: match read(|c| &c.queued) {
                        0 => None,
                        q => Some([q >> 16, q & 65535]),
                    },
                });
                drop(ring);
                next = now + Duration::from_secs(5);
                g = self.shared.lock();
                continue;
            }
            g = self
                .shared
                .changed
                .wait_timeout(g, next.saturating_duration_since(now))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        drop(g);
        let end = Instant::now() + limit;
        let guest = self.guest.as_ref().map(|g| &g.worker);
        while !self.worker.is_finished() || guest.is_some_and(|w| !w.is_finished()) {
            if Instant::now() >= end {
                return false;
            }
            thread::sleep(Duration::from_millis(10));
        }
        true
    }
}

fn present<B: Backend>(backend: &B, route: &Route) -> io::Result<()> {
    for (end, input) in [(&route.input, true), (&route.output, false)] {
        if !backend.available(&end.id, input)? {
            return Err(io::Error::new(io::ErrorKind::NotFound, end.name.clone()));
        }
    }
    Ok(())
}

fn work<B: Backend>(shared: &Arc<Shared<B>>) {
    let weak = Arc::downgrade(shared);
    // Never block a COM callback. Polling covers missed and racing events.
    let _watch = shared.backend.watch(Box::new(move |id| {
        if let Some(s) = weak.upgrade()
            && let Ok(mut g) = s.core.try_lock()
            && g.want
            && !g.quit
            && g.live.is_none()
            && g.problem.is_some()
            && g.saved
                .route
                .as_ref()
                .is_some_and(|r| r.input.id == id || r.output.id == id)
        {
            g.kick = true;
            s.changed.notify_all();
        }
    }));
    let mut delay = POLL;
    loop {
        let mut g = shared.lock();
        while !g.quit && !g.want {
            g = shared.changed.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        if g.quit {
            return;
        }
        if std::mem::take(&mut g.kick) {
            delay = POLL;
        }
        let Some(route) = g.saved.route.clone() else {
            g.asio_once = false;
            g.want = false;
            continue;
        };
        drop(g);
        // Loading a model is slow. Look for the devices first.
        let found = present(&shared.backend, &route);
        let mut g = shared.lock();
        if g.quit || !g.want || g.saved.route.as_ref() != Some(&route) {
            continue;
        }
        let asio = std::mem::take(&mut g.asio_once);
        let result: io::Result<()> = match found {
            Err(e) => {
                drop(g);
                Err(e)
            }
            Ok(()) => {
                let controls = Arc::new(Controls::default());
                if asio {
                    controls.arm_asio();
                }
                controls.set_mute(g.saved.mute);
                controls.reel.load(g.memory.tape());
                g.live = Some(controls.clone());
                g.aim();
                g.problem = None;
                if !std::mem::replace(&mut g.arranged, true) {
                    // A plug-in that cannot start shows it in its own status.
                    let _ = shared.arrange(&g);
                }
                drop(g);
                let began = Instant::now();
                let result =
                    catch_unwind(AssertUnwindSafe(|| shared.backend.run(&route, &controls)))
                        .unwrap_or_else(|_| Err(io::Error::other("audio session panicked")));
                if began.elapsed() >= SETTLED {
                    delay = POLL;
                }
                shared.lock().live = None;
                if controls.stop.load(Relaxed) {
                    // Stopped or switched on request. An error while closing
                    // does not change what the user asked for.
                    continue;
                }
                result.and_then(|()| Err(io::Error::other("audio session ended unexpectedly")))
            }
        };
        let Err(e) = result else { continue };
        let reason = recoverable(&e);
        let mut g = shared.lock();
        if g.quit || !g.want || g.kick {
            continue;
        }
        g.problem = Some(Problem {
            reason: reason.unwrap_or(Reason::Processing),
            detail: e.to_string(),
        });
        let Some(reason) = reason else {
            g.asio_once = false;
            g.want = false;
            continue;
        };
        let pause = if reason == Reason::DeviceMissing {
            // Only the device list is read while waiting.
            POLL
        } else {
            g.reconnects = g.reconnects.saturating_add(1);
            let now = delay;
            delay = (delay * 2).min(SLOWEST_RETRY);
            now
        };
        let end = Instant::now() + pause;
        while g.want && !g.quit && !g.kick {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            g = shared
                .changed
                .wait_timeout(g, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires UN_DENOISE_TEST_MODEL pointing to the reviewed model"]
    fn pauses_preserve_the_reference_until_idle() {
        let path = PathBuf::from(std::env::var_os("UN_DENOISE_TEST_MODEL").unwrap());
        let mut live = Voice::open(&path).unwrap();
        let mut reference = undenoise_dpdf::Engine::open(&path).unwrap();
        let mut y = [0.; HOP];
        for gap in [99, 150, 500, 501, 6000] {
            live.model.reset();
            live.silent = 0;
            reference.reset();
            for i in 0..gap + 150 {
                let x = if (50..gap + 50).contains(&i) {
                    [0.; HOP]
                } else {
                    let level = if i < 50 { 0.02 } else { 0.002 };
                    std::array::from_fn(|j| level * ((i * HOP + j) as f32 * 0.027).sin())
                };
                live.process(&x, &mut y).unwrap();
                if (550..gap + 50).contains(&i) {
                    assert_eq!(live.silent, SILENT);
                    assert_eq!(y, [0.; HOP]);
                } else {
                    assert_eq!(y, reference.step(&x).unwrap(), "gap {gap}, hop {i}");
                }
            }
        }
    }
    #[test]
    fn brightness_follows_the_choice_during_a_session() {
        let amount = Arc::new(AtomicU64::new(0));
        let mut stage = Bright {
            effect: Strip::default(),
            amount: amount.clone(),
        };
        let input: [f32; HOP] = std::array::from_fn(|i| (i as f32 * 0.03).sin());
        let mut output = [0.; HOP];
        stage.process(&input, &mut output).unwrap();
        assert_eq!((output, stage.latency()), (input, 0));
        amount.store(VoiceShape::linked(20).pack(), Relaxed);
        for _ in 0..10 {
            stage.process(&input, &mut output).unwrap();
        }
        assert!(output != input && stage.latency() > 0);
    }
    #[test]
    fn there_is_one_second_way_and_no_third() {
        let studio = Studio::new(
            "m".into(),
            "p".into(),
            "f".into(),
            Scribe {
                program: "c".into(),
                parts: "c".into(),
            },
            Speaker::new("s".into()),
            Teller {
                program: "t".into(),
                place: None,
            },
        )
        .unwrap();
        let guest = studio.guest().unwrap();
        assert!(guest.scribe().is_none() && guest.guest().is_none() && guest.rack().is_none());
    }
    #[test]
    fn only_device_failures_are_retried() {
        let os = |c: u32| io::Error::from_raw_os_error(c as i32);
        assert_eq!(recoverable(&os(0x8889_0004)), Some(Reason::DeviceLost));
        assert_eq!(
            recoverable(&io::Error::new(io::ErrorKind::TimedOut, "stalled")),
            Some(Reason::DeviceStalled)
        );
        // Unsupported format and a processor failure would repeat forever.
        assert_eq!(recoverable(&os(0x8889_0008)), None);
        assert_eq!(recoverable(&io::Error::other("invalid result")), None);
    }
}
