//! The constellation beside the window: one star for each thing that can happen to the voice, in the
//! order in which it passes them, and a page for each star.
use super::*;
use undenoise_service::AvatarTarget;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Destination {
    Shared,
    Owner,
    Companion,
    Local,
}
impl Destination {
    fn label(self) -> &'static str {
        match self {
            Self::Shared => tr("共有 · 本人", "Shared · owner"),
            Self::Owner => tr("専用 · 本人", "Key · owner"),
            Self::Companion => tr("専用 · 相棒", "Key · companion"),
            Self::Local => tr("ローカル · 本人", "Local route · owner"),
        }
    }
    fn from_target(t: &AvatarTarget) -> Self {
        match t {
            AvatarTarget::Shared => Self::Shared,
            AvatarTarget::Owner(_) => Self::Owner,
            AvatarTarget::Companion(_) => Self::Companion,
            AvatarTarget::Local(_) => Self::Local,
        }
    }
    fn target(self, k: &str) -> AvatarTarget {
        match self {
            Self::Shared => AvatarTarget::Shared,
            Self::Owner => AvatarTarget::Owner(k.into()),
            Self::Companion => AvatarTarget::Companion(k.into()),
            Self::Local => AvatarTarget::Local(k.into()),
        }
    }
}
use std::f32::consts::{PI, TAU};
use undenoise_service::{
    Avatar, AvatarStage, Caption as Written, Cast, Condition, FASTEST, Key, MOST_BRIGHTNESS,
    MOST_OCTAVES, NOTHING_KEPT, OWN_OUTPUT, PluginStatus, Program, Replay as Remembered,
    SAME_OUTPUT, SLOWEST, Speech, SpeechStage, Stage, SungNote, TakeStatus, Tune, TuneStage, Voice,
};
use unuit_shell::canvas::{PolyPoint, Surface, TextStyle};
use unuit_ui::{Clipboard, SystemClipboard};
use windows_sys::Win32::UI::{
    Controls::Dialogs::{
        GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR,
        OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    },
    WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow},
};

/// As many as the service takes.
pub const MOST: usize = 8;
pub const FILE_ROWS: usize = 10;
pub const EAR_ROWS: usize = 10;
pub const CAST_ROWS: usize = 7;
pub const PORT_ROWS: usize = 7;
/// What the page of the tune shows, in units of 10 ms.
const ROLL: u32 = 800;
/// The speed of the other voice moves by so many percent.
const PACE: u32 = 10;
/// Nobody has to talk all the time in a call.
const QUIET_CALL: Duration = Duration::from_secs(20);
/// The service plays nothing shorter, in milliseconds.
const LEAST: u32 = 500;
/// The slider moves by half a semitone.
const STEP: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Star {
    Noise,
    /// Another voice says it instead.
    Speak,
    Tone,
    Plugins,
    /// Beside the way: it only listens.
    Replay,
    /// Beside the way too: the voice as text.
    Caption,
    /// A hummed tune as notes for music software.
    Hum,
    /// The shape of the mouth for U.N. Avatar.
    Doll,
    /// Apart from the way: the voices of the others.
    Guest,
}
use Star::*;
/// The stars that the voice passes.
const PATH: [Star; 4] = [Noise, Speak, Tone, Plugins];
pub const STARS: [Star; 9] = [
    Noise, Speak, Tone, Plugins, Replay, Caption, Hum, Doll, Guest,
];
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Map,
    Star(Star),
    Files,
    /// Where the replay is heard.
    Ears,
    Preview {
        from_cast: bool,
    },
    /// The voices that can speak instead.
    Voices,
    /// Where the notes go.
    Ports,
    /// Where the call app plays, and where the cleaned voices of the others are heard.
    From,
    To,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    On,
    Off,
    /// Something in it gave up. Never told by color alone.
    Broken,
}

impl Star {
    fn name(self) -> &'static str {
        match self {
            Noise => tr("雑音を除く", "Remove noise"),
            Speak => tr("別の声で話す", "Speak as another"),
            Tone => tr("声を整える", "Shape voice"),
            Plugins => tr("VST3 をつなぐ", "Connect VST3"),
            Replay => tr("比較試聴", "Compare audio"),
            Caption => tr("字幕を出す", "Show captions"),
            Hum => tr("鼻歌を MIDI に", "Hum into MIDI"),
            Doll => tr("U.N. アバター連携", "U.N. Avatar link"),
            Guest => tr("相手の声をきれいに", "Clean the other side"),
        }
    }
    /// Its place in the sky of the open pane.
    fn at(self) -> [f32; 2] {
        match self {
            Noise => [54., 131.],
            Speak => [88., 174.],
            Tone => [50., 217.],
            Plugins => [86., 260.],
            Replay => [32., 347.],
            Caption => [58., 390.],
            Hum => [80., 433.],
            Doll => [95., 476.],
            Guest => [64., 530.],
        }
    }
}
const MICROPHONE: [f32; 2] = [78., 88.];
const ARRIVAL: [f32; 2] = [68., 303.];
/// Where the words begin.
const WORDS: f32 = 114.;

/// Why a file can never work here, so that another start is pointless.
fn unfit(detail: &str) -> Option<&'static str> {
    match detail {
        "this is an instrument, not a sound effect" => Some(tr(
            "楽器なので、声には使えない。",
            "This is an instrument and cannot be used for the voice. ",
        )),
        "this file holds no sound effect"
        | "this effect processes no sound"
        | "this effect needs a sound input and a sound output" => Some(tr(
            "声に使える種類の VST3 ではない。",
            "This VST3 is not an effect for the voice. ",
        )),
        _ => None,
    }
}
fn hopeless(p: &PluginStatus) -> Option<&'static str> {
    (p.condition == Condition::Failed)
        .then(|| p.detail.as_deref().and_then(unfit))
        .flatten()
}
/// The usual reasons in plain words. Others stay as the plug-in or Windows gave them.
fn reason(detail: &str) -> &str {
    match detail {
        d if d.starts_with("ended unexpectedly") => tr(
            "プログラムが途中で終わった。",
            "Its program ended unexpectedly.",
        ),
        "did not start in time" => tr("待っても始まらなかった。", "It did not start in time."),
        "stopped answering" => tr("返事が無くなった。", "It stopped answering."),
        "missing factory" | "missing GetPluginFactory" | "InitDll failed" => tr(
            "VST3 として読み込めなかった。",
            "It could not be loaded as VST3.",
        ),
        "missing plug-in file" => tr("ファイルが見つからない。", "The file is missing."),
        d => d,
    }
}

/// The system's own dialog, for files elsewhere. Blocks its thread.
fn browse() -> Option<PathBuf> {
    let filter: Vec<u16> = "VST3\0*.vst3\0\0".encode_utf16().collect();
    let title: Vec<u16> = tr("足す VST3 を選ぶ", "Choose a VST3 to add")
        .encode_utf16()
        .chain([0])
        .collect();
    let mut file = vec![0u16; 4096];
    let mut ask = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        // The window waits behind the dialog.
        hwndOwner: WINDOW.load(Relaxed) as _,
        lpstrFilter: filter.as_ptr(),
        lpstrTitle: title.as_ptr(),
        lpstrFile: file.as_mut_ptr(),
        nMaxFile: file.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    // SAFETY: every pointer outlives the call.
    if unsafe { GetOpenFileNameW(&mut ask) } == 0 {
        return None;
    }
    let end = file.iter().position(|&c| c == 0)?;
    Some(PathBuf::from(String::from_utf16(&file[..end]).ok()?))
}

/// The voices of the others go through here, or will once a device is back.
fn open(g: &undenoise_service::Guest) -> bool {
    matches!(g.phase, Phase::Starting | Phase::Running | Phase::Waiting)
}

/// Of a letter, in units of a Japanese one.
fn wide(letter: char) -> f32 {
    if letter.is_ascii() { 0.6 } else { 1. }
}
/// The end of a text, as much as has room.
pub(super) fn tail(text: &str, mut room: f32) -> String {
    let mut from = text.len();
    for (i, letter) in text.char_indices().rev() {
        room -= wide(letter);
        if room < 0. {
            return format!("…{}", &text[from..]);
        }
        from = i;
    }
    text.into()
}

/// The beginning of a text, as much as has room.
fn start_of(text: &str, mut room: f32) -> String {
    for (i, letter) in text.char_indices() {
        room -= wide(letter);
        if room < 0. {
            return format!("{}…", &text[..i]);
        }
    }
    text.into()
}

/// Whether another voice cannot be heard for a reason that does not go away by itself.
fn lost(s: &Speech) -> bool {
    matches!(s.stage, SpeechStage::Waiting | SpeechStage::Failed)
}
fn rules() -> &'static str {
    tr(
        "配信前に、選んだ声の利用条件とクレジット表記を確認してください。",
        "Each voice has its own terms of use. Many ask you to name the voice on your stream.",
    )
}
/// What has to be downloaded once before anything can be heard, and where it comes from.
fn parts_of_an_ear(engine: Engine) -> (&'static str, &'static str) {
    if engine == Engine::Light {
        (
            tr("部品を入れる（約 65 MB）", "Get the parts (about 65 MB)"),
            tr(
                "はじめの1回だけ、聞き取りの部品 Vosk を、作者の配布元（github.com と alphacephei.com）からダウンロードする。",
                "Once, this downloads the speech recogniser Vosk from its makers at github.com and alphacephei.com.",
            ),
        )
    } else {
        (
            tr("部品を入れる（約 490 MB）", "Get the parts (about 490 MB)"),
            tr(
                "はじめの1回だけ、聞き取りのモデル Whisper を huggingface.co からダウンロードする。U.N. Connect で使った物がこの PC にあれば、それを使う。",
                "Once, this downloads the speech model Whisper from huggingface.co. If U.N. Connect has it on this PC already, that one is used.",
            ),
        )
    }
}

/// C, C#, D. The names that music software uses everywhere.
fn note_name(key: u8) -> &'static str {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    NAMES[usize::from(key % 12)]
}
pub(super) fn pitch(key: u8) -> String {
    format!("{}{}", note_name(key), i32::from(key / 12) - 1)
}
fn from_of(key: Key) -> Option<u8> {
    match key {
        Key::All => None,
        Key::Major { from } | Key::Minor { from } => Some(from),
    }
}
/// The system's own dialog for a new MIDI file. Blocks its thread.
fn save_as() -> Option<PathBuf> {
    let filter: Vec<u16> = "MIDI\0*.mid\0\0".encode_utf16().collect();
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain([0]).collect() };
    let title = wide(tr("MIDI ファイルに保存", "Save as a MIDI file"));
    let ending = wide("mid");
    let mut file = wide(tr("鼻歌.mid", "tune.mid"));
    file.resize(4096, 0);
    let mut ask = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        // The window waits behind the dialog.
        hwndOwner: WINDOW.load(Relaxed) as _,
        lpstrFilter: filter.as_ptr(),
        lpstrTitle: title.as_ptr(),
        lpstrDefExt: ending.as_ptr(),
        lpstrFile: file.as_mut_ptr(),
        nMaxFile: file.len() as u32,
        Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    // SAFETY: every pointer outlives the call.
    if unsafe { GetSaveFileNameW(&mut ask) } == 0 {
        return None;
    }
    let end = file.iter().position(|&c| c == 0)?;
    Some(PathBuf::from(String::from_utf16(&file[..end]).ok()?))
}

fn percent(got: u64, total: u64) -> u64 {
    (got * 100).checked_div(total).unwrap_or(0).min(100)
}

fn semitones(amount: u32) -> String {
    say!("{}.{} 半音", "{}.{} semitones", amount / 10, amount % 10)
}

impl View {
    pub(super) fn plugins(&self) -> &[PluginStatus] {
        self.status.as_ref().map_or(&[], |s| &s.plugins)
    }
    pub(super) fn brightness(&self) -> u32 {
        let confirmed = self.status.as_ref().map_or(0, |s| s.brightness);
        self.bright.unwrap_or(confirmed)
    }
    fn brighten(&mut self, amount: u32) {
        if amount == self.brightness() {
            return;
        }
        if amount > 0 {
            self.look.bright = amount;
        }
        self.refused = None;
        self.changes += 1;
        self.bright = Some(amount);
        self.send(Request::Brighten { amount });
    }
    /// Follows the hand, so that the change is heard while the handle moves.
    pub(super) fn slide(&mut self, to: f32) {
        let steps = (MOST_BRIGHTNESS / STEP) as f32;
        self.brighten((to.clamp(0., 1.) * steps).round() as u32 * STEP);
    }
    pub(super) fn nudge(&mut self, way: f32) {
        // A value set elsewhere may lie between two steps.
        let at = (self.brightness() + STEP / 2) / STEP;
        let to = if way < 0. {
            at.saturating_sub(1)
        } else {
            at + 1
        };
        self.brighten((to * STEP).min(MOST_BRIGHTNESS));
        self.keep_look();
    }
    fn plugins_on(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.plugins_on)
    }
    /// The voice goes through at least one plug-in.
    pub(super) fn passing(&self) -> bool {
        let wanted = |p: &PluginStatus| p.plugin.on && p.condition != Condition::Failed;
        self.plugins_on() && self.plugins().iter().any(wanted)
    }
    /// A guarded one that does not work, so that nothing is sent.
    pub(super) fn holding(&self) -> Option<&PluginStatus> {
        let holds = |p: &&PluginStatus| {
            let works = matches!(p.condition, Condition::Working | Condition::Idle);
            p.plugin.on && p.plugin.guard && !works
        };
        self.plugins()
            .iter()
            .find(holds)
            .filter(|_| self.plugins_on())
    }
    /// One that works, but takes the voice away.
    pub(super) fn swallowing(&self) -> Option<&PluginStatus> {
        let takes = |p: &&PluginStatus| p.plugin.on && p.swallowed;
        self.plugins()
            .iter()
            .find(takes)
            .filter(|_| self.plugins_on())
    }
    /// The first one that has given up.
    pub(super) fn broken(&self) -> Option<&str> {
        let broken = |p: &&PluginStatus| p.plugin.on && p.condition == Condition::Failed;
        let first = self.plugins().iter().find(broken)?;
        self.plugins_on().then_some(&*first.plugin.name)
    }
    fn state(&self, star: Star) -> State {
        let on = match star {
            Noise => !self.original(),
            Speak => match self.spoken() {
                Some(s) if s.on && lost(s) => return State::Broken,
                s => s.is_some_and(|s| s.on),
            },
            Tone => self.tone_on(),
            Plugins if self.broken().is_some() || self.swallowing().is_some() => {
                return State::Broken;
            }
            Plugins => self.passing(),
            Replay => self.replay().is_some_and(|r| r.on),
            Caption => match self.written() {
                Some(c) if c.stage == Stage::Failed => return State::Broken,
                c => c.is_some_and(|c| c.on),
            },
            Hum => match self.sung() {
                Some(t) if t.on && matches!(t.stage, TuneStage::Waiting | TuneStage::Failed) => {
                    return State::Broken;
                }
                t => t.is_some_and(|t| t.on),
            },
            Doll => match self.avatar() {
                Some(a) if a.on && a.stage == AvatarStage::Failed => return State::Broken,
                a => a.is_some_and(|a| a.on),
            },
            Guest => match self.guest() {
                Some(g) if matches!(g.phase, Phase::Waiting | Phase::Failed) => {
                    return State::Broken;
                }
                g => g.is_some_and(|g| g.clean && open(g)),
            },
        };
        if on { State::On } else { State::Off }
    }
    fn chosen_plugin(&self) -> Option<(usize, &PluginStatus)> {
        let list = self.plugins();
        let at = list
            .iter()
            .position(|p| Some(p.plugin.id) == self.picked)
            .unwrap_or(0);
        list.get(at).map(|p| (at, p))
    }
    /// Choose the plug-in that is about to be added, once the service lists it.
    fn pick_newest(&mut self) {
        let ids = self.plugins().iter().map(|p| p.plugin.id);
        self.newest = Some(ids.max().unwrap_or(0));
    }
    pub(super) fn arrived(&mut self) {
        let Some(before) = self.newest else { return };
        let mut ids = self.plugins().iter().map(|p| p.plugin.id);
        if let Some(id) = ids.find(|&id| id > before) {
            self.picked = Some(id);
            self.newest = None;
        }
    }
    fn wanted_file(&self) -> Option<usize> {
        let files = &self.shelf.as_ref()?.files;
        files.iter().position(|p| Some(p) == self.wanted.as_ref())
    }

    /// Label of the button that opens the constellation. A mark leads to a stopped star.
    pub(super) fn door(&self) -> &'static str {
        let broken = self.broken().is_some()
            || [Speak, Caption, Hum, Doll, Guest]
                .iter()
                .any(|&s| self.state(s) == State::Broken);
        match (self.extension.is_open(), self.extension.side()) {
            (true, Some(WindowSide::Right)) => tr("◀ 機能", "◀ Hide"),
            (true, _) => tr("機能 ▶", "Hide ▶"),
            _ if broken => tr("◀ 機能 !", "◀ Features !"),
            _ => tr("◀ 機能", "◀ Features"),
        }
    }
    /// The line below the name of a star.
    fn words(&self, star: Star) -> String {
        match (star, self.state(star)) {
            (Noise, State::On) => {
                tr("打鍵音や空調音を抑える", "Reduces typing and fan noise").into()
            }
            (Noise, _) => tr("雑音除去はオフ", "Noise removal is off").into(),
            (Speak, State::Broken) => {
                tr("止まっていて、声が届かない", "Stopped. Nothing is sent").into()
            }
            (Speak, State::On) => match self.voice() {
                Some(v) => v.name.clone(),
                None => String::new(),
            },
            (Speak, _) => tr(
                "言葉を聞き取り、別の声で言い直す",
                "Says your words in another voice",
            )
            .into(),
            (Tone, State::On) if self.custom().is_some() => if self.shaping_audio() {
                tr("声質・音量を調整中", "Custom voice settings")
            } else {
                tr("補正なし", "Flat")
            }
            .into(),
            (Tone, State::On) => say!("明るさ {}", "Brighter by {}", semitones(self.brightness())),
            (Tone, _) => tr("高さ・響き・音量を調整", "Pitch, tone and volume").into(),
            (Plugins, State::Broken) if self.broken().is_none() => {
                let name = self.swallowing().map_or("", |p| &*p.plugin.name);
                say!("{name} から音が出ない", "No sound from {name}")
            }
            (Plugins, State::Broken) => {
                say!(
                    "{} が止まった",
                    "{} has stopped",
                    self.broken().unwrap_or_default()
                )
            }
            (Plugins, state) => {
                let mut on = self.plugins().iter().filter(|p| p.plugin.on);
                match (state, on.next(), on.count()) {
                    (State::On, Some(p), 0) => p.plugin.name.clone(),
                    (State::On, Some(p), n) => {
                        say!("{} ほか {n} つ", "{} and {n} more", p.plugin.name)
                    }
                    _ if self.plugins().is_empty() => tr(
                        "好きなエフェクトを、声に通す",
                        "Adds effects of your choice",
                    )
                    .into(),
                    _ => say!(
                        "切ってある。{} つ入れてある",
                        "Off. {} added",
                        self.plugins().len()
                    ),
                }
            }
            (Caption, State::Broken) => tr("止まった", "Stopped").into(),
            (Caption, state) => match self.written().map(|c| &c.stage) {
                Some(&Stage::Fetching { got, total }) => {
                    say!(
                        "部品を入れている　{}%",
                        "Getting the parts: {}%",
                        percent(got, total)
                    )
                }
                Some(Stage::Starting) => tr("準備中", "Getting ready").into(),
                _ if state == State::On => {
                    tr("届く声を文字にしている", "Writes down what you send").into()
                }
                _ => tr("声を文字にして、配信に出す", "Your voice as text on stream").into(),
            },
            (Guest, State::Broken) => {
                tr("止まっていて、相手の声が出ない", "Stopped. You hear nobody").into()
            }
            (Guest, State::On) => {
                tr("雑音を除いて聴いている", "You hear them without noise").into()
            }
            (Guest, _) if self.guest().is_some_and(open) => {
                tr("雑音も、そのまま聴いている", "You hear them as they come").into()
            }
            (Hum, State::Broken) => tr("送り先が見つからない", "The output is missing").into(),
            (Hum, State::On) => match self.sung().and_then(|t| t.output.as_deref()) {
                Some(to) => format!("→ {}", start_of(to, 13.5)),
                None => tr("音符を覚えている", "Notes are kept").into(),
            },
            (Hum, _) => tr("歌った節を、音楽ソフトへ送る", "Notes for music software").into(),
            (Doll, State::Broken) => tr("止まった", "Stopped").into(),
            (Doll, State::On)
                if self
                    .avatar()
                    .is_some_and(|a| a.stage == AvatarStage::Starting) =>
            {
                tr("接続中…", "Connecting…").into()
            }
            (Doll, State::On)
                if self
                    .avatar()
                    .is_some_and(|a| matches!(a.target, AvatarTarget::Local(_))) =>
            {
                tr("ローカル経路が有効", "Local route active").into()
            }
            (Doll, State::On) if self.avatar().is_some_and(|a| a.heard) => {
                tr("受信先を検出", "Subscriber detected").into()
            }
            (Doll, State::On) => tr("受け取るアプリを待っている", "Waiting for an app").into(),
            (Doll, _) => tr("声でアバターの口を動かす", "Your voice moves its mouth").into(),
            (Guest, _) => tr("通話の相手の雑音を除く", "Removes the noise of a call").into(),
            (Replay, State::On) if self.playing() => tr("再生している", "Playing").into(),
            (Replay, State::On) => tr("直近30秒を保持中", "Keeping up to 30 seconds").into(),
            (Replay, _) => tr("加工前後を聴き比べる", "Compare before and after").into(),
        }
    }
    /// What processing adds to the way of the voice.
    fn delay(&self) -> Option<String> {
        let samples = self.status.as_ref().map_or(0, |s| s.delay);
        (samples > 0).then(|| say!("{:.2} 秒", "{:.2} s", samples as f32 / 48_000.))
    }

    /// One line per plug-in: its place in the sound, and a word unless all is well.
    fn marks(&self) -> Vec<Line> {
        let line = |(i, p): (usize, &PluginStatus)| {
            let word = match p.condition {
                _ if !p.plugin.on || !self.plugins_on() => "",
                Condition::Working if p.swallowed => tr("音が出ない：", "No sound: "),
                Condition::Idle | Condition::Working => "",
                Condition::Starting => tr("準備中：", "Getting ready: "),
                Condition::Restarting => tr("起動し直し中：", "Restarting: "),
                Condition::Failed if hopeless(p).is_some() => tr("使えない：", "Not usable: "),
                Condition::Failed => tr("止まった：", "Stopped: "),
            };
            Line {
                text: format!("{}　{word}{}", i + 1, p.plugin.name),
                quiet: !p.plugin.on || !self.plugins_on(),
            }
        };
        self.plugins().iter().enumerate().map(line).collect()
    }
    /// What there is to say about the chosen plug-in or the files.
    fn note(&self) -> String {
        if let Some(e) = &self.refused {
            return say!("操作できなかった。{e}", "That did not work. {e}");
        }
        if self.side == Side::Files {
            return match &self.shelf {
                None => tr("VST3 を調べている", "Looking for VST3 effects").into(),
                Some(s) if s.left > 0 => {
                    say!(
                        "楽器を除いている。あと {} 個。待たずに選んでもよい。",
                        "Leaving out instruments, {} files to go. You can choose without waiting.",
                        s.left
                    )
                }
                Some(s) if s.files.is_empty() => tr(
                    "いつもの場所には、使える VST3 が無い。「ほかの場所」から選べる。",
                    "There is no usable VST3 in the usual folders. Choose one with Elsewhere.",
                )
                .into(),
                Some(s) if s.unfit > 0 => say!(
                    "ダブルクリックでも足せる。声に使えない楽器など {} 個は出していない。",
                    "A double-click also adds one. {} files that do not work on a voice, such as instruments, are left out.",
                    s.unfit
                ),
                _ => tr(
                    "ダブルクリックでも足せる。",
                    "A double-click also adds one.",
                )
                .into(),
            };
        }
        let Some((_, p)) = self.chosen_plugin() else {
            return tr("コンプレッサーやイコライザーなど、手持ちの VST3 エフェクトに声を通せる。1つずつ別のプログラムとして動かすので、止まっても声は通る。", "Pass your voice through your own VST3 effects, such as a compressor or an equalizer. Each runs as its own program, so your voice goes on if one stops.").into();
        };
        let name = &p.plugin.name;
        if !self.plugins_on() {
            return tr(
                "この星を切ってあるので、どれも休んでいる。負荷もかからない。",
                "This star is off, so all of them rest and use no CPU.",
            )
            .into();
        }
        match p.condition {
            _ if !p.plugin.on => say!("{name} は切ってある。負荷もかからない。", "{name} is off and uses no CPU."),
            Condition::Failed => match hopeless(p) {
                Some(why) => say!("{why}「外す」で一覧から消せる。", "{why}Remove takes it off the list."),
                None if p.plugin.guard => say!(
                    "{name} が動いていない。声は送っていない。{}", "{name} is not running. Nothing is sent. {}",
                    reason(p.detail.as_deref().unwrap_or_default())
                ),
                None => say!(
                    "{name} が動いていない。声はそのまま通っている。{}", "{name} is not running. Your voice passes without it. {}",
                    reason(p.detail.as_deref().unwrap_or_default())
                ),
            },
            Condition::Working if p.swallowed => say!(
                "声を入れても、{name} から音が出ない。編集画面で、声モデルや音量を確かめる。",
                "Your voice goes into {name}, but no sound comes out. Check its window, such as the voice model or the volume."
            ),
            Condition::Idle => tr("「開始」を押すと動き出す。", "It runs once you press Start.").into(),
            _ if p.windowless => say!("{name} の編集画面は開けない。", "{name} has no window that can be opened."),
            // A single late hop is covered. A habit is worth a word.
            _ if p.late > 100 && p.plugin.guard => {
                say!("{name} が何度も間に合っていない。その間は、声が途切れる。", "{name} is often too slow. Your voice breaks off at those moments.")
            }
            _ if p.plugin.guard => tr("動いていない間は、何も送らない。声を変える VST3 に向く。送信中に保護を解除するか、切るか外すと、自動でミュートします。", "Nothing is sent while it is not running, which suits a voice changer. Disabling protection or switching off or removing this plug-in while live mutes the mic.").into(),
            _ if p.late > 100 => {
                say!("{name} が何度も間に合っていない。その間は、声がそのまま通っている。", "{name} is often too slow. Your voice passes without it at those moments.")
            }
            _ => tr("声は上から順に通る。止まっても、声はそのまま通る。", "Your voice passes from top to bottom. If one stops, your voice goes on without it.").into(),
        }
    }

    pub(super) fn paint_map(&self, f: &mut Paper<'_>, pane: Bounds) {
        star::edge(&mut f.canvas, pane);
        self.paint_sky(f, pane);
        let b = pane.local(MARGIN, 0., pane.w - 2. * MARGIN, pane.h);
        match self.side {
            Side::Map => self.paint_stars(f, pane, b),
            Side::Star(star) => {
                if star == Doll
                    && let Some((kind, key)) = &self.target_edit
                {
                    self.paint_title(
                        f,
                        b,
                        tr("口形の送信先", "Mouth destination"),
                        tr(
                            "設定を保存しても送信は始まりません",
                            "Saving does not start output",
                        ),
                    );
                    self.paint_target(
                        f,
                        b.local(0., STAR_TOP + 6., b.w, b.h - STAR_TOP - 6.),
                        *kind,
                        key,
                    );
                    return;
                }
                let detail = match self.state(star) {
                    State::Broken if star == Doll => tr(
                        "口形の送信を停止中 · 音声に影響なし",
                        "Mouth link stopped · Audio unaffected",
                    ),
                    _ if star == Guest => {
                        tr("自分に聞こえる音だけが変わる", "Changes only what you hear")
                    }
                    State::Broken if star == Speak => {
                        tr("保護のため送信を停止中", "Stopped. Nothing is sent")
                    }
                    State::Off if star == Speak && self.voice().is_none() => {
                        tr("1 / 3　読み上げる声を選択", "1 / 3   Choose a voice")
                    }
                    State::Off if star == Speak && self.spoken().is_some_and(|s| s.deaf) => {
                        tr("2 / 3　音声認識の準備", "2 / 3   Set up recognition")
                    }
                    State::Off if star == Speak => {
                        tr("3 / 3　開始前の確認", "3 / 3   Ready to start")
                    }
                    State::On if star == Speak => {
                        tr("元の声は送信されません", "Your own voice is not sent")
                    }
                    _ if matches!(star, Caption | Hum | Doll) => {
                        tr("届く声は変わらない", "Does not change your voice")
                    }
                    State::On if star == Replay => tr(
                        "直近30秒を保持中 • OFFで消去",
                        "Keeping up to 30 s • Off clears audio",
                    ),
                    State::Off if star == Replay => {
                        tr("OFF • 音声の保持なし", "Off • No audio kept")
                    }
                    State::On => tr("有効", "On"),
                    State::Off => tr("無効 • CPU 負荷はごくわずか", "Off. Uses almost no CPU"),
                    State::Broken if self.holding().is_some() => {
                        tr("保護のため送信を停止中", "Stopped. Nothing is sent")
                    }
                    State::Broken if self.broken().is_none() => {
                        tr("音声を送信できません", "Your voice gets lost here")
                    }
                    State::Broken => tr(
                        "止まった物がある。声はそのまま通る",
                        "One has stopped. Your voice passes",
                    ),
                };
                self.paint_title(f, b, star.name(), detail);
                self.paint_switch(f, star, [b.right() - parts::SWITCH[0], b.y + 14.]);
                let body = b.local(0., STAR_TOP + 6., b.w, b.h - STAR_TOP - 6.);
                match star {
                    Noise => self.paint_noise(f, body),
                    Speak => self.paint_speak(f, body),
                    Tone => self.paint_tone(f, body),
                    Plugins => self.paint_plugins(f, body),
                    Replay => self.paint_replay(f, body),
                    Caption => self.paint_caption(f, body),
                    Hum => self.paint_tune(f, body),
                    Doll => self.paint_avatar(f, body),
                    Guest => self.paint_guest(f, body),
                }
            }
            Side::Voices => {
                self.paint_title(
                    f,
                    b,
                    tr("声を選ぶ", "Choose a voice"),
                    tr("この PC で話せる声", "Voices that can speak on this PC"),
                );
                let body = b.local(0., STAR_TOP + 6., b.w, b.h - STAR_TOP - 6.);
                self.paint_cast(f, body);
            }
            Side::Ports => {
                self.paint_title(
                    f,
                    b,
                    tr("送り先を選ぶ", "Choose where it goes"),
                    tr("この PC の MIDI 出力", "MIDI outputs of this PC"),
                );
                let body = b.local(0., STAR_TOP + 6., b.w, b.h - STAR_TOP - 6.);
                self.paint_ports(f, body);
            }
            Side::Files => {
                self.paint_title(
                    f,
                    b,
                    tr("つなぐ VST3 を選ぶ", "Choose a VST3"),
                    tr("声に使えるエフェクト", "Effects that work on a voice"),
                );
                let body = b.local(0., STAR_TOP + 6., b.w, b.h - STAR_TOP - 6.);
                self.paint_files(f, body);
            }
            Side::Preview { .. } | Side::Ears | Side::From | Side::To => {
                let (title, detail) = if matches!(self.side, Side::Preview { .. }) {
                    (
                        tr("試し聴きの出力先", "Preview output"),
                        tr(
                            "ヘッドホンを選択 • 今回のみ",
                            "Select headphones for this sample",
                        ),
                    )
                } else if self.side == Side::From {
                    (
                        tr("受け取る所を選ぶ", "Choose where to receive"),
                        tr("使っていない出力", "An output that you do not use"),
                    )
                } else {
                    (
                        tr("試聴先を選択", "Choose where to listen"),
                        tr("自分のヘッドホンなど", "Such as your headphones"),
                    )
                };
                self.paint_title(f, b, title, detail);
                let body = b.local(0., STAR_TOP + 6., b.w, b.h - STAR_TOP - 6.);
                self.paint_ears(f, body);
            }
        }
    }
    fn paint_title(&self, f: &mut Paper<'_>, b: Bounds, title: &str, detail: &str) {
        let back = b.local(0., 18., 40., 40.);
        self.tier().button(f, Act::Up, back, "", Face::Plain, true);
        let (x, y) = (back.x + 22.5, back.y + 20.);
        for up in [-6., 6.] {
            f.canvas.line(x, y + up, x - 6., y, 1.8, TEXT, 1.);
        }
        let words = b.local(54., 0., b.w - 104., b.h);
        head(f, words, title, detail, Align::Start);
    }
    /// The right-hand control opens a page when it cannot yet switch the feature.
    fn needs_setup(&self, star: Star) -> bool {
        match star {
            Speak => !self
                .spoken()
                .is_some_and(|s| s.on || (s.voice.is_some() && !s.deaf)),
            Plugins => {
                self.state(star) == State::Off && !self.plugins().iter().any(|p| p.plugin.on)
            }
            Caption => matches!(
                self.written().map(|c| &c.stage),
                None | Some(Stage::Absent | Stage::Fetching { .. } | Stage::Failed)
            ),
            Guest => !self.guest().is_some_and(|g| g.route.is_some()),
            _ => false,
        }
    }

    fn paint_switch(&self, f: &mut Paper<'_>, star: Star, at: [f32; 2]) {
        self.tier()
            .switch(f, Act::Turn(star), at, self.state(star) != State::Off);
    }
    /// Faint stars, and a border to the window beside it.
    fn paint_sky(&self, f: &mut Paper<'_>, b: Bounds) {
        if self.tier() == Tier::Rich {
            for i in 0..90 {
                // Spread evenly without a visible grid.
                let (x, y) = (i as f32 * 0.754_877_7 % 1., i as f32 * 0.569_840_3 % 1.);
                let r = 0.35 + (i % 5) as f32 * 0.14;
                f.canvas
                    .circle(b.x + x * b.w, b.y + y * b.h, r, 0xfff2d6, 0.28, 0.);
            }
        }
        let x = if b.x > 0. { b.x } else { b.right() } - 0.5;
        f.canvas
            .line(x, b.y + 24., x, b.bottom() - 24., 1., parts::BORDER, 0.5);
    }

    fn paint_stars(&self, f: &mut Paper<'_>, pane: Bounds, b: Bounds) {
        head(
            f,
            b,
            tr("声の星座", "Constellation"),
            tr(
                "機能名を押すと詳細を開きます",
                "Select a feature to see its settings",
            ),
            Align::Start,
        );
        let place = |[x, y]: [f32; 2]| [pane.x + x, pane.y + y];
        // Below the line, so that hovering never hides the voice.
        for star in STARS {
            let y = b.y + star.at()[1] - 21.5;
            let card = area(b.x, y, b.w - parts::SWITCH[0] - 8., 43.);
            let act = Act::Star(star);
            if f.hot(act) {
                f.canvas.rect_alpha(card, 16., 0xffffff, 0.06, 0.);
                f.canvas.rect_alpha(card, 16., EDGE, 0.5, 1.);
            }
            f.press(act, card);
            parts::around(f, act, card, 16.);
        }
        self.paint_voice(f, place);
        for star in STARS {
            let at = place(star.at());
            let state = self.state(star);
            self.paint_star(f, at, state);
            let words = area(
                pane.x + WORDS,
                at[1] - 22.,
                b.right() - parts::SWITCH[0] - 30. - pane.x - WORDS,
                48.,
            );
            let ink = match state {
                State::Broken => WARN,
                State::Off => QUIET,
                _ => TEXT,
            };
            let show_detail = self.tier() == Tier::Rich
                || (state != State::Off && (star != Noise || self.tier() == Tier::Middle))
                || (star == Caption
                    && matches!(
                        self.written().map(|c| &c.stage),
                        Some(Stage::Fetching { .. })
                    ))
                || (star == Guest && self.guest().is_some_and(open))
                || (star == Plugins && !self.plugins().is_empty());
            line(
                f,
                words.local(0., if show_detail { 1. } else { 9. }, words.w, 26.),
                star.name(),
                16.,
                ink,
                Align::Start,
            );
            if show_detail {
                let ink = if state == State::Broken { WARN } else { QUIET };
                line(
                    f,
                    words.local(0., 23., words.w, 19.),
                    &self.words(star),
                    13.,
                    ink,
                    Align::Start,
                );
            }
            if self.needs_setup(star) {
                self.tier().button(
                    f,
                    Act::Turn(star),
                    area(
                        b.right() - parts::SWITCH[0],
                        at[1] - 16.,
                        parts::SWITCH[0],
                        32.,
                    ),
                    tr("設定", "Set"),
                    Face::Plain,
                    true,
                );
                continue;
            }
            let more = area(words.right(), at[1] - 14., 16., 28.);
            let badge = more.local(-2., 3., 20., 22.);
            if self.tier() == Tier::Rich {
                f.canvas
                    .rect_gradient(badge, 7., 0x294266, 0x10192e, 90., 1.);
            }
            f.canvas.rect(
                badge,
                7.,
                if self.tier() == Tier::Simple {
                    parts::BORDER
                } else {
                    0x6284ad
                },
                1.,
            );
            line(f, more, "›", 18., TEXT, Align::Center);
            self.paint_switch(f, star, [b.right() - parts::SWITCH[0], at[1] - 20.]);
        }
        let route = self.status.as_ref().and_then(|s| s.route.as_ref());
        let [input, output] = match route {
            Some(r) => [&*r.input.name, &*r.output.name],
            None => [tr("未選択", "Not chosen yet"); 2],
        };
        for (at, title, name) in [
            (MICROPHONE, tr("マイク", "Microphone"), input),
            (ARRIVAL, tr("送信先", "Output"), output),
        ] {
            let [_, y] = place(at);
            let words = area(pane.x + WORDS, y - 20., b.right() - pane.x - WORDS, 40.);
            let row = |y, h| words.local(0., y, words.w, h);
            f.canvas.rect_alpha(
                area(words.x - 8., y - 18., words.w + 8., 36.),
                8.,
                KEPT,
                0.075,
                0.,
            );
            line(
                f,
                row(0., 40.).local(0., 0., 72., 40.),
                title,
                12.,
                KEPT,
                Align::Start,
            );
            line(
                f,
                words.local(74., 0., words.w - 78., 40.),
                name,
                13.,
                TEXT,
                Align::Start,
            );
        }
        let mut breakdown = None;
        let estimate = self
            .status
            .as_ref()
            .filter(|s| s.phase == Phase::Running && self.lost.is_none())
            .and_then(|s| s.queued.map(|q| (s.delay, q)));
        let delay = match self.delay() {
            Some(_) if self.state(Speak) != State::Off => tr(
                "別の声は、話し終えてから届く",
                "The other voice follows after you stop talking",
            )
            .into(),
            Some(_) if estimate.is_some() => {
                let (d, [a, b]) = estimate.unwrap();
                let ms = |v: u32| (u64::from(v) + 24) / 48;
                let total = ms(d.saturating_add(a).saturating_add(b));
                let (d, a, b) = (ms(d), ms(a), ms(b));
                breakdown = Some(say!(
                    "公称処理 {d} ＋ 内部 {a} ＋ 出力待ち {b} ms",
                    "Rated {d} + internal {a} + output queue {b} ms"
                ));
                say!(
                    "推定 約 {total} ms（出力機器以降を除く）",
                    "Est. {total} ms before the output device"
                )
            }
            Some(t) => say!(
                "音声処理の遅延　約 {t}",
                "Delay added by processing: about {t}"
            ),
            None => tr(
                "開始すると処理の遅延を表示",
                "The delay appears here while running",
            )
            .into(),
        };
        line(
            f,
            b.local(0., 558., b.w, 18.),
            &delay,
            12.,
            QUIET,
            Align::Start,
        );
        // Keep row positions fixed while reading a hint with either input method.
        let hovered = STARS
            .into_iter()
            .find(|&s| f.hot(Act::Star(s)) || f.hot(Act::Turn(s)));
        let focused = || {
            STARS
                .into_iter()
                .find(|&s| f.focused(Act::Star(s)) || f.focused(Act::Turn(s)))
        };
        if let Some(star) = hovered.or_else(focused) {
            line(
                f,
                b.local(0., 578., b.w, 18.),
                &self.words(star),
                12.,
                KEPT,
                Align::Start,
            );
        } else if let Some(text) = breakdown {
            line(
                f,
                b.local(0., 578., b.w, 18.),
                &text,
                12.,
                QUIET,
                Align::Start,
            );
        }
    }
    /// The way of the voice: through the stars that are on, around the others.
    fn way(&self) -> Vec<[f32; 2]> {
        const AROUND: f32 = 17.;
        let mut way = vec![MICROPHONE];
        for (i, star) in PATH.into_iter().enumerate() {
            let [x, y] = star.at();
            let through = match star {
                Plugins => self.passing(),
                _ => self.state(star) == State::On,
            };
            if through {
                way.push([x, y]);
                continue;
            }
            let from = i.checked_sub(1).map_or(MICROPHONE, |i| PATH[i].at());
            let to = PATH.get(i + 1).map_or(ARRIVAL, |s| s.at());
            let angle = |[a, b]: [f32; 2]| (b - y).atan2(a - x);
            let (a, b) = (angle(from), angle(to));
            let turn = (b - a + PI).rem_euclid(TAU) - PI;
            way.extend((0..=12).map(|k| {
                let t = a + turn * k as f32 / 12.;
                [x + AROUND * t.cos(), y + AROUND * t.sin()]
            }));
        }
        way.push(ARRIVAL);
        way
    }
    /// The star that lets no voice through.
    fn voice_ends(&self) -> Option<Star> {
        let plugins = self.holding().or(self.swallowing());
        match self.state(Speak) {
            State::Broken => Some(Speak),
            _ => plugins.map(|_| Plugins),
        }
    }
    fn paint_voice(&self, f: &mut Paper<'_>, place: impl Fn([f32; 2]) -> [f32; 2]) {
        let live = self.light() == Light::Open;
        let way: Vec<_> = self.way().into_iter().map(&place).collect();
        let c = &mut f.canvas;
        // From this star on, it is another voice, or none if that one has stopped.
        let speak = place(Speak.at())[1];
        let ink = |y: f32| {
            if self.state(Speak) != State::Off && y >= speak {
                OTHER
            } else {
                KEPT
            }
        };
        let end = self.voice_ends().map(|star| place(star.at())[1] - 12.);
        let heard = match end {
            _ if !live => 0,
            Some(end) => way.iter().take_while(|p| p[1] < end).count(),
            None => way.len(),
        };
        if heard > 1 {
            let points = |alpha: f32| -> Vec<_> {
                let point = |&[x, y]: &[f32; 2]| PolyPoint {
                    x,
                    y,
                    color: ink(y),
                    alpha,
                };
                way[..heard].iter().map(point).collect()
            };
            c.polyline_alpha(&points(0.2), 7., false);
            c.polyline_alpha(&points(1.), 1.8, false);
        }
        if heard < way.len() {
            // No voice arrives: only dots along the way.
            let mut left = 0.;
            for w in way[heard.saturating_sub(1)..].windows(2) {
                let (dx, dy) = (w[1][0] - w[0][0], w[1][1] - w[0][1]);
                let length = dx.hypot(dy);
                while left < length {
                    let t = left / length;
                    c.circle(w[0][0] + dx * t, w[0][1] + dy * t, 1.1, EDGE, 0.8, 0.);
                    left += 8.;
                }
                left -= length;
            }
        }
        // The voices of the others never touch the way of the user's own.
        let y = place([0., 503.])[1];
        let x = place([MARGIN, 0.])[0];
        c.line(x, y, x + PANE - 2. * MARGIN, y, 1., parts::BORDER, 0.6);
        // Branches, not the way: what arrives is only listened to or read.
        let from = place(ARRIVAL);
        for star in [Replay, Caption, Hum, Doll] {
            let to = place(star.at());
            let on = self.state(star) == State::On;
            // The tune is taken from the own voice, whatever is sent.
            let sent = live && (star == Hum || self.state(Speak) != State::Broken);
            let (ink, alpha) = if on && sent {
                (if star == Hum { KEPT } else { ink(from[1]) }, 1.)
            } else {
                (EDGE, 0.8)
            };
            let length = (to[0] - from[0]).hypot(to[1] - from[1]);
            let mut d = 18.;
            while d < length - 14. {
                let at = |k: usize| from[k] + (to[k] - from[k]) * d / length;
                c.circle(at(0), at(1), 1.3, ink, alpha, 0.);
                d += 7.;
            }
        }
        let end = if live { KEPT } else { EDGE };
        let [x, y] = place(MICROPHONE);
        c.circle(x, y, 5., NIGHT, 1., 0.);
        c.circle(x, y, 5., end, 1., 1.8);
        let [x, y] = place(ARRIVAL);
        let ink = if heard == way.len() { ink(y) } else { EDGE };
        let tip = [[x - 7., y - 6.], [x + 7., y - 6.], [x, y + 6.]];
        c.polygon_alpha(&tip, ink, 1.);
    }
    fn paint_star(&self, f: &mut Paper<'_>, at @ [x, y]: [f32; 2], state: State) {
        let c = &mut f.canvas;
        match state {
            State::On => {
                if !matches!(self.tier(), Tier::Simple | Tier::Off) {
                    c.radial_gradient(x, y, 26., 26., GLOW, 0.6, GLOW, 0.);
                }
                if matches!(self.tier(), Tier::Simple | Tier::Off) {
                    c.circle(x, y, 6., KEPT, 1., 0.);
                } else {
                    star::star(c, at, 15., GOLD);
                    star::star(c, at, 8., 0xfff1c2);
                }
            }
            State::Off => {
                c.circle(x, y, 5., NIGHT, 1., 0.);
                c.circle(x, y, 5., EDGE, 1., 1.5);
            }
            State::Broken => {
                c.circle(x, y, 11., NIGHT, 1., 0.);
                c.circle(x, y, 11., WARN, 1., 1.8);
                c.line(x, y - 5.5, x, y + 1.5, 2.2, WARN, 1.);
                c.circle(x, y + 5.2, 1.4, WARN, 1., 0.);
            }
        }
    }

    fn paint_noise(&self, f: &mut Paper<'_>, b: Bounds) {
        let mut y = prose(
            f,
            b,
            tr(
                "人の声だけを残し、キーボードや換気扇、マウスの音を除く。",
                "Keeps human voices and removes keyboard, fan and mouse sounds.",
            ),
        );
        y += 14.;
        y += prose(
            f,
            b.local(0., y, b.w, 80.),
            tr(
                "切っている間は計算も休む。声の遅れは変わらないので、話しながら入切しても音は飛ばない。",
                "While off, its calculation rests too. The delay stays the same, so you can switch it while talking without a gap.",
            ),
        );
        y += 14.;
        prose(
            f,
            b.local(0., y, b.w, 80.),
            tr(
                "すべてこの PC の CPU で処理し、声を外へは送らない。方式は DPDFNet2。",
                "Everything runs on the CPU of this PC. Your voice is not sent elsewhere for processing. Method: DPDFNet2.",
            ),
        );
    }
    fn custom(&self) -> Option<(VoiceShape, bool)> {
        self.shape_pending.or_else(|| {
            let s = self.status.as_ref()?;
            Some((s.shaping?, s.shaping_on))
        })
    }
    fn controls(&self) -> VoiceShape {
        self.custom()
            .map_or_else(|| VoiceShape::linked(self.brightness()), |x| x.0)
    }
    fn tone_on(&self) -> bool {
        self.custom().map_or_else(|| self.brightness() > 0, |x| x.1)
    }
    pub(super) fn shaping_audio(&self) -> bool {
        self.tone_on() && self.controls() != VoiceShape::default()
    }
    fn set_shape(&mut self, controls: VoiceShape, on: bool) {
        if self.custom() == Some((controls, on)) {
            return;
        }
        self.shape_pending = Some((controls, on));
        self.bright = None;
        self.refused = None;
        self.changes += 1;
        self.send(Request::ShapeVoice { controls, on });
    }
    pub(super) fn quick(&mut self, to: Option<f32>, way: f32) {
        let step = STEP as i8;
        let pitch = self.controls().pitch;
        let amount = if let Some(t) = to {
            ((t.clamp(0., 1.) * 12.).round() as i8 - 6) * step
        } else {
            (((pitch as f32 / step as f32).round() as i8 + way.signum() as i8) * step)
                .clamp(-30, 30)
        };
        if self.custom().is_none() && self.tone_on() && amount > 0 {
            if to.is_some() {
                self.slide(amount as f32 / MOST_BRIGHTNESS as f32)
            } else {
                self.nudge(way)
            }
        } else {
            let mut c = self.controls();
            c.pitch = amount;
            c.formant = amount;
            self.set_shape(c, self.tone_on());
        }
    }
    pub(super) fn preset(&mut self, i: usize) {
        let mut c = self.controls();
        match i {
            0 => {
                c.pitch = 10;
                c.formant = 10;
            }
            1 => {
                c.pitch = -10;
                c.formant = -10;
            }
            2 => {
                c.pitch = 0;
                c.formant = 0;
            }
            _ => return,
        }
        self.set_shape(c, self.tone_on());
    }
    pub(super) fn adjust(&mut self, i: usize, position: Option<f32>, way: f32) {
        let mut a = self.controls().values();
        let (lo, hi) = VoiceShape::RANGES[i];
        a[i] = if let Some(t) = position {
            lo + (t.clamp(0., 1.) * f32::from(hi - lo)).round() as i8
        } else {
            (a[i] + way.signum() as i8).clamp(lo, hi)
        };
        self.set_shape(VoiceShape::from_values(a), self.tone_on());
    }
    fn paint_tone(&self, f: &mut Paper<'_>, b: Bounds) {
        let c = self.controls();
        for (i, (name, at)) in [
            tr("かんたん", "Quick"),
            tr("声質", "Tone"),
            tr("音量・歯擦音", "Dynamics"),
        ]
        .into_iter()
        .zip(parts::parts::<3>(b.local(0., 0., b.w, LOW)))
        .enumerate()
        {
            self.tier().button(
                f,
                Act::TonePage(i),
                at,
                name,
                if self.tone_page == i {
                    Face::Selected
                } else {
                    Face::Plain
                },
                true,
            );
        }
        let hint = match self.tone_page {
            0 => tr(
                "高さと響きを一緒に調整します。音量と音色の設定はそのままです。",
                "Move pitch and resonance together. EQ and dynamics stay as set.",
            ),
            1 => tr(
                "高さは音程、響きは声の太さや軽さを変えます。",
                "Pitch moves the note. Resonance changes how deep or light your voice sounds.",
            ),
            _ => tr(
                "大きな声を抑え、必要に応じて出力を調整します。上限はピークを切り揃えます。",
                "Tame loud phrases, then adjust output gain. The ceiling clips sample peaks.",
            ),
        };
        prose(f, b.local(0., 50., b.w, 52.), hint);
        if self.tone_page == 0 {
            for (i, (label, r)) in [
                tr("明るく +1", "Lift +1"),
                tr("低く −1", "Lower −1"),
                tr("両方をゼロ", "Reset both"),
            ]
            .into_iter()
            .zip(parts::parts::<3>(b.local(0., 110., b.w, LOW)))
            .enumerate()
            {
                self.tier()
                    .button(f, Act::TonePreset(i), r, label, Face::Plain, true);
            }
            for (j, name) in [tr("高さ", "Pitch"), tr("響き", "Resonance")]
                .into_iter()
                .enumerate()
            {
                let r = b.local(0., 174. + j as f32 * 34., b.w, 28.);
                line(f, r, name, 15., TEXT, Align::Start);
                line(
                    f,
                    r,
                    &format!("{:+.1} {}", c.values()[j] as f32 / 10., tr("半音", "st")),
                    15.,
                    TEXT,
                    Align::End,
                );
            }
            if c.pitch == c.formant {
                self.tier().slider(
                    f,
                    Act::Bright,
                    b.local(10., 238., b.w - 20., 40.),
                    (c.pitch as f32 + 30.) / 60.,
                    (2 * MOST_BRIGHTNESS / STEP) as usize,
                );
            }
            prose(
                f,
                b.local(0., 286., b.w, 95.),
                tr(
                    "「声質」で高さと響きを別々に調整できます。右上のスイッチで加工前後を聴き比べてください。",
                    "Open Tone to adjust each separately. Use the top switch to compare with the unprocessed voice.",
                ),
            );
        } else {
            let names = [
                tr("高さ（音程）", "Pitch"),
                tr("響き（フォルマント）", "Resonance (formants)"),
                tr("低音の厚み", "Warmth"),
                tr("高音の明瞭さ", "Clarity"),
                tr("サ行の鋭さを抑える", "Soften sibilance"),
                tr("音量を安定させる", "Level loud phrases"),
                tr("出力ゲイン", "Output gain"),
                tr("ピーク上限", "Peak ceiling"),
            ];
            for j in 0..4 {
                let i = 4 * (self.tone_page - 1) + j;
                let y = 106. + j as f32 * 72.;
                let v = c.values()[i];
                let (lo, hi) = VoiceShape::RANGES[i];
                let value = match i {
                    0 | 1 => format!("{:+.1} {}", v as f32 / 10., tr("半音", "st")),
                    4 | 5 => format!("{v}%"),
                    7 if v == 0 => tr("なし", "Off").into(),
                    7 => format!("{v} dBFS"),
                    _ => format!("{v:+} dB"),
                };
                let r = b.local(0., y, b.w, 24.);
                line(f, r, names[i], 14., TEXT, Align::Start);
                line(f, r, &value, 14., TEXT, Align::End);
                self.tier().slider(
                    f,
                    Act::Shape(i),
                    b.local(10., y + 24., b.w - 20., 40.),
                    (v - lo) as f32 / (hi - lo) as f32,
                    (hi - lo) as usize,
                );
            }
        }
        let info = if self.tone_on() {
            if c.pitch == 0 {
                say!(
                    "加工による遅れ　{} ms",
                    "Added delay · {} ms",
                    c.latency() / 48
                )
            } else if c.pitch == c.formant {
                tr(
                    "加工による遅れの目安　10〜40 ms",
                    "Typical added delay · 10–40 ms",
                )
                .into()
            } else {
                tr(
                    "加工による遅れの目安　20〜50 ms",
                    "Typical added delay · 20–50 ms",
                )
                .into()
            }
        } else {
            tr(
                "調整は保存されます。右上のスイッチで有効に。",
                "Settings retained. Switch on above to apply.",
            )
            .into()
        };
        prose(f, b.local(0., 406., b.w, 54.), &info);
    }
    fn paint_plugins(&self, f: &mut Paper<'_>, b: Bounds) {
        let rows = self.marks();
        let chosen = self.chosen_plugin();
        let mut y = 0.;
        let plain = Face::Plain;
        if let Some((at, p)) = chosen {
            let frame = b.local(0., 0., b.w, rows.len() as f32 * ROW + 6.);
            let aside = parts::SWITCH[0] + 8.;
            let row = Act::Plugin;
            self.tier()
                .list(f, Act::Plugins, frame, &rows, Some(at), row, aside);
            for (i, p) in self.plugins().iter().enumerate() {
                let x = frame.right() - parts::SWITCH[0] - 10.;
                let y = frame.y + 3. + i as f32 * ROW + (ROW - parts::SWITCH[1]) / 2.;
                self.tier().switch(f, Act::Switch(i), [x, y], p.plugin.on);
            }
            y = frame.h + GAP;
            let [a, c, d] = parts::parts(b.local(0., y, b.w, LOW));
            // Gold is for the one step that brings the plug-in back.
            if self.ready(Act::Retry) {
                let wide = area(a.x, a.y, c.right() - a.x, LOW);
                self.tier().button(
                    f,
                    Act::Retry,
                    wide,
                    tr("もう一度始める", "Start again"),
                    Face::Gold,
                    true,
                );
            } else {
                let wide = area(a.x, a.y, c.right() - a.x, LOW);
                let on = p.condition == Condition::Working;
                self.tier().button(
                    f,
                    Act::Show,
                    wide,
                    tr("編集画面を開く", "Open its window"),
                    plain,
                    on,
                );
            }
            self.tier()
                .button(f, Act::Remove, d, tr("外す", "Remove"), plain, true);
            y += LOW + GAP;
            let [a, c, d] = parts::parts(b.local(0., y, b.w, LOW));
            self.tier()
                .button(f, Act::Earlier, a, tr("上へ", "Up"), plain, at > 0);
            self.tier().button(
                f,
                Act::Later,
                c,
                tr("下へ", "Down"),
                plain,
                at + 1 < rows.len(),
            );
            self.tier().button(
                f,
                Act::Add,
                d,
                tr("VST3 を足す", "Add VST3"),
                plain,
                rows.len() < MOST,
            );
            y += LOW + GAP;
            let row = b.local(0., y, b.w, parts::SWITCH[1]);
            let label = if p.plugin.guard && (!p.plugin.on || !self.plugins_on()) {
                tr("保護は無効（停止中）", "Guard inactive (off)")
            } else {
                tr("止まったら、声を送らない", "Send nothing if it stops")
            };
            line(
                f,
                row.local(4., 0., row.w - 60., row.h),
                label,
                16.,
                TEXT,
                Align::Start,
            );
            let x = row.right() - parts::SWITCH[0] - 10.;
            self.tier()
                .switch(f, Act::Guard, [x, row.y], p.plugin.guard);
            y += row.h;
        } else {
            let add = b.local(0., 0., b.w, HIGH);
            self.tier().button(
                f,
                Act::Add,
                add,
                tr("VST3 を足す", "Add VST3"),
                Face::Gold,
                true,
            );
            y += HIGH + GAP;
        }
        let removed = self.status.as_ref().map(|s| s.removed_plugin.as_deref());
        // There is no room for it in a full list, neither there nor here.
        if let Some(Some(name)) = removed
            && rows.len() < MOST
        {
            let label = say!("{name} を元に戻す", "Bring back {name}");
            let at = b.local(0., y, b.w, LOW);
            self.tier().button(f, Act::Restore, at, &label, plain, true);
            y += LOW + GAP;
        }
        prose(f, b.local(0., y + 6., b.w, 62.), &self.note());
    }
    fn paint_files(&self, f: &mut Paper<'_>, b: Bounds) {
        let mut y = 0.;
        let files = self.shelf.as_ref().map_or(&[][..], |s| &s.files);
        if !files.is_empty() {
            let rows: Vec<_> = files
                .iter()
                .map(|p| Line {
                    text: shelf::name(p),
                    quiet: false,
                })
                .collect();
            let h = rows.len().min(FILE_ROWS) as f32 * ROW + 6.;
            let at = b.local(0., 0., b.w, h);
            self.tier()
                .list(f, Act::Files, at, &rows, self.wanted_file(), Act::File, 0.);
            y = h + GAP;
        }
        let [other, put] = parts::parts(b.local(0., y, b.w, LOW));
        self.tier().button(
            f,
            Act::Browse,
            other,
            tr("ほかの場所", "Elsewhere"),
            Face::Plain,
            true,
        );
        let ready = self.ready(Act::Put);
        self.tier()
            .button(f, Act::Put, put, tr("足す", "Add"), Face::Gold, ready);
        prose(f, b.local(0., y + LOW + 14., b.w, 62.), &self.note());
    }

    fn replay(&self) -> Option<&Remembered> {
        self.status.as_ref().map(|s| &s.replay)
    }
    fn take(&self) -> Option<&TakeStatus> {
        self.replay()?.take.as_ref()
    }
    fn playing(&self) -> bool {
        self.take().is_some_and(|t| t.playing)
    }
    /// How much of the replay is filled. None while it is off.
    pub(super) fn remembered(&self) -> Option<f32> {
        let r = self.replay().filter(|r| r.on)?;
        Some((r.held / 1000) as f32 / 30.)
    }
    /// Devices where the replay may be heard: never the one that others hear. Cables come last.
    pub(super) fn ears(&self) -> Vec<&Device> {
        let route = self.status.as_ref().and_then(|s| s.route.as_ref());
        let sent = route.map(|r| &r.output.id);
        let mut list = self.choices(false);
        list.retain(|d| Some(&d.id) != sent);
        list.sort_by_key(|d| virtual_cable(&d.name));
        list
    }
    fn written(&self) -> Option<&Written> {
        self.status.as_ref()?.caption.as_ref()
    }
    /// The newest words, as many as fit in one line of the window.
    pub(super) fn said(&self) -> Option<String> {
        const ROOM: f32 = 22.;
        if let Some(s) = self.spoken().filter(|s| s.on) {
            let some = self.light() == Light::Open && !lost(s) && !s.heard.is_empty();
            return some.then(|| tail(&s.heard, ROOM));
        }
        let c = self.written().filter(|c| c.stage == Stage::Listening)?;
        if self.light() != Light::Open {
            return None;
        }
        let text = if c.now.is_empty() {
            c.lines.last()?
        } else {
            &c.now
        };
        Some(tail(text, ROOM))
    }
    fn paint_caption(&self, f: &mut Paper<'_>, b: Bounds) {
        let hint = if self.spoken().is_some_and(|s| s.on) {
            tr(
                "「別の声で話す」と認識を共有中です。言語はそちらで変更できます。",
                "Recognition is shared. Change language in the other voice settings.",
            )
        } else {
            tr(
                "字幕は OBS などで使えます。言語を選ぶと「別の声で話す」の認識も手動で固定します。",
                "Use captions in OBS. Selecting a mode also locks recognition for the other voice.",
            )
        };
        prose(f, b, hint);
        let Some(c) = self.written() else { return };
        self.paint_ears_of(f, b.local(0., 50., b.w, LOW), c.engine);
        let b = b.local(0., 98., b.w, b.h - 98.);
        if matches!(c.stage, Stage::Starting | Stage::Listening) {
            return self.paint_words(f, b, c);
        }
        let about = match c.engine {
            Engine::Light => tr(
                "日本語を CPU だけで聞き取る。ゲームの邪魔をしにくい。",
                "Japanese only, on the CPU. It leaves the graphics chip to your game.",
            ),
            Engine::Exact => tr(
                "日本語を GPU で聞き取る。間違いが少ない。",
                "Japanese, on the graphics chip. It makes fewer mistakes.",
            ),
            Engine::ExactEnglish => tr(
                "英語を GPU で認識します。「日本語 高精度」と同じモデルを使います。",
                "English, on the graphics chip. Uses the JP Exact model.",
            ),
        };
        let used = prose(f, b, about);
        let b = b.local(0., used + 10., b.w, b.h - used - 10.);
        let row = b.local(0., 0., b.w, HIGH);
        let notes = |f: &mut Paper<'_>, mut y: f32, list: &[&str]| {
            for text in list {
                y += prose(f, b.local(0., y, b.w, b.h - y), text) + 8.;
            }
        };
        let cost = if c.engine == Engine::Light {
            tr(
                "話している間だけ、CPU 1 コアの約 35% とメモリー約 330 MB を使う。黙っている間は計算しない。",
                "While you talk, it uses about 35% of one CPU core, and about 330 MB of memory. In pauses it rests.",
            )
        } else {
            tr(
                "話している間だけ、GPU と CPU 1 コアの約 25% を使う。ビデオメモリーを約 1 GB 使う。黙っている間は計算しない。",
                "While you talk, it uses the graphics chip and about 25% of one CPU core. It needs about 1 GB of video memory. In pauses it rests.",
            )
        };
        let private = tr(
            "文字にする作業は、この PC の中だけで行う。言葉はファイルに残さず、切ると消える。",
            "All of this happens on this PC. Your words are not saved to a file, and are gone once you switch this off.",
        );
        match &c.stage {
            Stage::Absent => {
                let (label, from) = parts_of_an_ear(c.engine);
                self.tier()
                    .button(f, Act::Fetch, row, label, Face::Gold, true);
                notes(f, 62., &[from, private, cost]);
            }
            &Stage::Fetching { got, total } => {
                self.paint_fetching(f, b, percent(got, total));
                let after = tr(
                    "終わると、そのまま字幕が始まる。",
                    "Captions start by themselves afterwards.",
                );
                notes(f, 104., &[after, private]);
            }
            Stage::Failed => {
                let title = tr("字幕が止まった", "Captions have stopped");
                line(f, b.local(0., 0., b.w, 24.), title, 14., TEXT, Align::Start);
                let here = tr("声はそのまま届いている。", "Your voice is still sent.");
                let detail = c.detail.as_deref().unwrap_or_default();
                let y = 28. + prose(f, b.local(0., 28., b.w, 120.), &format!("{here}{detail}"));
                let label = tr("もう一度", "Try again");
                let again = b.local(0., y + 12., b.w, HIGH);
                self.tier()
                    .button(f, Act::Fetch, again, label, Face::Gold, true);
                let repair = tr(
                    "部品が欠けたり壊れたりしていれば、ダウンロードし直す。",
                    "Parts that are missing or damaged are downloaded again.",
                );
                notes(f, y + 74., &[repair]);
            }
            Stage::Ready => {
                let label = tr("字幕を始める", "Start captions");
                self.tier()
                    .button(f, Act::Write, row, label, Face::Gold, true);
                notes(f, 62., &[private, cost]);
            }
            Stage::Starting | Stage::Listening => {}
        }
    }
    /// Who listens, for the captions and for the other voice.
    fn can_choose_engine(&self) -> bool {
        self.written().is_some_and(|c| {
            !matches!(c.stage, Stage::Fetching { .. })
                && if self.side == Side::Star(Speak) {
                    !c.on
                } else {
                    !self.spoken().is_some_and(|s| s.on)
                }
        })
    }
    fn paint_ears_of(&self, f: &mut Paper<'_>, row: Bounds, chosen: Engine) {
        let names = [
            (Engine::Light, tr("日本語 軽量", "JP Light")),
            (Engine::Exact, tr("日本語 高精度", "JP Exact")),
            (Engine::ExactEnglish, tr("英語", "English")),
        ];
        let places = parts::parts::<3>(row);
        for ((engine, name), at) in names.into_iter().zip(places) {
            let mark = if engine == chosen { "★" } else { "☆" };
            let label = format!("{mark} {name}");
            self.tier().button(
                f,
                Act::By(engine),
                at,
                &label,
                if engine == chosen {
                    Face::Selected
                } else {
                    Face::Plain
                },
                self.can_choose_engine(),
            );
        }
    }
    /// How far a download is, and the way to break it off. As high as 90.
    fn paint_fetching(&self, f: &mut Paper<'_>, b: Bounds, share: u64) {
        let text = say!(
            "音声認識を準備中　{share}%",
            "Setting up speech recognition · {share}%"
        );
        line(f, b.local(0., 0., b.w, 24.), &text, 14., TEXT, Align::Start);
        let bar = b.local(0., 32., b.w, 4.);
        f.canvas.rect(bar, 2., 0x2b3757, 0.);
        if share > 0 {
            let done = area(bar.x, bar.y, bar.w * share as f32 / 100., 4.);
            f.canvas.rect(done, 2., KEPT, 0.);
        }
        let (row, label) = (b.local(0., 52., b.w, LOW), tr("キャンセル", "Cancel"));
        self.tier()
            .button(f, Act::Hush, row, label, Face::Plain, true);
    }

    pub(super) fn spoken(&self) -> Option<&Speech> {
        self.status.as_ref()?.speech.as_ref()
    }
    pub(super) fn voice(&self) -> Option<&Voice> {
        self.spoken()?.voice.as_ref()
    }
    /// Another voice is wanted, and does not come.
    pub(super) fn mute_by_fault(&self) -> bool {
        self.spoken().is_some_and(|s| s.on && lost(s))
    }
    fn pace(&self) -> u32 {
        let confirmed = self.spoken().map_or(100, |s| s.speed);
        self.pace.unwrap_or(confirmed)
    }
    fn hurry(&mut self, percent: u32) {
        if percent != self.pace() {
            self.refused = None;
            self.changes += 1;
            self.pace = Some(percent);
            self.send(Request::SpeakSpeed { percent });
        }
    }
    pub(super) fn slide_pace(&mut self, to: f32) {
        let steps = ((FASTEST - SLOWEST) / PACE) as f32;
        self.hurry(SLOWEST + (to.clamp(0., 1.) * steps).round() as u32 * PACE);
    }
    pub(super) fn nudge_pace(&mut self, way: f32) {
        let at = self.pace() / PACE;
        let to = if way < 0. { at - 1 } else { at + 1 };
        self.hurry((to * PACE).clamp(SLOWEST, FASTEST));
    }
    fn paint_speak(&self, f: &mut Paper<'_>, b: Bounds) {
        prose(
            f,
            b,
            tr(
                "マイクの声を文字に変換し、選んだ声で読み上げます。有効にすると元の声は送信しません。",
                "Hears your words and says them in a voice of your choice. While on, your own voice is never sent.",
            ),
        );
        let (Some(s), Some(c)) = (self.spoken(), self.written()) else {
            return;
        };
        let plain = Face::Plain;
        let row = b.local(0., 48., b.w, LOW);
        let words = row.local(0., 0., b.w - 104., LOW);
        let (from, name) = match &s.voice {
            Some(v) => (v.program.name(), &*v.name),
            None => (tr("声", "Voice"), tr("未選択", "Not selected")),
        };
        let from_at = words.local(0., 0., words.w, 16.);
        line(f, from_at, from, 12., QUIET, Align::Start);
        let name_at = words.local(0., 16., words.w, 22.);
        line(f, name_at, name, 14., TEXT, Align::Start);
        let label = if s.voice.is_some() {
            tr("変更", "Change")
        } else {
            tr("声を選ぶ", "Choose")
        };
        let change = row.local(b.w - 96., 0., 96., LOW);
        let face = if s.voice.is_some() { plain } else { Face::Gold };
        self.tier()
            .button(f, Act::Voices, change, label, face, true);

        let row = b.local(0., 94., b.w, LOW);
        let pace = self.pace();
        let title = say!("速さ {pace}%", "Speed {pace}%");
        let at = row.local(0., 0., 92., LOW);
        line(f, at, &title, 14., TEXT, Align::Start);
        self.tier().slider(
            f,
            Act::Pace,
            row.local(104., 0., b.w - 216., LOW),
            (pace.clamp(SLOWEST, FASTEST) - SLOWEST) as f32 / (FASTEST - SLOWEST) as f32,
            ((FASTEST - SLOWEST) / PACE) as usize,
        );
        self.paint_try(f, row.local(b.w - 96., 0., 96., LOW));

        let target = s
            .voice
            .as_ref()
            .and_then(|v| undenoise_service::voice_engine(v, c.engine));
        let busy = s.on || c.on || matches!(c.stage, Stage::Fetching { .. });
        let title = match target {
            _ if c.on && s.on => tr(
                "字幕と共有中・変更は字幕OFF後",
                "Turn captions off to change",
            ),
            _ if c.on => tr("字幕を使用中・字幕側で変更", "Change in caption settings"),
            None if s.voice.is_some() => tr(
                "言語不明・手動で確認（字幕共通）",
                "Unknown · check language / CC",
            ),
            Some(e) if e != c.engine && busy => {
                tr("認識を維持中（字幕共通）", "Current mode held · shared")
            }
            Some(Engine::ExactEnglish) if c.engine != Engine::ExactEnglish => {
                tr("英語推奨（GPU・字幕共通）", "English suggested · GPU / CC")
            }
            Some(_) if target != Some(c.engine) => {
                tr("日本語推奨（字幕共通）", "Japanese suggested / CC")
            }
            _ => tr("音声認識（字幕共通）", "Recognition / shared with CC"),
        };
        let at = b.local(0., 136., b.w, 30.);
        line(
            f,
            at.local(0., 0., b.w - 112., 30.),
            title,
            12.,
            QUIET,
            Align::Start,
        );
        let mode = if s.follow_voice {
            tr("★ 自動", "★ Auto")
        } else {
            tr("☆ 自動", "☆ Auto")
        };
        self.tier().button(
            f,
            Act::FollowVoice,
            at.local(b.w - 106., 0., 106., 30.),
            mode,
            if s.follow_voice {
                Face::Selected
            } else {
                plain
            },
            !busy,
        );
        self.paint_ears_of(f, b.local(0., 170., b.w, LOW), c.engine);

        let row = b.local(0., 212., b.w, HIGH);
        let mut y = 268.;
        let (title, notes) = match (s, &c.stage) {
            (_, &Stage::Fetching { got, total }) => {
                self.paint_fetching(f, b.local(0., 212., b.w, 90.), percent(got, total));
                y = 312.;
                (String::new(),vec![tr("ダウンロード中です。この画面からの導入では、完了後に「この声で話す」で切り替えます。","Downloading. When setup from this page finishes, select Speak in this voice to switch.").into()])
            }
            _ if s.voice.is_none() => {
                let panel = row.local(0., 0., row.w, 82.);
                f.canvas.rect(panel, 12., parts::FACE, 0.);
                f.canvas.rect_alpha(panel, 12., KEPT, 0.5, 1.);
                for (i, label) in [
                    tr("1　読み上げる声を選ぶ", "1   Choose a voice"),
                    tr(
                        "2　話す言語を確認し、音声認識を準備",
                        "2   Check language and set up recognition",
                    ),
                    tr(
                        "3　「この声で話す」で開始",
                        "3   Select Speak in this voice to start",
                    ),
                ]
                .into_iter()
                .enumerate()
                {
                    line(
                        f,
                        panel.local(12., 5. + 24. * i as f32, panel.w - 24., 24.),
                        label,
                        14.,
                        if i == 0 { KEPT } else { QUIET },
                        Align::Start,
                    );
                }
                y = 308.;
                (String::new(),vec![tr("設定中は元の音声経路が続きます。送信を止めるにはミュートしてください。","Your current audio stays live during setup. Mute to stop sending.").into(),rules().into()])
            }
            (Speech { deaf: true, .. }, _) => {
                let light = c.engine == Engine::Light;
                let failed = c.stage == Stage::Failed;
                let label = match (light, failed) {
                    (true, false) => tr("音声認識を導入（約65 MB）", "Set up recognition (65 MB)"),
                    (false, false) => {
                        tr("音声認識を導入（約490 MB）", "Set up recognition (490 MB)")
                    }
                    (true, true) => tr("再試行（約65 MB）", "Retry (65 MB)"),
                    (false, true) => tr("再試行（約490 MB）", "Retry (490 MB)"),
                };
                self.tier()
                    .button(f, Act::Fetch, row, label, Face::Gold, true);
                let title = if failed {
                    tr("導入できませんでした", "Setup failed")
                } else if self.setup_hint {
                    tr(
                        "音声認識を導入すると開始できます",
                        "Set up recognition before starting",
                    )
                } else {
                    tr(
                        "話した言葉を文字にするために必要です",
                        "Recognition turns your speech into text",
                    )
                };
                let mut notes=vec![if light{tr("日本語の音声認識に Vosk を使います。初回のみ github.com と alphacephei.com から取得し、この PC で処理します。","Vosk recognises Japanese on this PC. One-time download from github.com and alphacephei.com.")}else{tr("この PC で音声認識するために Whisper を使います。既存のモデルがなければ huggingface.co から取得します。","Whisper runs on this PC. If needed, the model downloads from huggingface.co.")}.into()];
                if failed {
                    notes.push(
                        tr(
                            "通信環境と空き容量を確認し、再試行してください。",
                            "Check connectivity and disk space, then retry.",
                        )
                        .into(),
                    );
                    if let Some(detail) = c.detail.as_deref() {
                        notes.push(start_of(detail, 42.));
                    }
                }
                notes.push(
                    tr(
                        "導入だけでは声は切り替わりません。",
                        "Setup alone does not switch your voice.",
                    )
                    .into(),
                );
                (title.into(), notes)
            }
            (Speech { on: false, .. }, _) => {
                let label = tr("この声で話す", "Speak in this voice");
                self.tier()
                    .button(f, Act::Speak, row, label, Face::Gold, true);
                self.speak_notes()
            }
            (s, _) if s.stage == SpeechStage::Failed => {
                let [again, own] = parts::parts(row);
                self.tier().button(
                    f,
                    Act::Speak,
                    again,
                    tr("もう一度", "Try again"),
                    Face::Gold,
                    true,
                );
                let label = tr("自分の声に戻す", "Use my own voice");
                self.tier().button(f, Act::Own, own, label, plain, true);
                let title = tr("別の声が止まった", "The other voice has stopped");
                let silent = tr(
                    "自分の声も、代わりの声も届いていない。",
                    "Neither voice is sent now. ",
                );
                let why = s.detail.as_deref().unwrap_or_default();
                (title.into(), vec![format!("{silent}{why}")])
            }
            (s, _) => {
                let label = tr("自分の声に戻す", "Use my own voice");
                self.tier().button(f, Act::Own, row, label, plain, true);
                self.speak_state(s)
            }
        };
        if let Some(e) = &self.refused {
            let text = say!("操作できなかった。{e}", "That did not work. {e}");
            y += prose(f, b.local(0., y, b.w, b.h - y), &text) + 6.;
        }
        if !title.is_empty() {
            line(f, b.local(0., y, b.w, 24.), &title, 14., TEXT, Align::Start);
            y += 28.;
        }
        for text in &notes {
            y += prose(f, b.local(0., y, b.w, b.h - y), text) + 6.;
        }
    }
    /// What to know before the first word.
    fn speak_notes(&self) -> (String, Vec<String>) {
        let late = if self
            .voice()
            .is_some_and(|v| v.program == Program::Voicepeak)
        {
            tr(
                "VOICEPEAK は文ごとに起動するため、読み上げまで数秒かかる場合があります。",
                "VOICEPEAK starts for each sentence and may take several seconds to respond.",
            )
        } else {
            tr(
                "話し終えてから読み上げるため、会話には遅れが生じます。",
                "Playback starts after each utterance. Expect a delay.",
            )
        };
        (
            tr(
                "話す言語に合う声を選んでください",
                "Choose a voice matching your language",
            )
            .into(),
            vec![
                tr(
                    "自動は停止中に声の言語に合わせます。言語を押すと手動で固定します。英語は GPU を使用し、翻訳はしません。",
                    "Auto follows supported voices while idle. Select a language to lock it. English uses the GPU. No translation.",
                )
                .into(),
                late.into(),
                rules().into(),
            ],
        )
    }
    fn speak_state(&self, s: &Speech) -> (String, Vec<String>) {
        let program = s.voice.as_ref().map_or("", |v| v.program.name());
        match s.stage {
            SpeechStage::Waiting => (
                say!("{program} が返事をしない", "{program} does not answer"),
                vec![
                    say!(
                        "{program} を開くと、自動で始まる。それまでは、自分の声も届かない。",
                        "Open {program}, and it starts by itself. Until then, not even your own voice is sent."
                    ),
                    s.detail.clone().unwrap_or_default(),
                ],
            ),
            SpeechStage::Ready => {
                let title = match (s.speaking, s.waiting) {
                    (_, 1..) => say!("読み上げ中　残り {} 件", "Speaking, {} to go", s.waiting),
                    (true, _) => tr("読み上げ中", "Speaking").into(),
                    _ => tr("音声認識 待機中", "Ready for speech").into(),
                };
                let heard = if s.heard.is_empty() {
                    tr(
                        "話すと、認識した言葉がここに表示されます。",
                        "Talk, and the words that it heard appear here.",
                    )
                    .into()
                } else {
                    say!("聞き取り：{}", "Heard: {}", tail(&s.heard, 60.))
                };
                (title, vec![heard, rules().into()])
            }
            _ => (
                tr("準備中", "Getting ready").into(),
                vec![tr("声はまだ届いていない。", "Nothing is sent yet.").into()],
            ),
        }
    }
    fn can_preview(&self) -> bool {
        self.spoken().is_some_and(|s| s.trying)
            || self.voice().is_some_and(|v| {
                self.side != Side::Voices || self.cast.iter().any(|c| c.voices.contains(v))
            })
    }
    fn paint_try(&self, f: &mut Paper<'_>, at: Bounds) {
        let trying = self.spoken().is_some_and(|s| s.trying);
        let label = if trying {
            tr("止める", "Stop")
        } else {
            tr("試し聴き", "Hear it")
        };
        self.tier()
            .button(f, Act::Try, at, label, Face::Plain, self.can_preview());
    }

    pub(super) fn avatar(&self) -> Option<&Avatar> {
        self.status.as_ref()?.avatar.as_ref()
    }
    /// For the round window.
    pub(super) fn mouth(&self) -> Option<&[f32; 5]> {
        let a = self.avatar()?;
        let shown = a.on && a.stage == AvatarStage::Ready && self.light() == Light::Open;
        shown.then_some(&a.vowels)
    }
    fn paint_target(&self, f: &mut Paper<'_>, b: Bounds, kind: Destination, key: &str) {
        use Destination::*;
        for (i, mode) in [Shared, Owner, Companion, Local].into_iter().enumerate() {
            let row = parts::parts::<2>(b.local(0., (i / 2) as f32 * 48., b.w, LOW))[i % 2];
            self.tier().button(
                f,
                Act::Subject(mode),
                row,
                mode.label(),
                if kind == mode {
                    Face::Selected
                } else {
                    Face::Plain
                },
                true,
            );
        }
        let info = match kind {
            Shared => tr(
                "既定の受信キー un-motion/frame を使う全員に、本人の口形を送ります。",
                "Send the owner's mouth to all subscribers on un-motion/frame.",
            ),
            Owner => tr(
                "U.N. Avatar の「受け取る動きの名前」と同じ名前を入力します。同じ名前の受信先はすべて動きます。",
                "Match “Name of the motion” in U.N. Avatar. All avatars using this name can respond.",
            ),
            Companion => tr(
                "相棒の「受け取る動きの名前」を1つだけ設定し、同じ名前を入力します。相棒の ID としても使います。",
                "Set one dedicated key for the companion. Enter it below. The key is also the companion ID.",
            ),
            Local => tr(
                "UNLink の登録済みルート名を入力します。本人のマイク専用です。未登録なら送信しません。",
                "Enter a configured UNLink route for the owner's microphone. Missing routes stop output.",
            ),
        };
        prose(f, b.local(0., 104., b.w, 76.), info);
        if kind != Shared {
            line(
                f,
                b.local(0., 184., b.w, 22.),
                if kind == Local {
                    tr("ルート名（例 lip）", "Route name (e.g. lip)")
                } else {
                    tr(
                        "受け取る動きの名前（例 studio/guest）",
                        "Name of the motion (e.g. studio/guest)",
                    )
                },
                14.,
                TEXT,
                Align::Start,
            );
            let field = b.local(0., 211., b.w, HIGH);
            f.canvas.rect(field, 10., parts::FACE, 0.);
            f.canvas.rect(
                field,
                10.,
                if f.focused(Act::TargetKey) {
                    GOLD
                } else {
                    EDGE
                },
                1.,
            );
            let look = unuit_ui::stage::TextLook::new(TextStyle::new(15.), TEXT, 0x346590).pad(10.);
            if f.field(Act::TargetKey, field, key, &look).is_err() {
                line(
                    f,
                    field,
                    tr("入力欄を表示できません", "Field unavailable"),
                    13.,
                    TEXT,
                    Align::Center,
                );
            }
            let rule = tr(
                "文字・数字・ピリオド・_・- を使用し、/ で区切れます。128 バイト以内。共有キーは使えません。",
                "Up to 128 bytes. Use letters, digits, . _ - and / separators. No shared key or wildcards.",
            );
            prose(f, b.local(0., 264., b.w, 80.), rule);
        }
        let [cancel, save] = parts::parts(b.local(0., 350., b.w, HIGH));
        self.tier().button(
            f,
            Act::CancelTarget,
            cancel,
            tr("キャンセル", "Cancel"),
            Face::Plain,
            true,
        );
        self.tier().button(
            f,
            Act::ApplyTarget,
            save,
            tr("保存", "Save"),
            Face::Gold,
            kind.target(key).valid(),
        );
        if let Some(e) = &self.refused {
            prose(f, b.local(0., 407., b.w, 68.), e);
        }
    }
    fn paint_avatar(&self, f: &mut Paper<'_>, b: Bounds) {
        let Some(a) = self.avatar() else { return };
        let kind = Destination::from_target(&a.target);
        let key = a.target.route().map_or("un-motion/frame", |(_, k)| k);
        line(
            f,
            b.local(0., 0., b.w - 105., 20.),
            kind.label(),
            14.,
            QUIET,
            Align::Start,
        );
        line(
            f,
            b.local(0., 21., b.w - 105., 22.),
            key,
            14.,
            TEXT,
            Align::Start,
        );
        let change = b.local(b.w - 98., 1., 98., LOW);
        self.tier().button(
            f,
            Act::MouthTarget,
            change,
            tr("変更", "Change"),
            Face::Plain,
            !a.on,
        );
        self.paint_vowels(f, b.local(0., 56., b.w, 206.), a);
        let row = b.local(0., 276., b.w, HIGH);
        let refused = (self.refused.as_ref())
            .map(|e| say!("操作できなかった。{e}", "That did not work. {e}"));
        let why = match a.detail.as_deref().unwrap_or_default() {
            "missing UNLink local route" => tr(
                "UNLink にこのルートがありません。",
                "No such route in UNLink.",
            ),
            "microphone input requires an owner route" => {
                tr("本人用のルートを選んでください。", "Select an owner route.")
            }
            reason => reason,
        };
        let (label, act, face, state) = match a.stage {
            _ if !a.on => (
                tr("口の動きを伝える", "Pass the mouth on"),
                Act::Mouth,
                Face::Gold,
                String::new(),
            ),
            AvatarStage::Failed => (
                tr("もう一度始める", "Start it again"),
                Act::Mouth,
                Face::Gold,
                say!(
                    "止まった。声はそのまま届いている。{why}",
                    "It has stopped. Your voice goes on. {why}"
                ),
            ),
            _ => (
                tr("やめる", "Stop"),
                Act::Rest,
                Face::Plain,
                if a.stage == AvatarStage::Starting {
                    tr("接続中…", "Connecting…")
                } else if self.light() != Light::Open {
                    tr(
                        "送信待機中 · 声の送信中に口形が動きます",
                        "Idle · Mouth motion follows outgoing audio",
                    )
                } else if kind == Destination::Local {
                    tr(
                        "口形を送信中 · 受信の確認はできません",
                        "Sending shapes · Receipt not confirmed",
                    )
                } else if !a.heard {
                    tr(
                        "受信待ち · U.N. Avatar の「受け取る動きの名前」を確認してください。",
                        "Waiting for a receiver. Check the key in U.N. Avatar.",
                    )
                } else {
                    tr(
                        "受信先を検出 · 口形を送信中",
                        "Subscriber detected · Sending mouth shapes",
                    )
                }
                .into(),
            ),
        };
        self.tier().button(f, act, row, label, face, true);
        let usual = tr(
            "この PC 内で口形だけを送ります。音声は送りません。送信先を変えるには、まず連携を OFF にしてください。",
            "Only mouth shapes are shared on this PC. No audio. Switch the link off before changing destinations.",
        );
        let mut y = 342.;
        for text in [refused.unwrap_or_default(), state, usual.into()] {
            if !text.is_empty() && y < b.h - 20. {
                y += prose(f, b.local(0., y, b.w, b.h - y), &text) + 6.;
            }
        }
    }
    /// A star among the five vowels, and the mouth that is passed on.
    fn paint_vowels(&self, f: &mut Paper<'_>, b: Bounds, a: &Avatar) {
        f.canvas.rect(b, 12., parts::FACE, 0.);
        f.canvas.rect(b, 12., parts::BORDER, 1.);
        let [x, y] = [b.x + 108., b.y + b.h / 2. + 6.];
        let corner = |i: usize, r: f32| {
            let t = TAU * i as f32 / 5. - PI / 2.;
            [x + r * t.cos(), y + r * t.sin()]
        };
        for i in 0..5 {
            let ([ax, ay], [bx, by]) = (corner(i, 62.), corner((i + 1) % 5, 62.));
            f.canvas.line(ax, ay, bx, by, 1., EDGE, 0.6);
        }
        let names = tr("あいうえお", "AIUEO");
        for (i, name) in names.chars().enumerate() {
            let [cx, cy] = corner(i, 80.);
            let ink = if a.vowels[i] > 0.15 { TEXT } else { QUIET };
            let at = area(cx - 12., cy - 12., 24., 24.);
            line(f, at, &name.to_string(), 15., ink, Align::Center);
        }
        let open = a.vowels.iter().sum::<f32>();
        // The level is at most three quarters, see `undenoise_lips`.
        let pull = |k: usize| {
            let sum = (0..5).map(|i| a.vowels[i] * corner(i, 62. / 0.75)[k]);
            sum.sum::<f32>() + (1. - open) * [x, y][k]
        };
        let lit = a.on && self.light() == Light::Open;
        let at = if lit {
            let [px, py] = [pull(0) - x, pull(1) - y];
            let far = (px.hypot(py) / 62.).max(1.);
            [x + px / far, y + py / far]
        } else {
            [x, y]
        };
        star::star(&mut f.canvas, at, 11., if lit { GOLD } else { EDGE });
        let at = [b.x + b.w - 92., b.y + b.h / 2.];
        star::mouth(
            &mut f.canvas,
            at,
            46.,
            &a.vowels,
            if lit { KEPT } else { EDGE },
        );
    }
    pub(super) fn sung(&self) -> Option<&Tune> {
        self.status.as_ref()?.tune.as_ref()
    }
    /// The names of the last notes for the ring of the window, the newest last.
    pub(super) fn melody(&self) -> Vec<usize> {
        let Some(t) = self.sung().filter(|t| t.on) else {
            return vec![];
        };
        let new = |n: &&SungNote| n.end.is_none_or(|e| t.clock.saturating_sub(e) < 300);
        let names = t.shown.iter().filter(new).map(|n| usize::from(n.key % 12));
        let mut names: Vec<_> = names.collect();
        names.drain(..names.len().saturating_sub(6));
        names
    }
    /// What was asked for last, or else what is confirmed.
    fn tone(&self) -> (Key, i8) {
        let confirmed = self.sung().map_or((Key::All, 0), |t| (t.key, t.octaves));
        self.tune.unwrap_or(confirmed)
    }
    fn retune(&mut self, key: Key, octaves: i8) {
        if (key, octaves) != self.tone() {
            self.refused = None;
            self.changes += 1;
            self.tune = Some((key, octaves));
            self.send(Request::TuneBy { key, octaves });
        }
    }
    pub(super) fn slide_tune(&mut self, act: Act, to: f32) {
        let step = |steps: f32| (to.clamp(0., 1.) * steps).round() as i8;
        let (key, _) = self.tone();
        if act == Act::Octave {
            self.retune(key, step(2. * f32::from(MOST_OCTAVES)) - MOST_OCTAVES);
        } else {
            self.root(step(11.) as u8);
        }
    }
    pub(super) fn nudge_tune(&mut self, act: Act, way: f32) {
        let step = if way < 0. { -1 } else { 1 };
        let (key, octaves) = self.tone();
        if act == Act::Octave {
            self.retune(key, (octaves + step).clamp(-MOST_OCTAVES, MOST_OCTAVES));
        } else if let Some(from) = from_of(key) {
            self.root((from as i8 + step).clamp(0, 11) as u8);
        }
    }
    fn root(&mut self, from: u8) {
        let (key, octaves) = self.tone();
        let key = match key {
            Key::All => return,
            Key::Major { .. } => Key::Major { from },
            Key::Minor { .. } => Key::Minor { from },
        };
        self.retune(key, octaves);
    }
    fn paint_tune(&self, f: &mut Paper<'_>, b: Bounds) {
        prose(
            f,
            b,
            tr(
                "歌い終えたら下のボタンを DAW の楽器トラックへドラッグ。リアルタイム入力には仮想ポートを使います。",
                "After singing, drag the notes onto an instrument track. Only live input needs a MIDI port.",
            ),
        );
        let Some(t) = self.sung() else { return };
        let plain = Face::Plain;
        let row = b.local(0., 48., b.w, LOW);
        let words = row.local(0., 0., b.w - 104., LOW);
        let title = tr("送り先", "Goes to");
        line(
            f,
            words.local(0., 0., words.w, 16.),
            title,
            12.,
            QUIET,
            Align::Start,
        );
        let none = tr("採譜のみ（送信なし）", "Notes only (no output)");
        let name = t.output.as_deref().unwrap_or(none);
        line(
            f,
            words.local(0., 16., words.w, 22.),
            name,
            14.,
            TEXT,
            Align::Start,
        );
        let change = row.local(b.w - 96., 0., 96., LOW);
        self.tier()
            .button(f, Act::Ports, change, tr("変える", "Change"), plain, true);

        let (key, octaves) = self.tone();
        let from = from_of(key).unwrap_or(0);
        let kinds = [
            (
                Act::AllNotes,
                tr("すべての音", "All notes"),
                key == Key::All,
            ),
            (
                Act::Major,
                tr("長調", "Major"),
                matches!(key, Key::Major { .. }),
            ),
            (
                Act::Minor,
                tr("短調", "Minor"),
                matches!(key, Key::Minor { .. }),
            ),
        ];
        let places = parts::parts::<3>(b.local(0., 94., b.w, LOW));
        for ((act, name, on), at) in kinds.into_iter().zip(places) {
            let mark = if on { "★" } else { "☆" };
            self.tier()
                .button(f, act, at, &format!("{mark} {name}"), plain, true);
        }
        let half = (b.w - 20.) / 2.;
        let title = match octaves {
            0 => tr("高さ 歌ったまま", "As high as you sing").into(),
            _ => say!("高さ {octaves:+} オクターブ", "{octaves:+} octaves"),
        };
        let at = b.local(0., 138., half, 18.);
        line(f, at, &title, 12., QUIET, Align::Start);
        self.tier().slider(
            f,
            Act::Octave,
            b.local(10., 156., half - 20., 34.),
            f32::from(octaves + MOST_OCTAVES) / f32::from(2 * MOST_OCTAVES),
            2 * MOST_OCTAVES as usize,
        );
        if key != Key::All {
            let right = b.local(half + 20., 0., half, b.h);
            let title = say!("主音 {}", "Key of {}", note_name(from));
            let at = right.local(0., 138., half, 18.);
            line(f, at, &title, 12., QUIET, Align::Start);
            let at = right.local(10., 156., half - 20., 34.);
            self.tier()
                .slider(f, Act::Root, at, f32::from(from) / 11., 11);
        }
        self.paint_roll(f, b.local(0., 200., b.w, 108.), t);

        let row = b.local(0., 320., b.w, HIGH);
        let count = t.count;
        if !t.on && count == 0 {
            let label = tr("歌い始める", "Start humming");
            self.tier()
                .button(f, Act::Hum, row, label, Face::Gold, true);
        } else {
            let [keep, forget] = parts::parts(b.local(0., 370., b.w, LOW));
            self.tier().button(
                f,
                Act::DragTune,
                row,
                &say!(
                    "DAW へドラッグ  ·  {count} 音",
                    "Drag to DAW  ·  {count} notes"
                ),
                Face::Gold,
                count > 0,
            );
            let label = tr("ファイルに保存", "Save to a file");
            self.tier()
                .button(f, Act::Keep, keep, label, plain, count > 0);
            let label = tr("覚えた音を消す", "Forget the notes");
            self.tier()
                .button(f, Act::Forget, forget, label, plain, count > 0);
        }
        let mut y = if !t.on && count == 0 { 376. } else { 416. };
        let refused = (self.refused.as_ref())
            .map(|e| say!("操作できなかった。{e}", "That did not work. {e}"));
        let why = match t.detail.as_deref().unwrap_or_default() {
            // Told by the words before it.
            "no such MIDI output" => "",
            "MIDI error 4" => tr("ほかのソフトが使っている。", "Another program uses it."),
            why => why,
        };
        let state = match t.stage {
            _ if !t.on => String::new(),
            TuneStage::Waiting => say!(
                "送り先が使えない。使えるようになると自動で始まる。音符は覚えている。{why}",
                "The output is not available. It starts by itself once it is. Notes are still kept. {why}"
            ),
            TuneStage::Failed => say!(
                "止まった。星を入れ直す。{why}",
                "It has stopped. Switch the star off and on. {why}"
            ),
            _ if self.light() != Light::Open => tr(
                "声を届けている間だけ聴き取る。",
                "It hears you only while sending voice.",
            )
            .into(),
            _ => String::new(),
        };
        let usual = tr(
            "歌い終えたら OFF に。再開すると前の音符は消えます。ドラッグ用の一時ファイルは終了時に削除します。",
            "Switch off after singing. Restarting clears the notes. Temporary drag files are removed on exit.",
        );
        for text in [refused.unwrap_or_default(), state, usual.into()] {
            if !text.is_empty() && y < b.h - 20. {
                y += prose(f, b.local(0., y, b.w, b.h - y), &text) + 6.;
            }
        }
    }
    /// The last seconds: time to the right, higher notes above.
    fn paint_roll(&self, f: &mut Paper<'_>, b: Bounds, t: &Tune) {
        f.canvas.rect(b, 12., parts::FACE, 0.);
        let after = t.clock.saturating_sub(ROLL);
        let seen = || {
            let new = move |n: &&SungNote| n.end.is_none_or(|e| e > after);
            t.shown.iter().filter(new)
        };
        let (low, high) = seen().fold((127, 0), |(l, h), n| (n.key.min(l), n.key.max(h)));
        if low > high {
            let text = if t.on {
                tr("歌うと、ここに音が並ぶ", "Hum, and the notes appear here")
            } else {
                tr("切ってある", "Off")
            };
            line(f, b, text, 13., QUIET, Align::Center);
            f.canvas.rect(b, 12., parts::BORDER, 1.);
            return;
        }
        // At least an octave, so that a step looks like a step.
        let room = (13u8.saturating_sub(high - low)) / 2;
        let (low, high) = (low.saturating_sub(room), high + room);
        let rows = f32::from(high - low) + 1.;
        let inside = b.local(12., 10., b.w - 56., b.h - 20.);
        let y = |key: u8| inside.y + inside.h * f32::from(high - key) / rows;
        let x = |at: u32| {
            let share = at.saturating_sub(after) as f32 / ROLL as f32;
            inside.x + inside.w * share.min(1.)
        };
        for key in (low..=high).filter(|k| k % 12 == 0) {
            let at = y(key) + inside.h / rows;
            f.canvas
                .line(inside.x, at, inside.right(), at, 1., EDGE, 0.35);
        }
        let h = (inside.h / rows - 1.).clamp(3., 9.);
        for n in seen() {
            let (from, to) = (x(n.start), x(n.end.unwrap_or(t.clock)));
            let bar = area(from, y(n.key), (to - from).max(3.), h);
            let ink = if n.end.is_none() { GOLD } else { KEPT };
            f.canvas.rect(bar, h / 2., ink, 0.);
        }
        if let Some(n) = t.shown.last() {
            let name = pitch(n.key);
            let at = b.local(b.w - 44., 0., 40., b.h);
            let ink = if n.end.is_none() { GOLD } else { QUIET };
            line(f, at, &name, 15., ink, Align::Center);
        }
        f.canvas.rect(b, 12., parts::BORDER, 1.);
    }
    fn paint_ports(&self, f: &mut Paper<'_>, b: Bounds) {
        let mut y = 0.;
        let none = tr("採譜のみ（送信なし）", "Notes only (no output)");
        let names = self.ports.iter().map(|p| &**p);
        let rows: Vec<_> = std::iter::once(none)
            .chain(names)
            .map(|name| Line {
                text: name.into(),
                quiet: false,
            })
            .collect();
        let output = self.sung().and_then(|t| t.output.as_ref());
        let chosen = match output {
            None => Some(0),
            Some(o) => self.ports.iter().position(|p| p == o).map(|i| i + 1),
        };
        let h = rows.len().min(PORT_ROWS) as f32 * ROW + 6.;
        let at = b.local(0., 0., b.w, h);
        self.tier()
            .list(f, Act::PortRows, at, &rows, chosen, Act::Port, 0.);
        y += h + 14.;
        let more = if self.asking {
            tr("調べている", "Looking for outputs")
        } else {
            tr(
                "「Microsoft GS Wavetable Synth」を選ぶと、この PC で音が鳴る。マイクが拾わないよう、ヘッドホンで聴く。",
                "Microsoft GS Wavetable Synth plays the notes on this PC. Use headphones, so that your microphone does not pick them up.",
            )
        };
        let bridge = tr(
            "リアルタイム入力用に loopMIDI を起動し、＋ でポートを作成。再検索して選び、DAW のキーボード入力にも同じポートを指定します。",
            "For live input, run loopMIDI and create a port with +. Rescan and select the port here and as the keyboard input in your DAW.",
        );
        let [guide, refresh] = parts::parts(b.local(0., y, b.w, LOW));
        self.tier().button(
            f,
            Act::LoopGuide,
            guide,
            tr("loopMIDI 公式サイト ↗", "loopMIDI website ↗"),
            Face::Plain,
            true,
        );
        self.tier().button(
            f,
            Act::RefreshPorts,
            refresh,
            tr("再検索", "Rescan"),
            Face::Plain,
            !self.asking,
        );
        y += 48.;
        for text in [bridge, more] {
            y += prose(f, b.local(0., y, b.w, b.h - y), text) + 6.;
        }
    }
    pub(super) fn port_rows(&self) -> usize {
        self.ports.len() + 1
    }
    /// On a thread of its own: a driver may take long.
    fn call_ports(&mut self) {
        let Some(tell) = self.post.clone() else {
            return;
        };
        let asked = thread::Builder::new().name("Ports".into()).spawn(move || {
            tell.send(News::Ports(undenoise_service::midi::outputs()));
        });
        self.asking = asked.is_ok();
    }

    /// All voices in the order in which their programs answered.
    pub(super) fn voices(&self) -> Vec<&Voice> {
        self.cast.iter().flat_map(|c| &c.voices).collect()
    }
    pub(super) fn meet(&mut self, mut found: Cast) {
        if found.program == Program::Windows {
            found
                .voices
                .sort_by_key(|v| v.name.contains("(ja") != words::japanese());
        }
        let first = self.cast.iter().map(|c| c.voices.len()).sum::<usize>();
        if !found.voices.is_empty() {
            self.arrivals = Some((first, Instant::now()));
        }
        self.cast.push(found);
        self.changes += 1;
    }
    fn paint_cast(&self, f: &mut Paper<'_>, b: Bounds) {
        let voices = self.voices();
        let rows: Vec<_> = voices
            .iter()
            .map(|v| Line {
                text: format!("{}　{}", v.program.name(), v.name),
                quiet: false,
            })
            .collect();
        let chosen = voices.iter().position(|&v| Some(v) == self.voice());
        let at = b.local(0., 0., b.w, CAST_ROWS as f32 * ROW + 6.);
        if !rows.is_empty() {
            self.tier()
                .list(f, Act::Cast, at, &rows, chosen, Act::Speaker, 0.);
            if let Some((first, since)) = self.arrivals {
                let fade = 1. - since.elapsed().as_secs_f32() / 0.75;
                if fade > 0. && self.tier() != Tier::Off {
                    for i in first..rows.len() {
                        if let Some(r) = f.place(Act::Speaker(i))
                            && r.y >= at.y
                            && r.bottom() <= at.bottom()
                        {
                            f.canvas.rect_alpha(r, 8., KEPT, fade * 0.18, 0.);
                        }
                    }
                }
            }
        } else {
            f.canvas.rect(at, 12., parts::FACE, 0.);
            let empty = if self.casting {
                tr(
                    "この PC で使える声を探しています",
                    "Looking for voices on this PC",
                )
            } else if self.scan_failed {
                tr("声の検索に失敗しました", "Voice search failed")
            } else {
                tr("利用できる声が見つかりません", "No voices found")
            };
            line(f, at, empty, 15., QUIET, Align::Center);
        }
        let n = voices.len();
        let count = if self.casting {
            let dots = ".".repeat(self.scan_step as usize + 1);
            say!("検索中　{n} 件 {dots}", "Searching · {n} found {dots}")
        } else if self.scan_failed {
            say!("検索未完了　{n} 件", "Search incomplete · {n} found")
        } else {
            say!("利用できる声　{n} 件", "Available voices · {n}")
        };
        let scan = b.local(0., 268., b.w, LOW);
        line(
            f,
            scan.local(0., 0., b.w - 114., LOW),
            &count,
            14.,
            if self.scan_failed { WARN } else { KEPT },
            Align::Start,
        );
        self.tier().button(
            f,
            Act::Rescan,
            scan.local(b.w - 104., 0., 104., LOW),
            tr("再検索", "Rescan"),
            Face::Plain,
            !self.casting,
        );
        let [sample, next] = parts::parts(b.local(0., 318., b.w, HIGH));
        self.paint_try(f, sample);
        let next_label = if self.spoken().is_some_and(|s| s.on) {
            tr("設定に戻る", "Back to settings")
        } else {
            tr("この声で次へ", "Continue")
        };
        self.tier().button(
            f,
            Act::ContinueVoice,
            next,
            next_label,
            Face::Gold,
            chosen.is_some(),
        );
        let note = match self
            .refused
            .as_deref()
            .or_else(|| self.spoken()?.problem.as_deref())
        {
            Some(SAME_OUTPUT) => tr(
                "送信先を保護しました。別のヘッドホンを選んでください。",
                "Output protected. Choose other headphones.",
            )
            .into(),
            Some(e) => start_of(e, 70.),
            None if self.scan_failed => tr(
                "音声検索プログラムを確認して再検索してください。",
                "Check undenoise-speak.exe and rescan.",
            )
            .into(),
            None => tr(
                "VOICEVOX・COEIROINK・AivisSpeech はアプリを起動してから再検索してください。",
                "For VOICEVOX, COEIROINK or AivisSpeech, open the app and rescan.",
            )
            .into(),
        };
        let hint = if chosen.is_none() && self.voice().is_some() && !self.casting {
            tr(
                "前回の声が見つかりません。別の声を選ぶか、再検索してください。",
                "Previous voice unavailable. Select another or rescan.",
            )
        } else if self.spoken().is_some_and(|s| s.on) {
            tr(
                "声はすぐに切り替わります。使用中の認識言語は維持します。",
                "Voice changes live. Recognition stays in its current language.",
            )
        } else if self
            .voice()
            .is_some_and(|v| v.program == Program::Voicepeak)
        {
            tr(
                "VOICEPEAK は読み上げまで数秒かかる場合があります。",
                "VOICEPEAK may take several seconds to respond.",
            )
        } else {
            tr(
                "自動設定では声に合わせて認識を変更します。英語は GPU を使用します。",
                "Auto matches recognition to the voice. English uses the GPU.",
            )
        };
        let h = prose(f, b.local(0., 378., b.w, 56.), hint);
        prose(f, b.local(0., 384. + h, b.w, 124. - h), &note);
    }
    fn call_voices(&mut self) {
        if self.casting {
            return;
        }
        self.cast.clear();
        self.arrivals = None;
        self.last = None;
        self.scan_step = 0;
        self.scan_failed = false;
        let Some(tell) = self.post.clone() else {
            return;
        };
        let asked = thread::Builder::new().name("Cast".into()).spawn(move || {
            let result = crate::link::voices(|found| {
                tell.send(News::Cast(Some(found)));
            });
            tell.send(if result.is_ok() {
                News::Cast(None)
            } else {
                News::CastFailed
            });
        });
        self.casting = asked.is_ok();
        self.scan_failed = asked.is_err();
    }

    pub(super) fn caption_preview(&self) -> bool {
        self.written()
            .is_some_and(|c| c.on && c.stage == Stage::Listening)
    }
    fn copy_caption(&mut self, clipboard: &mut impl Clipboard<Failure: std::fmt::Display>) {
        self.copied = false;
        if let Some(url) = self.caption_url() {
            match clipboard.write(&url) {
                Ok(()) => self.copied = true,
                Err(e) => self.refused = Some(e.to_string()),
            }
        }
    }
    fn caption_url(&self) -> Option<String> {
        if self.lost.is_some() {
            return None;
        }
        let c = self
            .written()
            .filter(|c| c.on && c.stage == Stage::Listening)?;
        let root = c
            .address
            .as_deref()?
            .strip_prefix("http://127.0.0.1:")?
            .strip_suffix('/')?;
        let port = root.parse::<u16>().ok().filter(|p| *p != 0)?;
        Some(match self.delivery {
            CaptionTarget::Obs => format!("http://127.0.0.1:{port}/"),
            CaptionTarget::Http => format!("http://127.0.0.1:{port}/v1/captions"),
            CaptionTarget::Socket => format!("ws://127.0.0.1:{port}/v1/live"),
        })
    }
    fn paint_words(&self, f: &mut Paper<'_>, b: Bounds, c: &Written) {
        let panel = b.local(0., 0., b.w, 136.);
        f.canvas.rect(panel, 13., parts::FACE, 0.);
        f.canvas.rect(panel, 13., parts::BORDER, 1.);
        let inner = panel.local(14., 12., panel.w - 28., panel.h - 24.);
        let empty = c.now.is_empty() && c.lines.is_empty();
        if empty {
            let text = match (&c.stage, self.light()) {
                (Stage::Starting, _) => tr("準備中", "Getting ready"),
                (_, Light::Open) => tr(
                    "話すと、ここに字幕が表示されます",
                    "Talk, and the words appear here",
                ),
                _ => tr(
                    "声が届いている間だけ、文字にする",
                    "It writes only while your voice is sent",
                ),
            };
            line(f, inner, text, 14., QUIET, Align::Center);
        } else {
            // The newest at the bottom. What may still change is brighter than what is done.
            let now = (!c.now.is_empty()).then_some((&c.now, TEXT));
            let done = c.lines.iter().rev().map(|t| (t, QUIET));
            let mut low = inner.h;
            for (text, ink) in now.into_iter().chain(done) {
                // A letter at the end of a line may have to move to the next one.
                let room = inner.w / 14. - 2.;
                let text = tail(text, room * 3. - 1.);
                let rows = (text.chars().map(wide).sum::<f32>() / room).ceil().max(1.);
                let h = rows * 21.;
                let style = TextStyle::new(14.).line_height(21.).lines(3);
                if low < h {
                    break;
                }
                low -= h;
                parts::has(f, inner.local(0., low, inner.w, h), &text, &style, ink);
            }
        }
        let targets = [
            (CaptionTarget::Obs, "OBS"),
            (CaptionTarget::Http, "HTTP / JSON"),
            (CaptionTarget::Socket, "WebSocket"),
        ];
        for ((target, name), at) in targets
            .into_iter()
            .zip(parts::parts::<3>(b.local(0., 144., b.w, LOW)))
        {
            self.tier().button(
                f,
                Act::Target(target),
                at,
                name,
                if self.delivery == target {
                    Face::Selected
                } else {
                    Face::Plain
                },
                true,
            );
        }
        let row = b.local(0., 194., b.w, LOW);
        let address = self.caption_url();
        let ready = address.is_some();
        let pending = c.stage == Stage::Starting;
        let text = address.as_deref().unwrap_or_else(|| {
            if pending {
                tr("接続を準備中…", "Starting…")
            } else {
                tr("外部連携を利用できません", "Sharing unavailable")
            }
        });
        line(
            f,
            row.local(0., 0., row.w - 112., LOW),
            text,
            13.,
            if ready { KEPT } else { QUIET },
            Align::Start,
        );
        let label = if self.copied && ready {
            tr("コピー済み", "Copied")
        } else {
            tr("URLをコピー", "Copy URL")
        };
        self.tier().button(
            f,
            Act::Copy,
            row.local(row.w - 106., 0., 106., LOW),
            label,
            Face::Plain,
            ready,
        );
        let mut y = 244.;
        let mut note = |text: &str| {
            y += prose(f, b.local(0., y, b.w, b.h - y), text) + 6.;
        };
        if !ready {
            if !pending {
                note(tr(
                    "プレビューは使用できます。字幕を一度OFFにし、同じポートを使用しているアプリを確認してから再開してください。",
                    "Preview still works. Turn captions off, check for another app using the port, then restart captions.",
                ));
                if let Some(e) = &c.detail {
                    note(&start_of(e, 64.));
                }
            }
            return;
        }
        match self.delivery {
            CaptionTarget::Obs => {
                note(tr(
                    "1　OBS の「ソース」→ ＋ →「ブラウザ」で新規作成。",
                    "1   OBS → Sources → + → Browser → Create new.",
                ));
                note(tr(
                    "2　URL を貼り付け、幅と高さをキャンバスに合わせます（例 1920 × 1080）。",
                    "2   Paste the URL. Match the canvas size, e.g. 1920 × 1080.",
                ));
                note(tr(
                    "3　話して映像の下部を確認。表示されない場合はブラウザソースを更新してください。",
                    "3   Speak and check the bottom of the video. Refresh the browser source if blank.",
                ));
                note(tr(
                    "文字サイズと表示秒数は URL 末尾に ?size=64&stay=8 を追加。",
                    "Append ?size=64&stay=8 for 64 px text and an 8 s hold.",
                ));
            }
            CaptionTarget::Http | CaptionTarget::Socket => {
                note(if self.delivery == CaptionTarget::Http {
                    tr(
                        "同じ PC のアプリから GET で現在の字幕を取得。継続して受け取るには WebSocket を使います。",
                        "GET the current captions from an app on this PC. For live updates use WebSocket.",
                    )
                } else {
                    tr(
                        "同じ PC のアプリから接続すると、現在の字幕と以降の更新が JSON で届きます。切断時は再接続してください。",
                        "Connect from an app on this PC for the current JSON and live updates. Reconnect after disconnection.",
                    )
                });
                note(tr(
                    "now　認識中の文（変更される場合があります）",
                    "now   Partial sentence, subject to change",
                ));
                note(tr(
                    "lines　確定した直近の文（最大4件、最後が最新）",
                    "lines   Up to four final sentences, newest last",
                ));
                note(tr(
                    "count　確定した文の累計（字幕の再起動でリセット）",
                    "count   Final sentence count since startup",
                ));
                note(tr(
                    "字幕が ON の間は、同じ PC の他のアプリからも読み取れます。",
                    "Other apps on this PC can read captions while enabled.",
                ));
            }
        }
    }

    fn guest(&self) -> Option<&undenoise_service::Guest> {
        self.status.as_ref()?.guest.as_ref()
    }
    /// They pass through here now.
    pub(super) fn guest_lives(&self) -> bool {
        self.lost.is_none() && self.guest().is_some_and(|g| g.phase == Phase::Running)
    }
    /// Steps of loudness from 0 to 8, falling slowly.
    pub(super) fn listen_in(&mut self, s: &Status) -> u8 {
        let peak = s.guest.as_ref().map_or(0., |g| g.peak);
        if peak > 1e-4 {
            let new = self.guest_heard.is_none_or(|at| at.elapsed() > QUIET_CALL);
            self.guest_heard = Some(Instant::now());
            self.changes += u64::from(new);
        }
        let now = (peak.sqrt() * 10.).min(8.) as u8;
        now.max(self.moon.saturating_sub(1))
    }
    /// An end that is chosen here, or else in use.
    fn end(&self, to: bool) -> Option<&str> {
        let route = self.guest().and_then(|g| g.route.as_ref());
        let used = route.map(|r| if to { &r.output.id } else { &r.input.id });
        Some(self.ends[usize::from(to)].as_ref().or(used)?)
    }
    /// The name of an end, also while its device is unplugged.
    fn end_name(&self, to: bool) -> Option<&str> {
        let id = self.end(to)?;
        let listed = self
            .devices
            .iter()
            .flatten()
            .find(|d| !d.input && d.id == id);
        let route = self.guest().and_then(|g| g.route.as_ref());
        let used = route.map(|r| if to { &r.output } else { &r.input });
        let used = used.filter(|e| e.id == id).map(|e| &*e.name);
        listed.map(|d| &*d.name).or(used)
    }
    /// The rows of the page that chooses a device: a name, and the ID unless it is the usual one.
    pub(super) fn places(&self) -> Vec<(&str, Option<&str>)> {
        if matches!(self.side, Side::Preview { .. }) {
            return self
                .choices(false)
                .into_iter()
                .filter(|d| {
                    !virtual_cable(&d.name)
                        && (!self.shared_output(&d.id) || self.phase() == Some(Phase::Stopped))
                })
                .map(|d| (&*d.name, Some(&*d.id)))
                .collect();
        }
        let mut ears = self.ears();
        let usual = tr("Windows の既定の出力", "Windows default output");
        match self.side {
            Side::From => {
                // A cable or another unused output is the better place to receive.
                ears.sort_by_key(|d| !virtual_cable(&d.name));
                ears.retain(|d| Some(&*d.id) != self.end(true));
            }
            Side::To => ears.retain(|d| Some(&*d.id) != self.end(false)),
            _ => {
                let list = ears.iter().map(|d| (&*d.name, Some(&*d.id)));
                return [(usual, None)].into_iter().chain(list).collect();
            }
        }
        ears.iter().map(|d| (&*d.name, Some(&*d.id))).collect()
    }
    fn shared_output(&self, id: &str) -> bool {
        self.status
            .as_ref()
            .and_then(|s| s.route.as_ref())
            .is_some_and(|r| r.output.id == id)
    }
    pub(super) fn ear_rows(&self) -> usize {
        if matches!(self.side, Side::Preview { .. }) {
            7
        } else {
            EAR_ROWS
        }
    }
    fn chosen_place(&self) -> Option<usize> {
        let used = match self.side {
            Side::Preview { .. } => Some(self.trial_output.as_deref()?),
            Side::From => Some(self.end(false)?),
            Side::To => Some(self.end(true)?),
            _ => (self.replay().and_then(|r| r.output.as_ref())).map(|e| &*e.id),
        };
        self.places().iter().position(|p| p.1 == used)
    }
    fn choose_place(&mut self, i: usize) {
        let Some(id) = self.places().get(i).map(|p| p.1.map(String::from)) else {
            return;
        };
        if matches!(self.side, Side::Preview { .. }) {
            if self.spoken().is_some_and(|s| s.trying) {
                self.send(Request::TryVoice { on: false });
            }
            self.trial_output = id;
            return;
        }
        if self.side == Side::Ears {
            return self.send(Request::HearOn { output: id });
        }
        let changed = id.as_deref() != self.end(self.side == Side::To);
        self.ends[usize::from(self.side == Side::To)] = id;
        // A way in use moves at once.
        if changed && self.guest().is_some_and(open) {
            self.begin_guest();
        }
    }
    fn begin_guest(&mut self) {
        if let (Some(from), Some(to)) = (self.end(false), self.end(true)) {
            let (from, to) = (from.into(), to.into());
            self.send(Request::GuestRoute { from, to });
        }
    }
    fn paint_guest(&self, f: &mut Paper<'_>, b: Bounds) {
        prose(
            f,
            b,
            tr(
                "通話アプリの音を受け取り、相手側の雑音を除いて、自分のヘッドホンへ出す。",
                "Takes the sound of your call app, removes the noise of the other side and plays it on your headphones.",
            ),
        );
        let live = self.guest().is_some_and(open);
        let plain = Face::Plain;
        for (y, act, title, to) in [
            (50., Act::From, tr("受け取る所", "Received on"), false),
            (100., Act::To, tr("試聴先", "Play on"), true),
        ] {
            let row = b.local(0., y, b.w, LOW);
            let words = row.local(0., 0., b.w - 104., LOW);
            let name = self.end_name(to);
            line(
                f,
                words.local(0., 0., words.w, 16.),
                title,
                12.,
                QUIET,
                Align::Start,
            );
            line(
                f,
                words.local(0., 16., words.w, 22.),
                name.unwrap_or(tr("まだ選んでいない", "Not chosen yet")),
                14.,
                TEXT,
                Align::Start,
            );
            let change = row.local(b.w - 96., 0., 96., LOW);
            let label = if name.is_some() {
                tr("変える", "Change")
            } else {
                tr("選ぶ", "Choose")
            };
            self.tier()
                .button(f, act, change, label, plain, self.guest().is_some());
        }
        let row = b.local(0., 152., b.w, HIGH);
        let mut y = 212.;
        if live {
            let clean = self.guest().is_some_and(|g| g.clean);
            let mark = |on: bool, name| format!("{} {name}", if on { "★" } else { "☆" });
            let [on, off] = parts::parts(row);
            let names = [
                tr("雑音を除く", "Remove noise"),
                tr("そのまま", "As it comes"),
            ];
            self.tier()
                .button(f, Act::Clean, on, &mark(clean, names[0]), plain, true);
            self.tier()
                .button(f, Act::Pass, off, &mark(!clean, names[1]), plain, true);
            let leave = b.local(0., 206., b.w, LOW);
            let label = tr("使うのをやめる", "Stop using this");
            self.tier().button(f, Act::Leave, leave, label, plain, true);
            y = 258.;
        } else {
            let ready = self.end(false).is_some() && self.end(true).is_some();
            let label = tr("これで始める", "Start with these");
            self.tier()
                .button(f, Act::Begun, row, label, Face::Gold, ready);
        }
        let (title, note) = self.guest_note(live);
        line(f, b.local(0., y, b.w, 24.), &title, 14., TEXT, Align::Start);
        y += 28.;
        for part in note.split('\n') {
            y += prose(f, b.local(0., y, b.w, b.h - y), part) + 4.;
        }
    }
    fn guest_note(&self, live: bool) -> (String, String) {
        let from = self.end_name(false).unwrap_or_default();
        if let Some(e) = &self.refused {
            let words = match &**e {
                OWN_OUTPUT => tr(
                    "自分の声の届く先は使えない。相手の声と混ざって閉じる。別の機器を選ぶ。",
                    "Your own voice goes to this device, and the two would mix. Choose another one.",
                )
                .into(),
                e => e.to_string(),
            };
            return (tr("始められなかった", "It did not start").into(), words);
        }
        let Some(g) = self.guest() else {
            return Default::default();
        };
        let quit = tr(
            "U.N. DeNoise を終了すると、相手の声が聞こえなくなる。使わない時は「使うのをやめる」を押し、通話アプリの出力を元に戻す。",
            "If you quit U.N. DeNoise, you can no longer hear the others. When you are done, press Stop using this and set the output of your call app back.",
        );
        match g.phase {
            Phase::Waiting => (
                tr("機器を待っている", "Waiting for a device").into(),
                tr(
                    "選んだ機器が無い。つなぎ直すと、自動で再開する。その間、相手の声は聞こえない。",
                    "A chosen device is missing. It continues when the device is back. You cannot hear the others until then.",
                )
                .into(),
            ),
            Phase::Failed => (
                tr("処理に失敗して止まった", "Stopped after an error").into(),
                g.problem.as_ref().map_or(String::new(), |p| p.detail.clone()),
            ),
            _ if live && self.guest_heard.is_some_and(|at| at.elapsed() < QUIET_CALL) => (
                tr("通話アプリの音が来ている", "Sound is arriving from the app").into(),
                quit.into(),
            ),
            _ if live => (
                tr("まだ音が来ていない", "No sound has arrived yet").into(),
                say!(
                    "通話アプリの設定で、出力（スピーカー）を「{from}」にする。相手が話すと、ここの表示が変わる。",
                    "In the settings of your call app, choose {from} as the output or speaker. This line changes once someone talks."
                ),
            ),
            _ => (
                tr("使い方", "How to use it").into(),
                tr(
                    "1. 受け取る所に、ふだん使わない出力を選ぶ。
2. 聴く所に、自分のヘッドホンを選んで始める。
3. 通話アプリの出力（スピーカー）を、受け取る所と同じにする。
受け取る所の機器からは、元の音もそのまま鳴る。音の出ない機器か、仮想ケーブルが向いている。",
                    "1. Receive on an output that you do not use.
2. Listen on your headphones, and start.
3. In your call app, choose the first device as the output or speaker.
The first device still plays the original sound, so pick a silent one or a virtual cable.",
                )
                .into(),
            ),
        }
    }
    /// The hand has left the wave: go on from there.
    pub(super) fn drop_needle(&mut self) {
        let Some(share) = self.seek.take() else {
            return;
        };
        let Some(length) = self.take().map(|t| t.length) else {
            return;
        };
        self.refused = None;
        self.changes += 1;
        // Not the very end, which would be silent at once.
        let at = (share * length as f32) as u32;
        self.send(Request::Play {
            at: at.min(length.saturating_sub(300)),
        });
    }
    /// Two seconds back or forth.
    pub(super) fn skip(&mut self, way: f32) {
        if let Some(t) = self.take() {
            let at = if way < 0. {
                t.at.saturating_sub(2000)
            } else {
                (t.at + 2000).min(t.length.saturating_sub(300))
            };
            self.send(Request::Play { at });
        }
    }
    fn paint_replay(&self, f: &mut Paper<'_>, b: Bounds) {
        let empty = Remembered::default();
        let r = self.replay().unwrap_or(&empty);
        prose(
            f,
            b.local(0., 0., b.w, 40.),
            tr(
                "送信中に話してから再生。波形で位置を選び、A と B で同じ箇所を聴き比べられます。",
                "Speak while sending, then play. Seek on the waveform and switch A/B at the same spot.",
            ),
        );
        let raw = r.take.as_ref().is_some_and(|t| t.raw);
        let panel = b.local(0., 50., b.w, 124.);
        f.canvas.rect(panel, 13., parts::FACE, 0.);
        f.canvas.rect(panel, 13., parts::BORDER, 1.);
        let inner = panel.local(30., 0., panel.w - 44., panel.h);
        if let Some(t) = &r.take {
            let at = t.at as f32 / t.length.max(1) as f32;
            let share = self.seek.unwrap_or(at).clamp(0., 1.);
            f.slider(Act::Wave, inner);
            for (y, bars, chosen, ink) in
                [(34., &t.sent, !raw, KEPT), (90., &t.input, raw, REMOVED)]
            {
                line(
                    f,
                    panel.local(5., y - 12., 22., 24.),
                    if y < 60. { "A" } else { "B" },
                    14.,
                    ink,
                    Align::Center,
                );
                let step = inner.w / bars.len().max(1) as f32;
                for (i, bar) in bars.iter().enumerate() {
                    let x = inner.x + (i as f32 + 0.5) * step;
                    // Quiet sounds stay visible.
                    let h = 1. + (*bar as f32 / 255.).sqrt() * 22.;
                    let past = (i as f32 + 0.5) / bars.len() as f32 <= share;
                    let alpha = match (chosen, past) {
                        (true, true) => 1.,
                        (true, false) => 0.55,
                        _ => 0.25,
                    };
                    let y = panel.y + y;
                    f.canvas.line(x, y - h, x, y + h, 1.8, ink, alpha);
                }
            }
            let x = inner.x + inner.w * share;
            let (top, low) = (panel.y + 6., panel.bottom() - 6.);
            f.canvas.line(x, top, x, low, 1.6, TEXT, 1.);
            star::star(&mut f.canvas, [x, top + 2.], 6., GOLD);
            if f.focused(Act::Wave) {
                f.canvas.rect(panel, 13., 0xc5acff, 2.);
            }
        } else {
            let held = r.held as f32 / 1000.;
            let words = match (r.on, r.held / 1000) {
                (false, _) => tr(
                    "まず直近30秒の保持を開始",
                    "Enable audio history to compare",
                )
                .into(),
                (_, 30..) => tr("直近30秒 • 再生できます", "Last 30 seconds ready").into(),
                _ if r.held < LEAST => {
                    tr("送信中の音声を待っています", "Waiting for outgoing audio").into()
                }
                _ => say!("{held:.1} 秒 / 30 秒", "{held:.1} s / 30 s"),
            };
            line(
                f,
                inner.local(0., 34., inner.w, 24.),
                &words,
                14.,
                TEXT,
                Align::Center,
            );
            let bar = inner.local(40., 76., inner.w - 80., 4.);
            f.canvas.rect(bar, 2., 0x2b3757, 0.);
            let share = self.remembered().unwrap_or(0.).min(1.);
            if share > 0. {
                f.canvas
                    .rect(area(bar.x, bar.y, bar.w * share, 4.), 2., KEPT, 0.);
            }
        }
        let plain = Face::Plain;
        let [sent, input] = parts::parts(b.local(0., 184., b.w, LOW));
        let held = r.take.is_some();
        let mark = |on: bool, name| format!("{} {name}", if on { "★" } else { "☆" });
        let names = [
            tr("A  加工後", "A  Processed"),
            tr("B  加工前", "B  Original"),
        ];
        self.tier().button(
            f,
            Act::Sent,
            sent,
            &mark(!raw, names[0]),
            if !raw { Face::Selected } else { plain },
            held,
        );
        self.tier().button(
            f,
            Act::Input,
            input,
            &mark(raw, names[1]),
            if raw { Face::Selected } else { plain },
            held,
        );
        let row = b.local(0., 230., b.w, HIGH);
        let latest = tr("▶ 比較試聴を開始", "▶ Play comparison");
        let some = r.held >= LEAST;
        match (r.on, &r.take) {
            (false, _) => {
                let label = tr("直近30秒の保持を開始", "Enable 30-second history");
                self.tier()
                    .button(f, Act::Hear, row, label, Face::Gold, self.status.is_some());
            }
            (_, None) => self
                .tier()
                .button(f, Act::Hear, row, latest, Face::Gold, some),
            (_, Some(t)) => {
                let [again, fresh] = parts::parts(row);
                let label = if t.playing {
                    tr("一時停止", "Pause")
                } else if t.at + 100 < t.length && t.at > 0 {
                    tr("続きを聴く", "Go on")
                } else {
                    tr("もう一度聴く", "Hear it again")
                };
                self.tier()
                    .button(f, Act::Hear, again, label, Face::Gold, true);
                let label = tr("最新の音で比較", "Compare latest");
                self.tier().button(f, Act::Fresh, fresh, label, plain, some);
            }
        }
        let row = b.local(0., 288., b.w, LOW);
        let name = match &r.output {
            Some(e) => e.name.clone(),
            None => tr("Windows の既定の出力", "Windows default output").into(),
        };
        let words = row.local(0., 0., b.w - 104., LOW);
        line(
            f,
            words.local(0., 0., words.w, 16.),
            tr("試聴先", "Play on"),
            12.,
            QUIET,
            Align::Start,
        );
        line(
            f,
            words.local(0., 16., words.w, 22.),
            &name,
            14.,
            TEXT,
            Align::Start,
        );
        let change = row.local(b.w - 96., 0., 96., LOW);
        let known = self.status.is_some();
        self.tier()
            .button(f, Act::Ears, change, tr("変更", "Change"), plain, known);
        prose(f, b.local(0., 340., b.w, 120.), &self.replay_note());
    }
    fn replay_note(&self) -> String {
        let problem = self.replay().and_then(|r| r.problem.as_deref());
        match (self.refused.as_deref(), problem) {
            (Some(SAME_OUTPUT), _) => tr(
                "送信先には再生できません。「変更」から別のヘッドホンを選んでください。",
                "This is the device that your voice goes to, so others would hear the replay. It was not played. Press Change and choose your headphones.",
            )
            .into(),
            (Some(NOTHING_KEPT), _) => tr(
                "送信中にミュートを解除して話してください。",
                "There is nothing to hear yet. It remembers while sending voice.",
            )
            .into(),
            (Some(e), _) => say!("操作できなかった。{e}", "That did not work. {e}"),
            (_, Some(e)) => say!(
                "再生が停止しました。試聴先を確認してください。{e}",
                "The replay stopped early. Check the device where you listen. {e}"
            ),
            _ => tr(
                "マイクへの回り込みを防ぐため、試聴にはヘッドホンを使用してください。送信中の音声だけをメモリーに保持し、ミュート中は追加しません。比較試聴をOFFにするかアプリを終了すると消去されます。",
                "Use headphones. With speakers, your microphone picks it up and others hear it too. It remembers only while sending voice and not muted. The sound stays in the memory of this PC and is gone once you turn this off or quit.",
            )
            .into(),
        }
    }
    fn paint_ears(&self, f: &mut Paper<'_>, b: Bounds) {
        let rows: Vec<_> = (self.places().iter())
            .map(|p| Line {
                text: p.0.into(),
                quiet: false,
            })
            .collect();
        let mut y = 0.;
        if !rows.is_empty() {
            let h = rows.len().min(self.ear_rows()) as f32 * ROW + 6.;
            let (at, chosen) = (b.local(0., 0., b.w, h), self.chosen_place());
            self.tier()
                .list(f, Act::EarRows, at, &rows, chosen, Act::Ear, 0.);
            y = h + 14.;
        }
        if matches!(self.side, Side::Preview { .. }) {
            let trying = self.spoken().is_some_and(|s| s.trying);
            let same = self
                .trial_output
                .as_deref()
                .is_some_and(|id| self.shared_output(id));
            let ready = self.chosen_place().is_some();
            let trouble = self
                .refused
                .as_deref()
                .or_else(|| self.spoken()?.problem.as_deref());
            if let Some(e) = trouble {
                let message = if e == SAME_OUTPUT {
                    tr(
                        "送信先を保護しました。別の出力を選んでください。",
                        "Output protected. Choose another device.",
                    )
                } else {
                    e
                };
                prose(f, b.local(0., y, b.w, 60.), &start_of(message, 66.));
            }
            let note = if self.devices.is_none() {
                tr("出力機器を検索中…", "Finding outputs…")
            } else if same && ready {
                tr(
                    "停止中の送信先と同じ機器です。配信や録音に使っていないヘッドホンか確認してください。",
                    "Same device as your stopped route. Check that streaming and recording apps do not capture these headphones.",
                )
            } else if rows.is_empty() {
                tr(
                    "試聴先がありません。送信先を使うには送信を停止してください。別の機器を接続した場合はこの画面を開き直してください。",
                    "No eligible output. Stop sending to use that device, or connect headphones and reopen this page.",
                )
            } else {
                tr(
                    "送信中の出力と既知の仮想ケーブルは除外します。配信ソフトが取り込まないヘッドホンを選んでください。",
                    "Live output and known virtual cables are hidden. Choose headphones outside your stream.",
                )
            };
            let panel = b.local(0., b.h - HIGH - 114., b.w, 104.);
            f.canvas.rect(panel, 12., parts::FACE, 0.);
            let ink = if same && ready { GOLD } else { KEPT };
            f.canvas.rect_alpha(panel, 12., ink, 0.55, 1.);
            let device = self
                .chosen_place()
                .map(|i| rows[i].text.as_str())
                .unwrap_or(tr("試聴先を選択", "Choose a preview output"));
            line(
                f,
                panel.local(14., 6., panel.w - 28., 24.),
                &start_of(device, 22.),
                14.,
                ink,
                Align::Start,
            );
            prose(f, panel.local(14., 34., panel.w - 28., 66.), note);
            let label = if trying {
                tr("試聴を停止", "Stop preview")
            } else if same && ready {
                tr(
                    "同じ出力で今回だけ試聴",
                    "Preview once on this shared output",
                )
            } else {
                tr("▶ 選んだ機器で試し聴き", "▶ Preview on selected device")
            };
            self.tier().button(
                f,
                Act::PlaySample,
                b.local(0., b.h - HIGH, b.w, HIGH),
                label,
                if same { Face::Plain } else { Face::Gold },
                trying || ready,
            );
            return;
        }
        let note = match self.side {
            _ if self.devices.is_none() => tr("機器を調べている", "Looking for devices"),
            Side::From => tr(
                "ここで選んだ機器に、通話アプリの音を出す。その機器からも元の音が鳴るので、何もつないでいない出力か、仮想ケーブルがよい。自分の声の届く先は使えない。",
                "Your call app will play on this device, which still plays the original sound. An output with nothing connected or a virtual cable works best. The device that your own voice goes to cannot be used.",
            ),
            Side::To => tr(
                "相手の声が、ここから聞こえる。",
                "You will hear the others here.",
            ),
            _ => tr(
                "送信先への誤送出を防ぐため、同じ機器は選択できません。",
                "The device that your voice goes to is left out, because others would hear the replay.",
            ),
        };
        prose(f, b.local(0., y, b.w, 82.), note);
    }

    pub(super) fn ready_on_map(&self, act: Act) -> bool {
        let chosen = self.chosen_plugin().map(|(_, p)| p);
        match act {
            Act::Show => chosen.is_some_and(|p| p.condition == Condition::Working),
            Act::Retry => {
                chosen.is_some_and(|p| p.condition == Condition::Failed && hopeless(p).is_none())
            }
            Act::Put => self.wanted_file().is_some(),
            Act::Up => true,
            Act::PlaySample => {
                matches!(self.side, Side::Preview { .. })
                    && (self.chosen_place().is_some() || self.spoken().is_some_and(|s| s.trying))
            }
            Act::Try => self.can_preview(),
            _ => false,
        }
    }
    pub(super) fn act_on_map(&mut self, act: Act) -> Then {
        let chosen = self.chosen_plugin().map(|(at, p)| (at, p.plugin.id));
        match (act, chosen) {
            (Act::MouthTarget, _) => {
                if let Some(a) = self.avatar().filter(|a| !a.on) {
                    self.target_edit = Some((
                        Destination::from_target(&a.target),
                        a.target.route().map_or(String::new(), |(_, k)| k.into()),
                    ));
                    return Then::Focus(Act::CancelTarget);
                }
            }
            (Act::Subject(mode), _) => {
                if let Some((m, _)) = &mut self.target_edit {
                    *m = mode;
                }
            }
            (Act::ApplyTarget, _) => {
                if let Some((mode, key)) = &self.target_edit {
                    let target = mode.target(key);
                    if target.valid() {
                        self.send(Request::AvatarTo { target });
                        self.target_edit = None;
                        return Then::Focus(Act::MouthTarget);
                    }
                }
            }
            (Act::CancelTarget | Act::Up, _) if self.target_edit.is_some() => {
                self.target_edit = None;
                return Then::Focus(Act::MouthTarget);
            }
            (Act::Open, _) => {
                self.target_edit = None;
                widen::arm();
                if self.extension.is_open() {
                    self.extension.close();
                } else {
                    self.side = Side::Map;
                    self.extension.open(WindowSide::Left, PANE);
                }
            }
            (Act::Up, _) => match self.side {
                Side::Map => return self.act_on_map(Act::Open),
                Side::Star(star) => {
                    self.side = Side::Map;
                    return Then::Focus(Act::Star(star));
                }
                Side::Files => {
                    self.side = Side::Star(Plugins);
                    return Then::Focus(Act::Add);
                }
                Side::Voices => {
                    self.side = Side::Star(Speak);
                    return Then::Focus(Act::Voices);
                }
                Side::Ports => {
                    self.side = Side::Star(Hum);
                    return Then::Focus(Act::Ports);
                }
                Side::Preview { from_cast } => {
                    self.side = if from_cast {
                        Side::Voices
                    } else {
                        Side::Star(Speak)
                    };
                    self.trial_output = None;
                    return Then::Focus(Act::Try);
                }
                Side::Ears => {
                    self.side = Side::Star(Replay);
                    return Then::Focus(Act::Ears);
                }
                Side::From | Side::To => {
                    let from = self.side == Side::From;
                    self.side = Side::Star(Guest);
                    return Then::Focus(if from { Act::From } else { Act::To });
                }
            },
            (Act::Hear, _) => {
                let on = self.state(Replay) == State::On;
                let next = match self.take() {
                    _ if !on => Request::Remember { on: true },
                    None => Request::Take,
                    Some(t) if t.playing => Request::Pause,
                    // From the place where it stopped, or from the beginning after its end.
                    Some(t) if t.at + 100 < t.length => Request::Play { at: t.at },
                    Some(_) => Request::Play { at: 0 },
                };
                self.send(next);
            }
            (Act::Fresh, _) => self.send(Request::Take),
            (Act::Sent, _) => self.send(Request::Track { raw: false }),
            (Act::Input, _) => self.send(Request::Track { raw: true }),
            (Act::Ears | Act::From | Act::To, _) => {
                self.devices = None;
                self.send(Request::Devices);
                self.side = match act {
                    Act::From => Side::From,
                    Act::To => Side::To,
                    _ => Side::Ears,
                };
                return Then::Focus(Act::Up);
            }
            (Act::FollowVoice, _) => self.send(Request::FollowVoice),
            (Act::By(engine), _) => {
                if self.can_choose_engine() {
                    self.send(Request::CaptionBy { engine })
                }
            }
            (Act::Write, _) => self.send(Request::Caption { on: true }),
            (Act::Hush, _) => self.send(Request::Caption { on: false }),
            (Act::Fetch, _) => {
                self.send(if self.side == Side::Star(Speak) {
                    Request::PrepareSpeech
                } else {
                    Request::FetchCaption { speak: false }
                });
            }
            (Act::Speak, _) => self.send(Request::Speak { on: true }),
            (Act::Own, _) => self.send(Request::Speak { on: false }),
            (Act::Try, _) => {
                if self.spoken().is_some_and(|s| s.trying) {
                    self.send(Request::TryVoice { on: false })
                } else {
                    self.trial_output = None;
                    self.devices = None;
                    self.send(Request::Devices);
                    self.side = Side::Preview {
                        from_cast: self.side == Side::Voices,
                    };
                    return Then::Focus(Act::Up);
                }
            }
            (Act::PlaySample, _) => {
                if self.spoken().is_some_and(|s| s.trying) {
                    self.send(Request::TryVoice { on: false })
                } else if self.chosen_place().is_some()
                    && let Some(output) = self.trial_output.clone()
                {
                    self.send(Request::PreviewVoice {
                        confirm_shared: self.shared_output(&output),
                        output,
                    })
                }
            }
            (Act::ContinueVoice, _) => return self.act_on_map(Act::Up),
            (Act::Rescan, _) => {
                self.call_voices();
                return Then::Focus(Act::Up);
            }
            (Act::Voices, _) => {
                self.call_voices();
                self.side = Side::Voices;
                return Then::Focus(Act::Up);
            }
            (Act::Speaker(i), _) => {
                if let Some(voice) = self.voices().get(i).map(|&v| v.clone())
                    && self.voice() != Some(&voice)
                {
                    self.send(Request::SpeakBy { voice });
                }
            }
            (Act::Hum, _) => self.send(Request::Tune { on: true }),
            (Act::Mouth, _) => self.send(Request::Avatar { on: true }),
            (Act::Rest, _) => self.send(Request::Avatar { on: false }),
            (Act::Forget, _) => self.send(Request::ForgetTune),
            (Act::RefreshPorts, _) => self.call_ports(),
            (Act::LoopGuide, _) => {
                if !crate::clip::guide() {
                    self.refused = Some(tr("公式サイトを開けません", "Cannot open website").into());
                }
            }
            (Act::Keep | Act::DragTune, _) => {
                let asks = self.asks.clone();
                let opened = thread::Builder::new().name("Keep".into()).spawn(move || {
                    if let Some(path) = save_as() {
                        let _ = asks.send(Ask::Do(Request::SaveTune { path }));
                    }
                });
                if let Err(e) = opened {
                    self.refused = Some(e.to_string());
                }
            }
            (Act::Ports, _) => {
                self.call_ports();
                self.side = Side::Ports;
                return Then::Focus(Act::Up);
            }
            (Act::Port(i), _) => {
                let output = i.checked_sub(1).and_then(|i| self.ports.get(i)).cloned();
                if self.sung().is_some_and(|t| t.output != output) {
                    self.send(Request::TuneTo { output });
                }
            }
            (Act::AllNotes | Act::Major | Act::Minor, _) => {
                let (key, octaves) = self.tone();
                let from = from_of(key).unwrap_or(0);
                let key = match act {
                    Act::Major => Key::Major { from },
                    Act::Minor => Key::Minor { from },
                    _ => Key::All,
                };
                self.retune(key, octaves);
            }
            (Act::Mend, _) => {
                if !self.extension.is_open() {
                    self.act_on_map(Act::Open);
                }
                let star = if self.mute_by_fault() { Speak } else { Plugins };
                if star == Plugins {
                    let one = self.holding().or(self.swallowing());
                    self.picked = one.map(|p| p.plugin.id);
                }
                return self.act_on_map(Act::Star(star));
            }
            (Act::CaptionGuide, _) => {
                if !self.extension.is_open() {
                    self.act_on_map(Act::Open);
                }
                self.delivery = CaptionTarget::Obs;
                return self.act_on_map(Act::Star(Caption));
            }
            (Act::Target(target), _) => self.delivery = target,
            (Act::Copy, _) => self.copy_caption(&mut SystemClipboard::default()),
            (Act::Begun, _) => self.begin_guest(),
            (Act::Clean, _) => self.send(Request::Guest { clean: true }),
            (Act::Pass, _) => self.send(Request::Guest { clean: false }),
            (Act::Leave, _) => self.send(Request::GuestStop),
            (Act::Ear(i), _) => self.choose_place(i),
            (Act::Star(star), _) => {
                self.side = Side::Star(star);
                return Then::Focus(Act::Up);
            }
            (Act::Turn(star), _) => return self.turn(star),
            (Act::Plugin(i), _) => self.picked = self.plugins().get(i).map(|p| p.plugin.id),
            (Act::Switch(i), _) => {
                if let Some((id, on)) = self.plugins().get(i).map(|p| (p.plugin.id, p.plugin.on)) {
                    self.send(Request::SwitchPlugin { id, on: !on });
                }
            }
            (Act::Guard, Some((at, id))) => {
                let on = !self.plugins()[at].plugin.guard;
                self.send(Request::GuardPlugin { id, on });
            }
            (Act::Show, Some((_, id))) => {
                // Its window belongs to another process, which may not come to the front by itself.
                // SAFETY: only passes on the right that this process has now.
                unsafe { AllowSetForegroundWindow(ASFW_ANY) };
                self.send(Request::ShowPlugin { id });
            }
            (Act::Retry, Some((_, id))) => self.send(Request::RetryPlugin { id }),
            (Act::Earlier | Act::Later, Some((at, id))) => {
                // Keep the hand on it, wherever it moves.
                self.picked = Some(id);
                let to = if act == Act::Later {
                    at + 1
                } else {
                    at.saturating_sub(1)
                };
                self.send(Request::MovePlugin { id, to });
            }
            (Act::Remove, Some((at, id))) => {
                let list = self.plugins();
                let near = list
                    .get(at + 1)
                    .or(at.checked_sub(1).and_then(|i| list.get(i)));
                self.picked = near.map(|p| p.plugin.id);
                self.send(Request::RemovePlugin { id });
            }
            (Act::Restore, _) => self.send(Request::RestorePlugin),
            (Act::Add, _) => {
                self.search();
                self.side = Side::Files;
                return Then::Focus(Act::Up);
            }
            (Act::Browse, _) => {
                self.browse();
                self.side = Side::Star(Plugins);
                return Then::Focus(Act::Add);
            }
            (Act::File(i), _) => {
                let files = self.shelf.as_ref().map(|s| &s.files);
                self.wanted = files.and_then(|f| f.get(i)).cloned();
            }
            (Act::Put, _) => {
                if let Some(path) = self.wanted.take() {
                    self.pick_newest();
                    self.send(Request::AddPlugin { path });
                }
                self.side = Side::Star(Plugins);
                return Then::Focus(Act::Add);
            }
            _ => {}
        }
        Then::Stay
    }
    fn turn(&mut self, star: Star) -> Then {
        if star == Speak && self.side == Side::Star(Speak) && self.needs_setup(star) {
            if self.voice().is_none() {
                return self.act_on_map(Act::Voices);
            }
            if matches!(
                self.written().map(|c| &c.stage),
                Some(Stage::Fetching { .. })
            ) {
                return Then::Focus(Act::Hush);
            }
            self.setup_hint = true;
            return Then::Focus(Act::Fetch);
        }
        if self.needs_setup(star) {
            return self.act_on_map(Act::Star(star));
        }
        let on = self.state(star) == State::Off;
        match star {
            Noise => self.send(Request::Sound {
                sound: if on { Sound::Voice } else { Sound::Original },
            }),
            Speak => self.send(Request::Speak {
                on: !self.spoken().is_some_and(|s| s.on),
            }),
            Tone => {
                if let Some((c, _)) = self.custom() {
                    self.set_shape(c, on);
                    return Then::Stay;
                }
                let usual = self.look.bright.clamp(STEP, MOST_BRIGHTNESS);
                self.brighten(if on { usual } else { 0 });
            }
            Plugins => self.send(Request::SwitchPlugins { on }),
            Replay => self.send(Request::Remember { on }),
            Caption => self.send(Request::Caption { on }),
            Hum => self.send(Request::Tune { on }),
            Doll => self.send(Request::Avatar { on }),
            Guest => match self.guest() {
                Some(g) if g.route.is_some() => {
                    // A stopped way is not a wish to let the noise through.
                    let clean = !(g.clean && open(g));
                    self.send(Request::Guest { clean });
                }
                _ => return self.act_on_map(Act::Star(Guest)),
            },
        }
        Then::Stay
    }

    /// Find files, on a thread of its own: folders may be slow.
    fn search(&mut self) {
        self.shelf = None;
        self.wanted = None;
        let Some(tell) = self.post.clone() else {
            return;
        };
        let memory = self.look_path.with_extension("vst3.json");
        let looked = thread::Builder::new()
            .name("Shelf".into())
            .spawn(move || shelf::look(&memory, |s| tell.send(News::Shelf(s))));
        if looked.is_err() {
            self.shelf = Some(Shelf::default());
        }
    }
    fn browse(&mut self) {
        let asks = self.asks.clone();
        self.pick_newest();
        let opened = thread::Builder::new().name("Browse".into()).spawn(move || {
            if let Some(path) = browse() {
                let _ = asks.send(Ask::Do(Request::AddPlugin { path }));
            }
        });
        if let Err(e) = opened {
            self.refused = Some(e.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{PANE_AT, asked, at, parts_of, status, view};
    use super::*;
    use undenoise_service::Plugin;

    fn plugin(id: u32, name: &str, condition: Condition) -> PluginStatus {
        PluginStatus {
            plugin: Plugin {
                id,
                path: format!("{name}.vst3").into(),
                name: name.into(),
                on: condition != Condition::Idle,
                guard: false,
            },
            condition,
            detail: (condition == Condition::Failed).then(|| "no licence".into()),
            late: 0,
            windowless: false,
            swallowed: false,
        }
    }
    fn with(plugins: Vec<PluginStatus>, side: Side) -> (View, Receiver<Ask>) {
        let (mut v, asks) = view();
        let mut s = status(Phase::Running, false);
        s.plugins = plugins;
        v.status = Some(s);
        v.side = side;
        (v, asks)
    }
    const PAGE: Side = Side::Star(Plugins);

    #[test]
    fn every_star_leads_to_its_page_and_back() {
        let (mut v, _asks) = with(vec![], Side::Map);
        for star in STARS {
            assert!(at(&v, Act::Star(star)).is_some() && at(&v, Act::Turn(star)).is_some());
            assert_eq!(v.act(Act::Star(star)), Then::Focus(Act::Up));
            assert!(at(&v, Act::Up).is_some() && at(&v, Act::Turn(star)).is_some());
            assert_eq!(v.act(Act::Up), Then::Focus(Act::Star(star)));
        }
        // Mute and the way out of the constellation stay where they are on every page.
        let still = [Act::Mute, Act::Open].map(|a| at(&v, a).unwrap());
        for side in [
            Side::Star(Noise),
            Side::Star(Tone),
            Side::Star(Speak),
            Side::Voices,
            Side::Star(Hum),
            Side::Ports,
            PAGE,
            Side::Files,
            Side::Star(Replay),
            Side::Ears,
            Side::Star(Caption),
            Side::Star(Guest),
            Side::From,
            Side::To,
        ] {
            v.side = side;
            assert_eq!([Act::Mute, Act::Open].map(|a| at(&v, a).unwrap()), still);
        }
    }
    #[test]
    fn escape_leaves_from_the_outside_in() {
        let (mut v, _asks) = with(vec![], Side::Files);
        v.extension.open(WindowSide::Left, PANE);
        for side in [PAGE, Side::Map] {
            assert!(matches!(v.escape(), Then::Focus(_)));
            assert_eq!(v.side, side);
        }
        assert_eq!(v.escape(), Then::Stay);
        assert!(!v.extension.is_open());
        assert_eq!(v.escape(), Then::Hide);
    }
    #[test]
    fn the_voice_passes_only_the_stars_that_are_on() {
        let working = vec![plugin(1, "EQ", Condition::Working)];
        let (mut v, _asks) = with(working, Side::Map);
        let through = |v: &View| {
            let way = v.way();
            assert_eq!((way[0], way[way.len() - 1]), (MICROPHONE, ARRIVAL));
            PATH.map(|s| way.contains(&s.at()))
        };
        assert_eq!(through(&v), [true, false, false, true]);
        let s = v.status.as_mut().unwrap();
        (s.sound, s.brightness, s.plugins_on) = (Sound::Original, 20, false);
        assert_eq!(through(&v), [false, false, true, false]);
        assert!(v.words(Tone).contains("2.0"));
        // A detour keeps its distance from the star.
        for p in v.way() {
            let [x, y] = Noise.at();
            assert!((p[0] - x).hypot(p[1] - y) > 16.);
        }
        assert_eq!(v.headline().0, "声を送信中");
        v.status.as_mut().unwrap().brightness = 0;
        assert_eq!(v.headline().0, "元の音を送信中");
    }
    #[test]
    fn setup_actions_open_details_without_toggling_audio() {
        for star in [Speak, Plugins, Caption, Guest] {
            let (mut v, _asks) = with(vec![], Side::Map);
            assert!(v.needs_setup(star), "{star:?}");
            assert_eq!(v.act(Act::Turn(star)), Then::Focus(Act::Up));
            assert!(at(&v, Act::Up).is_some());
        }
        let (v, _asks) = with(vec![plugin(1, "EQ", Condition::Working)], Side::Map);
        for star in [Noise, Tone, Plugins, Replay, Hum, Doll] {
            assert!(!v.needs_setup(star));
        }
    }
    #[test]
    fn edits_while_off_are_kept_for_comparison() {
        let (mut v, asks) = with(vec![], Side::Star(Tone));
        v.adjust(0, Some(0.75), 0.);
        let mut controls = VoiceShape {
            pitch: 15,
            ..Default::default()
        };
        assert_eq!(
            asked(&asks),
            Request::ShapeVoice {
                controls,
                on: false
            }
        );
        v.adjust(5, Some(0.55), 0.);
        controls.level = 55;
        assert_eq!(
            asked(&asks),
            Request::ShapeVoice {
                controls,
                on: false
            }
        );
        for on in [true, false, true] {
            v.act(Act::Turn(Tone));
            assert_eq!(asked(&asks), Request::ShapeVoice { controls, on });
        }
        v.quick(Some(0.25), 0.);
        controls.pitch = -15;
        controls.formant = -15;
        assert_eq!(asked(&asks), Request::ShapeVoice { controls, on: true });
    }
    #[test]
    fn switches_ask_for_what_they_show() {
        let list = vec![plugin(1, "EQ", Condition::Working)];
        let (mut v, asks) = with(list, Side::Map);
        v.act(Act::Turn(Noise));
        let sound = Sound::Original;
        assert_eq!(asked(&asks), Request::Sound { sound });
        v.act(Act::Turn(Tone));
        assert_eq!(asked(&asks), Request::Brighten { amount: 10 });
        v.act(Act::Turn(Tone));
        assert_eq!(asked(&asks), Request::Brighten { amount: 0 });
        v.act(Act::Turn(Plugins));
        assert_eq!(asked(&asks), Request::SwitchPlugins { on: false });
        // With nothing to switch on, the page tells what to do.
        v.status.as_mut().unwrap().plugins.clear();
        assert_eq!(v.act(Act::Turn(Plugins)), Then::Focus(Act::Up));
        assert_eq!(v.side, PAGE);
    }
    #[test]
    fn an_empty_chain_offers_only_the_way_in() {
        let (v, _asks) = with(vec![], PAGE);
        assert!(at(&v, Act::Add).is_some() && at(&v, Act::Up).is_some());
        assert!(at(&v, Act::Show).is_none() && at(&v, Act::Remove).is_none());
    }
    #[test]
    fn brightness_is_sent_once_and_shown_until_confirmed() {
        let (mut v, asks) = with(vec![], Side::Star(Tone));
        for share in [0., 0.05, 0.16, 0.18, 0.5, 0.51, 1.] {
            v.slide(share);
        }
        for amount in [5, 15, 30] {
            assert_eq!(asked(&asks), Request::Brighten { amount });
        }
        assert!(asks.try_recv().is_err());
        // The old state may still arrive before the answer.
        assert_eq!(v.brightness(), 30);
        v.nudge(1.);
        assert!(asks.try_recv().is_err());
        // A value between two steps from the command line does not get stuck.
        v.bright = Some(MOST_BRIGHTNESS - 2);
        v.nudge(-1.);
        assert_eq!(asked(&asks), Request::Brighten { amount: 25 });
        // The switch brings the last choice back.
        v.act(Act::Turn(Tone));
        v.act(Act::Turn(Tone));
        assert_eq!(v.brightness(), 25);
    }
    #[test]
    fn the_hand_stays_on_the_plug_in_that_moves() {
        use Condition::Working;
        let list = vec![plugin(4, "EQ", Working), plugin(7, "Comp", Working)];
        let (mut v, asks) = with(list, PAGE);
        assert!(at(&v, Act::Earlier).is_none() && at(&v, Act::Later).is_some());
        v.act(Act::Later);
        assert_eq!(asked(&asks), Request::MovePlugin { id: 4, to: 1 });
        v.status.as_mut().unwrap().plugins.reverse();
        assert!(at(&v, Act::Earlier).is_some() && at(&v, Act::Later).is_none());
        assert_eq!(v.chosen_plugin().unwrap().0, 1);
        // Taking it out moves the hand to the one that is left.
        v.act(Act::Remove);
        assert_eq!(asked(&asks), Request::RemovePlugin { id: 4 });
        assert_eq!(v.picked, Some(7));
        v.act(Act::Switch(0));
        assert_eq!(asked(&asks), Request::SwitchPlugin { id: 7, on: false });
    }
    #[test]
    fn a_failure_is_told_on_the_first_page_and_offers_a_new_start() {
        let list = vec![
            plugin(1, "EQ", Condition::Working),
            plugin(2, "Comp", Condition::Failed),
        ];
        let (mut v, asks) = with(list, PAGE);
        let (head, detail) = v.headline();
        assert!(head.contains("送信中") && detail.contains("Comp"));
        assert!(v.door().contains('!') && v.words(Plugins).contains("Comp"));
        v.act(Act::Plugin(1));
        assert!(v.note().contains("no licence"));
        assert!(at(&v, Act::Show).is_none() && at(&v, Act::Retry).is_some());
        v.act(Act::Retry);
        assert_eq!(asked(&asks), Request::RetryPlugin { id: 2 });
        // At rest it is no longer a problem.
        v.status.as_mut().unwrap().plugins_on = false;
        assert!(!v.door().contains('!') && v.state(Plugins) == State::Off);
    }
    #[test]
    fn an_instrument_is_not_offered_another_start() {
        let mut synth = plugin(1, "Synth", Condition::Failed);
        synth.detail = Some("this is an instrument, not a sound effect".into());
        let (v, _asks) = with(vec![synth], PAGE);
        assert!(at(&v, Act::Retry).is_none() && at(&v, Act::Show).is_none());
        assert!(at(&v, Act::Remove).is_some());
        assert!(v.marks()[0].text.contains("使えない") && v.note().contains("楽器"));
    }
    #[test]
    fn full_pages_fit_their_column() {
        let list = (0..MOST as u32).map(|i| plugin(i, "EQ", Condition::Failed));
        let (mut v, _asks) = with(list.collect(), PAGE);
        v.status.as_mut().unwrap().removed_plugin = Some("Comp".into());
        v.shelf = Some(Shelf {
            files: vec!["A.vst3".into(); 200],
            ..Shelf::default()
        });
        for side in [
            Side::Map,
            Side::Star(Noise),
            Side::Star(Tone),
            Side::Star(Speak),
            Side::Voices,
            Side::Star(Hum),
            Side::Ports,
            PAGE,
            Side::Files,
            Side::Star(Replay),
            Side::Ears,
            Side::Star(Caption),
            Side::Star(Guest),
            Side::From,
            Side::To,
        ] {
            v.side = side;
            let parts = parts_of(&v);
            for &(act, b) in &parts {
                if matches!(
                    act,
                    Act::Files
                        | Act::File(_)
                        | Act::EarRows
                        | Act::Ear(_)
                        | Act::Cast
                        | Act::Speaker(_)
                ) {
                    continue;
                }
                // The note below needs its place.
                let low = if side == PAGE && b.x < PANE { 62. } else { 0. };
                assert!(b.bottom() <= HEIGHT - low, "{act:?} {b:?}");
                let column = if b.x < PANE_AT.w {
                    PANE_AT
                } else {
                    area(PANE, 0., WIDTH, HEIGHT)
                };
                assert!(
                    b.x >= column.x && b.right() <= column.right(),
                    "{act:?} {b:?}"
                );
                assert!(
                    b.bottom() <= HEIGHT && b.w > 0. && b.h > 0.,
                    "{act:?} {b:?}"
                );
            }
            // Nothing that can be pressed lies on something else.
            for (i, (a, p)) in parts.iter().enumerate() {
                for (b, q) in &parts[i + 1..] {
                    let list = |x: &Act| {
                        matches!(
                            x,
                            Act::Files | Act::Plugins | Act::EarRows | Act::Cast | Act::PortRows
                        )
                    };
                    let apart = p.right() <= q.x
                        || q.right() <= p.x
                        || p.bottom() <= q.y + 4.
                        || q.bottom() <= p.y + 4.;
                    assert!(apart || list(a) || list(b), "{a:?} {p:?} {b:?} {q:?}");
                }
            }
        }
    }
    fn taken(at: u32, playing: bool) -> Remembered {
        Remembered {
            on: true,
            held: 30_000,
            take: Some(TakeStatus {
                length: 30_000,
                at,
                playing,
                raw: false,
                input: vec![200; 120],
                sent: vec![90; 120],
            }),
            ..Default::default()
        }
    }
    #[test]
    fn midi_pitch_includes_the_output_octave() {
        for (key, label) in [
            (0, "C-1"),
            (48, "C3"),
            (60, "C4"),
            (61, "C#4"),
            (69, "A4"),
            (127, "G9"),
        ] {
            assert_eq!(pitch(key), label);
        }
    }
    #[test]
    fn the_replay_leads_from_remembering_to_comparing() {
        let (mut v, asks) = with(vec![], Side::Star(Replay));
        let mut step = |r: Remembered, act, request| {
            v.status.as_mut().unwrap().replay = r;
            assert!(at(&v, act).is_some(), "{act:?}");
            v.act(act);
            assert_eq!(asked(&asks), request);
        };
        step(
            Remembered::default(),
            Act::Hear,
            Request::Remember { on: true },
        );
        let mut early = taken(0, false);
        (early.take, early.held) = (None, 700);
        step(early, Act::Hear, Request::Take);
        step(taken(4000, true), Act::Hear, Request::Pause);
        step(taken(4000, true), Act::Input, Request::Track { raw: true });
        step(taken(4000, true), Act::Fresh, Request::Take);
        step(taken(4000, false), Act::Hear, Request::Play { at: 4000 });
        step(taken(30_000, false), Act::Hear, Request::Play { at: 0 });
        // Nothing can be compared before there is something to hear.
        let mut none = taken(0, false);
        (none.take, none.held) = (None, 100);
        v.status.as_mut().unwrap().replay = none;
        for act in [Act::Hear, Act::Sent, Act::Input, Act::Wave] {
            assert!(at(&v, act).is_none(), "{act:?}");
        }
    }
    #[test]
    fn the_wave_asks_once_when_the_hand_leaves() {
        let (mut v, asks) = with(vec![], Side::Star(Replay));
        v.status.as_mut().unwrap().replay = taken(4000, true);
        v.seek = Some(0.5);
        v.drop_needle();
        v.drop_needle();
        assert_eq!(asked(&asks), Request::Play { at: 15_000 });
        assert!(asks.try_recv().is_err());
        v.seek = Some(1.);
        v.drop_needle();
        assert_eq!(asked(&asks), Request::Play { at: 29_700 });
        v.skip(-1.);
        assert_eq!(asked(&asks), Request::Play { at: 2000 });
    }
    #[test]
    fn preview_requires_a_fresh_selection_and_rechecks_delivery() {
        let (mut v, asks) = with(vec![], Side::Preview { from_cast: false });
        v.devices = Some(vec![
            Device {
                id: "cable".into(),
                name: "Headphones".into(),
                input: false,
            },
            Device {
                id: "loop".into(),
                name: "Virtual Cable".into(),
                input: false,
            },
        ]);
        assert!(v.places().is_empty());
        v.status = Some(status(Phase::Stopped, false));
        assert_eq!(v.places().len(), 1);
        v.act(Act::Ear(0));
        assert!(at(&v, Act::PlaySample).is_some());
        v.act(Act::PlaySample);
        assert_eq!(
            asked(&asks),
            Request::PreviewVoice {
                output: "cable".into(),
                confirm_shared: true
            }
        );
        v.status = Some(status(Phase::Running, true));
        v.act(Act::PlaySample);
        assert!(asks.try_recv().is_err());
        assert_eq!(v.act(Act::Up), Then::Focus(Act::Try));
        assert!(v.trial_output.is_none());
    }
    #[test]
    fn only_devices_that_nobody_else_hears_are_offered() {
        let (mut v, asks) = with(vec![], Side::Star(Replay));
        assert_eq!(v.act(Act::Ears), Then::Focus(Act::Up));
        assert_eq!(asked(&asks), Request::Devices);
        let device = |id: &str, name: &str| Device {
            id: id.into(),
            name: name.into(),
            input: false,
        };
        v.devices = Some(vec![
            device("cable", "CABLE Input"),
            device("cable2", "Virtual 2"),
            device("phones", "Headphones"),
        ]);
        let ids: Vec<_> = v.ears().iter().map(|d| d.id.clone()).collect();
        assert_eq!(ids, ["phones", "cable2"]);
        v.act(Act::Ear(1));
        let output = Some("phones".into());
        assert_eq!(asked(&asks), Request::HearOn { output });
        v.act(Act::Ear(0));
        assert_eq!(asked(&asks), Request::HearOn { output: None });
        assert_eq!(v.act(Act::Up), Then::Focus(Act::Ears));
    }
    fn written(on: bool, stage: Stage, now: &str, lines: &[&str]) -> Option<Written> {
        Some(Written {
            on,
            engine: Engine::default(),
            address: (stage == Stage::Listening).then(|| "http://127.0.0.1:28650/".into()),
            detail: (stage == Stage::Failed).then(|| "ended unexpectedly (exit code: 1)".into()),
            stage,
            now: now.into(),
            lines: lines.iter().map(|l| l.to_string()).collect(),
        })
    }
    #[test]
    fn caption_guide_follows_the_active_endpoint_without_switching_audio() {
        #[derive(Default)]
        struct Buffer(String);
        impl Clipboard for Buffer {
            type Failure = std::convert::Infallible;
            fn read(&mut self) -> Result<String, Self::Failure> {
                Ok(self.0.clone())
            }
            fn write(&mut self, s: &str) -> Result<(), Self::Failure> {
                self.0 = s.into();
                Ok(())
            }
        }
        let mut buffer = Buffer::default();
        let (mut v, asks) = with(vec![], Side::Map);
        v.status.as_mut().unwrap().caption = written(true, Stage::Listening, "live", &[]);
        assert!(at(&v, Act::CaptionGuide).is_some());
        assert_eq!(v.act(Act::CaptionGuide), Then::Focus(Act::Up));
        assert_eq!(v.side, Side::Star(Caption));
        for (target, want) in [
            (CaptionTarget::Obs, "http://127.0.0.1:28650/"),
            (CaptionTarget::Http, "http://127.0.0.1:28650/v1/captions"),
            (CaptionTarget::Socket, "ws://127.0.0.1:28650/v1/live"),
        ] {
            v.act(Act::Target(target));
            assert_eq!(v.caption_url().as_deref(), Some(want));
            assert!(!v.copied);
            v.copy_caption(&mut buffer);
            assert!(v.copied);
            assert_eq!(buffer.0, want);
            assert!(at(&v, Act::Copy).is_some());
        }
        v.status.as_mut().unwrap().caption.as_mut().unwrap().address = None;
        assert!(at(&v, Act::Copy).is_none());
        assert!(v.caption_url().is_none());
        buffer.0 = "unchanged".into();
        v.copy_caption(&mut buffer);
        assert!(!v.copied);
        assert_eq!(buffer.0, "unchanged");
        v.status.as_mut().unwrap().caption = written(false, Stage::Ready, "", &[]);
        assert!(at(&v, Act::CaptionGuide).is_none());
        assert!(asks.try_recv().is_err());
    }
    #[test]
    fn nothing_is_downloaded_without_the_page_that_says_so() {
        let (mut v, asks) = with(vec![], Side::Map);
        v.status.as_mut().unwrap().caption = written(false, Stage::Absent, "", &[]);
        assert_eq!(v.act(Act::Turn(Caption)), Then::Focus(Act::Up));
        assert_eq!(v.side, Side::Star(Caption));
        assert!(asks.try_recv().is_err());
        v.act(Act::Fetch);
        assert_eq!(asked(&asks), Request::FetchCaption { speak: false });
        let half = Stage::Fetching { got: 1, total: 2 };
        v.status.as_mut().unwrap().caption = written(false, half, "", &[]);
        assert!(v.words(Caption).contains("50%") && at(&v, Act::Hush).is_some());
        v.status.as_mut().unwrap().caption = written(true, Stage::Listening, "", &[]);
        assert!(at(&v, Act::Copy).is_some());
        v.act(Act::By(Engine::Exact));
        let engine = Engine::Exact;
        assert_eq!(asked(&asks), Request::CaptionBy { engine });
        v.act(Act::Turn(Caption));
        assert_eq!(asked(&asks), Request::Caption { on: false });
        v.status.as_mut().unwrap().caption = written(true, Stage::Failed, "", &[]);
        assert!(v.state(Caption) == State::Broken && v.door().contains('!'));
    }
    fn tune(on: bool, stage: TuneStage, output: Option<&str>, keys: &[u8]) -> Option<Tune> {
        let note = |(i, &key): (usize, &u8)| SungNote {
            key,
            start: i as u32 * 50,
            end: (i + 1 < keys.len()).then_some(i as u32 * 50 + 40),
        };
        Some(Tune {
            on,
            stage,
            detail: (stage == TuneStage::Waiting).then(|| "MIDI error 4".into()),
            output: output.map(Into::into),
            count: keys.len().saturating_sub(1) as u32,
            shown: keys.iter().enumerate().map(note).collect(),
            clock: keys.len() as u32 * 50,
            ..Tune::default()
        })
    }
    #[test]
    fn a_tune_is_sent_kept_and_shown() {
        let (mut v, asks) = with(vec![], Side::Star(Hum));
        v.status.as_mut().unwrap().tune = tune(false, TuneStage::Idle, None, &[]);
        assert!(v.state(Hum) == State::Off && at(&v, Act::Keep).is_none());
        v.act(Act::Hum);
        assert_eq!(asked(&asks), Request::Tune { on: true });
        v.status.as_mut().unwrap().tune = tune(true, TuneStage::Ready, None, &[60, 64, 79]);
        assert!(at(&v, Act::Keep).is_some() && at(&v, Act::Root).is_none());
        assert_eq!(v.melody(), [0, 4, 7]);
        v.act(Act::Minor);
        let (key, octaves) = (Key::Minor { from: 0 }, 0);
        assert_eq!(asked(&asks), Request::TuneBy { key, octaves });
        // Shown at once, before the service has confirmed it.
        assert!(at(&v, Act::Root).is_some());
        v.nudge_tune(Act::Root, 1.);
        let key = Key::Minor { from: 1 };
        assert_eq!(asked(&asks), Request::TuneBy { key, octaves });
        v.slide_tune(Act::Octave, 1.);
        let octaves = MOST_OCTAVES;
        assert_eq!(asked(&asks), Request::TuneBy { key, octaves });
        v.nudge_tune(Act::Octave, 1.);
        assert!(asks.try_recv().is_err());
        v.side = Side::Ports;
        v.ports = vec!["Synth".into(), "Loop".into()];
        v.act(Act::Port(2));
        let output = Some("Loop".into());
        assert_eq!(asked(&asks), Request::TuneTo { output });
        v.act(Act::Port(0));
        assert!(asks.try_recv().is_err());
        assert_eq!(v.act(Act::Up), Then::Focus(Act::Ports));
        // A lost output is told on the map, and the switch still turns it off.
        v.status.as_mut().unwrap().tune = tune(true, TuneStage::Waiting, Some("Loop"), &[]);
        assert!(v.state(Hum) == State::Broken && v.door().contains('!'));
        v.act(Act::Turn(Hum));
        assert_eq!(asked(&asks), Request::Tune { on: false });
    }
    #[test]
    fn a_guarded_plug_in_says_that_nothing_is_sent() {
        let (mut v, asks) = with(vec![plugin(3, "Voice", Condition::Working)], PAGE);
        v.heard = Instant::now();
        assert!(at(&v, Act::Guard).is_some());
        v.act(Act::Guard);
        assert_eq!(asked(&asks), Request::GuardPlugin { id: 3, on: true });
        let live = v.headline();
        let set = |v: &mut View, condition, swallowed| {
            let p = &mut v.status.as_mut().unwrap().plugins[0];
            (p.plugin.guard, p.condition, p.swallowed) = (true, condition, swallowed);
        };
        set(&mut v, Condition::Working, false);
        assert_eq!(v.headline(), live);
        assert!(v.voice_ends().is_none());
        set(&mut v, Condition::Restarting, false);
        assert!(v.voice_ends() == Some(Plugins));
        assert!(v.headline() != live && v.mark() == Mark::Live);
        assert!(at(&v, Act::Mute).is_some());
        set(&mut v, Condition::Failed, false);
        assert!(v.headline() != live && v.mark() == Mark::Alert);
        v.side = Side::Map;
        assert!(at(&v, Act::Mend).is_some() && at(&v, Act::Mute).is_none());
        v.extension = WindowExtension::new();
        assert_eq!(v.act(Act::Mend), Then::Focus(Act::Up));
        assert!(v.side == PAGE && v.picked == Some(3));
        // It may be on purpose, such as a gate, so the way to mute stays.
        set(&mut v, Condition::Working, true);
        assert!(v.headline() != live && v.mark() == Mark::Alert);
        assert!(v.state(Plugins) == State::Broken && at(&v, Act::Mute).is_some());
        // Off, it holds nothing back.
        v.status.as_mut().unwrap().plugins_on = false;
        assert_eq!(v.headline(), live);
    }
    fn mouth(on: bool, stage: AvatarStage, heard: bool) -> Option<Avatar> {
        Some(Avatar {
            target: Default::default(),
            on,
            stage,
            heard,
            detail: (stage == AvatarStage::Failed).then(|| "no pipe".into()),
            vowels: [0.4, 0., 0., 0.1, 0.1],
            closed: 0.,
        })
    }
    #[test]
    fn a_destination_change_is_explicit_and_never_starts_the_voice() {
        let (mut v, asks) = with(vec![], Side::Star(Doll));
        v.status.as_mut().unwrap().avatar = mouth(false, AvatarStage::Idle, false);
        v.act(Act::MouthTarget);
        v.act(Act::Subject(Destination::Companion));
        v.act(Act::ApplyTarget);
        assert!(asks.try_recv().is_err());
        v.target_edit.as_mut().unwrap().1 = "stage/B".into();
        v.act(Act::ApplyTarget);
        assert_eq!(
            asked(&asks),
            Request::AvatarTo {
                target: AvatarTarget::Companion("stage/B".into())
            }
        );
        assert!(asks.try_recv().is_err());
        v.status.as_mut().unwrap().avatar = mouth(true, AvatarStage::Ready, true);
        v.act(Act::MouthTarget);
        assert!(v.target_edit.is_none());
    }
    #[test]
    fn the_mouth_is_passed_on_until_told_otherwise() {
        let (mut v, asks) = with(vec![], Side::Star(Doll));
        v.status.as_mut().unwrap().avatar = mouth(false, AvatarStage::Idle, false);
        assert!(v.state(Doll) == State::Off && at(&v, Act::Rest).is_none());
        assert!(v.mouth().is_none());
        v.act(Act::Mouth);
        assert_eq!(asked(&asks), Request::Avatar { on: true });
        v.status.as_mut().unwrap().avatar = mouth(true, AvatarStage::Ready, false);
        let waiting = v.words(Doll);
        v.status.as_mut().unwrap().avatar = mouth(true, AvatarStage::Ready, true);
        assert!(v.words(Doll) != waiting && v.mouth().is_some());
        assert!(at(&v, Act::Rest).is_some() && at(&v, Act::Mouth).is_none());
        // Without a voice there is no mouth to show.
        v.status.as_mut().unwrap().mute = true;
        assert!(v.mouth().is_none());
        v.status.as_mut().unwrap().avatar = mouth(true, AvatarStage::Failed, false);
        assert!(v.state(Doll) == State::Broken && v.door().contains('!'));
        assert!(at(&v, Act::Mouth).is_some());
        v.act(Act::Turn(Doll));
        assert_eq!(asked(&asks), Request::Avatar { on: false });
    }
    fn voice_of(program: Program, name: &str) -> Voice {
        Voice {
            program,
            id: name.into(),
            name: name.into(),
        }
    }
    fn spoken(on: bool, stage: SpeechStage, heard: &str) -> Option<Speech> {
        Some(Speech {
            on,
            voice: Some(voice_of(Program::Voicevox, "test")),
            speed: 100,
            stage,
            detail: lost(&Speech {
                stage,
                ..Speech::default()
            })
            .then(|| "connection refused (os error 10061)".into()),
            heard: heard.into(),
            ..Speech::default()
        })
    }
    #[test]
    fn voice_setup_opens_search_and_keeps_late_arrivals_in_order() {
        let (mut v, asks) = with(vec![], Side::Star(Speak));
        v.status.as_mut().unwrap().speech = Some(Speech {
            deaf: true,
            ..Speech::default()
        });
        assert_eq!(v.act(Act::Turn(Speak)), Then::Focus(Act::Up));
        assert_eq!(v.side, Side::Voices);
        v.casting = true;
        let first = voice_of(Program::Voicepeak, "A");
        v.news(News::Cast(Some(Cast {
            program: first.program,
            voices: vec![first.clone()],
        })));
        v.act(Act::Voices);
        v.news(News::Cast(Some(Cast {
            program: Program::Windows,
            voices: vec![voice_of(Program::Windows, "B")],
        })));
        assert_eq!(v.voices()[0], &first);
        v.news(News::Cast(None));
        v.status.as_mut().unwrap().speech.as_mut().unwrap().voice = Some(first);
        assert!(v.can_preview());
        v.act(Act::Rescan);
        assert!(!v.can_preview());
        v.news(News::CastFailed);
        assert!(v.scan_failed && !v.casting);
        v.act(Act::Up);
        assert_eq!(v.act(Act::Turn(Speak)), Then::Focus(Act::Fetch));
        assert!(v.setup_hint);
        assert!(asks.try_recv().is_err());
    }
    #[test]
    fn another_voice_is_chosen_tried_and_switched_on() {
        let (mut v, asks) = with(vec![], Side::Map);
        let s = v.status.as_mut().unwrap();
        s.caption = written(false, Stage::Ready, "", &[]);
        s.speech = Some(Speech {
            speed: 100,
            ..Speech::default()
        });
        // Without a voice, the switch leads to the page, and nothing can begin there.
        assert_eq!(v.act(Act::Turn(Speak)), Then::Focus(Act::Up));
        assert_eq!(v.side, Side::Star(Speak));
        assert!(at(&v, Act::Speak).is_none() && at(&v, Act::Try).is_none());
        v.act(Act::Voices);
        assert_eq!(v.side, Side::Voices);
        let (a, b) = (
            voice_of(Program::Windows, "A"),
            voice_of(Program::Voicevox, "B"),
        );
        for (program, voice) in [(Program::Windows, &a), (Program::Voicevox, &b)] {
            v.news(News::Cast(Some(Cast {
                program,
                voices: vec![voice.clone()],
            })));
        }
        v.news(News::Cast(None));
        assert!(asks.try_recv().is_err());
        v.press(Act::Speaker(1));
        assert_eq!(asked(&asks), Request::SpeakBy { voice: b.clone() });
        v.status.as_mut().unwrap().speech.as_mut().unwrap().voice = Some(b);
        v.act(Act::Speaker(1));
        assert!(asks.try_recv().is_err());
        assert!(at(&v, Act::Try).is_some());
        // A second quick press opens a chooser without sending sound.
        v.press(Act::Speaker(1));
        assert_eq!(asked(&asks), Request::Devices);
        v.news(News::Devices(vec![Device {
            id: "phones".into(),
            name: "Headphones".into(),
            input: false,
        }]));
        v.act(Act::Ear(0));
        assert!(asks.try_recv().is_err());
        v.act(Act::PlaySample);
        assert_eq!(
            asked(&asks),
            Request::PreviewVoice {
                output: "phones".into(),
                confirm_shared: false
            }
        );
        assert_eq!(v.act(Act::Up), Then::Focus(Act::Try));
        assert_eq!(v.act(Act::Up), Then::Focus(Act::Voices));
        v.act(Act::Speak);
        assert_eq!(asked(&asks), Request::Speak { on: true });
        v.slide_pace(1.);
        assert_eq!(asked(&asks), Request::SpeakSpeed { percent: FASTEST });
        v.nudge_pace(1.);
        assert!(asks.try_recv().is_err());
        v.nudge_pace(-1.);
        let percent = FASTEST - PACE;
        assert_eq!(asked(&asks), Request::SpeakSpeed { percent });
        // The parts are fetched for the voice, not for captions.
        v.status.as_mut().unwrap().speech.as_mut().unwrap().deaf = true;
        v.act(Act::Turn(Speak));
        assert!(asks.try_recv().is_err());
        v.act(Act::Fetch);
        assert_eq!(asked(&asks), Request::PrepareSpeech);
    }
    #[test]
    fn a_voice_that_stops_is_told_on_the_first_page() {
        let (mut v, asks) = with(vec![], Side::Map);
        let s = v.status.as_mut().unwrap();
        s.speech = spoken(true, SpeechStage::Ready, "こんにちは");
        s.caption = written(false, Stage::Ready, "", &[]);
        assert_eq!(v.said().as_deref(), Some("こんにちは"));
        assert!(v.state(Speak) == State::On && !v.shows_removed());
        assert!(at(&v, Act::Mend).is_none() && at(&v, Act::Mute).is_some());
        for stage in [SpeechStage::Waiting, SpeechStage::Failed] {
            v.side = Side::Map;
            v.extension = WindowExtension::new();
            v.status.as_mut().unwrap().speech = spoken(true, stage, "");
            assert!(v.state(Speak) == State::Broken && v.door().contains('!'));
            // Words that nobody gets must not look as if they were sent.
            v.status.as_mut().unwrap().speech.as_mut().unwrap().heard = "ab".into();
            assert_eq!(v.said(), None);
            assert!(at(&v, Act::Mend).is_some());
            assert_eq!(v.act(Act::Mend), Then::Focus(Act::Up));
            assert_eq!(v.side, Side::Star(Speak));
            assert!(at(&v, Act::Own).is_some());
        }
        v.act(Act::Own);
        assert_eq!(asked(&asks), Request::Speak { on: false });
        // Muted, silence is what the person wants.
        v.status.as_mut().unwrap().mute = true;
        assert!(at(&v, Act::Mend).is_none() && at(&v, Act::Deliver).is_some());
    }
    #[test]
    fn the_window_shows_the_end_of_a_long_sentence() {
        let (mut v, _asks) = with(vec![], Side::Map);
        assert_eq!(v.said(), None);
        let long = "あ".repeat(30) + "終わり";
        v.status.as_mut().unwrap().caption = written(true, Stage::Listening, &long, &["前"]);
        assert_eq!(v.said().unwrap(), format!("…{}終わり", "あ".repeat(19)));
        v.status.as_mut().unwrap().caption = written(true, Stage::Listening, "", &["前", "後"]);
        assert_eq!(v.said().as_deref(), Some("後"));
        // Nothing is being sent, so nothing seems to be said.
        v.status.as_mut().unwrap().mute = true;
        assert_eq!(v.said(), None);
    }
    fn guest(phase: Phase, clean: bool) -> Option<undenoise_service::Guest> {
        let end = |id: &str| undenoise_service::Endpoint {
            id: id.into(),
            name: format!("{id} name"),
        };
        Some(undenoise_service::Guest {
            phase,
            problem: None,
            route: Some(undenoise_service::Route {
                input: end("spdif"),
                output: end("phones"),
            }),
            clean,
            peak: 0.,
            refills: 0,
            gaps: 0,
        })
    }
    #[test]
    fn the_other_side_is_set_up_in_two_choices() {
        let (mut v, asks) = with(vec![], Side::Map);
        // Without a way there is nothing to switch on: the page tells what to do.
        assert_eq!(v.act(Act::Turn(Guest)), Then::Focus(Act::Up));
        assert_eq!(v.side, Side::Star(Guest));
        assert!(asks.try_recv().is_err() && at(&v, Act::Begun).is_none());
        let device = |id: &str, name: &str| Device {
            id: id.into(),
            name: name.into(),
            input: false,
        };
        let list = vec![
            device("cable", "CABLE Input"),
            device("phones", "Headphones"),
            device("spdif", "Digital output"),
        ];
        for (open, id, back) in [
            (Act::From, "spdif", Act::From),
            (Act::To, "phones", Act::To),
        ] {
            assert_eq!(v.act(open), Then::Focus(Act::Up));
            assert_eq!(asked(&asks), Request::Devices);
            v.news(News::Devices(list.clone()));
            let places = v.places();
            // The own voice goes to the cable.
            assert!(places.iter().all(|p| p.1 != Some("cable")));
            let i = places.iter().position(|p| p.1 == Some(id)).unwrap();
            v.act(Act::Ear(i));
            assert_eq!(v.chosen_place(), Some(i));
            assert_eq!(v.act(Act::Up), Then::Focus(back));
        }
        assert!(asks.try_recv().is_err() && at(&v, Act::Begun).is_some());
        v.act(Act::Begun);
        let (from, to) = ("spdif".into(), "phones".into());
        assert_eq!(asked(&asks), Request::GuestRoute { from, to });
        // The device in use at one end is not offered at the other.
        v.side = Side::To;
        assert_eq!(v.places().len(), 1);
    }
    #[test]
    fn switching_the_other_side_off_keeps_the_call_audible() {
        let (mut v, asks) = with(vec![], Side::Star(Guest));
        for (now, clean) in [
            (guest(Phase::Running, true), false),
            (guest(Phase::Running, false), true),
            (guest(Phase::Stopped, true), true),
        ] {
            v.status.as_mut().unwrap().guest = now;
            v.act(Act::Turn(Guest));
            assert_eq!(asked(&asks), Request::Guest { clean });
        }
        v.status.as_mut().unwrap().guest = guest(Phase::Waiting, true);
        assert!(v.door().contains('!'));
        assert!(v.state(Guest) == State::Broken && at(&v, Act::Leave).is_some());
        v.act(Act::Leave);
        assert_eq!(asked(&asks), Request::GuestStop);
    }
    #[test]
    fn a_running_replay_redraws_only_its_own_page() {
        let (mut v, _asks) = with(vec![], Side::Star(Replay));
        let mut s = v.status.clone().unwrap();
        s.replay = taken(4000, true);
        v.news(News::Status(s.clone()));
        s.replay.take.as_mut().unwrap().at = 5000;
        assert!(!v.news(News::Status(s.clone())));
        v.extension.open(WindowSide::Left, PANE);
        v.news(News::Status(s.clone()));
        s.replay.take.as_mut().unwrap().at = 6000;
        assert!(v.news(News::Status(s)));
    }
    // One test each, because they are slow. The language belongs to the thread.
    #[test]
    fn every_japanese_text_has_room() {
        every_text_has_room(Language::Japanese);
    }
    #[test]
    fn every_english_text_has_room() {
        every_text_has_room(Language::English);
    }
    fn every_text_has_room(language: Language) {
        use undenoise_service::Phase::*;
        {
            words::choose(Some(language));
            let conditions = [
                Condition::Working,
                Condition::Idle,
                Condition::Starting,
                Condition::Restarting,
                Condition::Failed,
            ];
            let list = conditions.iter().enumerate();
            let list: Vec<_> = list.map(|(i, &c)| plugin(i as u32, "EQ", c)).collect();
            let (mut v, _asks) = with(list.clone(), Side::Map);
            for phase in [Unset, Stopped, Starting, Running, Waiting, Stopping, Failed] {
                for mute in [false, true] {
                    let mut s = status(phase, mute);
                    s.plugins = list.clone();
                    v.status = Some(s);
                    parts_of(&v);
                }
            }
            for (guard, swallowed) in [(true, false), (false, true)] {
                for one in &list {
                    let mut s = status(Running, false);
                    s.plugins = vec![one.clone()];
                    (s.plugins[0].plugin.guard, s.plugins[0].swallowed) = (guard, swallowed);
                    s.plugins[0].late = 200;
                    v.status = Some(s);
                    for side in [Side::Map, PAGE] {
                        v.side = side;
                        parts_of(&v);
                    }
                }
            }
            v.status = Some(status(Running, false));
            for (sound, brightness, chain) in [
                (Sound::Voice, 0, 0),
                (Sound::Voice, 15, 1),
                (Sound::Original, 0, 0),
                (Sound::Original, 15, 5),
            ] {
                let s = v.status.as_mut().unwrap();
                (s.sound, s.brightness) = (sound, brightness);
                s.plugins = list[..chain].to_vec();
                s.removed_plugin = Some("Comp".into());
                for side in [Side::Map, Side::Star(Noise), Side::Star(Tone), PAGE] {
                    v.side = side;
                    parts_of(&v);
                }
                for i in 0..chain {
                    v.picked = Some(i as u32);
                    parts_of(&v);
                }
                v.look.stars = v.look.stars.next();
            }
            v.side = Side::Files;
            for (left, unfit, files) in [(12, 0, 1), (0, 0, 0), (0, 12, 1)] {
                let files = vec!["A.vst3".into(); files];
                v.shelf = Some(Shelf { files, left, unfit });
                parts_of(&v);
            }
            let mut off = taken(0, false);
            (off.on, off.take, off.held) = (false, None, 0);
            let mut early = taken(0, false);
            (early.take, early.held) = (None, 12_000);
            let mut broken = taken(0, false);
            broken.problem = Some("audio endpoint stalled".into());
            for replay in [
                off,
                early,
                taken(0, true),
                taken(9000, false),
                taken(30_000, false),
                broken,
            ] {
                v.status.as_mut().unwrap().replay = replay;
                for side in [Side::Map, Side::Star(Replay), Side::Ears] {
                    v.side = side;
                    parts_of(&v);
                }
            }
            v.ports = vec!["Microsoft GS Wavetable Synth".into(), "Loop".into()];
            let long = Some("Microsoft GS Wavetable Synth");
            for (one, key) in [
                (tune(false, TuneStage::Idle, None, &[]), Key::All),
                (
                    tune(true, TuneStage::Ready, long, &[36, 61, 96]),
                    Key::Major { from: 1 },
                ),
                (
                    tune(true, TuneStage::Waiting, long, &[60, 62]),
                    Key::Minor { from: 11 },
                ),
                (tune(true, TuneStage::Failed, None, &[60]), Key::All),
            ] {
                v.status.as_mut().unwrap().tune = one;
                (v.tune, v.asking) = (Some((key, -2)), key == Key::All);
                v.refused = (key == Key::All).then(|| "access is denied".into());
                for side in [Side::Map, Side::Star(Hum), Side::Ports] {
                    v.side = side;
                    parts_of(&v);
                }
            }
            v.refused = None;
            for (on, stage) in [
                (false, AvatarStage::Idle),
                (true, AvatarStage::Ready),
                (true, AvatarStage::Failed),
            ] {
                for heard in [false, true] {
                    v.status.as_mut().unwrap().avatar = mouth(on, stage, heard);
                    for side in [Side::Map, Side::Star(Doll)] {
                        v.side = side;
                        parts_of(&v);
                    }
                }
            }
            for phase in [Unset, Stopped, Starting, Running, Waiting, Failed] {
                for (clean, heard) in [(true, None), (false, Some(Instant::now()))] {
                    v.guest_heard = heard;
                    v.status.as_mut().unwrap().guest = guest(phase, clean);
                    for side in [Side::Map, Side::Star(Guest), Side::From, Side::To] {
                        v.side = side;
                        parts_of(&v);
                    }
                }
            }
            let long = "長い文".repeat(40);
            for caption in [
                written(false, Stage::Absent, "", &[]),
                written(false, Stage::Fetching { got: 9, total: 9 }, "", &[]),
                written(false, Stage::Ready, "", &[]),
                written(true, Stage::Starting, "", &[]),
                written(true, Stage::Listening, "", &[]),
                written(
                    true,
                    Stage::Listening,
                    "いま話している",
                    &["一つ目", "二つ目"],
                ),
                written(true, Stage::Listening, &long, &[&long, &long]),
                written(true, Stage::Failed, "", &[]),
                Some(Written {
                    address: None,
                    detail: Some("os error 10048".into()),
                    ..written(true, Stage::Listening, "", &[]).unwrap()
                }),
            ] {
                v.status.as_mut().unwrap().caption = caption;
                for engine in Engine::ALL {
                    let caption = v.status.as_mut().unwrap().caption.as_mut();
                    caption.unwrap().engine = engine;
                    for side in [Side::Map, Side::Star(Caption)] {
                        v.side = side;
                        parts_of(&v);
                    }
                }
            }
            let known = written(false, Stage::Ready, "", &[]);
            let fetching = written(false, Stage::Fetching { got: 9, total: 9 }, "", &[]);
            let unset = Some(Speech {
                speed: 100,
                ..Speech::default()
            });
            let deaf = Some(Speech {
                deaf: true,
                ..spoken(false, SpeechStage::Idle, "").unwrap()
            });
            let busy = Some(Speech {
                waiting: 32,
                speaking: true,
                speed: FASTEST,
                ..spoken(true, SpeechStage::Ready, &long).unwrap()
            });
            for (speech, caption) in [
                (unset, &known),
                (deaf.clone(), &known),
                (deaf, &fetching),
                (spoken(false, SpeechStage::Idle, ""), &known),
                (spoken(true, SpeechStage::Starting, ""), &known),
                (spoken(true, SpeechStage::Ready, ""), &known),
                (busy, &known),
                (spoken(true, SpeechStage::Waiting, ""), &known),
                (spoken(true, SpeechStage::Failed, ""), &known),
            ] {
                let s = v.status.as_mut().unwrap();
                (s.speech, s.caption) = (speech, caption.clone());
                // No text depends on both.
                let engines = Engine::ALL.into_iter().cycle();
                for (program, engine) in Program::ALL.into_iter().zip(engines) {
                    let s = v.status.as_mut().unwrap();
                    s.caption.as_mut().unwrap().engine = engine;
                    if let Some(v) = &mut s.speech.as_mut().unwrap().voice {
                        v.program = program;
                    }
                    for side in [Side::Map, Side::Star(Speak)] {
                        v.side = side;
                        parts_of(&v);
                    }
                }
            }
            v.side = Side::Voices;
            for (count, casting, refused) in [
                (0, true, None),
                (0, false, None),
                (3, true, Some("device in use")),
                (40, false, Some(SAME_OUTPUT)),
            ] {
                let voice = voice_of(Program::Voicepeak, "Haruno Sora");
                v.cast = vec![Cast {
                    program: Program::Voicepeak,
                    voices: vec![voice; count],
                }];
                (v.casting, v.refused) = (casting, refused.map(Into::into));
                parts_of(&v);
            }
            v.refused = None;
            v.status.as_mut().unwrap().speech = None;
            v.status.as_mut().unwrap().guest = None;
            v.side = Side::Star(Guest);
            parts_of(&v);
            v.refused = Some(OWN_OUTPUT.into());
            parts_of(&v);
            v.side = Side::Star(Replay);
            for refused in [SAME_OUTPUT, NOTHING_KEPT, "device in use"] {
                v.refused = Some(refused.into());
                parts_of(&v);
            }
            v.refused = None;
            let device = |name: &str, input| Device {
                id: name.into(),
                name: name.into(),
                input,
            };
            for page in [Page::Inputs, Page::Outputs] {
                v.page = page;
                for devices in [
                    None,
                    Some(vec![]),
                    Some(vec![device("Mic", true), device("CABLE Input", false)]),
                ] {
                    v.devices = devices;
                    parts_of(&v);
                }
            }
            v.page = Page::Home;
            v.look.stars = Tier::Off;
            parts_of(&v);
            v.load.proof = Some((Duration::from_secs(80_040), Duration::ZERO, Instant::now()));
            parts_of(&v);
            v.lost = Some(String::new());
            parts_of(&v);
            assert_eq!(parts::tests::cut(), [""; 0], "{language:?}");
        }
    }
    #[test]
    fn a_new_plug_in_is_chosen_when_it_arrives() {
        let (mut v, asks) = with(vec![plugin(3, "EQ", Condition::Working)], Side::Files);
        v.shelf = Some(Shelf {
            files: vec!["A.vst3".into(), "B.vst3".into()],
            ..Shelf::default()
        });
        assert!(at(&v, Act::Put).is_none());
        v.press(Act::File(1));
        assert_eq!(v.wanted_file(), Some(1));
        // The choice survives a list that shrinks.
        v.shelf.as_mut().unwrap().files.remove(0);
        assert_eq!(v.wanted_file(), Some(0));
        assert!(at(&v, Act::Put).is_some());
        // A second quick press on the same row adds it.
        v.press(Act::File(0));
        assert!(asks.try_recv().is_err());
        v.press(Act::File(0));
        let path = PathBuf::from("B.vst3");
        assert_eq!(asked(&asks), Request::AddPlugin { path });
        assert_eq!(v.side, PAGE);
        let list = &mut v.status.as_mut().unwrap().plugins;
        list.push(plugin(5, "A", Condition::Starting));
        v.arrived();
        assert_eq!((v.picked, v.newest), (Some(5), None));
    }
}
