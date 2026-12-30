//! The popup window. It draws confirmed service states and sends requests.
use crate::{
    fit,
    link::{self, Ask, Launch, News},
    parts::{self, GAP, HIGH, LOW, Line, Look as Face, ROW, line, prose},
    shelf::{self, Shelf},
    signin,
    star::{self, Light, Tier, Trace, color::*},
    trail::Trail,
    tray::{self, Mark, Tray},
    widen,
    words::{self, Language, say, tr},
};
use map::{Side, Star};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicIsize, Ordering::Relaxed},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};
use undenoise_service::{
    Cast, Condition, Device, Engine, Phase, Reason, Request, Sound, SpeechStage, Status,
    VoiceShape, default_path, default_pipe, process_cpu,
};
use unuit::{Bounds, area};
use unuit_shell::{
    self as native, Cx, Frame, Options, Post, Screen, Signal, WindowExtension, WindowSide,
    canvas::{Align, Fonts, Rgb},
    ui::stage::Record,
};
use winit::{
    dpi::LogicalSize,
    event::WindowEvent,
    keyboard::{Key, NamedKey},
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::WindowButtons,
};

/// The name in the UNPM catalogue.
const PRODUCT: &str = "un-denoise";
const WIDTH: f32 = 372.;
const HEIGHT: f32 = 604.;
/// The constellation beside it.
const PANE: f32 = 424.;
const MARGIN: f32 = 20.;
/// Where the content below a heading begins, in every column.
const STAR_TOP: f32 = 72.;
const DEVICE_ROWS: usize = 6;
/// A second press on the same row within this time takes the usual next step.
const QUALITIES: [Tier; 4] = [Tier::Rich, Tier::Middle, Tier::Simple, Tier::Off];
const DOUBLE: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CaptionTarget {
    Obs,
    Http,
    Socket,
}

/// Every part of the window that can be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Act {
    Voice,
    Original,
    Mute,
    Deliver,
    Start,
    Stop,
    /// First choice of devices, and a later change of them.
    Choose,
    Route,
    Revive,
    Picture,
    Quality(usize),
    /// Open or close the constellation.
    Open,
    // Choosing devices
    Devices,
    Device(usize),
    MoreRoles,
    AcceptRoles,
    InstallCable,
    Sound(bool),
    SignIn,
    Guide(usize),
    CopyDevice,
    Finish,
    RestoreRoles,
    RescanRoles,
    StartCable,
    CableHelp,
    CableSite,
    RefreshDevices,
    Back,
    Next,
    Begin,
    // The constellation: a star's page, its switch, and the way back
    Star(Star),
    Turn(Star),
    Up,
    Bright,
    Shape(usize),
    TonePage(usize),
    TonePreset(usize),
    // External plug-ins, and the files that can be added
    Plugins,
    Plugin(usize),
    Switch(usize),
    Show,
    Retry,
    Earlier,
    Later,
    Remove,
    Restore,
    Add,
    Files,
    File(usize),
    Browse,
    Put,
    // The replay: its place, its two tracks, and the device where it is heard
    Wave,
    Hear,
    Fresh,
    Sent,
    Input,
    Ears,
    EarRows,
    Ear(usize),
    // The voices of the others: both ends, clean or as they come, and the end of it
    From,
    To,
    Clean,
    Pass,
    Begun,
    Leave,
    // The captions: on, fetching their parts or no longer, and the address for other programs
    By(Engine),
    FollowVoice,
    Write,
    Fetch,
    Hush,
    CaptionGuide,
    Target(CaptionTarget),
    Copy,
    // Another voice: on, the own one again, a sample, its speed, the list to choose from, and the
    // way to its page after a failure
    Speak,
    Own,
    Try,
    PlaySample,
    Pace,
    Voices,
    Cast,
    Rescan,
    ContinueVoice,
    Speaker(usize),
    Mend,
    /// Silence, not the own voice, while a plug-in does not work
    Guard,
    // A hummed tune: on, its notes, which ones it may have, and where they go
    Hum,
    Keep,
    DragTune,
    LoopGuide,
    RefreshPorts,
    Forget,
    // The mouth for an avatar: on and off
    Mouth,
    MouthTarget,
    Subject(map::Destination),
    TargetKey,
    ApplyTarget,
    CancelTarget,
    Rest,
    AllNotes,
    Major,
    Minor,
    Octave,
    Root,
    Ports,
    PortRows,
    Port(usize),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Page {
    Home,
    Inputs,
    Outputs,
    Preferences,
    Restore,
    Cable,
}
/// What the window itself has to do after an action.
#[derive(Debug, PartialEq, Eq)]
enum Then {
    Stay,
    Hide,
    /// Another page is there. The keyboard goes on at this part.
    Focus(Act),
}

mod map;
mod setup;

static WINDOW: AtomicIsize = AtomicIsize::new(0);

#[derive(Serialize, Deserialize)]
struct Look {
    stars: Tier,
    /// The brightness that the switch brings back.
    #[serde(default = "usual")]
    bright: u32,
    /// None follows Windows.
    #[serde(default)]
    language: Option<Language>,
}
fn usual() -> u32 {
    10
}
fn load_look(path: &Path) -> Look {
    fs::read(path)
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or(Look {
            stars: if tray::motion_allowed() {
                Tier::Rich
            } else {
                Tier::Off
            },
            bright: usual(),
            language: None,
        })
}

/// Independent of controls, focus, meter updates and playback position.
struct Backdrop {
    geometry: (usize, usize, f32),
    home: Bounds,
    light: Option<Light>,
    tier: Tier,
    pixels: Vec<u32>,
}

/// The finished picture without the moving voice, and what could be used in it.
struct Kept {
    face: u64,
    record: Record<Act>,
    pixels: Vec<u32>,
}

struct View {
    asks: Sender<Ask>,
    post: Option<Post<News>>,
    link: Option<(Launch, Receiver<Ask>)>,
    tray_name: String,
    tray: Option<Tray>,
    failure: Option<Box<dyn std::error::Error>>,
    look: Look,
    trial_output: Option<String>,
    quality_open: bool,
    setup: setup::Setup,
    look_path: PathBuf,
    status: Option<Box<Status>>,
    lost: Option<String>,
    refused: Option<String>,
    page: Page,
    /// What the constellation shows while it is open.
    side: Side,
    extension: WindowExtension,
    devices: Option<Vec<Device>>,
    tags: std::collections::HashMap<String, String>,
    /// Chosen but not in use yet: input and output.
    wish: [Option<String>; 2],
    /// Files that can be added, and the plug-in chosen in the chain.
    shelf: Option<Shelf>,
    /// Chosen on the shelf, which may change under the hand.
    wanted: Option<PathBuf>,
    picked: Option<u32>,
    /// The highest number before an addition that is still on its way.
    newest: Option<u32>,
    /// Brightness asked for, until the service confirms it.
    bright: Option<u32>,
    shape_pending: Option<(VoiceShape, bool)>,
    tone_page: usize,
    /// The same for the speed of the other voice.
    pace: Option<u32>,
    /// Who can speak on this PC, and whether some have not answered yet.
    cast: Vec<Cast>,
    casting: bool,
    target_edit: Option<(map::Destination, String)>,
    setup_hint: bool,
    scan_failed: bool,
    scan_tick: Instant,
    scan_step: u8,
    arrivals: Option<(usize, Instant)>,
    drag: crate::clip::Gesture,
    /// Which notes a tune may have, as asked for but not confirmed.
    tune: Option<(undenoise_service::Key, i8)>,
    ports: Vec<String>,
    asking: bool,
    /// Place in the take under the hand, from 0 to 1.
    seek: Option<f32>,
    /// Both ends for the voices of the others, until the service has them.
    ends: [Option<String>; 2],
    /// Their loudness in the small moon, and when they were heard last.
    moon: u8,
    guest_heard: Option<Instant>,
    /// The address of the captions was copied.
    delivery: CaptionTarget,
    copied: bool,
    last: Option<(Act, Instant)>,
    /// The last input came from the keyboard.
    keyboard: bool,
    greeted: bool,
    /// Started by Windows, not by the person.
    quiet: bool,
    shown: bool,
    /// Fully behind other windows, where nobody sees the picture.
    covered: bool,
    heard: Instant,
    trace: Trace,
    trail: Trail,
    load: Load,
    /// Counts the changes that a person can see, besides those that `face` reads itself.
    changes: u64,
    kept: Option<Kept>,
    backdrop: Option<Backdrop>,
}

/// CPU shares of both processes, kept apart on purpose.
struct Load {
    since: Instant,
    display: Duration,
    audio: u64,
    shares: Option<[f32; 2]>,
    /// Start and CPU time of the last closed period.
    closed: Option<(Instant, Duration)>,
    /// Length and CPU time of that period, for a few seconds after opening.
    proof: Option<(Duration, Duration, Instant)>,
}
impl Load {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            display: process_cpu(),
            audio: 0,
            shares: None,
            closed: None,
            proof: None,
        }
    }
    fn restart(&mut self) {
        self.since = Instant::now();
        self.display = process_cpu();
        self.audio = 0;
        self.shares = None;
    }
    fn update(&mut self, audio: u64) {
        let audio = audio.max(1);
        let time = self.since.elapsed();
        if self.audio == 0 || audio < self.audio {
            self.restart();
            self.audio = audio;
            return;
        }
        if time < Duration::from_secs(2) {
            return;
        }
        let cores = thread::available_parallelism().map_or(1, |n| n.get());
        let all = time.as_secs_f32() * cores as f32 / 100.;
        let display = process_cpu();
        self.shares = Some([
            (audio - self.audio) as f32 / 1000. / all,
            (display - self.display).as_secs_f32() / all,
        ]);
        (self.since, self.display, self.audio) = (Instant::now(), display, audio);
    }
}
fn percent(x: f32) -> String {
    if x < 0.05 {
        tr("0.1% 未満", "under 0.1%").into()
    } else {
        format!("{x:.1}%")
    }
}
fn period(t: Duration) -> String {
    let s = t.as_secs();
    match (s / 3600, s / 60 % 60) {
        (0, 0) => say!("{s} 秒", "{s} s"),
        (0, m) => say!("{m} 分", "{m} min"),
        (h, m) => say!("{h} 時間 {m} 分", "{h} h {m} min"),
    }
}

impl View {
    fn new(asks: Sender<Ask>, look: Look, look_path: PathBuf, extension: WindowExtension) -> Self {
        Self {
            asks,
            post: None,
            link: None,
            tray_name: String::new(),
            tray: None,
            failure: None,
            look,
            setup: setup::Setup::default(),
            look_path,
            status: None,
            lost: None,
            refused: None,
            page: Page::Home,
            trial_output: None,
            quality_open: false,
            side: Side::Map,
            extension,
            devices: None,
            tags: Default::default(),
            wish: [None, None],
            shelf: None,
            wanted: None,
            picked: None,
            newest: None,
            bright: None,
            shape_pending: None,
            tone_page: 0,
            pace: None,
            cast: vec![],
            casting: false,
            target_edit: None,
            setup_hint: false,
            scan_failed: false,
            scan_tick: Instant::now(),
            scan_step: 0,
            arrivals: None,
            drag: Default::default(),
            tune: None,
            ports: vec![],
            asking: false,
            seek: None,
            ends: [None, None],
            moon: 0,
            guest_heard: None,
            delivery: CaptionTarget::Obs,
            copied: false,
            last: None,
            keyboard: false,
            greeted: false,
            quiet: false,
            shown: false,
            covered: false,
            heard: Instant::now(),
            trace: Trace::default(),
            trail: Trail::default(),
            load: Load::new(),
            changes: 0,
            kept: None,
            backdrop: None,
        }
    }
    fn send(&self, request: Request) {
        // The receiver lives until a quit request.
        let _ = self.asks.send(Ask::Do(request));
    }
    fn watch(&self) {
        let live = self.tier() != Tier::Off && !self.covered;
        let _ = self.asks.send(Ask::Stars(live));
    }
    fn phase(&self) -> Option<Phase> {
        if self.lost.is_some() {
            return None;
        }
        self.status.as_ref().map(|s| s.phase)
    }
    fn original(&self) -> bool {
        self.status
            .as_ref()
            .is_some_and(|s| s.sound == Sound::Original)
    }
    /// What is sent differs from the microphone by the removed noise only.
    fn shows_removed(&self) -> bool {
        !self.original() && !self.shaping_audio() && !self.passing() && !self.replaced()
    }
    /// Another voice speaks instead of the own one, or should.
    fn replaced(&self) -> bool {
        self.spoken().is_some_and(|s| s.on)
    }
    fn light(&self) -> Light {
        match &self.status {
            Some(s) if self.lost.is_none() && s.mute => Light::Muted,
            Some(s) if self.lost.is_none() && s.phase == Phase::Running => Light::Open,
            _ => Light::Dark,
        }
    }
    fn tier(&self) -> Tier {
        self.look.stars
    }
    /// The first question of the window: what does the other side hear?
    fn headline(&self) -> (&'static str, String) {
        if let Some(e) = &self.lost {
            return (
                tr("音声部と接続できない", "Audio service unreachable"),
                say!("送信状態は不明です。{e}", "Sending status unknown. {e}"),
            );
        }
        let Some(s) = &self.status else {
            return (tr("準備中", "Getting ready"), String::new());
        };
        let output = s
            .route
            .as_ref()
            .map(|r| self.tagged(&r.output.id, &r.output.name))
            .unwrap_or_default();
        let (head, detail) = match (s.phase, s.mute) {
            (Phase::Unset, _) => (
                tr("はじめに", "Welcome"),
                tr(
                    "マイクを選ぶと、通話アプリへの接続を案内します",
                    "Choose a mic to see connection options",
                )
                .into(),
            ),
            (Phase::Running, true) => (
                tr("ミュート中", "Muted"),
                tr(
                    "解除前に送信先と声の設定を確認",
                    "Check output and voice before unmuting",
                )
                .into(),
            ),
            (Phase::Running, false) if self.mute_by_fault() => (
                tr("声が止まっている", "Nothing is sent"),
                tr("別の声が使えない", "The other voice is not available").into(),
            ),
            (Phase::Running, false) if let Some(p) = self.holding() => (
                tr("声が止まっている", "Nothing is sent"),
                match p.condition {
                    Condition::Failed => say!("{} が止まった", "{} has stopped", p.plugin.name),
                    _ => say!("{} の準備を待っている", "Waiting for {}", p.plugin.name),
                },
            ),
            (Phase::Running, false) if let Some(p) = self.swallowing() => (
                tr("声が消えている", "Your voice gets lost"),
                say!("{} から音が出ない", "No sound from {}", p.plugin.name),
            ),
            (Phase::Running, false) if self.heard.elapsed() > Duration::from_secs(5) => (
                tr("動作中", "Running"),
                tr("マイクから音が来ていない", "No sound from the microphone").into(),
            ),
            (Phase::Running, false) if self.replaced() => match self.spoken() {
                Some(p) if p.stage == SpeechStage::Ready => (
                    tr("別の声を送信中", "Sending another voice"),
                    say!(
                        "{} で {output} へ",
                        "{}, to {output}",
                        self.voice().map_or("", |v| &*v.name)
                    ),
                ),
                _ => (
                    tr("準備中", "Getting ready"),
                    tr("声はまだ届いていない", "Your voice is not sent yet").into(),
                ),
            },
            (Phase::Running, false) => match s.sound {
                Sound::Voice => (
                    tr("声を送信中", "Sending voice"),
                    say!("雑音を除いて {output} へ", "Noise removed, to {output}"),
                ),
                Sound::Original if self.shaping_audio() || self.passing() => (
                    tr("声を送信中", "Sending voice"),
                    say!(
                        "雑音は除かずに {output} へ",
                        "Noise not removed, to {output}"
                    ),
                ),
                Sound::Original => (
                    tr("元の音を送信中", "Sending original audio"),
                    say!("雑音を除かずに {output} へ", "Unfiltered to {output}"),
                ),
            },
            (Phase::Starting, _) => (
                tr("準備中", "Getting ready"),
                tr("声はまだ届いていない", "Your voice is not sent yet").into(),
            ),
            (Phase::Waiting, _) => (
                tr("機器を待っている", "Waiting for a device"),
                match &s.problem {
                    Some(p) if p.reason == Reason::DeviceMissing => {
                        say!("{} が戻ると再開する", "Continues when {} is back", p.detail)
                    }
                    _ => tr(
                        "声は届いていない。同じ機器で再開する",
                        "Not sent. Continues with the same device",
                    )
                    .into(),
                },
            ),
            (Phase::Stopping, _) => (
                tr("停止処理中", "Stopping"),
                tr("声は届いていない", "Your voice is not sent").into(),
            ),
            (Phase::Stopped, true) => (
                tr("停止中", "Stopped"),
                tr(
                    "ミュートのまま。声は届いていない",
                    "Still muted. Your voice is not sent",
                )
                .into(),
            ),
            (Phase::Stopped, false) => (
                tr("停止中", "Stopped"),
                tr("声は届いていない", "Your voice is not sent").into(),
            ),
            (Phase::Failed, _) => (
                tr("処理に失敗して止まった", "Stopped after an error"),
                s.problem
                    .as_ref()
                    .map_or(String::new(), |p| p.detail.clone()),
            ),
        };
        let detail = match (&self.refused, &s.settings_error) {
            (Some(e), _) => say!("操作できなかった: {e}", "That did not work: {e}"),
            (None, Some(e)) if e.starts_with("load: ") && e.ends_with("(kept as .bad)") => tr(
                "設定を退避 (.bad)。保護を再設定",
                "Settings reset (.bad). Check guards",
            )
            .into(),
            (None, Some(e)) if e.starts_with("load: ") => tr(
                "設定を読めません。保存先を確認",
                "Cannot read settings. Check folder",
            )
            .into(),
            (None, Some(_)) => tr(
                "設定を保存できません。書込権限を確認",
                "Cannot save. Check folder access",
            )
            .into(),
            _ => match self.broken() {
                Some(name) if s.phase == Phase::Running => {
                    say!("{name} が動いていない", "{name} is not running")
                }
                _ => detail,
            },
        };
        (head, detail)
    }
    /// A state without what changes all the time and is not shown.
    fn calm(&self, s: &Status) -> Status {
        let mut s = Status {
            input_peak: 0.,
            output_peak: 0.,
            cpu_ms: 0,
            output_refills: 0,
            input_gaps: 0,
            ..s.clone()
        };
        if let Some(g) = &mut s.guest {
            (g.peak, g.refills, g.gaps) = (0., 0, 0);
        }
        if let Some(c) = &mut s.caption
            && !(self.extension.is_open() && self.side == Side::Star(Star::Caption))
        {
            c.now.clear();
            c.lines.clear();
        }
        if let Some(p) = &mut s.speech
            && !(self.extension.is_open() && self.side == Side::Star(Star::Speak))
        {
            p.heard.clear();
            (p.waiting, p.speaking) = (0, false);
        }
        if let Some(t) = &mut s.tune
            && !(self.extension.is_open() && self.side == Side::Star(Star::Hum))
        {
            (t.clock, t.count) = (0, 0);
            t.shown.clear();
        }
        if let Some(a) = &mut s.avatar
            && !(self.extension.is_open() && self.side == Side::Star(Star::Doll))
        {
            (a.vowels, a.closed) = ([0.; 5], 0.);
        }
        s.replay.held /= 1000;
        if let Some(t) = &mut s.replay.take {
            let seen = self.extension.is_open() && self.side == Side::Star(Star::Replay);
            t.at = if seen { t.at / 100 } else { 0 };
        }
        s
    }
    fn mark(&self) -> Mark {
        match &self.status {
            Some(s) if self.lost.is_none() => match s.phase {
                Phase::Waiting | Phase::Failed => Mark::Alert,
                Phase::Running if s.mute => Mark::Muted,
                Phase::Running
                    if self.mute_by_fault()
                        || self.held_for_good()
                        || self.swallowing().is_some() =>
                {
                    Mark::Alert
                }
                Phase::Running => Mark::Live,
                _ => Mark::Stopped,
            },
            _ => Mark::Alert,
        }
    }
    /// The voice is held back by a plug-in that does not come back by itself.
    fn held_for_good(&self) -> bool {
        self.holding()
            .is_some_and(|p| p.condition == Condition::Failed)
    }
    /// The one main action.
    fn main(&self) -> (Act, &'static str) {
        let muted = self.status.as_ref().is_some_and(|s| s.mute);
        match self.phase() {
            None if self.lost.is_some() => (Act::Revive, tr("もう一度始める", "Start again")),
            Some(Phase::Unset) => (Act::Choose, tr("マイクを設定する", "Set up microphone")),
            Some(Phase::Stopped | Phase::Stopping | Phase::Failed) => {
                (Act::Start, tr("開始", "Start"))
            }
            _ if muted => (Act::Deliver, tr("声を届ける", "Send my voice")),
            Some(Phase::Running) if self.mute_by_fault() => {
                (Act::Mend, tr("別の声を直す", "Fix the other voice"))
            }
            Some(Phase::Running) if self.held_for_good() => {
                (Act::Mend, tr("VST3 を直す", "Fix the VST3"))
            }
            _ => (Act::Mute, tr("ミュート", "Mute")),
        }
    }
    /// The devices of one kind in the order of the list.
    fn choices(&self, input: bool) -> Vec<&Device> {
        let all = self.devices.iter().flatten();
        let mut list: Vec<_> = all.filter(|d| d.input == input).collect();
        if !input {
            list.sort_by_key(|d| !virtual_cable(&d.name));
        }
        list
    }
    fn chosen(&self, input: bool) -> Option<usize> {
        let route = self.status.as_ref().and_then(|s| s.route.as_ref());
        let used = route.map(|r| if input { &r.input.id } else { &r.output.id });
        let id = self.wish[usize::from(!input)].as_ref().or(used)?;
        self.choices(input).iter().position(|d| d.id == *id)
    }

    /// Begins once, as soon as the window exists.
    fn opened(&mut self, launch: Launch, asks: Receiver<Ask>) -> native::Result<()> {
        let Some(post) = &self.post else {
            return Ok(());
        };
        let tell = post.clone();
        thread::Builder::new()
            .name("Service".into())
            .spawn(move || link::run(&launch, &asks, |news| tell.send(news)))?;
        let (asks, window) = (self.asks.clone(), post.clone());
        let update = asks.clone();
        un_packagemanager::on_close_request(move || {
            let _ = update.send(Ask::Quit);
        })?;
        self.tray = Some(tray::start(&self.tray_name, move |event| {
            let open = || {
                window.wake().show_at(tray::home(WINDOW.load(Relaxed)));
            };
            match event {
                // Behind other windows it is wanted in front, not away.
                tray::Event::Toggle if tray::seen(WINDOW.load(Relaxed)) == 5 => {
                    window.wake().hide();
                }
                tray::Event::Toggle | tray::Event::Open => open(),
                tray::Event::Mute(on) => {
                    let _ = asks.send(Ask::Do(Request::Mute { on }));
                }
                tray::Event::Language(choice) => {
                    window.send(News::Language(choice));
                }
                tray::Event::Update => {
                    // UNPM can ask only a visible window to close.
                    open();
                    // It checks its own files first, which takes a moment.
                    thread::spawn(|| match un_packagemanager::bundled(PRODUCT, true) {
                        Ok(true) => {}
                        Ok(false) => tray::alert(tr(
                            "この配置には UNPackageManager が入っていない。",
                            "UNPackageManager is not included in this folder.",
                        )),
                        Err(e) => tray::alert(&say!(
                            "更新を開けない。{e}",
                            "The updater cannot be opened. {e}"
                        )),
                    });
                }
                tray::Event::Quit => {
                    let _ = asks.send(Ask::Quit);
                }
            }
        })?);
        Ok(())
    }

    /// Follows the window. Hiding stops the requests for audio at once.
    fn visibility(&mut self, now: bool) {
        if now == self.shown {
            return;
        }
        self.shown = now;
        self.quality_open = false;
        if now {
            self.refused = None;
            self.heard = Instant::now();
            // A short closing would mostly measure the opening itself.
            if let Some((from, cpu)) = self.load.closed.take()
                && from.elapsed() > Duration::from_secs(10)
            {
                self.load.proof = Some((from.elapsed(), process_cpu() - cpu, Instant::now()));
            }
            self.load.restart();
        } else {
            self.trace.clear();
            self.kept = None;
            self.backdrop = None;
            self.load.closed = Some((Instant::now(), process_cpu()));
        }
        self.watch();
        // The answer to this brings the window up to date.
        let _ = self.asks.send(Ask::Shown(now));
    }

    /// Whether the window has to be drawn again.
    fn news(&mut self, news: News) -> bool {
        let before = self.face();
        let mut moved = false;
        match news {
            News::Quit => {}
            News::Setup(result) => {
                self.setup.busy = false;
                self.setup.restart = result.is_ok();
                self.setup.message = Some(match result {
                    Ok(()) => tr(
                        "セットアップが終了しました。PCを再起動後、両端を確認してください。",
                        "Setup exited. Restart Windows and check both endpoints.",
                    )
                    .into(),
                    Err(e) => e,
                });
                self.refresh_setup();
                if matches!(self.page, Page::Cable | Page::Preferences) {
                    self.page = Page::Restore;
                }
                self.changes += 1;
            }
            News::Samples(s) => {
                let still = self.trace.is_still() && !self.trace.is_empty();
                self.trace.push(&s);
                // In silence the picture stays as it is.
                moved = self.page == Page::Home && !(still && self.trace.is_still());
            }
            News::Devices(mut d) => {
                // Sort once per enumeration, never on the paint or audio path.
                d.sort_by(|a, b| {
                    let wide = |name: &str| name.encode_utf16().chain([0]).collect::<Vec<_>>();
                    let (left, right) = (wide(&a.name), wide(&b.name));
                    // SAFETY: both buffers are NUL-terminated and live until the call returns.
                    let order = unsafe {
                        windows_sys::Win32::UI::Shell::StrCmpLogicalW(left.as_ptr(), right.as_ptr())
                    };
                    order.cmp(&0).then_with(|| a.id.cmp(&b.id))
                });
                self.last = None;
                // Keep a tag when its twin disappears so a rescan can identify the remaining device.
                for dev in &d {
                    let id = dev.id.trim_end_matches('}');
                    let common = d
                        .iter()
                        .filter(|x| {
                            x.input == dev.input
                                && x.name.eq_ignore_ascii_case(&dev.name)
                                && x.id != dev.id
                        })
                        .map(|x| {
                            id.chars()
                                .rev()
                                .zip(x.id.trim_end_matches('}').chars().rev())
                                .take_while(|(a, b)| a == b)
                                .count()
                        })
                        .max();
                    if let Some(n) = common {
                        let start = id.char_indices().rev().nth(n.max(5)).map_or(0, |(i, _)| i);
                        self.tags.insert(dev.id.clone(), id[start..].to_owned());
                    }
                }
                self.devices = Some(d);
                self.changes += 1;
            }
            News::Shelf(list) => {
                self.shelf = Some(list);
                self.changes += 1;
            }
            News::Language(choice) => {
                self.look.language = choice;
                words::choose(choice);
                tray::language(choice);
                self.keep_look();
                self.changes += 1;
            }
            News::Refused(e) => {
                self.refused = Some(e);
                self.bright = None;
                self.shape_pending = None;
            }
            News::Exported(clip) => {
                if let Err(e) = self.drag.ready(clip) {
                    self.refused = Some(e.to_string());
                }
            }
            News::Ports(names) => {
                self.ports = names;
                self.ports.retain(|n| !n.is_empty());
                self.asking = false;
                self.changes += 1;
            }
            News::Cast(Some(found)) => self.meet(found),
            News::CastFailed => {
                self.casting = false;
                self.scan_failed = true;
                self.changes += 1;
            }
            News::Cast(None) => {
                self.casting = false;
                self.changes += 1;
            }
            News::Lost(e) => {
                self.lost = Some(e);
                self.trace.clear();
                moved = true;
            }
            News::Status(s) => {
                if self.side == Side::Voices
                    && (self.casting || self.arrivals.is_some())
                    && self.scan_tick.elapsed() >= Duration::from_millis(150)
                {
                    self.scan_tick = Instant::now();
                    self.scan_step = (self.scan_step + 1) % 3;
                    if self
                        .arrivals
                        .is_some_and(|(_, since)| since.elapsed() >= Duration::from_millis(750))
                    {
                        self.arrivals = None
                    }
                    self.changes += 1;
                }
                let covered = self.shown && tray::seen(WINDOW.load(Relaxed)) == 0;
                if covered != self.covered {
                    self.covered = covered;
                    self.watch();
                }
                self.lost = None;
                self.load.update(s.cpu_ms);
                if s.phase != Phase::Running || s.mute || s.input_peak > 1e-4 {
                    self.heard = Instant::now();
                }
                if (s.phase != Phase::Running || s.mute) && !self.trace.is_empty() {
                    self.trace.clear();
                    moved = true;
                }
                let moon = self.listen_in(&s);
                moved |= self.page == Page::Home && std::mem::replace(&mut self.moon, moon) != moon;
                let said = |s: &Status| {
                    (
                        s.caption.as_ref().map(|c| (c.now.clone(), c.lines.clone())),
                        s.speech.as_ref().map(|p| p.heard.clone()),
                    )
                };
                moved |=
                    self.page == Page::Home && self.status.as_deref().map(said) != Some(said(&s));
                if self.shape_pending == s.shaping.map(|c| (c, s.shaping_on)) {
                    self.shape_pending = None;
                }
                if self.bright == Some(s.brightness) {
                    self.bright = None;
                }
                if self.pace == s.speech.as_ref().map(|p| p.speed) {
                    self.pace = None;
                }
                if self.tune == s.tune.as_ref().map(|t| (t.key, t.octaves)) {
                    self.tune = None;
                }
                if self.status.as_deref().map(|s| self.calm(s)) != Some(self.calm(&s)) {
                    self.changes += 1;
                }
                self.status = Some(s);
                self.arrived();
            }
        }
        let muted = self.status.as_ref().is_some_and(|s| s.mute);
        tray::set(self.mark(), muted);
        if !self.greeted {
            self.greeted = true;
            let choice = matches!(self.phase(), Some(Phase::Unset | Phase::Failed));
            // At sign-in, stay in the notification area unless something needs a choice.
            if (!self.quiet || self.lost.is_some() || choice || self.page == Page::Restore)
                && let Some(post) = &self.post
            {
                post.wake().show_at(tray::home(WINDOW.load(Relaxed)));
            }
        }
        moved || self.face() != before
    }

    fn keep_look(&mut self) {
        let saved = serde_json::to_vec(&self.look)
            .map_err(io::Error::from)
            .and_then(|raw| fs::write(&self.look_path, raw));
        if let Err(e) = saved {
            self.refused = Some(e.to_string());
        }
    }
    fn act(&mut self, act: Act) -> Then {
        self.setup_hint = false;
        self.refused = None;
        self.copied = false;
        if !matches!(act, Act::Picture | Act::Quality(_)) {
            self.quality_open = false;
        }
        self.changes += 1;
        match act {
            Act::TonePage(i) => self.tone_page = i,
            Act::TonePreset(i) => self.preset(i),
            Act::Voice | Act::Original => self.send(Request::Sound {
                sound: if act == Act::Voice {
                    Sound::Voice
                } else {
                    Sound::Original
                },
            }),
            Act::Mute => self.send(Request::Mute { on: true }),
            Act::Deliver => self.send(Request::Mute { on: false }),
            Act::Start => self.send(Request::Start),
            Act::Stop => self.send(Request::Stop),
            Act::Revive => {
                let _ = self.asks.send(Ask::Revive);
            }
            Act::Picture => {
                self.quality_open = !self.quality_open;
                if self.quality_open {
                    let i = QUALITIES
                        .iter()
                        .position(|q| *q == self.tier())
                        .unwrap_or(0);
                    return Then::Focus(Act::Quality(i));
                }
            }
            Act::Quality(i) => {
                if self.quality_open
                    && let Some(&tier) = QUALITIES.get(i)
                {
                    self.quality_open = false;
                    self.look.stars = tier;
                    self.keep_look();
                    self.watch();
                    return Then::Focus(Act::Picture);
                }
            }
            Act::MoreRoles
            | Act::AcceptRoles
            | Act::Route
            | Act::InstallCable
            | Act::Sound(_)
            | Act::SignIn
            | Act::Guide(_)
            | Act::CopyDevice
            | Act::Finish
            | Act::RestoreRoles
            | Act::RescanRoles
            | Act::StartCable => return self.setup_act(act),
            Act::CableHelp => {
                self.refresh_setup();
                self.setup.from_outputs = true;
                self.page = Page::Cable;
                return Then::Focus(Act::Back);
            }
            Act::CableSite => {
                if !crate::clip::cable_guide() {
                    self.refused = Some(
                        tr(
                            "vb-audio.com/Cable/ を開けません",
                            "Could not open vb-audio.com/Cable/",
                        )
                        .into(),
                    );
                }
            }
            Act::RefreshDevices => {
                self.last = None;
                self.devices = None;
                self.send(Request::Devices);
                return Then::Focus(Act::Back);
            }
            Act::Choose => {
                self.wish = [None, None];
                self.devices = None;
                self.send(Request::Devices);
                self.page = Page::Inputs;
                return Then::Focus(Act::Back);
            }
            Act::Device(i) => {
                let input = self.page == Page::Inputs;
                let id = self.choices(input).get(i).map(|d| d.id.clone());
                self.wish[usize::from(!input)] = id;
            }
            Act::Back => {
                let from = self.page;
                if from == Page::Preferences {
                    self.page = Page::Home;
                    return Then::Focus(Act::Route);
                }
                if from == Page::Restore || (from == Page::Cable && !self.setup.from_outputs) {
                    self.page = Page::Preferences;
                    return Then::Focus(Act::Guide(0));
                }
                if from == Page::Cable {
                    self.page = Page::Outputs;
                    return Then::Focus(Act::CableHelp);
                }
                self.page = if from == Page::Outputs {
                    Page::Inputs
                } else {
                    Page::Home
                };
                return Then::Focus(match from {
                    Page::Outputs => Act::Next,
                    _ => Act::Route,
                });
            }
            Act::Next => {
                self.page = Page::Outputs;
                if self.phase() == Some(Phase::Unset)
                    && self.devices.is_some()
                    && !self.selected_device(true).is_some_and(standard_end)
                {
                    self.setup.from_outputs = true;
                    self.page = Page::Cable;
                    self.read_roles();
                }
                return Then::Focus(Act::Back);
            }
            Act::Begin => {
                if !self.ready(Act::Begin) {
                    return Then::Stay;
                }
                let id = |input| {
                    let at = self.chosen(input)?;
                    Some(self.choices(input).get(at)?.id.clone())
                };
                if let (Some(input), Some(output)) = (id(true), id(false)) {
                    self.send(Request::StartRoute { input, output });
                }
                self.page = Page::Home;
                return Then::Focus(Act::Mute);
            }
            _ => return self.act_on_map(act),
        }
        Then::Stay
    }
    /// Escape leaves one thing after another, from the outside in.
    fn escape(&mut self) -> Then {
        if self.quality_open {
            self.act(Act::Picture);
            return Then::Focus(Act::Picture);
        }
        if self.page != Page::Home {
            self.act(Act::Back)
        } else if self.extension.is_open() {
            self.act(Act::Up)
        } else {
            Then::Hide
        }
    }
    /// A row of a list: its place, how many there are, and the usual next step.
    fn row(&self, act: Act) -> Option<(usize, usize, Act)> {
        let input = self.page == Page::Inputs;
        let next = if input { Act::Next } else { Act::Begin };
        match act {
            Act::Device(i) => Some((i, self.choices(input).len(), next)),
            Act::Plugin(i) => Some((i, self.plugins().len(), Act::Show)),
            Act::File(i) => {
                let count = self.shelf.as_ref().map_or(0, |s| s.files.len());
                Some((i, count, Act::Put))
            }
            Act::Ear(i) => Some((i, self.places().len(), Act::Up)),
            Act::Speaker(i) => Some((i, self.voices().len(), Act::Try)),
            Act::Port(i) => Some((i, self.port_rows(), Act::Up)),
            _ => None,
        }
    }
    /// A second quick press on the same row does what the main button does.
    fn press(&mut self, act: Act) -> Then {
        let again = matches!(self.last, Some((a, at)) if a == act && at.elapsed() < DOUBLE);
        self.last = Some((act, Instant::now()));
        match self.row(act) {
            Some((_, _, Act::Begin))
                if matches!(
                    self.phase(),
                    Some(Phase::Running | Phase::Starting | Phase::Waiting)
                ) =>
            {
                self.act(act)
            }
            Some((_, _, next)) if again && self.ready(next) => {
                self.last = None;
                self.act(next)
            }
            _ => self.act(act),
        }
    }
    /// Whether the next step of a list can be taken.
    fn ready(&self, act: Act) -> bool {
        match act {
            Act::Next => self.chosen(true).is_some(),
            Act::Begin => {
                self.chosen(true).is_some() && self.chosen(false).is_some() && !self.cable_loop()
            }
            _ => self.ready_on_map(act),
        }
    }

    fn meters(&self) -> [String; 3] {
        let [audio, display] = match self.load.shares {
            Some(v) => v.map(percent),
            None => [
                tr("計測中", "measuring").into(),
                tr("計測中", "measuring").into(),
            ],
        };
        let latency = self
            .status
            .as_ref()
            .filter(|s| s.delay > 0)
            .map(|s| format!("{} ms", (s.delay as u64 + 24) / 48))
            .unwrap_or_else(|| "—".into());
        [audio, display, latency]
    }
    fn proof(&self) -> Option<String> {
        match self.load.proof {
            Some((time, cpu, at)) if at.elapsed() < Duration::from_secs(8) => Some(say!(
                "非表示 {}　GUIのCPU時間 {:.2} 秒",
                "Hidden {} · GUI CPU time {:.2} s",
                period(time),
                cpu.as_secs_f32()
            )),
            _ => None,
        }
    }
    fn paint_meters(&self, f: &mut Paper<'_>, b: Bounds, tip: Option<String>) {
        let rich = self.tier() == Tier::Rich;
        let plate = b.local(0., 563., b.w, 34.);
        let c = &mut f.canvas;
        if rich {
            c.rect_gradient(plate, 9., 0x070e21, 0x142338, 90., 1.);
        } else {
            c.rect(plate, 8., 0x0a1224, 0.);
        }
        c.rect_alpha(plate, 8., parts::BORDER, if rich { 0.85 } else { 0.55 }, 1.);
        if let Some(text) = tip {
            line(
                f,
                plate.local(4., 0., plate.w - 8., plate.h),
                &text,
                12.,
                TEXT,
                Align::Center,
            );
            return;
        }
        let labels = [
            tr("音声 CPU", "Audio CPU"),
            tr("表示 CPU", "GUI CPU"),
            tr("処理遅延", "DSP delay"),
        ];
        let values = self.meters();
        let width = plate.w / 3.;
        for (i, ink) in [KEPT, OTHER, 0xffd48a].into_iter().enumerate() {
            let cell = plate.local(width * i as f32, 0., width, plate.h);
            let c = &mut f.canvas;
            if i > 0 {
                c.line(
                    cell.x,
                    cell.y + 6.,
                    cell.x,
                    cell.bottom() - 6.,
                    1.,
                    parts::BORDER,
                    0.74,
                );
            }
            if rich {
                c.radial_gradient(cell.x + 10., cell.y + 17., 9., 9., ink, 0.18, ink, 0.);
            }
            c.rect(cell.local(9., 10., 2., 14.), 1., ink, 0.);
            line(
                f,
                cell.local(10., 1., width - 10., 14.),
                labels[i],
                11.,
                QUIET,
                Align::Center,
            );
            line(
                f,
                cell.local(10., 14., width - 10., 19.),
                &values[i],
                13.,
                ink,
                Align::Center,
            );
        }
    }
    /// Equal numbers mean an equal picture, apart from the moving voice.
    fn face(&self) -> u64 {
        let light = self.light() as u8;
        let tier = self.tier() as u8;
        let wide = self.extension.width().to_bits();
        hash((
            self.changes,
            self.headline(),
            self.meters(),
            self.proof(),
            self.quality_open,
            (light, tier, wide, self.said().is_some()),
        ))
    }
}
use undenoise_service::virtual_cable;
fn standard_end(d: &Device) -> bool {
    let name = d.name.trim();
    let prefix = if d.input {
        "CABLE Output"
    } else {
        "CABLE Input"
    };
    name.get(..prefix.len())
        .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
        && (name.len() == prefix.len() || name[prefix.len()..].trim_start().starts_with('('))
}
use unuit_shell::canvas::Surface;
fn hash(value: impl std::hash::Hash) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut h = DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}
/// The window's own column, and the constellation if it is open.
fn split(view: Bounds, extension: &WindowExtension) -> (Bounds, Option<Bounds>) {
    let (w, h) = (extension.width(), view.h);
    let column = |x, w| area(view.x + x, view.y, w, h);
    match extension.side() {
        Some(WindowSide::Left) => (column(w, view.w - w), Some(column(0., w))),
        Some(WindowSide::Right) => (column(0., view.w - w), Some(column(view.w - w, w))),
        None => (view, None),
    }
}
type Paper<'a> = Frame<'a, Act>;
/// The heading at the top of a column.
fn head(f: &mut Paper<'_>, b: Bounds, title: &str, detail: &str, align: Align) {
    line(f, b.local(0., 16., b.w, 28.), title, 20., TEXT, align);
    line(f, b.local(0., 46., b.w, 20.), detail, 13., QUIET, align);
}
impl View {
    /// Everything except the moving voice.
    fn background(&self, f: &mut Paper<'_>, home: Bounds) {
        star::night(&mut f.canvas, home, self.tier());
        star::edge(&mut f.canvas, home);
        if self.page == Page::Home {
            star::still(&mut f.canvas, Self::round(home), self.light(), self.tier());
        }
    }
    fn paint(&self, f: &mut Paper<'_>, home: Bounds, pane: Option<Bounds>) {
        let inner = home.local(MARGIN, 0., home.w - 2. * MARGIN, home.h);
        match self.page {
            Page::Home => self.paint_home(f, home, inner),
            _ => self.paint_devices(f, inner),
        }
        if let Some(b) = pane {
            self.paint_map(&mut f.inside(b), b);
        }
    }
    fn round(home: Bounds) -> Bounds {
        let x = (home.w - star::WIDTH) / 2.;
        home.local(x, STAR_TOP, star::WIDTH, star::HEIGHT)
    }
    /// Right below the round window.
    fn below(home: Bounds) -> Bounds {
        home.local(MARGIN, 392., home.w - 2. * MARGIN, 20.)
    }
    fn paint_home(&self, f: &mut Paper<'_>, home: Bounds, b: Bounds) {
        let (title, detail) = self.headline();
        head(f, b, title, &detail, Align::Center);
        if let Some(share) = self.remembered() {
            star::memory(&mut f.canvas, Self::round(home), share);
        }
        if self.caption_preview() {
            let area = Self::below(home);
            self.tier().button(
                f,
                Act::CaptionGuide,
                area.local(area.w - 94., -4., 94., 28.),
                tr("字幕連携 ›", "OBS / API ›"),
                Face::Quiet,
                true,
            );
        } else if self.said().is_none() {
            self.paint_key(f, Self::below(home));
        }

        let known = self.phase().is_some();
        let original = self.original();
        let row = b.local(0., 418., b.w, LOW);
        if self.quality_open {
            for (i, cell) in parts::parts::<4>(row).into_iter().enumerate() {
                let tier = QUALITIES[i];
                self.tier().button(
                    f,
                    Act::Quality(i),
                    cell,
                    tier.name(),
                    if tier == self.tier() {
                        Face::Selected
                    } else {
                        Face::Plain
                    },
                    true,
                );
            }
        } else {
            let [voice, raw] = parts::parts(row);
            let mark = |on: bool, name| {
                format!(
                    "{} {name}",
                    if !on {
                        "○"
                    } else if self.tier() == Tier::Rich {
                        "✦"
                    } else {
                        "●"
                    }
                )
            };
            let plain = Face::Plain;
            self.tier().button(
                f,
                Act::Voice,
                voice,
                &mark(!original, tr("雑音除去 ON", "Denoise on")),
                if original { plain } else { Face::Selected },
                known,
            );
            self.tier().button(
                f,
                Act::Original,
                raw,
                &mark(original, tr("雑音除去 OFF", "Denoise off")),
                if original { Face::Selected } else { plain },
                known,
            );
        }
        let (main, label) = self.main();
        let ready = self.lost.is_some() || !matches!(self.phase(), None | Some(Phase::Stopping));
        // Gold marks the one action that makes the voice arrive.
        let look = if main == Act::Mute {
            Face::Mute
        } else {
            Face::Gold
        };
        self.tier()
            .button(f, main, b.local(0., 464., b.w, HIGH), label, look, ready);

        let running = matches!(
            self.phase(),
            Some(Phase::Starting | Phase::Running | Phase::Waiting)
        );
        let plain = Face::Plain;
        let picture = format!(
            "{} {}",
            self.tier().name(),
            if self.quality_open { "▼" } else { "▲" }
        );
        // Leave an inert gutter after Stop. No label or state changes these hit areas.
        let row = |x, w| b.local(x, 518., w, LOW);
        self.tier().button(
            f,
            Act::Stop,
            row(0., 62.),
            tr("■ 停止", "■ Stop"),
            Face::Stop,
            running,
        );
        f.canvas.line(
            b.x + 72.,
            b.y + 525.,
            b.x + 72.,
            b.y + 549.,
            1.,
            parts::BORDER,
            0.8,
        );
        self.tier().button(
            f,
            Act::Open,
            row(82., 90.),
            self.door(),
            plain,
            known || self.extension.is_open(),
        );
        self.tier().button(
            f,
            Act::Route,
            row(178., 66.),
            tr("設定", "Settings"),
            plain,
            known,
        );
        self.tier().button(
            f,
            Act::Picture,
            row(250., b.w - 250.),
            &picture,
            Face::Quiet,
            true,
        );

        let actions = [main, Act::Stop, Act::Open, Act::Route, Act::Picture];
        let target = actions
            .into_iter()
            .find(|a| f.hot(*a))
            .or_else(|| actions.into_iter().find(|a| f.focused(*a)));
        let hint: String = match target {
            Some(Act::Stop) if running => tr(
                "音声処理を停止します。再開は「開始」",
                "Stops processing. Press Start to resume.",
            )
            .into(),
            Some(Act::Mute) => tr(
                "機器をつないだまま送信を止めます",
                "Mute without disconnecting devices.",
            )
            .into(),
            Some(Act::Deliver) => tr(
                "ミュートを解除して送信を再開します",
                "Unmute and resume sending.",
            )
            .into(),
            Some(Act::Open) if self.extension.is_open() => {
                tr("声の星座を閉じます", "Hide the constellation.").into()
            }
            Some(Act::Open) => tr("声の星座で機能を選びます", "Open the constellation.").into(),
            Some(Act::Route) => tr(
                "マイク・接続方法・自動起動",
                "Devices, connections and startup",
            )
            .into(),
            _ if self.quality_open => tr(
                "描画品質を選択　音声には影響しません",
                "Select a visual quality. Audio is unaffected.",
            )
            .into(),
            Some(Act::Picture) => tr(
                "描画品質を選択　非表示時は描画を停止",
                "Visual quality · Rendering stops when hidden",
            )
            .into(),
            _ => self.proof().unwrap_or_default(),
        };
        self.paint_meters(f, b, (!hint.is_empty()).then_some(hint));
    }
    /// Shapes repeat the drawing, so color is not the only key.
    fn paint_key(&self, f: &mut Paper<'_>, b: Bounds) {
        let y = b.y + b.h / 2.;
        let ink = if self.replaced() { OTHER } else { KEPT };
        f.canvas.line(b.x + 28., y, b.x + 48., y, 2., ink, 1.);
        f.canvas.circle(b.x + 230., y, 3., GOLD, 1., 0.);
        let removed = self.shows_removed();
        let kept = if self.replaced() {
            tr("別の声", "Other voice")
        } else if self.original() {
            tr("元の音", "Original")
        } else if removed {
            tr("残した声", "Kept voice")
        } else {
            tr("届ける声", "Sent voice")
        };
        let mut words = vec![(54., kept), (238., tr("声の高さ", "Pitch"))];
        if removed {
            for i in 0..4 {
                let x = b.x + 126. + i as f32 * 6.;
                f.canvas.circle(x, y, 1.3, REMOVED, 1., 0.);
            }
            words.push((152., tr("消した音", "Removed")));
        }
        for (x, t) in words {
            line(f, b.local(x, 0., 90., b.h), t, 12., QUIET, Align::Start);
        }
    }
    fn device_label(&self, d: &Device) -> String {
        self.tagged(&d.id, &d.name)
    }
    fn tagged(&self, id: &str, name: &str) -> String {
        match self.tags.get(id) {
            Some(tag) => format!("[{tag}]  {name}"),
            None => name.to_owned(),
        }
    }
    fn selected_device(&self, input: bool) -> Option<&Device> {
        self.choices(input).get(self.chosen(input)?).copied()
    }
    fn cable_loop(&self) -> bool {
        [true, false].into_iter().all(|input| {
            let expected = if input {
                "CABLE Output (VB-Audio Virtual Cable)"
            } else {
                "CABLE Input (VB-Audio Virtual Cable)"
            };
            self.selected_device(input)
                .is_some_and(|d| d.name.eq_ignore_ascii_case(expected))
                && self
                    .choices(input)
                    .iter()
                    .filter(|d| d.name.eq_ignore_ascii_case(expected))
                    .count()
                    == 1
        })
    }
    fn cable_state(&self) -> &'static str {
        let Some(ds) = self.devices.as_ref() else {
            return tr("機器を確認中…", "Checking devices…");
        };
        let found = |input| ds.iter().any(|d| d.input == input && standard_end(d));
        match (found(false), found(true)) {
            (true, true) => tr(
                "CABLE Input と Output が見つかりました",
                "CABLE Input and Output found",
            ),
            (true, false) => tr("CABLE Output が見つかりません", "CABLE Output not found"),
            (false, true) => tr("CABLE Input が見つかりません", "CABLE Input not found"),
            _ => tr(
                "標準の VB-CABLE 名が見つかりません",
                "Standard VB-CABLE names not found",
            ),
        }
    }
    fn paint_devices(&self, f: &mut Paper<'_>, b: Bounds) {
        let input = self.page == Page::Inputs;
        let (title, detail) = if self.page == Page::Preferences {
            (
                tr("設定", "Settings"),
                tr("音声機器と自動起動", "Audio devices and startup"),
            )
        } else if self.page == Page::Restore {
            (
                tr("Windows の音声設定", "Windows audio settings"),
                tr("導入前の設定と比較", "Compared with your previous defaults"),
            )
        } else if self.page == Page::Cable {
            (
                tr("通話・配信のマイク設定", "Microphone for calls and streams"),
                self.cable_state(),
            )
        } else if input {
            (
                tr("1 / 2　マイクを選ぶ", "1 / 2　Choose your microphone"),
                tr("声を拾う機器", "The device that picks up your voice"),
            )
        } else {
            (
                tr("2 / 2　声の出口を選ぶ", "2 / 2　Choose the output"),
                tr(
                    "通話アプリへ渡す仮想ケーブル",
                    "The virtual cable to your call app",
                ),
            )
        };
        let active = self
            .status
            .as_ref()
            .filter(|s| matches!(s.phase, Phase::Running | Phase::Starting | Phase::Waiting));
        let detail = if active.is_some() && matches!(self.page, Page::Inputs | Page::Outputs) {
            tr("変更候補（未適用）", "Proposed devices · not applied")
        } else {
            detail
        };
        head(f, b, title, detail, Align::Center);
        let list = self.choices(input);
        let rows: Vec<_> = list
            .iter()
            .map(|d| Line {
                text: self.device_label(d),
                quiet: false,
            })
            .collect();
        // The buttons and notes follow the list, which is as tall as its rows.
        let mut y = STAR_TOP;
        if let Some(s) = active {
            let output = s
                .route
                .as_ref()
                .map(|r| {
                    let d = if input { &r.input } else { &r.output };
                    self.tagged(&d.id, &d.name)
                })
                .unwrap_or_default();
            let state = if self.lost.is_some() {
                tr("状態不明", "Unknown")
            } else if s.mute {
                tr("ミュート中", "Muted")
            } else if s.delivering {
                tr("送信中", "Sending")
            } else {
                tr("送信待機中", "Pending")
            };
            line(
                f,
                b.local(0., y, b.w, 24.),
                &format!("{state}  ·  {output}"),
                15.,
                TEXT,
                Align::Start,
            );
            y += 26.;
            self.tier().button(
                f,
                Act::Mute,
                b.local(0., y, b.w, LOW),
                tr("ミュート", "Mute"),
                Face::Mute,
                !s.mute && self.lost.is_none(),
            );
            y += LOW + GAP;
        }
        if matches!(self.page, Page::Cable | Page::Preferences | Page::Restore) {
            return self.paint_setup(f, b, y);
        }
        if !rows.is_empty() {
            let h = rows.len().min(DEVICE_ROWS) as f32 * ROW + 6.;
            let at = b.local(0., y, b.w, h);
            let chosen = self.chosen(input);
            self.tier()
                .list(f, Act::Devices, at, &rows, chosen, Act::Device, 0.);
            y += h + GAP;
        }
        let [back, go] = parts::parts(b.local(0., y, b.w, LOW));
        let (act, label) = if input {
            (Act::Next, tr("次へ", "Next"))
        } else if active.is_some() {
            (Act::Begin, tr("切り替える", "Switch devices"))
        } else {
            (Act::Begin, tr("これで始める", "Start with these"))
        };
        self.tier()
            .button(f, Act::Back, back, tr("戻る", "Back"), Face::Plain, true);
        self.tier()
            .button(f, act, go, label, Face::Gold, self.ready(act));
        y += LOW + GAP;
        let (refresh, help) = if input {
            (b.local(0., y, b.w, LOW), None)
        } else {
            let [a, c] = parts::parts(b.local(0., y, b.w, LOW));
            (a, Some(c))
        };
        self.tier().button(
            f,
            Act::RefreshDevices,
            refresh,
            tr("機器を再検索", "Rescan devices"),
            Face::Plain,
            true,
        );
        if let Some(at) = help {
            self.tier().button(
                f,
                Act::CableHelp,
                at,
                tr("通話・配信の設定", "Call setup"),
                if self.devices.is_some()
                    && !list.iter().any(|d| standard_end(d))
                    && self.chosen(false).is_none()
                {
                    Face::Gold
                } else {
                    Face::Plain
                },
                true,
            );
        }
        y += LOW + GAP;
        let selected = self.selected_device(input);
        if let Some(d) = selected {
            let name = say!("選択候補　{}", "Selected: {}", self.device_label(d));
            line(f, b.local(0., y, b.w, 24.), &name, 14., TEXT, Align::Start);
            y += 26.;
        }
        let note = if let Some(e) = self.refused.as_deref() {
            e
        } else if self.devices.is_none() {
            self.cable_state()
        } else if input && rows.is_empty() {
            tr(
                "マイクを接続して再検索してください。",
                "Connect a microphone, then rescan.",
            )
        } else if list.iter().any(|d| self.tags.contains_key(&d.id)) && selected.is_none() {
            tr(
                "同名機器は [番号] で区別します。未使用の機器を外して再検索し、残る番号を確認します。",
                "Matching names have tags. Unplug an unused device and rescan to identify the other.",
            )
        } else if input {
            tr(
                "声を拾うマイクを選びます。CABLE Output は通話・配信アプリ側で選びます。",
                "Select your physical mic. Choose CABLE Output in your call or streaming app.",
            )
        } else if self.chosen(true).is_none() {
            tr(
                "選んだマイクが見つかりません。戻って選び直してください。",
                "Microphone missing. Go back and select it again.",
            )
        } else if self.cable_loop() {
            tr(
                "同じケーブルに音が戻ります。戻ってマイクを選び直してください。",
                "Feedback loop. Go back and select a microphone.",
            )
        } else if selected.is_some_and(|d| !virtual_cable(&d.name)) {
            tr(
                "スピーカーから自分の声が出るとハウリングすることがあります。通話用には「通話・配信の設定」を確認してください。",
                "Speakers can cause feedback. For calls, see Call setup.",
            )
        } else if self
            .devices
            .iter()
            .flatten()
            .any(|d| d.input && standard_end(d))
            && list.iter().any(|d| standard_end(d))
            && selected.is_none_or(standard_end)
        {
            tr(
                "ここで CABLE Input、Discord や OBS のマイクに CABLE Output を選び、話してメーターを確認します。",
                "Select CABLE Input here and CABLE Output as your mic in Discord or OBS. Speak and check the meter.",
            )
        } else if selected.is_some_and(|d| !standard_end(d)) {
            tr(
                "仮想ケーブルなら、通話・配信アプリで反対側を選びます。スピーカーへの出力はハウリングに注意してください。",
                "For a virtual cable, select its other end in your app. Speakers can cause feedback.",
            )
        } else {
            self.cable_state()
        };
        prose(f, b.local(0., y, b.w, 84.), note);
    }

    fn follow(&mut self, then: Then, by_key: bool, cx: &mut Cx<'_, Act>) {
        match then {
            Then::Stay => {}
            Then::Hide => cx.hide(),
            // Only the keyboard needs a new place. A mouse would leave a ring behind.
            Then::Focus(act) => cx.stage.set_focus(by_key.then_some(act)),
        }
        cx.redraw();
    }
    fn fail(&mut self, e: impl Into<Box<dyn std::error::Error>>, cx: &mut Cx<'_, Act>) {
        self.failure = Some(e.into());
        cx.exit();
    }
}
impl Screen for View {
    type Act = Act;
    type Message = News;
    fn draw(&mut self, f: &mut Paper<'_>) {
        let (home, pane) = split(f.clip(), &self.extension);
        let face = self.face();
        let (w, h, _) = f.canvas.geometry();
        match &self.kept {
            Some(k)
                if self.target_edit.is_none()
                    && k.face == face
                    && k.pixels.len() == w * h
                    && f.fits(&k.record) =>
            {
                if let Ok(picture) = Rgb::new(&k.pixels, w, h, w) {
                    f.canvas.blit_pixels(picture, [0, 0]);
                }
                f.replay(&k.record);
            }
            _ => {
                let geometry = f.canvas.geometry();
                let light = (self.page == Page::Home).then(|| self.light());
                let tier = self.tier();
                if let Some(back) = &self.backdrop
                    && back.geometry == geometry
                    && back.home == home
                    && back.light == light
                    && back.tier == tier
                    && let Ok(image) = Rgb::new(&back.pixels, w, h, w)
                {
                    f.canvas.blit_pixels(image, [0, 0]);
                } else {
                    self.background(f, home);
                    let mut pixels = self.backdrop.take().map(|b| b.pixels).unwrap_or_default();
                    pixels.clear();
                    pixels.extend_from_slice(&f.canvas.pixels().0[..w * h]);
                    self.backdrop = Some(Backdrop {
                        geometry,
                        home,
                        light,
                        tier,
                        pixels,
                    });
                }
                let ((), record) = f.record(|f| self.paint(f, home, pane));
                let mut pixels = self.kept.take().map(|k| k.pixels).unwrap_or_default();
                pixels.clear();
                pixels.extend_from_slice(&f.canvas.pixels().0[..w * h]);
                self.kept = Some(Kept {
                    face,
                    record,
                    pixels,
                });
            }
        }
        self.drag.area = f
            .place(Act::DragTune)
            .filter(|_| self.sung().is_some_and(|t| t.count > 0));
        if self.page == Page::Home {
            let (tier, removed) = (self.tier(), self.shows_removed());
            let ink = if self.replaced() { OTHER } else { KEPT };
            let (trace, trail) = (&self.trace, &mut self.trail);
            star::live(
                &mut f.canvas,
                Self::round(home),
                trace,
                trail,
                tier,
                removed,
                ink,
            );
            star::melody(&mut f.canvas, Self::round(home), &self.melody());
            if let Some(t) = self.sung().filter(|t| t.on)
                && let Some(note) = t
                    .shown
                    .last()
                    .filter(|n| n.end.is_none_or(|e| t.clock.saturating_sub(e) < 35))
            {
                let chip = Self::round(home).local(130., 63., 72., 31.);
                f.canvas.rect_alpha(chip, 15., 0x09142b, 0.94, 0.);
                f.canvas.rect_alpha(chip, 15., GOLD, 0.75, 1.);
                line(
                    f,
                    chip,
                    &map::pitch(note.key),
                    19.,
                    if note.end.is_none() { GOLD } else { QUIET },
                    Align::Center,
                );
            }
            if let Some(words) = self.said() {
                let b = Self::below(home);
                if self.caption_preview() {
                    line(
                        f,
                        b.local(0., 0., b.w - 100., b.h),
                        &map::tail(&words, 15.),
                        14.,
                        TEXT,
                        Align::Start,
                    );
                } else {
                    line(f, b, &words, 14., TEXT, Align::Center);
                }
            } else if self.caption_preview() {
                let b = Self::below(home);
                line(
                    f,
                    b.local(0., 0., b.w - 100., b.h),
                    tr("字幕プレビュー", "Caption preview"),
                    13.,
                    parts::BORDER,
                    Align::Start,
                );
            }
            if let Some(vowels) = self.mouth() {
                star::lips(&mut f.canvas, Self::round(home), vowels);
            }
            if self.guest_lives() {
                star::moon(&mut f.canvas, Self::round(home), self.moon as f32 / 8.);
            }
        }
    }
    fn signal(&mut self, signal: Signal<Act>, cx: &mut Cx<'_, Act>) {
        let by_key = cx.stage.focus().is_some() && self.keyboard;
        let then = match signal {
            Signal::Edited {
                act: Act::TargetKey,
                text,
            } => {
                if let Some((_, key)) = &mut self.target_edit {
                    *key = text;
                }
                self.changes += 1;
                Then::Stay
            }
            Signal::Done {
                act: Act::TargetKey,
                by: unuit_ui::stage::Ending::Escape,
                ..
            } => self.act(Act::CancelTarget),
            Signal::Rejected(Act::TargetKey) => {
                self.refused =
                    Some(tr("キーは1行で入力してください", "Enter a single line").into());
                self.changes += 1;
                Then::Stay
            }
            Signal::Press(act) => self.press(act),
            Signal::Escape => self.escape(),
            Signal::Slide(Act::Shape(i), to) => {
                self.adjust(i, Some(to), 0.);
                Then::Stay
            }
            Signal::Nudge(Act::Shape(i), way) => {
                self.adjust(i, None, way);
                Then::Stay
            }
            Signal::Slide(Act::Bright, to) => {
                self.quick(Some(to), 0.);
                Then::Stay
            }
            Signal::Nudge(Act::Bright, way) => {
                self.quick(None, way);
                Then::Stay
            }
            Signal::Slide(Act::Pace, to) => {
                self.slide_pace(to);
                Then::Stay
            }
            Signal::Nudge(Act::Pace, way) => {
                self.nudge_pace(way);
                Then::Stay
            }
            Signal::Slide(act @ (Act::Octave | Act::Root), to) => {
                self.slide_tune(act, to);
                Then::Stay
            }
            Signal::Nudge(act @ (Act::Octave | Act::Root), way) => {
                self.nudge_tune(act, way);
                Then::Stay
            }
            Signal::Slide(Act::Wave, to) => {
                self.seek = Some(to.clamp(0., 1.));
                self.changes += 1;
                Then::Stay
            }
            Signal::SlideEnd(Act::Wave) => {
                self.drop_needle();
                Then::Stay
            }
            Signal::Nudge(Act::Wave, way) => {
                self.skip(way);
                Then::Stay
            }
            Signal::SlideEnd(Act::Bright) => {
                self.keep_look();
                Then::Stay
            }
            _ => Then::Stay,
        };
        self.follow(then, by_key, cx);
    }
    fn message(&mut self, news: News, cx: &mut Cx<'_, Act>) {
        if matches!(news, News::Quit) {
            return cx.exit();
        }
        if self.news(news) {
            cx.redraw();
        }
    }
    /// Arrows choose in a list, and Enter on the chosen row goes on.
    fn event(&mut self, event: &WindowEvent, cx: &mut Cx<'_, Act>) -> bool {
        if self.drag.event(
            event,
            cx.window().map_or(1., |w| w.scale_factor()),
            &self.asks,
            &mut self.refused,
        ) {
            return true;
        }
        let key = match event {
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state.is_pressed() => event,
            WindowEvent::MouseInput { .. } => {
                self.keyboard = false;
                return false;
            }
            _ => return false,
        };
        self.keyboard = true;
        if cx.stage.editing().is_some() {
            return false;
        }
        let Some(at) = cx.stage.focus() else {
            return false;
        };
        let Some((i, count, next)) = self.row(at) else {
            return false;
        };
        let to = match key.logical_key {
            Key::Named(NamedKey::ArrowUp) => i.saturating_sub(1),
            Key::Named(NamedKey::ArrowDown) => (i + 1).min(count.saturating_sub(1)),
            Key::Named(NamedKey::Enter) if !key.repeat && self.ready(next) => {
                let then = self.act(next);
                self.follow(then, true, cx);
                return true;
            }
            _ => return false,
        };
        let (region, act, rows) = match at {
            Act::Device(_) => (Act::Devices, Act::Device(to), DEVICE_ROWS),
            Act::Plugin(_) => (Act::Plugins, Act::Plugin(to), map::MOST),
            Act::Ear(_) => (Act::EarRows, Act::Ear(to), self.ear_rows()),
            Act::Speaker(_) => (Act::Cast, Act::Speaker(to), map::CAST_ROWS),
            Act::Port(_) => (Act::PortRows, Act::Port(to), map::PORT_ROWS),
            _ => (Act::Files, Act::File(to), map::FILE_ROWS),
        };
        self.act(act);
        cx.stage.set_focus(Some(act));
        let (top, seen) = (to as f32 * ROW, cx.stage.scroll(region).offset());
        let most = (rows - 1) as f32 * ROW;
        cx.stage
            .scroll_to(region, seen.clamp((top - most).max(0.), top));
        cx.redraw();
        true
    }
    fn shown(&mut self, shown: bool, cx: &mut Cx<'_, Act>) {
        if let Some((launch, asks)) = self.link.take()
            && let Err(e) = self.opened(launch, asks)
        {
            self.fail(e, cx);
        }
        self.visibility(shown);
    }
    /// Closing keeps the sound and leaves the icon. An update needs a true end.
    fn close(&mut self, cx: &mut Cx<'_, Act>) {
        if tray::update_waits() {
            let _ = self.asks.send(Ask::Quit);
        } else {
            cx.hide();
        }
    }
}

struct Args {
    launch: Launch,
    /// Started by Windows, not by the person.
    quiet: bool,
    look: PathBuf,
}
fn args(list: impl Iterator<Item = OsString>) -> native::Result<Args> {
    const USAGE: &str =
        "undenoise-desktop [--quiet] [--pipe NAME] [--settings FILE] [ABSOLUTE_PATH_TO_PROCESSOR]";
    let (mut pipe, mut settings, mut processor, mut quiet) = (None, None, None, false);
    let mut list = list;
    while let Some(a) = list.next() {
        if a == signin::QUIET {
            quiet = true;
        } else if a == "--pipe" {
            pipe = Some(
                list.next()
                    .and_then(|n| n.into_string().ok())
                    .ok_or(USAGE)?,
            );
        } else if a == "--settings" {
            settings = Some(PathBuf::from(list.next().ok_or(USAGE)?));
        } else if processor.is_none() && Path::new(&a).is_absolute() {
            processor = Some(a);
        } else {
            return Err(USAGE.into());
        }
    }
    // A person who left the sound running expects it back after a restart.
    let mut args: Vec<OsString> = vec!["serve".into(), "--resume".into()];
    if let Some(p) = processor {
        args.extend(["--processor".into(), p]);
    }
    if let Some(s) = &settings {
        args.extend(["--settings".into(), s.into()]);
    }
    let name = match pipe {
        Some(p) => {
            args.extend(["--pipe".into(), (&p).into()]);
            format!(r"\\.\pipe\{p}")
        }
        None => default_pipe()?,
    };
    let look = match settings {
        Some(s) => s,
        None => default_path()?,
    };
    Ok(Args {
        quiet,
        launch: Launch { pipe: name, args },
        look: look.with_extension("window.json"),
    })
}

pub fn run() -> native::Result<()> {
    // The choice is not read yet, so that a broken install touches no settings.
    words::choose(None);
    undenoise_service::whole_install().map_err(|e| match e.kind() {
        io::ErrorKind::Interrupted => io::Error::other(tr(
            "更新が途中で止まっている。UNPackageManager を開いて復旧してから、もう一度始める。",
            "An update was interrupted. Open UNPackageManager to recover, then start again.",
        )),
        _ => e,
    })?;
    // A trial with its own pipe or settings is not what should start at sign-in.
    let usual = std::env::args_os().skip(1).all(|a| a == signin::QUIET);
    let args = args(std::env::args_os().skip(1))?;
    let tray_name = format!("UNDeNoise.{}", hash(&args.launch.pipe));
    if tray::hand_over(&tray_name) {
        return Ok(());
    }
    if let Some(dir) = args.look.parent() {
        fs::create_dir_all(dir)?;
    }
    if usual {
        tray::offer_sign_in(signin::SignIn::new()?);
    }
    let (asks, link) = mpsc::channel();
    let extension = WindowExtension::new();
    let mut options = Options::new("U.N. DeNoise", WIDTH as u32)
        .extension(extension.clone())
        .try_on_window_created(|w| {
            if let RawWindowHandle::Win32(h) = w.window_handle()?.as_raw() {
                WINDOW.store(h.hwnd.get(), Relaxed);
                tray::dress(h.hwnd.get(), NIGHT, TEXT);
                widen::attach(h.hwnd.get(), NIGHT);
                fit::attach(h.hwnd.get(), HEIGHT as u32);
            }
            Ok(())
        });
    options.background = NIGHT;
    options.attributes = options
        .attributes
        .with_visible(false)
        .with_inner_size(LogicalSize::new(WIDTH, HEIGHT))
        // Minimizing would add a second way to be away.
        .with_enabled_buttons(WindowButtons::CLOSE)
        .with_resizable(false);
    let look = load_look(&args.look);
    words::choose(look.language);
    tray::language(look.language);
    let view = native::run_screen(options, &mut Fonts::system()?, |post| View {
        post: Some(post),
        link: Some((args.launch, link)),
        tray_name,
        page: if args.look.with_extension("cable.json").exists() {
            Page::Restore
        } else {
            Page::Home
        },
        setup: setup::Setup::load(&args.look),
        quiet: args.quiet,
        ..View::new(asks, look, args.look, extension)
    })?;
    view.failure.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use undenoise_service::{Endpoint, Guest, Problem, Route};
    use unuit_shell::{Stage, canvas::Canvas};

    pub const PANE_AT: Bounds = Bounds {
        x: 0.,
        y: 0.,
        w: PANE,
        h: HEIGHT,
    };
    pub fn view() -> (View, Receiver<Ask>) {
        let (asks, link) = mpsc::channel();
        let look = Look {
            stars: Tier::Rich,
            bright: usual(),
            language: None,
        };
        // An empty path cannot be written, so nothing is left behind.
        let view = View {
            greeted: true,
            shown: true,
            ..View::new(asks, look, PathBuf::new(), WindowExtension::new())
        };
        (view, link)
    }
    pub fn asked(asks: &Receiver<Ask>) -> Request {
        match asks.try_recv() {
            Ok(Ask::Do(request)) => request,
            _ => panic!("no request"),
        }
    }
    /// Draw the window with the constellation at its left, and list what can be pressed.
    pub fn parts_of(v: &View) -> Vec<(Act, Bounds)> {
        let mut acts = vec![
            Act::InstallCable,
            Act::Guide(0),
            Act::StartCable,
            Act::SignIn,
            Act::Sound(true),
            Act::RestoreRoles,
            Act::AcceptRoles,
            Act::CopyDevice,
            Act::Finish,
            Act::RescanRoles,
            Act::MoreRoles,
            Act::Quality(0),
            Act::Quality(1),
            Act::Quality(2),
            Act::Quality(3),
            Act::Voice,
            Act::Original,
            Act::Mute,
            Act::Deliver,
            Act::Start,
            Act::Stop,
            Act::Choose,
            Act::Route,
            Act::Revive,
            Act::Picture,
            Act::Open,
            Act::Devices,
            Act::Back,
            Act::Next,
            Act::Begin,
            Act::Up,
            Act::Bright,
            Act::Plugins,
            Act::Show,
            Act::Retry,
            Act::Earlier,
            Act::Later,
            Act::Remove,
            Act::Restore,
            Act::Add,
            Act::Files,
            Act::Browse,
            Act::Put,
            Act::Wave,
            Act::Hear,
            Act::Fresh,
            Act::Sent,
            Act::Input,
            Act::Ears,
            Act::EarRows,
            Act::From,
            Act::To,
            Act::Clean,
            Act::Pass,
            Act::Begun,
            Act::Leave,
            Act::FollowVoice,
            Act::By(Engine::Light),
            Act::By(Engine::Exact),
            Act::By(Engine::ExactEnglish),
            Act::Write,
            Act::Fetch,
            Act::Hush,
            Act::CaptionGuide,
            Act::Target(CaptionTarget::Obs),
            Act::Target(CaptionTarget::Http),
            Act::Target(CaptionTarget::Socket),
            Act::Copy,
            Act::Speak,
            Act::Own,
            Act::Rescan,
            Act::ContinueVoice,
            Act::Try,
            Act::PlaySample,
            Act::Pace,
            Act::Voices,
            Act::Cast,
            Act::Mend,
            Act::Guard,
            Act::Hum,
            Act::Keep,
            Act::Mouth,
            Act::Rest,
            Act::Forget,
            Act::AllNotes,
            Act::Major,
            Act::Minor,
            Act::Octave,
            Act::Root,
            Act::Ports,
            Act::PortRows,
        ];
        for s in map::STARS {
            acts.extend([Act::Star(s), Act::Turn(s)]);
        }
        for i in 0..map::MOST {
            acts.extend([
                Act::Plugin(i),
                Act::Switch(i),
                Act::File(i),
                Act::Device(i),
                Act::Ear(i),
                Act::Speaker(i),
                Act::Port(i),
            ]);
        }
        let mut fonts = Fonts::system().unwrap();
        let wide = PANE + WIDTH;
        let mut pixels = vec![0; (wide * HEIGHT) as usize];
        let mut canvas = Canvas::new(&mut pixels, wide as usize, 1., &mut fonts).unwrap();
        let mut found = vec![];
        Stage::new().paint(&mut canvas, |f| {
            v.background(f, area(PANE, 0., WIDTH, HEIGHT));
            v.paint(f, area(PANE, 0., WIDTH, HEIGHT), Some(PANE_AT));
            found.extend(acts.iter().filter_map(|&a| Some((a, f.place(a)?))));
        });
        found
    }
    pub fn at(v: &View, act: Act) -> Option<Bounds> {
        parts_of(v).into_iter().find(|p| p.0 == act).map(|p| p.1)
    }
    pub fn status(phase: Phase, mute: bool) -> Box<Status> {
        let end = |id: &str| Endpoint {
            id: id.into(),
            name: format!("{id} name"),
        };
        Box::new(Status {
            input_mode: "wasapi".into(),
            phase,
            problem: matches!(phase, Phase::Waiting | Phase::Failed).then(|| Problem {
                reason: Reason::DeviceMissing,
                detail: "mic name".into(),
            }),
            route: (phase != Phase::Unset).then(|| Route {
                input: end("mic"),
                output: end("cable"),
            }),
            sound: Sound::Voice,
            mute,
            delivering: phase == Phase::Running && !mute,
            input_peak: 0.1,
            output_peak: 0.1,
            queued: Some([240, 720]),
            output_refills: 0,
            input_gaps: 0,
            reconnects: 0,
            cpu_ms: 1,
            delay: 2400,
            settings_error: None,
            brightness: 0,
            shaping: None,
            shaping_on: false,
            plugins: vec![],
            plugins_on: true,
            removed_plugin: None,
            replay: Default::default(),
            guest: Some(Guest {
                phase: Phase::Unset,
                problem: None,
                route: None,
                clean: true,
                peak: 0.,
                refills: 0,
                gaps: 0,
            }),
            caption: None,
            speech: None,
            tune: None,
            avatar: None,
        })
    }
    const PHASES: [Phase; 7] = [
        Phase::Unset,
        Phase::Stopped,
        Phase::Starting,
        Phase::Running,
        Phase::Waiting,
        Phase::Stopping,
        Phase::Failed,
    ];

    #[test]
    fn every_state_has_a_window_and_only_delivery_claims_delivery() {
        let (mut v, _asks) = view();
        assert!(at(&v, Act::Mute).is_none());
        for phase in PHASES {
            for mute in [false, true] {
                v.status = Some(status(phase, mute));
                let live = phase == Phase::Running && !mute;
                let head = v.headline().0;
                assert_eq!(head.contains("送信中"), live, "{phase:?} {mute}");
                assert_eq!(v.mark() == Mark::Live, live);
                // Exactly one main action, usable unless a stop is pending.
                let parts = parts_of(&v);
                let has = |a| parts.iter().any(|p| p.0 == a);
                let mains = [
                    Act::Mute,
                    Act::Deliver,
                    Act::Start,
                    Act::Choose,
                    Act::Revive,
                ];
                let count = mains.into_iter().filter(|&a| has(a)).count();
                assert_eq!(count, usize::from(phase != Phase::Stopping));
                assert!(phase == Phase::Stopping || has(v.main().0));
                let running = matches!(phase, Phase::Starting | Phase::Running | Phase::Waiting);
                assert_eq!(has(Act::Stop), running);
                assert!(parts.iter().all(|p| p.1.bottom() <= 561.));
            }
        }
        v.lost = Some("gone".into());
        assert!(at(&v, Act::Revive).is_some());
        assert!(!v.headline().0.contains("送信中"));
        assert_eq!(v.mark(), Mark::Alert);
    }
    #[test]
    fn quality_menu_is_explicit_and_escape_does_not_change_it() {
        let (mut v, _asks) = view();
        v.status = Some(status(Phase::Running, false));
        assert_eq!(v.act(Act::Picture), Then::Focus(Act::Quality(0)));
        assert_eq!(v.escape(), Then::Focus(Act::Picture));
        assert_eq!(v.tier(), Tier::Rich);
        for (i, tier) in QUALITIES.into_iter().enumerate() {
            v.act(Act::Picture);
            assert!(at(&v, Act::Quality(i)).is_some());
            assert!(at(&v, Act::Mute).is_some());
            assert_eq!(v.act(Act::Quality(i)), Then::Focus(Act::Picture));
            assert_eq!(v.tier(), tier);
            assert!(!v.quality_open);
        }
    }
    #[test]
    fn changing_the_art_keeps_mute_and_denoise_targets_fixed() {
        let (mut v, _asks) = view();
        v.status = Some(status(Phase::Running, false));
        let bounds = |v: &View, a| {
            let b = at(v, a).unwrap();
            (b.x, b.y, b.w, b.h)
        };
        let target = bounds(&v, Act::Mute);
        let filters = [Act::Voice, Act::Original];
        let initial = filters.map(|a| bounds(&v, a));
        for tier in [Tier::Rich, Tier::Middle, Tier::Simple, Tier::Off] {
            v.look.stars = tier;
            for (muted, action) in [(false, Act::Mute), (true, Act::Deliver)] {
                v.status = Some(status(Phase::Running, muted));
                assert_eq!(bounds(&v, action), target);
                assert_eq!(filters.map(|a| bounds(&v, a)), initial);
            }
        }
    }

    #[test]
    fn toolbar_stays_put_and_stop_has_a_separate_hit_area() {
        let (mut v, _asks) = view();
        v.status = Some(status(Phase::Running, false));
        let stop = at(&v, Act::Stop).unwrap();
        let positions = |v: &View| [Act::Open, Act::Route, Act::Picture].map(|a| at(v, a).unwrap());
        let before = positions(&v);
        assert!(before[0].x - stop.right() >= 20.);
        for phase in [Phase::Running, Phase::Stopped, Phase::Waiting] {
            v.status = Some(status(phase, true));
            for tier in [Tier::Rich, Tier::Middle, Tier::Simple, Tier::Off] {
                v.look.stars = tier;
                for (a, b) in positions(&v).iter().zip(before) {
                    assert_eq!((a.x, a.y, a.w, a.h), (b.x, b.y, b.w, b.h));
                    assert!(a.h >= LOW);
                }
            }
        }
    }
    #[test]
    fn live_device_pages_can_mute_without_applying_the_selection() {
        for page in [
            Page::Inputs,
            Page::Outputs,
            Page::Cable,
            Page::Preferences,
            Page::Restore,
        ] {
            let (mut v, asks) = view();
            v.status = Some(status(Phase::Running, false));
            v.page = page;
            assert!(at(&v, Act::Mute).is_some());
            v.press(Act::Mute);
            assert_eq!(asked(&asks), Request::Mute { on: true });
            assert_eq!(v.page, page);
            v.status = Some(status(Phase::Running, true));
            assert!(at(&v, Act::Deliver).is_none());
        }
    }
    #[test]
    fn setup_requires_unique_ends_and_never_starts_audio() {
        let (mut v, asks) = view();
        let dev = |id: &str, name: &str, input| Device {
            id: id.into(),
            name: name.into(),
            input,
        };
        let mic = dev("m", "USB", true);
        let cable = dev("p", "CABLE Input (VB-Audio Virtual Cable)", false);
        let end = dev("r", "CABLE Output (VB-Audio Virtual Cable)", true);
        v.status = Some(status(Phase::Unset, false));
        v.page = Page::Inputs;
        v.wish[0] = Some(mic.id.clone());
        v.news(News::Devices(vec![mic.clone()]));
        v.act(Act::Next);
        assert_eq!(v.page, Page::Cable);
        assert!(at(&v, Act::InstallCable).is_some());
        v.news(News::Devices(vec![mic.clone(), cable.clone()]));
        assert!(at(&v, Act::InstallCable).is_none());
        v.news(News::Devices(vec![
            mic.clone(),
            cable.clone(),
            end.clone(),
            dev("x", &cable.name, false),
        ]));
        v.act(Act::StartCable);
        assert_eq!(v.page, Page::Cable);
        v.news(News::Devices(vec![mic.clone(), cable.clone(), end.clone()]));
        v.wish[0] = Some(end.id);
        v.act(Act::StartCable);
        assert_eq!(v.page, Page::Cable);
        v.wish[0] = Some(mic.id);
        v.act(Act::StartCable);
        assert_eq!(v.page, Page::Outputs);
        assert_eq!(v.wish[1], Some(cable.id));
        assert!(asks.try_recv().is_err());
    }
    #[test]
    fn rescan_identifies_twins_and_never_switches_to_the_other_mic() {
        let (mut v, _asks) = view();
        let dev = |id: &str, name: &str, input| Device {
            id: id.into(),
            name: name.into(),
            input,
        };
        let a = dev("a123456}", "Mic", true);
        let b = dev("b123456}", "Mic", true);
        let cable = dev("p", "CABLE Input (VB-Audio Virtual Cable)", false);
        let end = dev("c", "CABLE Output (VB-Audio Virtual Cable)", true);
        assert!(!standard_end(&dev("v", "Virtual Monitor", false)));
        assert!(!standard_end(&dev("v", "CABLE Input 2", false)));
        v.news(News::Devices(vec![a.clone(), b.clone(), cable.clone()]));
        assert_ne!(v.device_label(&a), v.device_label(&b));
        let label = v.device_label(&b);
        let partial = v.cable_state();
        v.wish = [Some(a.id), Some(cable.id.clone())];
        v.news(News::Devices(vec![end.clone(), b.clone(), cable]));
        assert_ne!(partial, v.cable_state());
        assert_eq!(v.device_label(&b), label);
        assert_eq!(v.chosen(true), None);
        v.wish[0] = Some(end.id);
        assert!(v.cable_loop());
    }
    #[test]
    fn devices_sort_naturally_and_keep_the_selected_id_after_refresh() {
        let (mut v, _asks) = view();
        let device = |id: &str, name: &str, input| Device {
            id: id.into(),
            name: name.into(),
            input,
        };
        let mut devices = vec![
            device("b", "Mic 10", true),
            device("c", "mic 2", true),
            device("a", "mic 2", true),
            device("s", "Audio 10", false),
            device("t", "Audio 2", false),
            device("v", "Virtual Cable", false),
        ];
        v.news(News::Devices(devices.clone()));
        let ids = |v: &View, input| {
            v.choices(input)
                .iter()
                .map(|d| d.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&v, true), ["a", "c", "b"]);
        assert_eq!(ids(&v, false), ["v", "t", "s"]);
        v.wish = [Some("c".into()), Some("s".into())];
        devices.reverse();
        devices.push(device("x", "Mic 1", true));
        v.news(News::Devices(devices));
        assert_eq!(v.chosen(true), Some(2));
        assert_eq!(v.chosen(false), Some(2));
    }
    #[test]
    fn device_pages_need_a_choice_and_put_cables_first() {
        let (mut v, asks) = view();
        v.status = Some(status(Phase::Unset, false));
        assert_eq!(v.act(Act::Choose), Then::Focus(Act::Back));
        assert_eq!(asked(&asks), Request::Devices);
        assert!(at(&v, Act::Next).is_none());
        let device = |id: &str, name: &str, input| Device {
            id: id.into(),
            name: name.into(),
            input,
        };
        v.news(News::Devices(vec![
            device("spk", "Speakers", false),
            device("mic", "Microphone", true),
            device("cable", "CABLE Input", false),
        ]));
        assert!(at(&v, Act::Next).is_none());
        assert_eq!(v.choices(true).len(), 1);
        assert_eq!(v.choices(false)[0].id, "cable");
        v.press(Act::Device(0));
        assert!(at(&v, Act::Next).is_some());
        // The saved route is preselected when it still exists.
        v.wish = [None, None];
        v.status = Some(status(Phase::Stopped, false));
        assert!(at(&v, Act::Next).is_some());
        v.act(Act::Next);
        // Two quick presses on a row go on.
        v.press(Act::Device(0));
        v.press(Act::Device(0));
        let (input, output) = ("mic".into(), "cable".into());
        assert_eq!(asked(&asks), Request::StartRoute { input, output });
        assert_eq!(v.page, Page::Home);
        v.page = Page::Inputs;
        v.devices = Some(vec![device("mic", "Microphone", true); 20]);
        assert!(at(&v, Act::Next).unwrap().bottom() < HEIGHT - 120.);
        v.escape();
        assert_eq!(v.page, Page::Home);
    }
    #[test]
    fn the_difference_counts_as_removed_only_while_nothing_else_changes_the_voice() {
        let (mut v, _asks) = view();
        let mut s = status(Phase::Running, false);
        v.status = Some(s.clone());
        assert!(v.shows_removed());
        s.brightness = 10;
        v.status = Some(s.clone());
        assert!(!v.shows_removed());
        (s.brightness, s.sound) = (0, Sound::Original);
        v.status = Some(s);
        assert!(!v.shows_removed());
    }
    #[test]
    fn interruptions_never_override_display_choice() {
        let (mut v, _asks) = view();
        v.shown = true;
        for tier in [Tier::Rich, Tier::Middle, Tier::Simple, Tier::Off] {
            v.look.stars = tier;
            let mut s = status(Phase::Running, false);
            s.delivering = true;
            for i in 1..=3 {
                s.input_gaps = i;
                s.output_refills = i;
                v.news(News::Status(s.clone()));
                assert_eq!(v.tier(), tier);
            }
        }
    }
    #[test]
    fn only_visible_changes_draw_again() {
        let (mut v, _asks) = view();
        let mut s = status(Phase::Running, false);
        assert!(v.news(News::Status(s.clone())));
        (s.input_peak, s.output_peak, s.cpu_ms) = (0.3, 0.2, 40);
        assert!(!v.news(News::Status(s.clone())));
        s.plugins_on = false;
        assert!(v.news(News::Status(s)));
        assert!(v.news(News::Samples(vec![(0., 0.)])));
        v.page = Page::Inputs;
        assert!(!v.news(News::Samples(vec![(0., 0.)])));
    }
    #[test]
    fn small_shares_are_never_shown_as_zero() {
        assert_eq!(percent(0.), "0.1% 未満");
        assert_eq!(percent(0.26), "0.3%");
        assert_eq!(period(Duration::from_secs(8040)), "2 時間 14 分");
    }
}
