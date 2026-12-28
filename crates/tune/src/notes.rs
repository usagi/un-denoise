//! Notes out of a moving pitch.
use crate::{
    HOP,
    pitch::{Frame, Pitch},
};
use std::collections::VecDeque;

/// Which notes may be written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scale {
    #[default]
    All,
    /// With the key, from 0 for C to 11 for B.
    Major(u8),
    Minor(u8),
}
impl Scale {
    fn has(self, note: i32) -> bool {
        let (key, steps) = match self {
            Self::All => return true,
            Self::Major(key) => (key, [0, 2, 4, 5, 7, 9, 11]),
            Self::Minor(key) => (key, [0, 2, 3, 5, 7, 8, 10]),
        };
        steps.contains(&(note - i32::from(key)).rem_euclid(12))
    }
    /// The nearest note of the scale.
    fn near(self, pitch: f32) -> i32 {
        let middle = pitch.round() as i32;
        (middle - 2..=middle + 2)
            .filter(|&n| self.has(n))
            .min_by(|&a, &b| {
                (a as f32 - pitch)
                    .abs()
                    .total_cmp(&(b as f32 - pitch).abs())
            })
            .unwrap_or(middle)
    }
}

/// Times in units of 10 ms since the start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Note {
    pub start: u32,
    pub end: u32,
    /// 60 is the middle C.
    pub key: u8,
    /// 1 to 127.
    pub force: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    On {
        key: u8,
        force: u8,
    },
    /// The whole note.
    Off(Note),
}

/// Frames in which a new tone has to stand before it counts.
const STAND: usize = 5;
/// The same without a break before it: half a swing of a slow vibrato.
const TURN: u32 = 8;
/// How much it may move meanwhile. Voices often slide into a note.
const CALM: f32 = 0.45;
/// After so many frames without rest, the mean has to do.
const PATIENCE: usize = 14;
/// How far the voice may leave its note.
const LOOSE: f32 = 0.7;
/// How much the pitch may move meanwhile. The crest of a wide vibrato moves more.
const FLAT: f32 = 0.6;
/// More than a swing of a vibrato: the mean of so many frames is what was meant.
const SWING: usize = 24;
/// Frames without a pitch that do not end a note.
const GAP: u32 = 4;
/// Notes that tell how far a person is from the pitch of instruments.
const TUNING: usize = 12;

struct Sounding {
    note: Note,
    /// Sum and count of its pitch, for the tuning.
    sum: f32,
    count: u32,
    missing: u32,
    away: u32,
    top: f32,
    low: f32,
}

/// Hears hops of 10 ms and tells when notes begin and end.
#[derive(Default)]
pub struct Listener {
    pitch: Pitch,
    scale: Scale,
    now: u32,
    /// The newest frames with a pitch, without a break.
    recent: VecDeque<f32>,
    sounding: Option<Sounding>,
    /// Distance of the last notes from the instruments, in turns of a semitone.
    residue: VecDeque<f32>,
}
impl Listener {
    pub fn scale(&mut self, scale: Scale) {
        self.scale = scale;
    }
    pub fn key(&self) -> Option<u8> {
        self.sounding.as_ref().map(|s| s.note.key)
    }
    /// Hops heard so far.
    pub fn now(&self) -> u32 {
        self.now
    }
    /// The end comes first if one note follows another.
    pub fn hear(&mut self, hop: &[f32; HOP], mut tell: impl FnMut(Event)) {
        let frame = self.pitch.hear(hop);
        self.now += 1;
        self.follow(frame, &mut tell);
    }
    /// Ends the note that sounds.
    pub fn end(&mut self, mut tell: impl FnMut(Event)) {
        self.recent.clear();
        self.stop(self.now, &mut tell);
    }

    fn follow(&mut self, f: Frame, tell: &mut impl FnMut(Event)) {
        if let Some(s) = &mut self.sounding {
            s.low = s.low.min(f.level);
        }
        let Some(pitch) = f.pitch else {
            self.recent.clear();
            if let Some(s) = &mut self.sounding {
                s.missing += 1;
                if s.missing > GAP {
                    let end = self.now - s.missing;
                    self.stop(end, tell);
                }
            }
            return;
        };
        self.recent.push_back(pitch);
        if self.recent.len() > SWING {
            self.recent.pop_front();
        }
        let tuning = self.tuning();
        let stands = self.stands().map(|p| p - tuning);
        let drifts = self.drifts().map(|p| p - tuning);
        let held = self.held().map(|p| p - tuning);
        let mean = (self.recent.len() == SWING)
            .then(|| self.recent.iter().sum::<f32>() / SWING as f32 - tuning);
        let middle = tuning + self.key().map_or(0., f32::from);
        let scale = self.scale;
        let Some(s) = &mut self.sounding else {
            if let Some(pitch) = stands.or(drifts) {
                self.start(pitch, STAND as u32, f.level, tell);
            }
            return;
        };
        s.missing = 0;
        if f.level > s.top {
            (s.top, s.low) = (f.level, f.level);
        }
        let next = if (pitch - middle).abs() > LOOSE {
            s.away += 1;
            let other = |p: &f32| scale.near(*p) != i32::from(s.note.key);
            held.filter(|p| s.away >= TURN && other(p))
                .map(|p| (p, TURN))
        } else {
            s.away = 0;
            s.sum += pitch;
            s.count += 1;
            None
        };
        // A note that began on the crest of a vibrato.
        let old = s.away == 0 && self.now - s.note.start > SWING as u32;
        let wrong = mean.filter(|p| old && (p + tuning - middle).abs() > LOOSE);
        let next = next.or(wrong.map(|p| (p, 1)));
        // Such as "na na na": the voice sinks and rises again.
        let again = s.low < s.top * 0.4 && f.level > s.low * 2.;
        let next = next.or(stands.filter(|_| again).map(|p| (p, STAND as u32)));
        if let Some((pitch, before)) = next {
            let end = self.now - before;
            self.stop(end, tell);
            self.start(pitch, before, f.level, tell);
        }
    }
    /// The pitch of the last `TURN` frames, if they are one tone.
    fn held(&self) -> Option<f32> {
        let from = self.recent.len().checked_sub(TURN as usize)?;
        let new = || self.recent.range(from..).copied();
        let (low, high) = new().fold((f32::MAX, f32::MIN), |(l, h), x| (l.min(x), h.max(x)));
        (high - low < FLAT).then(|| new().sum::<f32>() / TURN as f32)
    }
    /// The pitch of the newest frames, if it stands still.
    fn stands(&self) -> Option<f32> {
        let from = self.recent.len().checked_sub(STAND)?;
        let mut new: [f32; STAND] = std::array::from_fn(|i| self.recent[from + i]);
        new.sort_by(f32::total_cmp);
        (new[STAND - 1] - new[0] < CALM).then_some(new[STAND / 2])
    }
    /// The mean pitch of a voice that never stands still.
    fn drifts(&self) -> Option<f32> {
        let from = self.recent.len().checked_sub(PATIENCE)?;
        Some(self.recent.range(from..).sum::<f32>() / PATIENCE as f32)
    }
    fn start(&mut self, pitch: f32, before: u32, level: f32, tell: &mut impl FnMut(Event)) {
        let key = self.scale.near(pitch).clamp(0, 127) as u8;
        // From -50 dB, a whisper of a hum, to -10 dB.
        let share = (20. * level.max(1e-6).log10() + 50.) / 40.;
        let force = (30. + 90. * share.clamp(0., 1.)) as u8;
        let start = self.now.saturating_sub(before);
        self.sounding = Some(Sounding {
            note: Note {
                start,
                end: start,
                key,
                force,
            },
            sum: 0.,
            count: 0,
            missing: 0,
            away: 0,
            top: level,
            low: level,
        });
        tell(Event::On { key, force });
    }
    fn stop(&mut self, end: u32, tell: &mut impl FnMut(Event)) {
        let Some(mut s) = self.sounding.take() else {
            return;
        };
        s.note.end = end.max(s.note.start + 1);
        // Only a held note tells the tuning, and only without a scale that moves it further.
        if s.count >= 15 {
            let mean = s.sum / s.count as f32;
            self.residue.push_back(mean - mean.round());
            if self.residue.len() > TUNING {
                self.residue.pop_front();
            }
        }
        tell(Event::Off(s.note));
    }
    /// How far this person sings from the instruments, within half a semitone. Zero until enough
    /// notes agree.
    fn tuning(&self) -> f32 {
        if self.residue.len() < 4 {
            return 0.;
        }
        let turn = std::f32::consts::TAU;
        let sum = |f: fn(f32) -> f32| self.residue.iter().map(|r| f(r * turn)).sum::<f32>();
        let (x, y) = (sum(f32::cos), sum(f32::sin));
        let agree = x.hypot(y) / self.residue.len() as f32;
        if agree < 0.6 { 0. } else { y.atan2(x) / turn }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    /// Tones as pitch, length and the pause after them, both in hops.
    fn sing(tones: &[(f32, u32, u32)], vibrato: f32, scale: Scale) -> Vec<Note> {
        let mut l = Listener::default();
        l.scale(scale);
        let (mut phase, mut t, mut notes) = (0f32, 0f32, vec![]);
        let mut open = 0i32;
        let mut tell = |e| match e {
            Event::On { .. } => open += 1,
            Event::Off(n) => {
                open -= 1;
                assert_eq!(open, 0);
                notes.push(n);
            }
        };
        for &(pitch, long, pause) in tones {
            for hop in 0..long + pause {
                let sound = std::array::from_fn(|i| {
                    t += 1. / 48_000.;
                    let swing = vibrato * (TAU * 5.5 * t).sin();
                    let hz = 440. * 2f32.powf((pitch + swing - 69.) / 12.);
                    phase = (phase + hz / 48_000.).fract();
                    let at = (hop as usize * HOP + i) as f32;
                    let gain = (at / 960.)
                        .min(((long as usize * HOP) as f32 - at) / 960.)
                        .clamp(0., 1.);
                    let one = |k: usize| (TAU * phase * k as f32).sin() / k as f32;
                    gain * 0.1 * (1..6).map(one).sum::<f32>()
                });
                l.hear(&sound, &mut tell);
            }
        }
        l.end(&mut tell);
        notes
    }
    fn keys(notes: &[Note]) -> Vec<u8> {
        notes.iter().map(|n| n.key).collect()
    }
    #[test]
    fn a_melody_becomes_its_notes() {
        let tones = [60., 62., 64., 65., 67., 67., 48., 72.];
        let tune = tones.map(|p| (p, 30, 8));
        let notes = sing(&tune, 0.3, Scale::All);
        assert_eq!(keys(&notes), tones.map(|p| p as u8));
        for (i, n) in notes.iter().enumerate() {
            let start = i as u32 * 38;
            assert!(n.start.abs_diff(start) < 6, "{n:?} {start}");
            assert!(n.end.abs_diff(start + 30) < 6, "{n:?} {start}");
        }
    }
    #[test]
    fn notes_without_a_pause_are_kept_apart() {
        let notes = sing(&[(60., 40, 0), (64., 40, 0), (62., 40, 0)], 0., Scale::All);
        assert_eq!(keys(&notes), [60, 64, 62]);
        // A short break of the voice repeats the note.
        let notes = sing(&[(60., 30, 0), (60., 30, 0)], 0., Scale::All);
        assert_eq!(keys(&notes), [60, 60]);
    }
    #[test]
    fn a_wide_vibrato_stays_one_note() {
        // At worst, it is put right once.
        let notes = keys(&sing(&[(64., 200, 5)], 1., Scale::All));
        assert!(notes.len() <= 2 && notes.last() == Some(&64), "{notes:?}");
        assert_eq!(keys(&sing(&[(64., 200, 5)], 0.5, Scale::All)), [64]);
    }
    #[test]
    fn a_person_who_sings_flat_gets_the_same_steps() {
        // 45 cents flat, and a little unsteady.
        let steps = [0., 2., 4., 5., 7., 5., 4., 2., 0., 4., 7., 0.];
        let tune = |i: usize| 60. - 0.45 + steps[i % 12] + [0.1, -0.1, 0.][i % 3];
        let tones: Vec<_> = (0..24).map(|i| (tune(i), 30, 8)).collect();
        let notes = keys(&sing(&tones, 0.1, Scale::All));
        let first = i32::from(notes[12]);
        for i in 12..24 {
            assert_eq!(i32::from(notes[i]) - first, steps[i % 12] as i32);
        }
    }
    #[test]
    fn a_scale_leaves_out_the_other_notes() {
        let tune = [61.4, 63.4, 66.4].map(|p| (p, 30, 8));
        assert_eq!(keys(&sing(&tune, 0., Scale::Major(0))), [62, 64, 67]);
        assert_eq!(Scale::Minor(9).near(68.4), 69);
        assert_eq!(Scale::Major(2).near(65.6), 66);
    }
}
