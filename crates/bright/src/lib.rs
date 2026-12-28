//! Live voice strip. Brighter retains the original linked pitch and resonance shift.
//!
//! The sound is read back slightly faster than it arrives. Before the reader catches up, it steps
//! back by the lag at which the sound resembles itself most, which is a whole number of voice
//! periods, and blends over. Nothing has to decide between voiced and unvoiced sound.

mod voice;
pub use voice::{Shape, Strip};
/// 10 ms at 48 kHz.
pub const HOP: usize = 480;
/// Highest amount, in tenths of a semitone.
pub const MOST: u32 = 30;
/// Mean samples between an input and its output while it works, measured with speech.
pub const DELAY: usize = 864;

/// Speed and lag change in units of 1 ms.
const STEP: usize = 48;
/// Shortest and longest step back: 286 down to 61 Hz.
const SHORT: usize = 168;
const LONG: usize = 792;
/// Sound compared around the reader.
const BEFORE: usize = 192;
const AFTER: usize = 384;
const FADE: usize = 288;
/// The first look uses the mean of so many samples.
const COARSE: usize = 4;
const PIECE: usize = BEFORE + AFTER;
/// The comparison reads `AFTER` samples ahead of the reader, and a millisecond may pass meanwhile.
const LEAST: f64 = (AFTER + STEP) as f64;
/// Below this lag, a place to step back to is looked for.
const LOOK: f64 = LEAST + 528.;
const PAST: usize = LOOK as usize + 2 * LONG + BEFORE + 8;

/// A place in the sound, as samples behind the newest one that may be used.
#[derive(Clone, Copy)]
struct Reader {
    lag: f64,
    /// Samples read per sample written.
    speed: f64,
}
impl Reader {
    /// The untouched sound.
    const DIRECT: Self = Self { lag: 0., speed: 1. };
}

/// Mono, 48 kHz. Its memory is fixed.
pub struct Brighter {
    /// The past, the current hop, and two zeros that interpolation may touch with zero weight.
    sound: Box<[f32; PAST + HOP + 2]>,
    now: Reader,
    /// The reader that is being left, and the samples already blended.
    old: Option<(Reader, usize)>,
    on: bool,
}
impl Default for Brighter {
    fn default() -> Self {
        Self {
            sound: Box::new([0.; PAST + HOP + 2]),
            now: Reader::DIRECT,
            old: None,
            on: false,
        }
    }
}

impl Brighter {
    /// `amount` in tenths of a semitone, at most `MOST`. Zero passes the sound untouched and
    /// without delay. It may change at every hop.
    pub fn process(&mut self, input: &[f32; HOP], output: &mut [f32; HOP], amount: u32) {
        self.shift(input, output, amount.min(MOST) as i8);
    }
    fn shift(&mut self, input: &[f32; HOP], output: &mut [f32; HOP], amount: i8) {
        self.sound.copy_within(HOP..PAST + HOP, 0);
        self.sound[PAST..PAST + HOP].copy_from_slice(input);
        if amount == 0 && !self.on && self.old.is_none() {
            output.copy_from_slice(input);
            return;
        }
        let speed = 2f64.powf(amount as f64 / 120.);
        for (i, part) in output.as_chunks_mut::<STEP>().0.iter_mut().enumerate() {
            self.step(PAST + i * STEP, part, speed);
        }
    }

    /// `at` is the place of the first sample of `part` in the sound.
    fn step(&mut self, at: usize, part: &mut [f32; STEP], speed: f64) {
        if self.old.is_none() {
            if (speed != 1.) != self.on {
                self.on = speed != 1.;
                let next = if self.on {
                    Reader { lag: LOOK, speed }
                } else {
                    Reader::DIRECT
                };
                self.leave_for(next);
            } else if self.on {
                self.now.speed = speed;
                if speed > 1.
                    && self.now.lag < LOOK
                    && let Some(back) = self.look(at)
                {
                    self.leave_for(Reader {
                        lag: self.now.lag + back,
                        speed,
                    });
                } else if speed < 1. && self.now.lag >= LEAST + LONG as f64 + STEP as f64 {
                    let jump = self.forward(at);
                    self.leave_for(Reader {
                        lag: self.now.lag - jump,
                        speed,
                    });
                }
            }
        }
        for (i, y) in part.iter_mut().enumerate() {
            let new = self.read(at + i, self.now.lag);
            self.now.lag -= self.now.speed - 1.;
            *y = match &mut self.old {
                None => new,
                Some((old, done)) => {
                    let (lag, share) = (old.lag, *done as f32 / FADE as f32);
                    old.lag -= old.speed - 1.;
                    *done += 1;
                    let share = 0.5 - 0.5 * (std::f32::consts::PI * share).cos();
                    let ended = *done == FADE;
                    let left = self.read(at + i, lag);
                    if ended {
                        self.old = None;
                    }
                    new * share + left * (1. - share)
                }
            };
        }
    }
    // For a falling pitch the reader slips backwards. Skip one matching
    // period once the entire forward search fits in already received sound.
    fn forward(&self, at: usize) -> f64 {
        let start = at - self.now.lag as usize - BEFORE;
        let window = &self.sound[start..start + LONG + PIECE];
        let mut small = [0.; (LONG + PIECE) / COARSE];
        for (x, part) in small.iter_mut().zip(window.as_chunks::<COARSE>().0) {
            *x = part.iter().sum::<f32>()
        }
        let best = |samples: &[f32], len: usize, lo: usize, hi: usize| {
            let score = |k: usize| {
                let y = &samples[k..k + len];
                dot(&samples[..len], y) / (dot(y, y) + 1e-9).sqrt()
            };
            let mut found = (lo, f32::MIN);
            for k in lo..=hi {
                let s = score(k);
                if s > found.1 {
                    found = (k, s)
                }
            }
            found.0
        };
        let rough = best(&small, PIECE / COARSE, SHORT / COARSE, LONG / COARSE) * COARSE;
        let k = best(
            window,
            PIECE,
            rough - COARSE,
            (rough + COARSE).min(LONG - 1),
        );
        let score = |i: usize| {
            let y = &window[i..i + PIECE];
            dot(&window[..PIECE], y) / (dot(y, y) + 1e-9).sqrt()
        };
        let (a, b, c) = (score(k - 1), score(k), score(k + 1));
        let bend = a - 2. * b + c;
        k as f64
            + if bend < 0. {
                (0.5 * (a - c) / bend).clamp(-0.5, 0.5) as f64
            } else {
                0.
            }
    }
    fn leave_for(&mut self, next: Reader) {
        self.old = Some((std::mem::replace(&mut self.now, next), 0));
    }

    /// How far to step back, or nothing while waiting for a better match is still possible.
    fn look(&self, at: usize) -> Option<f64> {
        let here = at - self.now.lag as usize;
        let start = here - BEFORE;
        let piece = &self.sound[start..start + PIECE];
        let energy = dot(piece, piece) + 1e-9;
        let quiet = energy / (PIECE as f32) < 1e-7;
        // Two steps, as the lag shrinks by up to a fifth of a sample each.
        let last = self.now.lag - 2. * STEP as f64 * (self.now.speed - 1.) <= LEAST;

        // Look at a coarse copy first: 12 kHz is plenty for the period of a voice.
        let mut small = [0f32; (LONG + PIECE) / COARSE];
        let rough = self.sound[start - LONG..start + PIECE]
            .as_chunks::<COARSE>()
            .0;
        for (y, x) in small.iter_mut().zip(rough) {
            *y = x.iter().sum::<f32>() / COARSE as f32;
        }
        let (most, size) = (LONG / COARSE, PIECE / COARSE);
        let tail = &small[most..];
        let mut other = dot(&small[..size], &small[..size]);
        let (mut near, mut score) = (most, f32::MIN);
        for from in 0..=most - SHORT / COARSE {
            if from > 0 {
                let (enters, leaves) = (small[from + size - 1], small[from - 1]);
                other = (other + enters * enters - leaves * leaves).max(0.);
            }
            let like = dot(tail, &small[from..from + size]) / (other + 1e-9).sqrt();
            if like > score {
                (near, score) = (most - from, like);
            }
        }

        // Then around the best of these with every sample.
        let first = (near * COARSE).clamp(SHORT + COARSE, LONG - COARSE) - COARSE;
        let like: [f32; 2 * COARSE + 1] = std::array::from_fn(|i| {
            let from = start - first - i;
            let there = &self.sound[from..from + PIECE];
            dot(piece, there) / ((dot(there, there) + 1e-9) * energy).sqrt()
        });
        let (best, &top) = like.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
        // Demanding at first, content with less as time runs out.
        let left = ((LOOK - self.now.lag) / (LOOK - LEAST)).clamp(0., 1.) as f32;
        if !quiet && !last && top <= 0.995 - 0.13 * left {
            return None;
        }
        let mut back = (first + best) as f64;
        if let (Some(&l), Some(&r)) = (best.checked_sub(1).map(|i| &like[i]), like.get(best + 1)) {
            let bend = l - 2. * top + r;
            if bend < 0. {
                back += (0.5 * (l - r) / bend).clamp(-0.5, 0.5) as f64;
            }
        }
        Some(back)
    }

    /// The sound between samples, with a cubic curve. A whole lag gives the sample itself.
    fn read(&self, at: usize, lag: f64) -> f32 {
        let place = at as f64 - lag;
        let whole = place as usize;
        let z = (place - whole as f64) as f32;
        let [a, b, c, d] = [-1, 0, 1, 2].map(|i| self.sound[whole.wrapping_add_signed(i)]);
        b + 0.5 * z * (c - a + z * (2. * a - 5. * b + 4. * c - d + z * (3. * (b - c) + d - a)))
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut sum = [0f32; 16];
    for (a, b) in a.as_chunks::<16>().0.iter().zip(b.as_chunks::<16>().0) {
        for i in 0..16 {
            sum[i] += a[i] * b[i];
        }
    }
    sum.iter().sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn run(sound: &[f32], amount: impl Fn(usize) -> u32) -> Vec<f32> {
        let mut b = Brighter::default();
        let mut all = vec![];
        for (i, hop) in sound.as_chunks::<HOP>().0.iter().enumerate() {
            let mut out = [0.; HOP];
            b.process(hop, &mut out, amount(i));
            all.extend(out);
        }
        all
    }
    /// A buzz with many harmonics, much like a held vowel.
    fn buzz(pitch: f32, seconds: usize) -> Vec<f32> {
        let mut phase = 0f32;
        (0..48_000 * seconds)
            .map(|_| {
                phase = (phase + pitch / 48_000.).fract();
                (1..12)
                    .map(|k| (TAU * phase * k as f32).sin() / k as f32)
                    .sum::<f32>()
                    * 0.1
            })
            .collect()
    }
    /// Strength of one tone.
    fn tone(x: &[f32], pitch: f64) -> f64 {
        let (mut re, mut im) = (0., 0.);
        for (i, &v) in x.iter().enumerate() {
            let window = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / x.len() as f64).cos();
            let (s, c) = (std::f64::consts::TAU * pitch * i as f64 / 48_000.).sin_cos();
            re += v as f64 * window * c;
            im += v as f64 * window * s;
        }
        (re * re + im * im).sqrt() / x.len() as f64 * 4.
    }

    #[test]
    fn off_is_the_sound_itself() {
        let x = buzz(200., 1);
        assert_eq!(run(&x, |_| 0), x);
        // After use, too.
        let y = run(&x, |i| if i < 40 { 20 } else { 0 });
        assert_eq!(y[48_000 / 2..], x[48_000 / 2..]);
    }

    #[test]
    fn a_held_vowel_rises_and_stays_clean() {
        for pitch in [80., 130., 204., 280.] {
            for amount in [5, 20, MOST] {
                let y = run(&buzz(pitch, 3), |_| amount);
                let y = &y[48_000..];
                let ratio = 2f64.powf(amount as f64 / 120.);
                // All that is not a harmonic of the new pitch is dirt.
                let all: f64 = y.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / y.len() as f64;
                let kept: f64 = (1..12)
                    .map(|k| tone(y, pitch as f64 * ratio * k as f64).powi(2) / 2.)
                    .sum();
                assert!(kept / all > 0.97, "{pitch} {amount}: {}", kept / all);
            }
        }
    }

    #[test]
    fn any_input_and_any_change_stays_in_bounds() {
        let mut seed = 1u32;
        let noise: Vec<f32> = (0..48_000 * 4)
            .map(|i| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                // Loud noise, silence, and a constant.
                match i / 24_000 % 3 {
                    0 => seed as f32 / u32::MAX as f32 * 2. - 1.,
                    1 => 0.,
                    _ => 1.,
                }
            })
            .collect();
        for amount in [1, MOST, u32::MAX] {
            let y = run(&noise, |_| amount);
            assert!(y.iter().all(|v| v.abs() < 1.6));
        }
        let y = run(&noise, |i| (i as u32 * 7) % 37 / 3 * 3);
        assert!(y.iter().all(|v| v.abs() < 1.6));
    }
}
