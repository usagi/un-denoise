//! What the audio service and the program that makes another voice tell each other: one JSON object
//! per line in each direction. The end of its input ends that program, so it never outlives the
//! service.
#![cfg(all(windows, target_arch = "x86_64"))]
use serde::{Deserialize, Serialize};

/// Programs on this PC that turn text into sound and hand the sound over.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Program {
    Voicevox,
    Coeiroink,
    Aivis,
    Voicepeak,
    /// The voices that come with Windows.
    Windows,
}
impl Program {
    pub const ALL: [Self; 5] = [
        Self::Voicevox,
        Self::Coeiroink,
        Self::Aivis,
        Self::Voicepeak,
        Self::Windows,
    ];
    /// As its makers write it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Voicevox => "VOICEVOX",
            Self::Coeiroink => "COEIROINK",
            Self::Aivis => "AivisSpeech",
            Self::Voicepeak => "VOICEPEAK",
            Self::Windows => "Windows",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Voice {
    pub program: Program,
    /// Its own name for the voice.
    pub id: String,
    pub name: String,
}

/// Speed in percent.
pub const SLOWEST: u32 = 50;
pub const FASTEST: u32 = 200;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Order {
    /// Also makes that program ready, which may take some seconds.
    Use {
        voice: Voice,
        speed: u32,
    },
    Say {
        id: u64,
        text: String,
    },
    /// Drop what has not been started.
    Forget,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "say", rename_all = "snake_case")]
pub enum Say {
    /// The program answers.
    Ready,
    /// So many samples follow this line: mono, 48 kHz, signed 16-bit.
    Sound { id: u64, samples: usize },
    /// It does not answer. Sentences are dropped until it is ready again, which is tried every few
    /// seconds. Untranslated diagnostic text.
    Trouble { detail: String },
}

/// What `undenoise-speak voices` prints, one line for each program that was found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cast {
    pub program: Program,
    pub voices: Vec<Voice>,
}
