//! The two languages of the window. Both texts stand side by side where they are used.
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    Japanese,
    English,
}
use Language::*;

/// The language of Windows itself. Everyone who does not read Japanese there gets English.
fn system() -> Language {
    const JAPANESE: u16 = 0x11;
    if unsafe { GetUserDefaultUILanguage() } & 0x3ff == JAPANESE {
        Japanese
    } else {
        English
    }
}

#[cfg(not(test))]
mod now {
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    static JAPANESE: AtomicBool = AtomicBool::new(true);
    pub fn set(japanese: bool) {
        JAPANESE.store(japanese, Relaxed);
    }
    pub fn japanese() -> bool {
        JAPANESE.load(Relaxed)
    }
}
pub use now::japanese;

/// Without a choice, follow Windows.
pub fn choose(choice: Option<Language>) {
    now::set(choice.unwrap_or_else(system) == Japanese);
}

pub fn tr(japanese: &'static str, english: &'static str) -> &'static str {
    if now::japanese() { japanese } else { english }
}

/// `format!` in the current language. The compiler checks the values in both texts.
macro_rules! say {
    ($japanese:literal, $english:literal $(, $value:expr)* $(,)?) => {
        if $crate::words::japanese() {
            format!($japanese $(, $value)*)
        } else {
            format!($english $(, $value)*)
        }
    };
}
pub(crate) use say;

/// Tests run side by side, each with its own language.
#[cfg(test)]
mod now {
    use std::cell::Cell;
    thread_local! {
        static JAPANESE: Cell<bool> = const { Cell::new(true) };
    }
    pub fn set(japanese: bool) {
        JAPANESE.set(japanese);
    }
    pub fn japanese() -> bool {
        JAPANESE.get()
    }
}
