//! What the worker tells the audio service: one JSON object per line on its standard output.
//!
//! The service writes the sound to the standard input: the delay-matched microphone and the sent
//! sound at 48 kHz, signed 16-bit each, as in `undenoise_host::Scope`. The end of that stream
//! ends the worker, so it never outlives the service.
#![cfg(all(windows, target_arch = "x86_64"))]
use serde::{Deserialize, Serialize};

pub mod parts;
pub mod web;

/// Who listens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    /// Vosk with a small Japanese model, on the CPU.
    #[default]
    Light,
    /// Whisper small on the graphics chip, for Japanese and for English.
    Exact,
    ExactEnglish,
}
impl Engine {
    pub const ALL: [Self; 3] = [Self::Light, Self::Exact, Self::ExactEnglish];
    pub fn name(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Exact => "exact",
            Self::ExactEnglish => "exact_english",
        }
    }
}

/// Only for programs on this PC. Fixed, because its address is pasted into other programs.
pub const PORT: u16 = 28650;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "say", rename_all = "snake_case")]
pub enum Say {
    /// Bytes of all downloads together. The total is an estimate until the end.
    Progress { got: u64, total: u64 },
    /// Every part is in place and checked.
    Fetched,
    /// It listens. Without an address, `problem` tells why other programs cannot read along.
    Ready {
        address: Option<String>,
        problem: Option<String>,
    },
    /// The words so far, or the end of a sentence.
    Words { text: String, last: bool },
    /// It ends after this. Untranslated diagnostic text.
    Failed { detail: String },
}
