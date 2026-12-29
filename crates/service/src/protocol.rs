//! One JSON object per line in each direction, starting with the client.
use serde::{Deserialize, Serialize};
pub use undenoise_bright::Shape as VoiceShape;
pub use undenoise_caption::Engine;
pub use undenoise_speak::{Cast, FASTEST, Program, SLOWEST, Voice};

/// Windows enumerates DisplayName (BCP-47) from VoiceInformation.Language.
/// Other providers currently give us only speaker names. Never infer from a name.
pub fn voice_engine(voice: &Voice, current: Engine) -> Option<Engine> {
    if voice.program != Program::Windows {
        return None;
    }
    let (_, tag) = voice.name.strip_suffix(')')?.rsplit_once(" (")?;
    let mut parts = tag.split('-');
    let lang = parts.next()?;
    if !parts.all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric())) {
        return None;
    }
    match lang.to_ascii_lowercase().as_str() {
        "en" => Some(Engine::ExactEnglish),
        "ja" if current == Engine::Exact => Some(Engine::Exact),
        "ja" => Some(Engine::Light),
        _ => None,
    }
}
pub const PROTOCOL: u32 = 1;
pub const MOST_BRIGHTNESS: u32 = undenoise_bright::MOST;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    pub input: Endpoint,
    pub output: Endpoint,
}

/// What the receiving application hears when the route is not muted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sound {
    /// Noise removed, human voices kept.
    #[default]
    Voice,
    /// The noise removal rests. The sound keeps its delay, and the later effects stay.
    Original,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// No route has been chosen yet.
    Unset,
    Stopped,
    /// Opening devices, or refilling the output after an interruption.
    Starting,
    Running,
    /// The chosen device is unavailable. Resumes by itself, never on another device.
    Waiting,
    Stopping,
    /// Needs a new start request.
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    DeviceMissing,
    DeviceLost,
    DeviceStalled,
    Processing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    pub reason: Reason,
    /// Untranslated diagnostic text.
    pub detail: String,
}

/// An external VST3 effect. The list is in the order the sound passes, after the noise removal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plugin {
    pub id: u32,
    pub path: std::path::PathBuf,
    pub name: String,
    pub on: bool,
    /// Silence is sent while it is not working, never the sound that went in.
    #[serde(default)]
    pub guard: bool,
}

/// Where "passes unchanged" is said, silence is sent instead if the plug-in is guarded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    /// Switched off by the user, or not needed because no route is open.
    Idle,
    /// The sound passes unchanged until it is ready.
    Starting,
    Working,
    /// It crashed or hung. The sound passes unchanged while it starts once more.
    Restarting,
    /// The sound passes unchanged. Needs a retry request.
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginStatus {
    #[serde(flatten)]
    pub plugin: Plugin,
    pub condition: Condition,
    /// Untranslated diagnostic text for the last two conditions.
    pub detail: Option<String>,
    /// Hops of 10 ms that passed unchanged because it was not done in time.
    pub late: u32,
    /// The last request for its own window led to nothing.
    #[serde(default)]
    pub windowless: bool,
    /// It works, but a voice goes in and nothing comes out.
    #[serde(default)]
    pub swallowed: bool,
}

/// Name hint only. Endpoint identity is checked separately.
pub fn virtual_cable(name: &str) -> bool {
    let name = name.to_lowercase();
    ["cable", "voicemeeter", "virtual", "仮想"]
        .iter()
        .any(|k| name.contains(k))
}

/// Refusal of a replay that others would hear.
pub const SAME_OUTPUT: &str = "your voice goes to this device";
/// Refusal of a replay before anything was sent.
pub const NOTHING_KEPT: &str = "nothing has been kept yet";

/// The last seconds, for the ears of the person at this PC only. They are kept in memory while
/// `on` and never written to a file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Replay {
    pub on: bool,
    /// Milliseconds that a new take would hold.
    pub held: u32,
    /// Where it is heard. None follows Windows.
    pub output: Option<Endpoint>,
    pub take: Option<TakeStatus>,
    /// Why the last playback ended early. Untranslated diagnostic text.
    pub problem: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TakeStatus {
    /// Milliseconds.
    pub length: u32,
    pub at: u32,
    pub playing: bool,
    /// The microphone is heard instead of the sent sound.
    pub raw: bool,
    /// Peaks of equal parts from 0 to 255.
    pub input: Vec<u8>,
    pub sent: Vec<u8>,
}

/// Refusal of a way for the other side's voice that would meet the user's own.
pub const OWN_OUTPUT: &str = "your own voice goes to this device";

/// The voices of the others: read where a call app plays them, cleaned, and played for the user.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Guest {
    pub phase: Phase,
    pub problem: Option<Problem>,
    /// Both ends are output devices.
    pub route: Option<Route>,
    /// Off: the sound passes as it came, and the noise removal rests.
    pub clean: bool,
    /// Absolute peak of what the app played since the previous status request.
    pub peak: f32,
    pub refills: u32,
    pub gaps: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Its parts have to be fetched first.
    Absent,
    /// Bytes. The total is an estimate, and zero before the start.
    Fetching {
        got: u64,
        total: u64,
    },
    /// It could start at once.
    Ready,
    Starting,
    Listening,
    /// Needs a new request.
    Failed,
}
/// The sent voice as text. It is kept in memory only, and forgotten when switched off.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caption {
    pub on: bool,
    /// Who listens. Kept while captions are off.
    #[serde(default)]
    pub engine: Engine,
    pub stage: Stage,
    /// Why it failed, or why other programs cannot read along. Untranslated diagnostic text.
    pub detail: Option<String>,
    /// The sentence that is being spoken. It may still change.
    pub now: String,
    /// The last finished ones.
    pub lines: Vec<String>,
    /// A page for streaming software on this PC, and the root of the interface for programs.
    pub address: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeechStage {
    #[default]
    Idle,
    Starting,
    Ready,
    /// The program with the voice does not answer. It is asked again every few seconds.
    Waiting,
    /// Needs a new request.
    Failed,
}
/// Another voice says what the user says. While `on`, the own voice is never sent. If anything
/// fails, silence is sent instead.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Speech {
    #[serde(default)]
    pub follow_voice: bool,
    pub on: bool,
    pub voice: Option<Voice>,
    /// Percent.
    pub speed: u32,
    pub stage: SpeechStage,
    /// Untranslated diagnostic text for the last two stages.
    pub detail: Option<String>,
    /// The parts of the chosen recogniser have to be fetched first.
    pub deaf: bool,
    /// Sentences that are still to be said.
    pub waiting: u32,
    pub speaking: bool,
    /// The words that the recogniser hears now, or the last sentence.
    pub heard: String,
    /// A sample is being made or played for the user.
    pub trying: bool,
    /// Why the last sample was not heard. Untranslated diagnostic text.
    pub problem: Option<String>,
}
/// Notes that a hummed tune may become.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "scale", rename_all = "snake_case")]
pub enum Key {
    #[default]
    All,
    /// From 0 for C to 11 for B.
    Major {
        from: u8,
    },
    Minor {
        from: u8,
    },
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TuneStage {
    #[default]
    Idle,
    Ready,
    /// The output is gone or in use. It is asked again every few seconds. Notes are still kept.
    Waiting,
    Failed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SungNote {
    /// 60 is the middle C.
    pub key: u8,
    /// In units of 10 ms, as `Tune::clock`.
    pub start: u32,
    /// None while it sounds.
    pub end: Option<u32>,
}
/// Most octaves up or down.
pub const MOST_OCTAVES: i8 = 3;
/// The microphone as MIDI notes. It does not change the voice, and hears nothing while muted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tune {
    pub on: bool,
    pub stage: TuneStage,
    /// Untranslated diagnostic text for the last two stages.
    pub detail: Option<String>,
    /// Without one, notes are only kept for a file.
    pub output: Option<String>,
    pub key: Key,
    pub octaves: i8,
    /// Notes that a file would hold. They stay until the next start or the end of the service.
    pub count: u32,
    /// The last ones.
    pub shown: Vec<SungNote>,
    pub clock: u32,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AvatarStage {
    #[default]
    Idle,
    Starting,
    Ready,
    /// Only the user starts it again. The voice goes on.
    Failed,
}
/// A session topic is also the companion identifier in U.N. Avatar.
/// A typed local route is resolved by name on the sending PC.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "key", rename_all = "snake_case")]
pub enum AvatarTarget {
    #[default]
    Shared,
    Owner(String),
    Companion(String),
    Local(String),
}
impl AvatarTarget {
    pub fn route(&self) -> Option<(&'static str, &str)> {
        match self {
            Self::Shared => None,
            Self::Owner(k) => Some(("owner", k)),
            Self::Companion(k) => Some(("companion", k)),
            Self::Local(k) => Some(("local", k)),
        }
    }
    pub fn valid(&self) -> bool {
        self.route()
            .is_none_or(|(_, k)| undenoise_lips::dedicated_key(k))
    }
}
/// The shape of the mouth for other apps on this PC, made from the sent voice.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Avatar {
    #[serde(default)]
    pub target: AvatarTarget,
    pub on: bool,
    pub stage: AvatarStage,
    /// Untranslated diagnostic text for a failure.
    pub detail: Option<String>,
    /// At least one app receives it.
    pub heard: bool,
    /// A, I, U, E, O, from 0 to 1.
    pub vowels: [f32; 5],
    pub closed: f32,
}
/// Refusal of another voice before one was chosen.
pub const NO_VOICE: &str = "choose a voice first";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Status {
    #[serde(default)]
    pub input_mode: String,
    pub phase: Phase,
    /// Set while waiting or failed.
    pub problem: Option<Problem>,
    pub route: Option<Route>,
    pub sound: Sound,
    /// Kept across every phase change and restart.
    pub mute: bool,
    /// How much brighter the voice becomes after the noise removal, in tenths of a semitone.
    #[serde(default)]
    pub brightness: u32,
    #[serde(default)]
    pub shaping: Option<VoiceShape>,
    #[serde(default)]
    pub shaping_on: bool,
    /// True only while live audio reaches the output device.
    /// Not while a guarded plug-in holds the voice back.
    pub delivering: bool,
    /// Absolute peaks since the previous status request.
    pub input_peak: f32,
    pub output_peak: f32,
    /// Interruptions in the current session.
    pub output_refills: u32,
    /// Internal and endpoint frames at the last successful render submission.
    #[serde(default)]
    pub queued: Option<[u32; 2]>,
    pub input_gaps: u32,
    /// Automatic retries since the last start request.
    pub reconnects: u32,
    /// CPU time of the service and its worker processes, in milliseconds.
    pub cpu_ms: u64,
    /// What processing adds to the way of the voice, in samples at 48 kHz. Zero without a session.
    /// The devices add their own.
    pub delay: u32,
    /// Settings could not be read or written. Audio is unaffected.
    pub settings_error: Option<String>,
    #[serde(default)]
    pub plugins: Vec<PluginStatus>,
    /// False while all plug-ins rest together. Each keeps its own switch.
    pub plugins_on: bool,
    /// Name of the plug-in that a restore request would bring back.
    #[serde(default)]
    pub removed_plugin: Option<String>,
    #[serde(default)]
    pub replay: Replay,
    /// Absent if this service has no such way.
    #[serde(default)]
    pub guest: Option<Guest>,
    /// Absent if this service cannot do it.
    #[serde(default)]
    pub caption: Option<Caption>,
    /// Absent if this service cannot do it.
    #[serde(default)]
    pub speech: Option<Speech>,
    /// Absent if this service cannot do it.
    #[serde(default)]
    pub tune: Option<Tune>,
    /// Absent if this service cannot do it.
    #[serde(default)]
    pub avatar: Option<Avatar>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub input: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Request {
    Status,
    /// Read one page of numeric history, newest first.
    History {
        before: u64,
    },
    Devices,
    /// Audio since a position, for a display. Zero starts at the newest.
    /// The service copies audio for this only while requests keep coming.
    Scope {
        after: u64,
    },
    /// Open the saved route.
    Start,
    /// One explicit attempt on the saved route, only when stopped.
    StartAsio,
    /// Save a route by endpoint IDs and open it, replacing a running one.
    StartRoute {
        input: String,
        output: String,
    },
    Stop,
    Mute {
        on: bool,
    },
    Sound {
        sound: Sound,
    },
    /// Zero is off. At most `MOST_BRIGHTNESS`.
    ShapeVoice {
        controls: VoiceShape,
        on: bool,
    },
    Brighten {
        amount: u32,
    },
    /// Put a VST3 file at the end of the chain. This runs its code in a process of its own.
    AddPlugin {
        path: std::path::PathBuf,
    },
    /// The last one can be brought back until the service ends.
    RemovePlugin {
        id: u32,
    },
    /// Undo the last removal: same place, same settings.
    RestorePlugin,
    /// To a place counted from zero.
    MovePlugin {
        id: u32,
        to: usize,
    },
    SwitchPlugin {
        id: u32,
        on: bool,
    },
    /// Whether silence, not the sound that went in, is sent while it is not working.
    GuardPlugin {
        id: u32,
        on: bool,
    },
    /// All at once, without changing the switch of each.
    SwitchPlugins {
        on: bool,
    },
    /// Open the plug-in's own window.
    ShowPlugin {
        id: u32,
    },
    RetryPlugin {
        id: u32,
    },
    /// Keep the last seconds in memory, or forget them at once.
    Remember {
        on: bool,
    },
    /// Hold what is kept now, and play it from its beginning.
    Take,
    /// Play the held take from a millisecond on.
    Play {
        at: u32,
    },
    Pause,
    /// Hear the microphone or the sent sound, also while it plays.
    Track {
        raw: bool,
    },
    /// Hear it on an output device by its ID. None follows Windows.
    HearOn {
        output: Option<String>,
    },
    /// Save the way for the voices of the others and open it. Both IDs are output devices: where
    /// the call app plays, and where the user listens.
    GuestRoute {
        from: String,
        to: String,
    },
    /// On opens the saved way. Off lets the sound pass as it came, so that a call never goes silent.
    Guest {
        clean: bool,
    },
    /// Close the way. The call app has to play elsewhere then.
    GuestStop,
    /// Turn the sent voice into text. Off also breaks off a download.
    Caption {
        on: bool,
    },
    /// Let another recogniser listen. Captions go off if its parts are missing.
    CaptionBy {
        engine: Engine,
    },
    /// Install recogniser only. Never changes the outgoing voice or enables captions.
    PrepareSpeech,
    /// Download what captions need, then switch them on, or the other voice instead.
    FetchCaption {
        #[serde(default)]
        speak: bool,
    },
    /// Let the chosen voice speak instead of the user, or the user again. On also tries again after
    /// a failure.
    Speak {
        on: bool,
    },
    /// Choose the voice. It is kept while its program is closed.
    SpeakBy {
        voice: Voice,
    },
    /// Match recognition to the selected voice when idle.
    FollowVoice,
    /// In percent, from `SLOWEST` to `FASTEST`.
    SpeakSpeed {
        percent: u32,
    },
    AvatarTo {
        target: AvatarTarget,
    },
    /// Tell other apps the shape of the mouth. On also starts it again after a failure.
    Avatar {
        on: bool,
    },
    /// Turn what is hummed into MIDI notes. On begins a new tune.
    Tune {
        on: bool,
    },
    /// By the name of a MIDI output, see `midi::outputs`. None keeps the notes only.
    TuneTo {
        output: Option<String>,
    },
    TuneBy {
        key: Key,
        octaves: i8,
    },
    /// Write the notes as a MIDI file, which is replaced if it exists.
    SaveTune {
        path: std::path::PathBuf,
    },
    ForgetTune,
    /// Hear the chosen voice on the device of the replay, or stop that.
    TryVoice {
        on: bool,
    },
    /// One audition on an explicitly chosen output. Never saved as the replay device.
    PreviewVoice {
        output: String,
        confirm_shared: bool,
    },
    /// End the process.
    Quit,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Message {
    pub v: u32,
    #[serde(flatten)]
    pub request: Request,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HealthSample {
    pub sequence: u64,
    pub unix_ms: u64,
    pub elapsed_ms: u64,
    pub cpu_ms: u64,
    pub phase: Phase,
    pub reconnects: u32,
    pub refills: u32,
    pub input_gaps: u32,
    pub recovery_attempts: u32,
    pub backlog_guards: u32,
    pub safe_buffer: bool,
    pub peak_hop_us: u32,
    pub over_10ms: u32,
    pub period_frames: u32,
    pub period_error: u32,
    pub delay: u32,
    pub queued: Option<[u32; 2]>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<Vec<HealthSample>>,
    pub v: u32,
    /// The request was refused. The status is still current.
    pub error: Option<String>,
    pub status: Status,
    pub devices: Option<Vec<Device>>,
    /// Absent when no session is open.
    pub scope: Option<Wave>,
}

/// Mono 48 kHz pairs of delay-matched input and sent sound.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Wave {
    /// Position for the next request.
    pub next: u64,
    /// Eight hex digits per sample: sent then input, signed 16-bit each.
    data: String,
}
impl Wave {
    pub(crate) fn new(next: u64, samples: &[u32]) -> Self {
        let mut data = String::with_capacity(samples.len() * 8);
        for x in samples {
            for shift in (0..8).rev() {
                let digit = x >> (shift * 4) & 15;
                data.push(char::from_digit(digit, 16).unwrap_or('0'));
            }
        }
        Self { next, data }
    }
    /// Input and sent sound in -1..1. Malformed digits end the sequence.
    pub fn samples(&self) -> impl Iterator<Item = (f32, f32)> + '_ {
        let unit = |x: u32| x as u16 as i16 as f32 / 32767.;
        self.data
            .as_bytes()
            .as_chunks::<8>()
            .0
            .iter()
            .map_while(move |c| {
                let x = u32::from_str_radix(str::from_utf8(c).ok()?, 16).ok()?;
                Some((unit(x), unit(x >> 16)))
            })
    }
}
