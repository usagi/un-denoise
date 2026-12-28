//! Memory and signals shared by the service and one plug-in process.
use std::{
    cell::UnsafeCell,
    io, ptr,
    sync::atomic::{AtomicU8, AtomicU32, Ordering::*},
};
use undenoise_host::{Effect, HOP};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
    Security::SECURITY_ATTRIBUTES,
    System::{
        Memory::{
            CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
            PAGE_READWRITE, UnmapViewOfFile,
        },
        Threading::{
            AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW, INFINITE,
            SetEvent, WaitForSingleObject,
        },
    },
};
use windows::core::w;

/// Both sides come from the same package. This only catches a mixed-up installation.
const VERSION: u32 = 3;
/// Hops that may wait for a slow plug-in. It works them off in order, so its own history stays whole.
pub(crate) const RING: u32 = 8;

pub(crate) const STARTING: u32 = 0;
pub(crate) const READY: u32 = 1;
pub(crate) const FAILED: u32 = 2;

#[repr(C)]
struct Slot {
    input: UnsafeCell<[f32; HOP]>,
    output: UnsafeCell<[f32; HOP]>,
}

#[repr(C)]
struct Page {
    version: AtomicU32,
    state: AtomicU32,
    latency: AtomicU32,
    /// Hops handed over by the service, and hops finished by the plug-in. Both only count up.
    asked: AtomicU32,
    done: AtomicU32,
    quit: AtomicU32,
    /// Counts requests to bring the editor to the front.
    show: AtomicU32,
    /// The last of those requests that no editor could answer.
    unshown: AtomicU32,
    editing: AtomicU32,
    error_length: AtomicU32,
    error: [AtomicU8; 256],
    slots: [Slot; RING as usize],
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: owned by this value and closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// One side of the connection.
pub struct Link {
    page: *const Page,
    /// Set after a hop was handed over, and to end the plug-in process.
    go: Handle,
    /// Set after a hop was finished.
    back: Handle,
    memory: Handle,
}
// SAFETY: the page holds atomics and slots. A slot belongs to the service while it is not asked for or
// is done, and to the plug-in in between; `asked` and `done` hand it over with release and acquire.
unsafe impl Send for Link {}
unsafe impl Sync for Link {}

impl Link {
    /// The service's side. The handles can be inherited by the process started next.
    pub(crate) fn create() -> io::Result<Self> {
        let inherit = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: ptr::null_mut(),
            bInheritHandle: true.into(),
        };
        // SAFETY: plain object creation. Every handle is owned at once.
        unsafe {
            let go = Handle(CreateEventW(Some(&inherit), false, false, None)?);
            let back = Handle(CreateEventW(Some(&inherit), false, false, None)?);
            let size = size_of::<Page>() as u32;
            let memory = Handle(CreateFileMappingW(
                HANDLE(-1isize as _),
                Some(&inherit),
                PAGE_READWRITE,
                0,
                size,
                None,
            )?);
            let link = Self::map(go, back, memory)?;
            link.page().version.store(VERSION, Release);
            Ok(link)
        }
    }

    /// The plug-in's side, from the text the service passed on the command line.
    pub fn inherit(text: &str) -> io::Result<Self> {
        let bad = || io::Error::other("not started by U.N. DeNoise");
        let handles: Vec<isize> = text.split(',').map_while(|t| t.parse().ok()).collect();
        let &[go, back, memory] = &handles[..] else {
            return Err(bad());
        };
        let own = |h: isize| Handle(HANDLE(h as _));
        let link = Self::map(own(go), own(back), own(memory))?;
        if link.page().version.load(Acquire) != VERSION {
            Err(bad())
        } else {
            Ok(link)
        }
    }

    pub(crate) fn text(&self) -> String {
        [&self.go, &self.back, &self.memory]
            .map(|h| (h.0.0 as isize).to_string())
            .join(",")
    }

    fn map(go: Handle, back: Handle, memory: Handle) -> io::Result<Self> {
        // SAFETY: a fresh mapping is zero-filled, which is a valid `Page`.
        let view = unsafe { MapViewOfFile(memory.0, FILE_MAP_ALL_ACCESS, 0, 0, size_of::<Page>()) };
        if view.Value.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            page: view.Value.cast(),
            go,
            back,
            memory,
        })
    }

    fn page(&self) -> &Page {
        // SAFETY: mapped until drop.
        unsafe { &*self.page }
    }

    fn slot(&self, hop: u32) -> &Slot {
        &self.page().slots[(hop % RING) as usize]
    }

    pub(crate) fn state(&self) -> u32 {
        self.page().state.load(Acquire)
    }
    pub(crate) fn latency(&self) -> u32 {
        self.page().latency.load(Relaxed)
    }
    /// Hops the plug-in still owes.
    pub(crate) fn owed(&self) -> u32 {
        let page = self.page();
        page.asked
            .load(Acquire)
            .wrapping_sub(page.done.load(Acquire))
    }
    pub(crate) fn done(&self) -> u32 {
        self.page().done.load(Acquire)
    }

    /// Hand over one hop. False when the plug-in is so late that no slot is free.
    pub(crate) fn ask(&self, input: &[f32; HOP]) -> bool {
        if self.owed() >= RING {
            return false;
        }
        let hop = self.page().asked.load(Relaxed);
        // SAFETY: the slot is free, and only this side writes `asked`.
        unsafe { *self.slot(hop).input.get() = *input };
        self.page().asked.store(hop.wrapping_add(1), Release);
        // SAFETY: the event lives as long as `self`.
        let _ = unsafe { SetEvent(self.go.0) };
        true
    }

    /// Copy the newest hop if the plug-in finishes it within `limit` milliseconds.
    pub(crate) fn collect(&self, output: &mut [f32], limit: u32) -> bool {
        let newest = self.page().asked.load(Relaxed);
        while self.done() != newest {
            // SAFETY: as above.
            if limit == 0 || unsafe { WaitForSingleObject(self.back.0, limit) } != WAIT_OBJECT_0 {
                return false;
            }
        }
        // SAFETY: finished, so the slot belongs to this side again.
        output.copy_from_slice(unsafe { &*self.slot(newest.wrapping_sub(1)).output.get() });
        true
    }

    pub(crate) fn quit(&self) {
        self.page().quit.store(1, Release);
        // SAFETY: as above.
        let _ = unsafe { SetEvent(self.go.0) };
    }
    pub(crate) fn show(&self) {
        self.page().show.fetch_add(1, Release);
    }

    pub fn editing(&self, active: bool) {
        self.page().editing.store(u32::from(active), Release);
    }
    pub(crate) fn editor_open(&self) -> bool {
        self.page().editing.load(Acquire) != 0
    }
    pub fn quitting(&self) -> bool {
        self.page().quit.load(Acquire) != 0
    }
    /// How often the editor was asked for.
    pub fn shown(&self) -> u32 {
        self.page().show.load(Acquire)
    }

    /// Tell the service that this request for the editor led to nothing.
    pub fn cannot_show(&self, request: u32) {
        self.page().unshown.store(request, Release);
    }
    pub(crate) fn windowless(&self) -> bool {
        let page = self.page();
        let last = page.show.load(Acquire);
        last != 0 && page.unshown.load(Acquire) == last
    }

    /// Tell the service that the plug-in could not be started.
    pub fn fail(&self, reason: &str) {
        let page = self.page();
        let mut length = reason.len().min(page.error.len());
        while !reason.is_char_boundary(length) {
            length -= 1;
        }
        for (to, &from) in page.error.iter().zip(&reason.as_bytes()[..length]) {
            to.store(from, Relaxed);
        }
        page.error_length.store(length as u32, Relaxed);
        page.state.store(FAILED, Release);
    }
    pub(crate) fn failure(&self) -> String {
        let page = self.page();
        let length = (page.error_length.load(Relaxed) as usize).min(page.error.len());
        let bytes: Vec<u8> = page.error[..length]
            .iter()
            .map(|b| b.load(Relaxed))
            .collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        // SAFETY: mapped by `map` and unmapped once, before the handles close.
        let _ = unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.page as *mut _,
            })
        };
    }
}

/// Process hops on the calling thread until the service ends the connection.
pub fn serve(link: &Link, effect: &mut dyn Effect) -> io::Result<()> {
    let page = link.page();
    // SAFETY: affects this thread only and is reverted below.
    let priority = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut 0) };
    page.latency.store(effect.latency(), Relaxed);
    page.state.store(READY, Release);
    let result = loop {
        // SAFETY: the event lives as long as `link`.
        if unsafe { WaitForSingleObject(link.go.0, INFINITE) } != WAIT_OBJECT_0 {
            break Err(io::Error::last_os_error());
        }
        if link.quitting() {
            break Ok(());
        }
        let mut problem = None;
        while page.done.load(Relaxed) != page.asked.load(Acquire) {
            let hop = page.done.load(Relaxed);
            let slot = link.slot(hop);
            // SAFETY: asked for and not done, so the slot belongs to this side.
            let (input, output) = unsafe { (&*slot.input.get(), &mut *slot.output.get()) };
            if let Err(e) = effect.process(input, output) {
                output.copy_from_slice(input);
                problem = Some(e);
            }
            page.done.store(hop.wrapping_add(1), Release);
            // SAFETY: as above.
            let _ = unsafe { SetEvent(link.back.0) };
        }
        if let Some(e) = problem {
            link.fail(&e.to_string());
            break Err(e);
        }
    };
    if let Ok(handle) = priority {
        // SAFETY: from the call above, on the same thread.
        let _ = unsafe { AvRevertMmThreadCharacteristics(handle) };
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_request_for_an_editor_counts_as_unanswered() {
        let link = Link::create().unwrap();
        assert!(!link.windowless());
        link.show();
        assert!(!link.windowless());
        link.cannot_show(link.shown());
        assert!(link.windowless());
        link.show();
        assert!(!link.windowless());
    }
}
