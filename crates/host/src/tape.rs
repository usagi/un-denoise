//! The last seconds of sound, kept in memory only, so that a person can hear what was sent.
use crate::scope::pcm;
use std::sync::{
    atomic::{
        fence, AtomicBool, AtomicU32, AtomicU64,
        Ordering::{Acquire, Relaxed, Release},
    },
    Arc, Mutex,
};

const RATE: usize = 48000;
const KEEP: usize = 30 * RATE;
/// Written while a copy is being made, so that the copy stays whole.
const SPARE: usize = RATE;
const NONE: u32 = u32::MAX;

/// Wait-free for its single writer, the audio thread. Entries are those of `Scope`.
pub struct Tape {
    ring: Box<[AtomicU32]>,
    head: AtomicU64,
}
impl Default for Tape {
    fn default() -> Self {
        Self {
            ring: (0..KEEP + SPARE).map(|_| AtomicU32::new(0)).collect(),
            head: AtomicU64::new(0),
        }
    }
}
impl Tape {
    fn write(&self, pairs: impl Iterator<Item = (f32, f32)>) {
        let mut head = self.head.load(Relaxed);
        for (input, sent) in pairs {
            let both = pcm(input) | pcm(sent) << 16;
            self.ring[head as usize % self.ring.len()].store(both, Relaxed);
            head += 1;
        }
        self.head.store(head, Release);
    }
    /// Samples that a copy would hold now.
    pub fn held(&self) -> usize {
        self.head.load(Relaxed).min(KEEP as u64) as usize
    }
    /// Everything after a position, which then moves on. A reader that was away too long goes on
    /// with the last second.
    pub fn since(&self, at: &mut u64) -> Vec<u32> {
        let head = self.head.load(Acquire);
        if head.saturating_sub(*at) > KEEP as u64 {
            *at = head - RATE as u64;
        }
        let from = std::mem::replace(at, head);
        let one = |i: u64| self.ring[i as usize % self.ring.len()].load(Relaxed);
        (from..head).map(one).collect()
    }
    /// None if the writer overtook the copy, which takes a stall of a second.
    pub fn take(&self) -> Option<Take> {
        let head = self.head.load(Acquire);
        let from = head.saturating_sub(KEEP as u64);
        let at = |i: u64| self.ring[i as usize % self.ring.len()].load(Relaxed);
        let take = Take((from..head).map(at).collect());
        fence(Acquire);
        (self.head.load(Relaxed) - from < (KEEP + SPARE - super::HOP) as u64).then_some(take)
    }
}

/// Where a session finds the tape. Without one, nothing is kept.
#[derive(Default)]
pub struct Reel(Mutex<Option<Arc<Tape>>>);
impl Reel {
    pub fn load(&self, tape: Option<Arc<Tape>>) {
        let old = {
            let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *slot, tape)
        };
        // Its memory is given back after the audio thread can go on.
        drop(old);
    }
    /// Pairs as for `Scope`. Never waits: the lock is held elsewhere only while a pointer changes.
    pub fn write(&self, pairs: impl Iterator<Item = (f32, f32)>) {
        if let Ok(slot) = self.0.try_lock() {
            if let Some(tape) = &*slot {
                tape.write(pairs);
            }
        }
    }
}

/// A copy that no longer changes: the delay-matched microphone and the sent sound.
pub struct Take(Vec<u32>);
impl Take {
    /// One sound for both.
    pub fn of(sound: &[f32]) -> Self {
        Self(sound.iter().map(|&x| pcm(x) | pcm(x) << 16).collect())
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    fn pair(&self, i: usize) -> [f32; 2] {
        let x = self.0[i];
        [x as i16, (x >> 16) as i16].map(|v| v as f32 / 32767.)
    }
    /// Peaks of equal parts from 0 to 255: the microphone, then the sent sound.
    pub fn bars(&self, count: usize) -> [Vec<u8>; 2] {
        let mut bars = [vec![0; count], vec![0; count]];
        for i in 0..self.len() {
            let part = i * count / self.len();
            for (bar, x) in bars.iter_mut().zip(self.pair(i)) {
                bar[part] = bar[part].max((x.abs() * 255.).min(255.) as u8);
            }
        }
        bars
    }
}

/// Commands to a playback, and its place.
pub struct Player {
    pub stop: AtomicBool,
    /// Play the microphone instead of the sent sound. Changes without a break.
    pub raw: AtomicBool,
    /// Sample that is heard now.
    pub at: AtomicU32,
    seek: AtomicU32,
}
impl Default for Player {
    fn default() -> Self {
        Self {
            stop: AtomicBool::new(false),
            raw: AtomicBool::new(false),
            at: AtomicU32::new(0),
            seek: AtomicU32::new(NONE),
        }
    }
}
impl Player {
    /// Go on from this sample, also after a stop.
    pub fn seek(&self, sample: u32) {
        self.at.store(sample, Relaxed);
        self.seek.store(sample.min(NONE - 1), Relaxed);
        self.stop.store(false, Relaxed);
    }
    /// The place that was asked for, once.
    pub fn jump(&self) -> Option<u32> {
        let place = self.seek.swap(NONE, Relaxed);
        (place != NONE).then_some(place)
    }
    /// A place was asked for that no playback has reached yet.
    pub fn waits(&self) -> bool {
        !self.stop.load(Relaxed) && self.seek.load(Relaxed) != NONE
    }
}

/// Turns a take into stereo, without a click at any command.
pub(crate) struct Needle {
    pub place: usize,
    gain: f32,
    share: f32,
}
impl Needle {
    pub fn new(player: &Player) -> Self {
        Self {
            place: player.jump().unwrap_or(0) as usize,
            gain: 0.,
            share: player.raw.load(Relaxed) as u8 as f32,
        }
    }
    /// False once nothing is left to play. The rest of the buffer is silent.
    pub fn fill(&mut self, buffer: &mut [f32], take: &Take, player: &Player) -> bool {
        /// 5 ms.
        const STEP: f32 = 1. / 240.;
        let raw = player.raw.load(Relaxed) as u8 as f32;
        let mut on = true;
        for stereo in buffer.as_chunks_mut::<2>().0 {
            let stop = player.stop.load(Relaxed);
            let leave = stop || player.seek.load(Relaxed) != NONE;
            self.gain = (self.gain + if leave { -STEP } else { STEP }).clamp(0., 1.);
            if leave && self.gain == 0. {
                if stop {
                    on = false;
                } else if let Some(place) = player.jump() {
                    self.place = place as usize;
                }
            }
            if !on || self.place >= take.len() {
                on = false;
                stereo.fill(0.);
                continue;
            }
            self.share += (raw - self.share).clamp(-STEP, STEP);
            let [input, sent] = take.pair(self.place);
            stereo.fill((sent + (input - sent) * self.share) * self.gain);
            self.place += 1;
        }
        on
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn both(input: f32, sent: f32) -> u32 {
        pcm(input) | pcm(sent) << 16
    }
    #[test]
    fn a_take_holds_the_newest_seconds() {
        let tape = Tape::default();
        assert!(tape.take().unwrap().is_empty());
        tape.write([(0.5, 0.25); 10].into_iter());
        assert_eq!((tape.held(), tape.take().unwrap().len()), (10, 10));
        for second in 0..40 {
            tape.write((0..RATE).map(|_| (second as f32 / 100., 0.)));
        }
        let take = tape.take().unwrap();
        assert_eq!((tape.held(), take.len()), (KEEP, KEEP));
        let input = |i| take.pair(i)[0];
        assert!((input(0) - 0.1).abs() < 1e-3 && (input(KEEP - 1) - 0.39).abs() < 1e-3);
        let [mic, sent] = take.bars(3);
        assert!(mic.is_sorted() && sent == [0; 3], "{mic:?}");
    }
    #[test]
    fn nothing_is_kept_without_a_tape() {
        let reel = Reel::default();
        reel.write([(0.5, 0.5); 9].into_iter());
        let tape = Arc::new(Tape::default());
        reel.load(Some(tape.clone()));
        reel.write([(0.5, 0.5); 9].into_iter());
        reel.load(None);
        reel.write([(0.5, 0.5); 9].into_iter());
        assert_eq!((tape.held(), Arc::strong_count(&tape)), (9, 1));
    }
    #[test]
    fn commands_make_no_click() {
        let take = Take(vec![both(0.8, 0.2); 9600]);
        let player = Player::default();
        let mut needle = Needle::new(&player);
        let mut last = 0.;
        let mut play = |n: usize| {
            let mut out = vec![9.; n * 2];
            let on = needle.fill(&mut out, &take, &player);
            for s in out.as_chunks::<2>().0 {
                assert!(
                    s[0] == s[1] && (s[0] - last).abs() < 0.8 / 200.,
                    "{last} {s:?}"
                );
                last = s[0];
            }
            (on, last, needle.place)
        };
        let near = |x: f32, y: f32| (x - y).abs() < 1e-3;
        let (on, x, place) = play(490);
        assert!(on && near(x, 0.2) && place == 490);
        player.raw.store(true, Relaxed);
        assert!(near(play(490).1, 0.8));
        player.seek(6000);
        let (on, x, place) = play(490);
        assert!(on && near(x, 0.8) && (6200..6300).contains(&place));
        player.stop.store(true, Relaxed);
        assert_eq!((play(490).0, player.waits()), (false, false));
        // Another start before the thread has ended.
        player.seek(0);
        assert!(player.waits());
    }
    #[test]
    fn the_end_is_silent() {
        let take = Take(vec![both(0.5, 0.5); 100]);
        let player = Player::default();
        player.seek(60);
        let mut needle = Needle::new(&player);
        let mut out = [9.; 200];
        assert!(!needle.fill(&mut out, &take, &player));
        assert_eq!((needle.place, &out[80..]), (100, &[0.; 120][..]));
    }
}
