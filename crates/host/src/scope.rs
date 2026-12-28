//! Wait-free view of recent audio for a display. The audio thread never
//! waits, allocates or signals. Old samples are simply overwritten.
use std::sync::atomic::{
    fence, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

const SIZE: usize = 1 << 14;
/// Recording into the ring ends one second after the last request.
const LEASE: u32 = 48000;
/// Longest run returned by one read.
pub const SCOPE_READ: usize = 4096;

/// Each entry holds the delay-matched input in the low half and the sent
/// sample in the high half, both signed 16-bit. One atomic word keeps the
/// pair consistent.
pub struct Scope {
    ring: Box<[AtomicU32]>,
    head: AtomicU64,
    lease: AtomicU32,
}
impl Default for Scope {
    fn default() -> Self {
        Self {
            ring: (0..SIZE).map(|_| AtomicU32::new(0)).collect(),
            head: AtomicU64::new(0),
            lease: AtomicU32::new(0),
        }
    }
}
pub(crate) fn pcm(x: f32) -> u32 {
    (x.clamp(-1., 1.) * 32767.) as i16 as u16 as u32
}
impl Scope {
    /// Single writer. Without a recent reader this costs one load.
    pub fn write(&self, pairs: impl ExactSizeIterator<Item = (f32, f32)>) {
        let lease = self.lease.load(Relaxed);
        if lease == 0 {
            return;
        }
        self.lease
            .store(lease.saturating_sub(pairs.len() as u32), Relaxed);
        let mut head = self.head.load(Relaxed);
        for (input, sent) in pairs {
            self.ring[head as usize % SIZE].store(pcm(input) | pcm(sent) << 16, Relaxed);
            head += 1;
        }
        self.head.store(head, Release);
    }
    /// Samples since `after`, newest `SCOPE_READ` at most, and the next position.
    pub fn read(&self, after: u64) -> (u64, Vec<u32>) {
        self.lease.store(LEASE, Relaxed);
        let head = self.head.load(Acquire);
        let from = if after > head { 0 } else { after };
        let from = from.max(head.saturating_sub(SCOPE_READ as u64));
        let data = (from..head)
            .map(|i| self.ring[i as usize % SIZE].load(Relaxed))
            .collect();
        fence(Acquire);
        // Leave room for a block that is being written but not yet announced.
        if self.head.load(Relaxed) - from > (SIZE - SCOPE_READ) as u64 {
            return (head, Vec::new());
        }
        (head, data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn feed(s: &Scope, from: i32, n: i32) {
        let v: Vec<_> = (from..from + n)
            .map(|i| (i as f32 / 32767., -i as f32 / 32767.))
            .collect();
        s.write(v.into_iter());
    }
    fn split(x: u32) -> (i16, i16) {
        (x as i16, (x >> 16) as i16)
    }
    #[test]
    fn nothing_is_stored_without_a_reader() {
        let s = Scope::default();
        feed(&s, 1, 480);
        assert_eq!(s.head.load(Relaxed), 0);
        assert_eq!(s.read(0), (0, vec![]));
        for _ in 0..200 {
            feed(&s, 1, 480);
        }
        assert_eq!(s.head.load(Relaxed), LEASE as u64);
    }
    #[test]
    fn reads_continue_and_keep_the_newest() {
        let s = Scope::default();
        s.read(0);
        feed(&s, 1, 480);
        let (next, a) = s.read(0);
        assert_eq!((next, a.len()), (480, 480));
        let ends = [split(a[0]), split(a[479])];
        assert!(ends[0].0.abs_diff(1) <= 1 && ends[1].0.abs_diff(480) <= 1);
        assert_eq!(ends[1].1, -ends[1].0);
        feed(&s, 481, 480);
        assert_eq!(s.read(next).1.len(), 480);
        for i in 0..40 {
            feed(&s, i * 480, 480);
        }
        let (next, a) = s.read(960);
        assert_eq!(a.len(), SCOPE_READ);
        // A position from an earlier session restarts at the newest samples.
        assert_eq!(s.read(next + 999).1.len(), SCOPE_READ);
        assert!(s.read(next).1.is_empty());
    }
}
