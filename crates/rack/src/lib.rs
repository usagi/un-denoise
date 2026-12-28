//! External plug-ins, each in a process of its own.
//!
//! A plug-in that crashes, hangs or is late never stops the sound: its stage lets the original
//! through until a fresh process has taken over. See `Remote`.
#![cfg(all(windows, target_arch = "x86_64"))]

mod link;
mod rack;
mod remote;

pub use link::{Link, serve};
pub use rack::{Entry, Rack};
pub use remote::{Health, Monitor, Remote};
