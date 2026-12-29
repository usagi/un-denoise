#![cfg(all(windows, target_arch = "x86_64"))]
//! No audio device is opened. The backend is scripted.
use std::{
    fs, io,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};
use undenoise_host::{Controls, Effect, HOP, Player, Take};
use undenoise_service::*;

#[derive(Default)]
struct World {
    present: Mutex<Vec<&'static str>>,
    /// Taken by the running session, which then fails with this error.
    fault: Mutex<Option<io::Error>>,
    /// Every opened route with its initial mute, and whether the noise removal rests.
    opened: Mutex<Vec<(String, bool, bool)>>,
    live: AtomicU32,
    brightness: AtomicU32,
    shape: AtomicU64,
    rest: AtomicBool,
    /// Every playback: its device and the length of the take.
    played: Mutex<Vec<(String, usize)>>,
    guest: Option<Arc<World>>,
    scribe: Option<Scribe>,
    teller: Option<Teller>,
    speaker: Option<Speaker>,
    /// The loudest own and the loudest other voice that was sent, in thousandths.
    own: AtomicU32,
    other: AtomicU32,
}
struct Same;
impl Effect for Same {
    fn latency(&self) -> u32 {
        0
    }
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> io::Result<()> {
        output.copy_from_slice(input);
        Ok(())
    }
}
/// Messages by the name of the port, and the ports that exist.
static SENT: Mutex<Vec<(String, [u8; 3])>> = Mutex::new(vec![]);
static PORTS: Mutex<Vec<String>> = Mutex::new(vec![]);
struct FakePort(String);
impl midi::Port for FakePort {
    fn send(&mut self, message: [u8; 3]) -> io::Result<()> {
        if !PORTS.lock().unwrap().contains(&self.0) {
            return Err(io::Error::other("unplugged"));
        }
        SENT.lock().unwrap().push((self.0.clone(), message));
        Ok(())
    }
}
fn open_port(name: &str) -> io::Result<Box<dyn midi::Port>> {
    if PORTS.lock().unwrap().iter().any(|p| p == name) {
        Ok(Box::new(FakePort(name.into())))
    } else {
        Err(io::ErrorKind::NotFound.into())
    }
}
#[derive(Clone)]
struct Fake(Arc<World>);
/// The second way sees the same devices, once as each end.
fn with_guest(present: &[&'static str]) -> Arc<World> {
    let world = |guest| World {
        present: Mutex::new(present.to_vec()),
        guest,
        ..World::default()
    };
    Arc::new(world(Some(Arc::new(world(None)))))
}
impl Backend for Fake {
    fn devices(&self) -> io::Result<Vec<Device>> {
        Ok(self
            .0
            .present
            .lock()
            .unwrap()
            .iter()
            .map(|id| Device {
                id: id.to_string(),
                name: format!("{id} name"),
                input: id.starts_with("mic"),
            })
            .collect())
    }
    fn available(&self, id: &str, input: bool) -> io::Result<bool> {
        Ok(self
            .devices()?
            .iter()
            .any(|d| d.id == id && d.input == input))
    }
    fn scribe(&self) -> Option<Scribe> {
        self.0.scribe.clone()
    }
    fn speaker(&self) -> Option<Speaker> {
        self.0.speaker.clone()
    }
    fn teller(&self) -> Option<Teller> {
        self.0.teller.clone()
    }
    fn midi(&self) -> Option<midi::Open> {
        Some(open_port)
    }
    fn guest(&self) -> Option<Self> {
        self.0.guest.clone().map(Fake)
    }
    fn shape_voice(&self, c: VoiceShape) {
        self.0.shape.store(c.pack(), Relaxed);
    }
    fn brighten(&self, amount: u32) {
        self.0.brightness.store(amount, Relaxed);
    }
    fn rest(&self, on: bool) {
        self.0.rest.store(on, Relaxed);
    }
    fn usual_output(&self) -> io::Result<Endpoint> {
        let (id, name) = ("headset".into(), "headset name".into());
        Ok(Endpoint { id, name })
    }
    /// Goes on until it is stopped, and follows commands like the real one.
    fn play(&self, output: &str, take: &Take, player: &Player) -> io::Result<()> {
        let one = (output.to_string(), take.len());
        self.0.played.lock().unwrap().push(one);
        while !player.stop.load(Relaxed) {
            if output == "broken" {
                return Err(io::Error::other("unplugged"));
            }
            if let Some(place) = player.jump() {
                player.at.store(place, Relaxed);
            }
            thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }
    fn run(&self, route: &Route, c: &Controls) -> io::Result<()> {
        self.0.opened.lock().unwrap().push((
            format!("{}>{}", route.input.id, route.output.id),
            c.mute.load(Relaxed),
            self.0.rest.load(Relaxed),
        ));
        assert_eq!(self.0.live.fetch_add(1, Relaxed), 0, "two live sessions");
        c.running.store(true, Relaxed);
        let mut n = 0u32;
        let mut stage = self.0.speaker.as_ref().map(|s| s.stage(Box::new(Same)));
        let result = loop {
            if let Some(stage) = &mut stage {
                // The own voice is a constant level. The other one is a tone below it.
                let level = if c.mute.load(Relaxed) { 0. } else { 0.5 };
                let mut out = [0.; HOP];
                stage.process(&[level; HOP], &mut out)?;
                let most = out.iter().fold(0f32, |m, &x| m.max(x));
                let to = if most > 0.3 {
                    &self.0.own
                } else {
                    &self.0.other
                };
                to.fetch_max((most * 1000.) as u32, Relaxed);
            }
            let pairs = || {
                (0..96).map(|i| {
                    let x = ((n + i) % 24000) as f32 / 32767.;
                    (x, -x)
                })
            };
            c.scope.write(pairs());
            c.reel.write(pairs());
            c.ear.write(pairs());
            // Two notes in turn, an octave apart.
            let hum = (0..96).map(|i| {
                let (t, turn) = ((n + i) % 19_200, (n + i) / 19_200);
                let hz = [220., 440.][turn as usize % 2];
                let x = (std::f32::consts::TAU * hz * t as f32 / 48_000.).sin();
                (if t < 14_400 { x * 0.1 } else { 0. }, 0.)
            });
            // A buzz, like a voice. The first half is not what is sent.
            let buzz = (0..96).map(|i| {
                let t = std::f32::consts::TAU * 150. * ((n + i) % 48_000) as f32 / 48_000.;
                (
                    0.,
                    (1..12).map(|k| (t * k as f32).sin()).sum::<f32>() * 0.03,
                )
            });
            if !c.mute.load(Relaxed) {
                c.tune.write(hum);
                c.lips.write(buzz);
            }
            n += 96;
            if c.stop.load(Relaxed) {
                break Ok(());
            }
            if let Some(e) = self.0.fault.lock().unwrap().take() {
                break Err(e);
            }
            thread::sleep(Duration::from_millis(1));
        };
        c.running.store(false, Relaxed);
        self.0.live.fetch_sub(1, Relaxed);
        result
    }
}

struct Rig {
    world: Arc<World>,
    service: Arc<Service<Fake>>,
    dir: PathBuf,
}
impl Drop for Rig {
    fn drop(&mut self) {
        self.service.quit();
        let _ = fs::remove_dir_all(&self.dir);
    }
}
fn folder(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("undenoise-{}-{name}", std::process::id()))
}
fn world() -> Arc<World> {
    let w = World::default();
    *w.present.lock().unwrap() = vec!["mic1", "mic2", "cable"];
    Arc::new(w)
}
fn rig(name: &str) -> Rig {
    let dir = folder(name);
    let _ = fs::remove_dir_all(&dir);
    let world = world();
    let service = Service::new(Fake(world.clone()), dir.join("s.json"), false).unwrap();
    Rig {
        world,
        service: Arc::new(service),
        dir,
    }
}
fn route(input: &str) -> Request {
    Request::StartRoute {
        input: input.into(),
        output: "cable".into(),
    }
}
fn until(s: &Service<Fake>, phase: Phase) -> Status {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let now = s.handle(Request::Status).status;
        if now.phase == phase {
            return now;
        }
        assert!(Instant::now() < end, "expected {phase:?}, got {now:?}");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn the_other_side_has_a_way_of_its_own() {
    let dir = folder("guest");
    let _ = fs::remove_dir_all(&dir);
    let world = with_guest(&["mic1", "cable", "headset"]);
    let guest = world.guest.clone().unwrap();
    // The fake tells inputs by their names.
    guest.present.lock().unwrap().push("mic-of-call");
    let open = |resume| Service::new(Fake(world.clone()), dir.join("s.json"), resume).unwrap();
    let s = open(false);
    let ask = |request| s.handle(request);
    let way = |from: &str, to: &str| Request::GuestRoute {
        from: from.into(),
        to: to.into(),
    };
    let phase = |s: &Service<Fake>, phase| {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let now = s.handle(Request::Status).status.guest.unwrap();
            if now.phase == phase {
                return now;
            }
            assert!(Instant::now() < end, "{now:?}");
            thread::sleep(Duration::from_millis(2));
        }
    };
    assert_eq!(phase(&s, Phase::Unset).route, None);
    assert!(ask(Request::Guest { clean: true }).error.is_some());
    assert!(ask(way("mic-of-call", "headset")).error.is_none());
    assert!(phase(&s, Phase::Running).clean);
    // The user's own voice is not touched by any of this.
    assert_eq!(ask(Request::Status).status.phase, Phase::Unset);
    assert!(world.opened.lock().unwrap().is_empty());
    // Off never makes a call silent.
    let now = ask(Request::Guest { clean: false }).status.guest.unwrap();
    assert!(now.phase == Phase::Running && !now.clean && guest.rest.load(Relaxed));
    ask(Request::Guest { clean: true });
    // Neither end may be where the own voice goes.
    ask(route("mic1"));
    until(&s, Phase::Running);
    assert_eq!(ask(way("mic-of-call", "cable")).error.unwrap(), OWN_OUTPUT);
    let (input, output) = ("mic1".into(), "headset".into());
    ask(Request::StartRoute { input, output });
    phase(&s, Phase::Stopped);
    assert_eq!(
        ask(Request::Guest { clean: true }).error.unwrap(),
        OWN_OUTPUT
    );
    ask(route("mic1"));
    ask(Request::Guest { clean: true });
    phase(&s, Phase::Running);
    s.quit();
    assert!(s.wait(Duration::from_secs(5)));
    // A call goes on after a restart.
    let again = open(true);
    phase(&again, Phase::Running);
    again.quit();
    assert!(again.wait(Duration::from_secs(5)));
    fs::remove_dir_all(&dir).unwrap();
}

/// The example that stands in for the program behind the captions.
fn stand_in() -> PathBuf {
    let mut path = std::env::current_exe().unwrap();
    while !path.join("examples/synthetic.exe").is_file() {
        assert!(path.pop(), "build the examples first");
    }
    path.join("examples/synthetic.exe")
}
#[test]
fn captions_are_fetched_once_and_forgotten_when_off() {
    let dir = folder("caption");
    let _ = fs::remove_dir_all(&dir);
    let world = Arc::new(World {
        present: Mutex::new(vec!["mic1", "cable"]),
        scribe: Some(Scribe {
            program: stand_in(),
            parts: dir.join("captions"),
        }),
        ..World::default()
    });
    let open = || Service::new(Fake(world.clone()), dir.join("s.json"), true).unwrap();
    let s = open();
    let wait = |s: &Service<Fake>, good: &dyn Fn(&Caption) -> bool| {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let now = s.handle(Request::Status).status.caption.unwrap();
            if good(&now) {
                return now;
            }
            assert!(Instant::now() < end, "{now:?}");
            thread::sleep(Duration::from_millis(5));
        }
    };
    assert_eq!(wait(&s, &|_| true).stage, Stage::Absent);
    assert!(s.handle(Request::Caption { on: true }).error.is_some());
    // Breaking off leaves nothing behind.
    s.handle(Request::FetchCaption { speak: false });
    wait(&s, &|c| matches!(c.stage, Stage::Fetching { got: 1.., .. }));
    s.handle(Request::Caption { on: false });
    assert_eq!(wait(&s, &|_| true).stage, Stage::Absent);
    // Fetched parts are used at once.
    s.handle(Request::FetchCaption { speak: false });
    let now = wait(&s, &|c| c.stage == Stage::Listening);
    assert!(now.on && now.address.is_some() && now.lines.is_empty());
    s.handle(route("mic1"));
    until(&s, Phase::Running);
    let heard = wait(&s, &|c| c.lines.len() == 1 && !c.now.is_empty());
    assert!(heard.lines[0].starts_with("こんばんは"));
    s.handle(Request::Caption { on: false });
    let now = wait(&s, &|_| true);
    assert!(!now.on && now.stage == Stage::Ready && now.lines.is_empty() && now.now.is_empty());
    s.handle(Request::Caption { on: true });
    // The other recogniser has parts of its own. Its languages share them.
    let by = |engine| s.handle(Request::CaptionBy { engine });
    assert!(by(Engine::Exact).error.is_none());
    let now = wait(&s, &|_| true);
    assert!(!now.on && now.engine == Engine::Exact && now.stage == Stage::Absent);
    s.handle(Request::FetchCaption { speak: false });
    wait(&s, &|c| c.on && c.stage == Stage::Listening);
    by(Engine::ExactEnglish);
    let now = wait(&s, &|c| c.stage == Stage::Listening);
    assert!(now.on && now.engine == Engine::ExactEnglish);
    s.quit();
    assert!(s.wait(Duration::from_secs(5)));
    // The switch is kept, the words are not.
    let saved = fs::read_to_string(dir.join("s.json")).unwrap();
    assert!(!saved.contains("こんばんは"));
    let again = open();
    let now = wait(&again, &|c| c.on && c.stage == Stage::Listening);
    assert_eq!(now.engine, Engine::ExactEnglish);
    again.quit();
    assert!(again.wait(Duration::from_secs(5)));
    fs::remove_dir_all(&dir).unwrap();
}

fn replay(s: &Service<Fake>, ready: impl Fn(&Replay) -> bool) -> Replay {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let now = s.handle(Request::Status).status.replay;
        if ready(&now) {
            return now;
        }
        assert!(Instant::now() < end, "{now:?}");
        thread::sleep(Duration::from_millis(2));
    }
}
#[test]
fn the_last_seconds_are_heard_only_here_and_only_when_asked() {
    let r = rig("replay");
    let ask = |request| r.service.handle(request);
    let playing = |x: &Replay| x.take.as_ref().is_some_and(|t| t.playing);
    ask(route("mic1"));
    until(&r.service, Phase::Running);
    // Off at first: nothing is kept, so there is nothing to hear.
    assert_eq!(ask(Request::Take).error.unwrap(), NOTHING_KEPT);
    assert_eq!(ask(Request::Play { at: 0 }).error.unwrap(), NOTHING_KEPT);
    ask(Request::Remember { on: true });
    let kept = replay(&r.service, |x| x.held >= 600);
    assert!(kept.on && kept.take.is_none());
    let now = ask(Request::Take).status.replay;
    let take = now.take.clone().unwrap();
    assert!(take.length >= 600 && playing(&now) && !take.raw);
    assert!(take.sent.len() == 120 && take.sent.iter().any(|x| *x > 0));
    // One thread follows every command.
    ask(Request::Track { raw: true });
    ask(Request::Play { at: 300 });
    let at = |x: &Replay| x.take.as_ref().map(|t| (t.at, t.raw, t.playing));
    assert_eq!(at(&replay(&r.service, playing)), Some((300, true, true)));
    ask(Request::Pause);
    ask(Request::Play { at: 100 });
    let again = replay(&r.service, |x| at(x) == Some((100, true, true)));
    assert_eq!(again.take.unwrap().length, take.length);
    // A device that fails ends it with a reason.
    r.world.present.lock().unwrap().push("broken");
    let output = Some("broken".into());
    ask(Request::HearOn { output });
    ask(Request::Play { at: 0 });
    let failed = replay(&r.service, |x| x.problem.is_some());
    assert!(!playing(&failed) && failed.problem.unwrap().contains("unplugged"));
    assert_eq!(ask(Request::Status).status.phase, Phase::Running);
    ask(Request::Remember { on: false });
    let gone = ask(Request::Status).status.replay;
    assert_eq!((gone.on, gone.held, gone.take), (false, 0, None));
    let played = r.world.played.lock().unwrap();
    assert_eq!(played.last().unwrap().0, "broken");
    let usual = played.iter().filter(|(id, _)| id == "headset").count();
    assert_eq!(usual, played.len() - 1);
}
#[test]
fn the_replay_never_goes_where_the_voice_goes() {
    let r = rig("replay-output");
    r.world.present.lock().unwrap().push("headset");
    let ask = |request| r.service.handle(request);
    let hear = |id: &str| Request::HearOn {
        output: Some(id.into()),
    };
    ask(route("mic1"));
    ask(Request::Remember { on: true });
    replay(&r.service, |x| x.held >= 600);
    assert_eq!(ask(hear("cable")).error.unwrap(), SAME_OUTPUT);
    assert!(ask(hear("mic1")).error.is_some() && ask(hear("gone")).error.is_some());
    assert!(ask(hear("headset")).error.is_none());
    ask(Request::Take);
    // The voice moves to the same device: the replay stops and stays off it.
    let output = "headset".into();
    let input = "mic1".into();
    let now = ask(Request::StartRoute { input, output }).status.replay;
    assert!(!now.take.unwrap().playing);
    assert_eq!(ask(Request::Take).error.unwrap(), SAME_OUTPUT);
    assert_eq!(ask(Request::Play { at: 0 }).error.unwrap(), SAME_OUTPUT);
    // The choice and the switch are known to the next launch. The sound is not.
    let next = Service::new(Fake(world()), r.dir.join("s.json"), false).unwrap();
    let kept = next.handle(Request::Status).status.replay;
    assert_eq!(kept.output.map(|o| o.id), Some("headset".into()));
    assert!(kept.on && kept.held == 0 && kept.take.is_none());
    next.quit();
}

#[test]
fn shaped_voice_survives_bypass_and_restart() {
    let r = rig("shaped");
    let controls = VoiceShape::from_values([-12, 3, -2, 1, 75, 30, 3, -1]);
    let ask = |controls, on| r.service.handle(Request::ShapeVoice { controls, on });
    assert!(ask(controls, true).error.is_none());
    assert_eq!(r.world.shape.load(Relaxed), controls.pack());
    assert!(
        ask(
            VoiceShape {
                pitch: 31,
                ..controls
            },
            true
        )
        .error
        .is_some()
    );
    assert_eq!(r.world.shape.load(Relaxed), controls.pack());
    assert_eq!(ask(controls, false).status.shaping, Some(controls));
    assert_eq!(r.world.shape.load(Relaxed), 0);
    let next = world();
    let again = Service::new(Fake(next.clone()), r.dir.join("s.json"), false).unwrap();
    let now = again.handle(Request::Status).status;
    assert!(!now.shaping_on);
    assert_eq!(now.shaping, Some(controls));
    assert_eq!(next.shape.load(Relaxed), 0);
    again.handle(Request::ShapeVoice { controls, on: true });
    assert_eq!(next.shape.load(Relaxed), controls.pack());
    again.quit();
}
#[test]
fn brightness_is_kept_and_reaches_the_sound() {
    let r = rig("bright");
    let ask = |amount| r.service.handle(Request::Brighten { amount });
    assert_eq!(ask(20).status.brightness, 20);
    let refused = ask(MOST_BRIGHTNESS + 1);
    assert!(refused.error.is_some());
    assert_eq!(refused.status.brightness, 20);
    assert_eq!(r.world.brightness.load(Relaxed), 20);
    // Known to the next launch before any device opens.
    let next = world();
    let again = Service::new(Fake(next.clone()), r.dir.join("s.json"), false).unwrap();
    assert_eq!(next.brightness.load(Relaxed), 20);
    assert_eq!(again.handle(Request::Status).status.brightness, 20);
    again.quit();
}

#[test]
fn nothing_opens_before_an_explicit_route() {
    let r = rig("explicit");
    assert_eq!(until(&r.service, Phase::Unset).route, None);
    assert!(r.service.handle(Request::Start).error.is_some());
    // An unknown endpoint, an output used as input.
    for input in ["gone", "cable"] {
        assert!(r.service.handle(route(input)).error.is_some());
    }
    thread::sleep(Duration::from_millis(30));
    assert!(r.world.opened.lock().unwrap().is_empty());
    assert_eq!(until(&r.service, Phase::Unset).route, None);
}

#[test]
fn start_stop_and_switch_keep_one_session() {
    let r = rig("switch");
    r.service.handle(route("mic1"));
    let s = until(&r.service, Phase::Running);
    assert!(s.delivering);
    assert_eq!(s.route.unwrap().input.name, "mic1 name");
    // The same route again does not interrupt audio.
    r.service.handle(route("mic1"));
    r.service.handle(Request::Start);
    thread::sleep(Duration::from_millis(30));
    assert_eq!(r.world.opened.lock().unwrap().len(), 1);
    r.service.handle(route("mic2"));
    let end = Instant::now() + Duration::from_secs(5);
    while r.world.opened.lock().unwrap().len() < 2 {
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(2));
    }
    until(&r.service, Phase::Running);
    r.service.handle(Request::Stop);
    assert!(!until(&r.service, Phase::Stopped).delivering);
    let opened = r.world.opened.lock().unwrap();
    let names: Vec<_> = opened.iter().map(|o| o.0.as_str()).collect();
    assert_eq!(names, ["mic1>cable", "mic2>cable"]);
}

#[test]
fn a_lost_device_is_awaited_without_a_substitute_and_mute_survives() {
    let r = rig("lost");
    r.service.handle(route("mic1"));
    until(&r.service, Phase::Running);
    r.service.handle(Request::Mute { on: true });
    r.service.handle(Request::Sound {
        sound: Sound::Original,
    });
    *r.world.present.lock().unwrap() = vec!["mic2", "cable"];
    *r.world.fault.lock().unwrap() = Some(io::Error::from_raw_os_error(0x8889_0004u32 as i32));
    let s = until(&r.service, Phase::Waiting);
    assert!(s.mute && !s.delivering);
    assert_eq!(s.problem.unwrap().reason, Reason::DeviceLost);
    // After the first retry the missing device is named.
    thread::sleep(Duration::from_millis(1300));
    let s = until(&r.service, Phase::Waiting);
    let p = s.problem.unwrap();
    assert_eq!((p.reason, &*p.detail), (Reason::DeviceMissing, "mic1 name"));
    assert_eq!(r.world.opened.lock().unwrap().len(), 1);
    r.world.present.lock().unwrap().push("mic1");
    let s = until(&r.service, Phase::Running);
    assert!(s.mute && !s.delivering && s.problem.is_none());
    assert_eq!(s.reconnects, 1);
    let last = r.world.opened.lock().unwrap().last().unwrap().clone();
    assert_eq!(last, ("mic1>cable".into(), true, true));
}

#[test]
fn a_processing_failure_stops_until_the_next_start() {
    let r = rig("failure");
    r.service.handle(route("mic1"));
    until(&r.service, Phase::Running);
    *r.world.fault.lock().unwrap() = Some(io::Error::other("invalid processor result"));
    let p = until(&r.service, Phase::Failed).problem.unwrap();
    assert_eq!(p.reason, Reason::Processing);
    thread::sleep(Duration::from_millis(1200));
    assert_eq!(r.world.opened.lock().unwrap().len(), 1);
    r.service.handle(Request::Start);
    assert_eq!(until(&r.service, Phase::Running).problem, None);
}

#[test]
fn a_display_reads_matched_audio_without_a_gap() {
    let r = rig("scope");
    let ask = |after| r.service.handle(Request::Scope { after }).scope;
    assert!(ask(0).is_none());
    r.service.handle(route("mic1"));
    until(&r.service, Phase::Running);
    let first = ask(0).unwrap();
    let mut next = first.next;
    let mut all: Vec<(f32, f32)> = first.samples().collect();
    while all.len() < 4800 {
        thread::sleep(Duration::from_millis(2));
        let wave = ask(next).unwrap();
        next = wave.next;
        all.extend(wave.samples());
    }
    // The scripted session counts up and sends the negated input.
    for pair in all.windows(2) {
        let step = (pair[1].0 - pair[0].0) * 32767.;
        assert!((step - 1.).abs() < 0.1 || step < -20000., "{pair:?}");
        assert_eq!(pair[0].1, -pair[0].0);
    }
}

#[test]
fn stop_ends_a_wait() {
    let r = rig("stop-wait");
    r.service.handle(route("mic1"));
    until(&r.service, Phase::Running);
    r.world.present.lock().unwrap().clear();
    *r.world.fault.lock().unwrap() = Some(io::ErrorKind::TimedOut.into());
    until(&r.service, Phase::Waiting);
    r.service.handle(Request::Stop);
    assert_eq!(until(&r.service, Phase::Stopped).problem, None);
}

#[test]
fn choices_survive_a_restart_and_resume_is_opt_in() {
    let dir = folder("restart");
    let _ = fs::remove_dir_all(&dir);
    let file = dir.join("s.json");
    let open = |resume| {
        let w = world();
        let s = Service::new(Fake(w.clone()), file.clone(), resume).unwrap();
        (w, s)
    };
    let (_, a) = open(false);
    a.handle(Request::Mute { on: true });
    a.handle(route("mic2"));
    until(&a, Phase::Running);
    a.quit();
    assert!(a.wait(Duration::from_secs(2)));
    let (w, b) = open(false);
    let s = until(&b, Phase::Stopped);
    assert!(s.mute && s.route.is_some());
    assert!(w.opened.lock().unwrap().is_empty());
    b.quit();
    assert!(b.wait(Duration::from_secs(2)));
    let (w, c) = open(true);
    until(&c, Phase::Running);
    assert_eq!(
        w.opened.lock().unwrap()[0],
        ("mic2>cable".into(), true, false)
    );
    c.handle(Request::Stop);
    until(&c, Phase::Stopped);
    c.quit();
    assert!(c.wait(Duration::from_secs(2)));
    // A deliberate stop is remembered as well.
    let (_, d) = open(true);
    until(&d, Phase::Stopped);
    d.quit();
    assert!(d.wait(Duration::from_secs(2)));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn damaged_settings_are_reported_and_kept() {
    let dir = folder("damaged");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("s.json");
    for text in [
        "{ broken",
        r#"{"version":99,"route":null,"sound":"voice","mute":false,"run":true}"#,
    ] {
        fs::write(&file, text).unwrap();
        let s = Service::new(Fake(world()), file.clone(), true).unwrap();
        assert!(
            until(&s, Phase::Unset)
                .settings_error
                .unwrap()
                .starts_with("load: ")
        );
        assert_eq!(fs::read_to_string(dir.join("s.bad")).unwrap(), text);
        s.quit();
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_unwritable_settings_file_does_not_stop_audio() {
    let dir = folder("unwritable");
    let _ = fs::remove_dir_all(&dir);
    // A file where the settings folder should be.
    fs::write(&dir, "").unwrap();
    let s = Service::new(Fake(world()), dir.join("s.json"), false).unwrap();
    s.handle(route("mic1"));
    assert!(until(&s, Phase::Running).settings_error.is_some());
    s.quit();
    assert!(s.wait(Duration::from_secs(2)));
    fs::remove_file(dir).unwrap();
}

#[test]
fn control_channel_serves_several_clients_and_rejects_bad_messages() {
    let r = rig("pipe");
    let name = format!(r"\\.\pipe\undenoise-test-{}", std::process::id());
    let kind = Client::connect(&name).err().unwrap().kind();
    assert_eq!(kind, io::ErrorKind::NotFound);
    let server = Server::bind(&name).unwrap();
    assert!(Server::bind(&name).is_err());
    let s = r.service.clone();
    thread::spawn(move || server.serve(&s));
    let mut a = Client::connect(&name).unwrap();
    let mut b = Client::connect(&name).unwrap();
    assert_eq!(a.call(Request::Devices).unwrap().devices.unwrap().len(), 3);
    a.call(route("mic1")).unwrap();
    assert!(b.call(Request::Mute { on: true }).unwrap().status.mute);
    // The other client sees the confirmed state.
    assert!(a.call(Request::Status).unwrap().status.mute);
    let raw = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&name)
        .unwrap();
    let mut out = raw.try_clone().unwrap();
    let mut lines = BufReader::new(raw).lines();
    for bad in [
        "nonsense\n",
        "{\"v\":2,\"do\":\"stop\"}\n",
        "{\"v\":1,\"do\":\"erase\"}\n",
    ] {
        out.write_all(bad.as_bytes()).unwrap();
        let reply: Reply = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        assert!(reply.error.is_some());
    }
    drop((out, lines));
    until(&r.service, Phase::Running);
    // An endless line loses its connection. Others keep working.
    let mut flood = fs::OpenOptions::new().write(true).open(&name).unwrap();
    while flood.write_all(&[b'x'; 4096]).is_ok() {}
    b.call(Request::Quit).unwrap();
    assert!(r.service.wait(Duration::from_secs(2)));
}

#[test]
fn plug_ins_are_listed_moved_and_kept_across_a_restart() {
    let r = rig("plugins");
    let file = |name: &str| {
        let path = r.dir.join(name);
        fs::create_dir_all(&r.dir).unwrap();
        fs::write(&path, "").unwrap();
        path
    };
    let names = |reply: Reply| {
        assert_eq!(reply.error, None);
        let list = reply.status.plugins.into_iter();
        list.map(|p| (p.plugin.id, p.plugin.name, p.plugin.on))
            .collect::<Vec<_>>()
    };
    let is = |list: &[(u32, &str, bool)]| -> Vec<_> {
        list.iter()
            .map(|(id, name, on)| (*id, name.to_string(), *on))
            .collect()
    };
    let do_ = |request| r.service.handle(request);
    // Only an existing .vst3 file with a full path is taken.
    for path in [r.dir.join("none.vst3"), file("tool.dll"), "eq.vst3".into()] {
        assert!(do_(Request::AddPlugin { path }).error.is_some());
    }
    for name in ["eq.vst3", "comp.vst3", "de esser.VST3"] {
        do_(Request::AddPlugin { path: file(name) });
    }
    let moved = names(do_(Request::MovePlugin { id: 3, to: 0 }));
    assert_eq!(
        moved,
        is(&[(3, "de esser", true), (1, "eq", true), (2, "comp", true)])
    );
    do_(Request::RemovePlugin { id: 1 });
    let back = do_(Request::RestorePlugin);
    assert_eq!(back.status.removed_plugin, None);
    assert_eq!(names(back), moved);
    assert!(do_(Request::RestorePlugin).error.is_some());
    do_(Request::SwitchPlugin { id: 1, on: false });
    do_(Request::RemovePlugin { id: 2 });
    assert!(do_(Request::RemovePlugin { id: 2 }).error.is_some());
    // A number is not given twice, so new plug-ins never meet old settings.
    let last = names(do_(Request::AddPlugin {
        path: file("comp.vst3"),
    }));
    let want = is(&[(3, "de esser", true), (1, "eq", false), (4, "comp", true)]);
    assert_eq!(last, want);
    let guarded = |r: &Reply| {
        r.status
            .plugins
            .iter()
            .map(|p| p.plugin.guard)
            .collect::<Vec<_>>()
    };
    assert_eq!(guarded(&do_(Request::Status)), [false; 3]);
    let one = do_(Request::GuardPlugin { id: 1, on: true });
    assert_eq!(guarded(&one), [false, true, false]);
    assert!(
        do_(Request::GuardPlugin { id: 9, on: true })
            .error
            .is_some()
    );
    // Resting together leaves each switch alone. A new one ends the rest.
    let rest = do_(Request::SwitchPlugins { on: false });
    assert!(!rest.status.plugins_on);
    assert_eq!(names(rest), want);
    let again = Service::new(Fake(world()), r.dir.join("s.json"), false).unwrap();
    let kept = again.handle(Request::Status);
    assert!(!kept.status.plugins_on);
    assert_eq!(guarded(&kept), [false, true, false]);
    assert_eq!(names(kept), want);
    let path = file("gate.vst3");
    assert!(do_(Request::AddPlugin { path }).status.plugins_on);
    again.quit();
}

#[test]
fn preparing_recognition_never_enables_speech_or_captions() {
    let dir = folder("prepare-speech");
    let _ = fs::remove_dir_all(&dir);
    let world = Arc::new(World {
        scribe: Some(Scribe {
            program: stand_in(),
            parts: dir.join("captions"),
        }),
        speaker: Some(Speaker::new(stand_in())),
        ..World::default()
    });
    let s = Service::new(Fake(world), dir.join("s.json"), false).unwrap();
    s.handle(Request::SpeakBy {
        voice: Voice {
            program: Program::Windows,
            id: "1".into(),
            name: "Test".into(),
        },
    });
    assert!(s.handle(Request::PrepareSpeech).error.is_none());
    assert!(
        s.handle(Request::FetchCaption { speak: true })
            .error
            .is_some()
    );
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let status = s.handle(Request::Status).status;
        let c = status.caption.unwrap();
        let voice = status.speech.unwrap();
        assert!(!c.on && !voice.on);
        if c.stage == Stage::Ready && !voice.deaf {
            break;
        }
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(10));
    }
    s.quit();
    assert!(s.wait(Duration::from_secs(5)));
}
#[test]
fn another_voice_speaks_and_the_own_one_never_slips_through() {
    let dir = folder("speech");
    let _ = fs::remove_dir_all(&dir);
    let world = Arc::new(World {
        present: Mutex::new(vec!["mic1", "cable"]),
        scribe: Some(Scribe {
            program: stand_in(),
            parts: dir.join("captions"),
        }),
        speaker: Some(Speaker::new(stand_in())),
        ..World::default()
    });
    let open = |w: &Arc<World>| Service::new(Fake(w.clone()), dir.join("s.json"), true).unwrap();
    let s = open(&world);
    let wait = |s: &Service<Fake>, good: &dyn Fn(&Speech) -> bool| {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let now = s.handle(Request::Status).status.speech.unwrap();
            if good(&now) {
                return now;
            }
            assert!(Instant::now() < end, "{now:?}");
            thread::sleep(Duration::from_millis(5));
        }
    };
    let own = || world.own.swap(0, Relaxed);
    let other = || world.other.swap(0, Relaxed);
    s.handle(route("mic1"));
    until(&s, Phase::Running);
    thread::sleep(Duration::from_millis(50));
    assert_eq!((own(), other()), (500, 0));
    // Neither without a voice nor without ears. The own voice goes on.
    let on = Request::Speak { on: true };
    assert_eq!(s.handle(on.clone()).error.as_deref(), Some(NO_VOICE));
    let voice = |id: &str| Voice {
        program: Program::Voicevox,
        id: id.into(),
        name: "test".into(),
    };
    s.handle(Request::SpeakBy { voice: voice("1") });
    assert!(s.handle(on.clone()).error.is_some());
    assert!(!wait(&s, &|s| s.deaf).on);
    // Fetching for the voice starts the voice, not the captions.
    s.handle(Request::FetchCaption { speak: true });
    wait(&s, &|s| s.on && s.stage == SpeechStage::Ready);
    let caption = s.handle(Request::Status).status.caption.unwrap();
    assert!(!caption.on && caption.stage == Stage::Ready && caption.now.is_empty());
    own();
    wait(&s, &|s| s.speaking);
    thread::sleep(Duration::from_millis(100));
    assert!(own() == 0 && other() > 100);
    // Captions share the recogniser and may come and go.
    for on in [true, false] {
        assert!(s.handle(Request::Caption { on }).error.is_none());
        wait(&s, &|s| {
            s.on && s.stage == SpeechStage::Ready && !s.heard.is_empty()
        });
    }
    // Muting ends the sentence at once.
    s.handle(Request::Mute { on: true });
    let now = wait(&s, &|s| !s.speaking);
    assert_eq!(now.waiting, 0);
    s.handle(Request::Mute { on: false });
    // A closed program, a missing recogniser: silence, and a reason.
    s.handle(Request::SpeakBy {
        voice: voice("closed"),
    });
    let now = wait(&s, &|s| s.stage == SpeechStage::Waiting);
    assert!(now.on && now.detail.is_some());
    s.handle(Request::SpeakBy { voice: voice("1") });
    wait(&s, &|s| s.stage == SpeechStage::Ready);
    let by = |engine| s.handle(Request::CaptionBy { engine });
    by(Engine::Exact);
    let now = wait(&s, &|s| s.stage == SpeechStage::Failed);
    assert!(now.on && now.deaf);
    by(Engine::Light);
    wait(&s, &|s| s.stage == SpeechStage::Ready);
    assert_eq!(own(), 0);
    // A sample is heard by the user only.
    let preview = |id: &str, confirm_shared| {
        s.handle(Request::PreviewVoice {
            output: id.into(),
            confirm_shared,
        })
        .error
    };
    for id in ["mic1", "missing", "cable"] {
        for flag in [true, false] {
            assert!(preview(id, flag).is_some())
        }
    }
    assert!(world.played.lock().unwrap().is_empty());
    s.handle(Request::TryVoice { on: true });
    wait(&s, &|s| s.trying);
    while world.played.lock().unwrap().is_empty() {
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(world.played.lock().unwrap()[0].0, "headset");
    s.handle(Request::TryVoice { on: false });
    assert!(!wait(&s, &|_| true).trying);
    world.present.lock().unwrap().push("headset");
    assert!(preview("headset", false).is_none());
    s.handle(Request::TryVoice { on: false });
    s.handle(Request::StartRoute {
        input: "mic1".into(),
        output: "headset".into(),
    });
    until(&s, Phase::Running);
    assert!(preview("headset", true).is_some());
    s.handle(Request::Stop);
    until(&s, Phase::Stopped);
    assert!(preview("headset", false).is_some());
    world.played.lock().unwrap().clear();
    assert!(preview("headset", true).is_none());
    wait(&s, &|now| {
        now.trying && !world.played.lock().unwrap().is_empty()
    });
    assert_eq!(world.played.lock().unwrap()[0].0, "headset");
    assert!(s.handle(Request::TryVoice { on: true }).error.is_some());
    s.handle(route("mic1"));
    until(&s, Phase::Running);
    assert!(!wait(&s, &|_| true).trying);
    s.handle(Request::SpeakSpeed { percent: 130 });
    assert!(
        s.handle(Request::SpeakSpeed { percent: 10 })
            .error
            .is_some()
    );
    s.quit();
    assert!(s.wait(Duration::from_secs(5)));
    // After a restart, not a single sample of the own voice comes first.
    own();
    let again = open(&world);
    let now = wait(&again, &|s| s.on && s.stage == SpeechStage::Ready);
    assert_eq!((now.speed, now.voice), (130, Some(voice("1"))));
    until(&again, Phase::Running);
    thread::sleep(Duration::from_millis(50));
    assert_eq!(own(), 0);
    again.handle(Request::Speak { on: false });
    thread::sleep(Duration::from_millis(50));
    assert_eq!(own(), 500);
    let now = wait(&again, &|_| true);
    assert!(!now.on && now.stage == SpeechStage::Idle && now.heard.is_empty());
    again.quit();
    assert!(again.wait(Duration::from_secs(5)));
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_hummed_tune_becomes_notes_that_always_end() {
    let r = rig("tune");
    let s = &r.service;
    let wait = |good: &dyn Fn(&Tune) -> bool| {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let now = s.handle(Request::Status).status.tune.unwrap();
            if good(&now) {
                return now;
            }
            assert!(Instant::now() < end, "{now:?}");
            thread::sleep(Duration::from_millis(5));
        }
    };
    let sent = |port: &str| -> Vec<[u8; 3]> {
        let all = SENT.lock().unwrap();
        let mine = all.iter().filter(|(p, _)| p == port);
        mine.map(|(_, m)| *m).collect()
    };
    let ended = |port: &str| {
        let mut open = None;
        for [kind, key, _] in sent(port) {
            match kind {
                0x90 => assert_eq!(open.replace(key), None),
                _ => assert_eq!(open.take(), Some(key)),
            }
        }
        open.is_none()
    };
    let path = r.dir.join("a.mid");
    let save = Request::SaveTune { path: path.clone() };
    s.handle(route("mic1"));
    until(s, Phase::Running);
    assert!(s.handle(save.clone()).error.is_some());
    s.handle(Request::Tune { on: true });
    // Notes are kept without any output.
    let now = wait(&|t| t.count >= 2);
    assert_eq!(now.stage, TuneStage::Ready);
    assert!(now.shown.iter().all(|n| [57, 69].contains(&n.key)));
    // A port that comes later is found.
    let to = |port: &str| Request::TuneTo {
        output: Some(port.into()),
    };
    s.handle(to("tune-a"));
    let now = wait(&|t| t.stage == TuneStage::Waiting);
    assert!(now.detail.is_some());
    PORTS.lock().unwrap().push("tune-a".into());
    wait(&|_| sent("tune-a").len() >= 3);
    // Muted: the note ends, and nothing else comes.
    wait(&|t| t.shown.last().is_some_and(|n| n.end.is_none()));
    s.handle(Request::Mute { on: true });
    wait(&|t| t.shown.last().is_some_and(|n| n.end.is_some()));
    let count = wait(&|_| ended("tune-a")).count;
    thread::sleep(Duration::from_millis(300));
    assert_eq!(wait(&|_| true).count, count);
    s.handle(Request::Mute { on: false });
    // Another octave in the middle of a note ends that note first.
    wait(&|t| t.shown.last().is_some_and(|n| n.end.is_none()));
    let (key, octaves) = (Key::Major { from: 0 }, 1);
    s.handle(Request::TuneBy { key, octaves });
    wait(&|t| t.shown.last().is_some_and(|n| [69, 81].contains(&n.key)) && t.count > count + 2);
    wait(&|_| ended("tune-a"));
    let octaves = 4;
    assert!(s.handle(Request::TuneBy { key, octaves }).error.is_some());
    // Unplugged: notes are still kept.
    PORTS.lock().unwrap().retain(|p| p != "tune-a");
    let count = wait(&|t| t.stage == TuneStage::Waiting).count;
    wait(&|t| t.count > count + 1);
    s.handle(save.clone());
    let file = fs::read(&path).unwrap();
    assert!(file.starts_with(b"MThd") && file.len() > 50);
    // Off keeps them for a file until they are forgotten.
    s.handle(Request::Tune { on: false });
    let now = wait(&|t| !t.on && t.stage == TuneStage::Idle);
    assert!(now.count > 0);
    s.handle(Request::ForgetTune);
    assert_eq!(wait(&|_| true).count, 0);
    assert!(s.handle(save).error.is_some());
}

#[test]
fn other_apps_see_the_mouth_only_while_the_star_is_on() {
    let dir = folder("avatar");
    let _ = fs::remove_dir_all(&dir);
    let teller = |program| {
        Arc::new(World {
            present: Mutex::new(vec!["mic1", "cable"]),
            teller: Some(Teller {
                program,
                place: None,
            }),
            ..World::default()
        })
    };
    let world = teller(stand_in());
    let open = || Service::new(Fake(world.clone()), dir.join("s.json"), true).unwrap();
    let wait = |s: &Service<Fake>, good: &dyn Fn(&Avatar) -> bool| {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let now = s.handle(Request::Status).status.avatar.unwrap();
            if good(&now) {
                return now;
            }
            assert!(Instant::now() < end, "{now:?}");
            thread::sleep(Duration::from_millis(5));
        }
    };
    let opened = |a: &Avatar| a.vowels.iter().sum::<f32>() > 0.1;
    let s = open();
    assert_eq!(wait(&s, &|_| true), Avatar::default());
    for key in [
        "",
        "un-motion/frame",
        "un-motion/frame/",
        "a//b",
        "*",
        "**",
        " a",
        "../bad",
        "a/b?",
    ] {
        assert!(
            s.handle(Request::AvatarTo {
                target: AvatarTarget::Companion(key.into())
            })
            .error
            .is_some()
        );
    }
    s.handle(Request::Avatar { on: true });
    assert!(
        s.handle(Request::AvatarTo {
            target: AvatarTarget::Owner("studio/A".into())
        })
        .error
        .is_some()
    );
    // It is ready without a voice, and says nothing about one.
    let now = wait(&s, &|a| a.stage == AvatarStage::Ready);
    assert!(!opened(&now) && !now.heard);
    s.handle(route("mic1"));
    wait(&s, &|a| opened(a) && a.heard);
    s.handle(Request::Mute { on: true });
    wait(&s, &|a| !opened(a));
    s.handle(Request::Mute { on: false });
    wait(&s, &opened);
    s.quit();
    // It comes back by itself after a restart, and goes away when it is switched off.
    let s = open();
    wait(&s, &opened);
    s.handle(Request::Avatar { on: false });
    assert_eq!(wait(&s, &|_| true), Avatar::default());
    s.quit();
    let s = open();
    let target = AvatarTarget::Companion("studio/相棒".into());
    assert!(
        s.handle(Request::AvatarTo {
            target: target.clone()
        })
        .error
        .is_none()
    );
    s.quit();
    let s = open();
    let a = s.handle(Request::Status).status.avatar.unwrap();
    assert!(!a.on);
    assert_eq!(a.target, target);
    s.quit();
    // A program that fails is told, and the voice goes on.
    let broken = std::env::current_exe().unwrap();
    let s = Service::new(Fake(teller(broken)), dir.join("t.json"), true).unwrap();
    s.handle(route("mic1"));
    until(&s, Phase::Running);
    s.handle(Request::Avatar { on: true });
    let now = wait(&s, &|a| a.stage == AvatarStage::Failed);
    assert!(now.on && now.detail.is_some());
    assert_eq!(now.vowels, [0.; 5]);
    assert!(!now.heard);
    until(&s, Phase::Running);
    s.quit();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn releasing_a_live_guard_mutes_until_explicitly_unmuted() {
    let r = rig("guard-transition");
    fs::create_dir_all(&r.dir).unwrap();
    let path = r.dir.join("voice.vst3");
    fs::write(&path, "").unwrap();
    let ask = |request| {
        let reply = r.service.handle(request);
        assert_eq!(reply.error, None);
        reply.status
    };
    ask(Request::AddPlugin { path });
    ask(route("mic1"));
    until(&r.service, Phase::Running);
    assert!(!ask(Request::SwitchPlugin { id: 1, on: false }).mute);
    ask(Request::SwitchPlugin { id: 1, on: true });
    for request in [
        Request::GuardPlugin { id: 1, on: false },
        Request::SwitchPlugin { id: 1, on: false },
        Request::SwitchPlugins { on: false },
        Request::RemovePlugin { id: 1 },
    ] {
        ask(Request::GuardPlugin { id: 1, on: true });
        assert!(!ask(Request::Mute { on: false }).mute);
        let status = ask(request);
        assert!(status.mute && !status.delivering);
        if !status.plugins.is_empty() {
            ask(Request::SwitchPlugins { on: true });
            assert!(ask(Request::SwitchPlugin { id: 1, on: true }).mute);
        }
    }
    assert!(ask(Request::RestorePlugin).mute);
    assert!(
        Service::new(Fake(world()), r.dir.join("s.json"), false)
            .unwrap()
            .handle(Request::Status)
            .status
            .mute
    );
}

#[test]
fn diagnostics_follow_mute_and_hide_private_fields() {
    use std::{os::windows::process::CommandExt, process::Command};
    let r = rig("diagnostics");
    let pipe = format!("undenoise-diag-{}", std::process::id());
    let server = Server::bind(&format!(r"\\.\pipe\{pipe}")).unwrap();
    let s = r.service.clone();
    thread::spawn(move || server.serve(&s));
    fs::create_dir_all(&r.dir).unwrap();
    let path = r.dir.join("private-name.vst3");
    fs::write(&path, "").unwrap();
    assert!(
        r.service
            .handle(Request::AddPlugin { path })
            .error
            .is_none()
    );
    r.service.handle(route("mic1"));
    until(&r.service, Phase::Running);
    for on in [true, false] {
        r.service.handle(Request::Mute { on });
        let out = Command::new(env!("CARGO_BIN_EXE_undenoise-service"))
            .creation_flags(0x08000000)
            .args(["diagnostics", "--pipe", &pipe])
            .output()
            .unwrap();
        assert!(out.status.success());
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(!text.contains("mic1") && !text.contains("private-name"));
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["mute"], on);
        assert_eq!(v["delivering"], !on);
        assert_eq!(v["phase"], "running");
        assert_eq!(v["plugins"].as_array().unwrap().len(), 1);
        assert_eq!(v["plugins"][0].as_object().unwrap().len(), 5);
        assert!(v.get("route").is_none());
    }
}

#[test]
fn voice_language_follows_only_idle_automatic_recognition() {
    let dir = folder("voice-language");
    let file = dir.join("s.json");
    let open = || {
        Service::new(
            Fake(Arc::new(World {
                scribe: Some(Scribe {
                    program: stand_in(),
                    parts: dir.join("captions"),
                }),
                speaker: Some(Speaker::new(stand_in())),
                ..World::default()
            })),
            file.clone(),
            false,
        )
        .unwrap()
    };
    let voice = |name: &str| Voice {
        program: Program::Windows,
        id: name.into(),
        name: name.into(),
    };
    let choose = |name| Request::SpeakBy { voice: voice(name) };
    let engine = |reply: Reply| reply.status.caption.unwrap().engine;
    let s = open();
    assert_eq!(
        engine(s.handle(choose("Demo (en-GB)"))),
        Engine::ExactEnglish
    );
    for name in ["No tag", "Test (fr-FR)", "Bad (ja-)", "Mika (Japanese)"] {
        assert_eq!(engine(s.handle(choose(name))), Engine::ExactEnglish);
    }
    let mut other = voice("Unknown (ja-JP)");
    other.program = Program::Voicepeak;
    assert_eq!(
        engine(s.handle(Request::SpeakBy { voice: other })),
        Engine::ExactEnglish
    );
    assert_eq!(engine(s.handle(choose("Demo (JA-jp)"))), Engine::Light);
    s.handle(Request::CaptionBy {
        engine: Engine::Exact,
    });
    assert_eq!(engine(s.handle(choose("Demo (en-US)"))), Engine::Exact);
    s.quit();
    assert!(s.wait(Duration::from_secs(5)));
    let s = open();
    let r = s.handle(choose("Demo (en-US)"));
    assert!(!r.status.speech.as_ref().unwrap().follow_voice);
    assert_eq!(engine(r), Engine::Exact);
    let r = s.handle(Request::FollowVoice);
    assert!(!r.status.caption.as_ref().unwrap().on && !r.status.speech.as_ref().unwrap().on);
    assert_eq!(engine(r), Engine::ExactEnglish);
    assert_eq!(engine(s.handle(choose("Demo (ja-JP)"))), Engine::Light);
    s.quit();
    assert!(s.wait(Duration::from_secs(5)));
    let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    old.as_object_mut().unwrap().remove("follow_voice");
    fs::write(&file, old.to_string()).unwrap();
    let s = open();
    assert_eq!(engine(s.handle(choose("Demo (en-US)"))), Engine::Light);
    s.quit();
    assert!(s.wait(Duration::from_secs(5)));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn history_is_numeric_paged_and_stops_with_the_service() {
    let r = rig("history");
    let s = r.service.clone();
    let waiter = thread::spawn(move || s.wait(Duration::from_secs(2)));
    let deadline = Instant::now() + Duration::from_secs(3);
    let page = loop {
        let rows = r
            .service
            .handle(Request::History { before: u64::MAX })
            .history
            .unwrap();
        if !rows.is_empty() {
            break rows;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(page[0].sequence, 1);
    assert!(
        r.service
            .handle(Request::History { before: 1 })
            .history
            .unwrap()
            .is_empty()
    );
    let value = serde_json::to_value(&page[0]).unwrap();
    assert!(
        value
            .as_object()
            .unwrap()
            .iter()
            .all(|(k, v)| k == "phase" || !v.is_string())
    );
    assert!(r.service.handle(Request::Status).history.is_none());
    r.service.quit();
    assert!(waiter.join().unwrap());
}

#[test]
fn asio_requires_explicit_stopped_route() {
    let r = rig("asio-stopped");
    let s = &r.service;
    assert!(s.handle(Request::StartAsio).error.is_some());
    assert!(s.handle(route("mic1")).error.is_none());
    assert_eq!(until(s, Phase::Running).input_mode, "wasapi");
    let refused = s.handle(Request::StartAsio);
    assert!(refused.error.unwrap().contains("stop"));
    assert_eq!(refused.status.phase, Phase::Running);
    assert_eq!(refused.status.input_mode, "wasapi");
}
