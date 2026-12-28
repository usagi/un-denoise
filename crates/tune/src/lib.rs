//! Turns a sung or hummed tune into notes.
mod file;
mod notes;
mod pitch;

pub use file::write as midi_file;
pub use notes::{Event, Listener, Note, Scale};

/// 10 ms at 48 kHz.
pub const HOP: usize = 480;
