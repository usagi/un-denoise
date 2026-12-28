//! The MIDI outputs of Windows: instruments, music software and the ports between programs.
use std::io;
use windows::Win32::Media::Audio::{
    CALLBACK_NULL, HMIDIOUT, MIDIOUTCAPSW, midiOutClose, midiOutGetDevCapsW, midiOutGetNumDevs,
    midiOutOpen, midiOutReset, midiOutShortMsg,
};

/// Where notes go. Ends every note when it is dropped.
pub trait Port: Send {
    fn send(&mut self, message: [u8; 3]) -> io::Result<()>;
}
/// Opens a port by its name.
pub type Open = fn(&str) -> io::Result<Box<dyn Port>>;

fn check(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        // The usual ones: 4 is in use, 6 is no driver, 2 and 5 are gone.
        Err(io::Error::other(format!("MIDI error {code}")))
    }
}

/// Names in the order of Windows. Equal ones are numbered. Drivers may take their time.
pub fn outputs() -> Vec<String> {
    let mut names: Vec<String> = vec![];
    // SAFETY: takes no arguments.
    for i in 0..unsafe { midiOutGetNumDevs() } {
        let mut caps = MIDIOUTCAPSW::default();
        // SAFETY: the size is that of the structure.
        let code =
            unsafe { midiOutGetDevCapsW(i as usize, &mut caps, size_of::<MIDIOUTCAPSW>() as u32) };
        let name = caps.szPname;
        let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        let name = String::from_utf16_lossy(&name[..end]);
        let mut full = name.clone();
        let mut n = 1;
        while names.contains(&full) {
            n += 1;
            full = format!("{name} ({n})");
        }
        // One that does not tell its name keeps its place in the count.
        names.push(if code == 0 { full } else { String::new() });
    }
    names
}

struct Output(HMIDIOUT);
// SAFETY: a handle of winmm may be used by any thread, one at a time.
unsafe impl Send for Output {}
pub fn open(name: &str) -> io::Result<Box<dyn Port>> {
    let at = outputs()
        .iter()
        .position(|n| !n.is_empty() && n == name)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such MIDI output"))?;
    let mut port = HMIDIOUT::default();
    // SAFETY: without a callback, nothing outlives the call.
    check(unsafe { midiOutOpen(&mut port, at as u32, None, None, CALLBACK_NULL) })?;
    Ok(Box::new(Output(port)))
}
impl Port for Output {
    fn send(&mut self, [a, b, c]: [u8; 3]) -> io::Result<()> {
        // SAFETY: the handle is open until the drop.
        check(unsafe { midiOutShortMsg(self.0, u32::from_le_bytes([a, b, c, 0])) })
    }
}
impl Drop for Output {
    fn drop(&mut self) {
        // SAFETY: the handle is open, and not used afterwards.
        unsafe {
            let _ = midiOutReset(self.0);
            let _ = midiOutClose(self.0);
        }
    }
}
