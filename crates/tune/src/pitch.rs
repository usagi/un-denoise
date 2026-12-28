//! The pitch of one voice, from how much the sound resembles itself one period later.
use crate::HOP;

/// Samples of the input per sample that is compared.
const DOWN: usize = 4;
const RATE: f32 = 48_000. / DOWN as f32;
/// 1000 down to 65 Hz.
const SHORT: usize = 12;
const LONG: usize = 185;
/// Sound that is compared, 30 ms.
const PIECE: usize = 360;
const PAST: usize = PIECE + LONG + 1;
/// The first resemblance that comes this close to the best one is the period, not two of them.
const NEAR: f32 = 0.9;
/// Below this, it is breath, a consonant or noise.
const CLEAR: f32 = 0.8;
/// About -56 dB, far below a quiet hum into a microphone.
const QUIET: f32 = 0.0015;
const TAPS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// In semitones, 69 is A at 440 Hz. Absent without a clear pitch.
    pub pitch: Option<f32>,
    /// Root mean square of the newest 10 ms.
    pub level: f32,
}

pub struct Pitch {
    filter: [f32; TAPS],
    fresh: [f32; TAPS + HOP],
    sound: [f32; PAST],
}
impl Default for Pitch {
    fn default() -> Self {
        // A low-pass at 4 kHz, so that nothing folds back below 1.5 kHz or so.
        let mut filter: [f32; TAPS] = std::array::from_fn(|i| {
            let t = i as f32 - (TAPS - 1) as f32 / 2.;
            let window = 0.5 - 0.5 * (std::f32::consts::TAU * (i as f32 + 0.5) / TAPS as f32).cos();
            (std::f32::consts::PI * t / 6.).sin() / t * window
        });
        let sum: f32 = filter.iter().sum();
        filter.iter_mut().for_each(|x| *x /= sum);
        Self {
            filter,
            fresh: [0.; TAPS + HOP],
            sound: [0.; PAST],
        }
    }
}
impl Pitch {
    pub fn hear(&mut self, hop: &[f32; HOP]) -> Frame {
        self.fresh.copy_within(HOP.., 0);
        self.fresh[TAPS..].copy_from_slice(hop);
        self.sound.copy_within(HOP / DOWN.., 0);
        let new = &mut self.sound[PAST - HOP / DOWN..];
        for (i, y) in new.iter_mut().enumerate() {
            *y = dot(&self.filter, &self.fresh[(i + 1) * DOWN..][..TAPS]);
        }
        let level = (dot(new, new) / new.len() as f32).sqrt();
        let pitch = if level < QUIET { None } else { self.look() };
        Frame { pitch, level }
    }
    fn look(&self) -> Option<f32> {
        let now = &self.sound[PAST - PIECE..];
        let mut energy = dot(now, now);
        let own = energy;
        let mut like = [0f32; LONG + 2];
        for (lag, y) in like.iter_mut().enumerate() {
            let from = PAST - PIECE - lag;
            if lag > 0 {
                let (enters, leaves) = (self.sound[from], self.sound[from + PIECE]);
                energy = (energy + enters * enters - leaves * leaves).max(0.);
            }
            *y = 2. * dot(now, &self.sound[from..from + PIECE]) / (own + energy + 1e-9);
        }
        // Only after the resemblance to itself, without any lag, has faded.
        let start = like.iter().position(|&x| x < 0.5)?.max(SHORT);
        let peak = |i: &usize| like[*i] >= like[i - 1] && like[*i] > like[i + 1];
        let peaks = || (start..=LONG).filter(peak);
        let best = peaks().map(|i| like[i]).fold(0f32, f32::max);
        if best < CLEAR {
            return None;
        }
        let i = peaks().find(|&i| like[i] >= best * NEAR)?;
        let [a, b, c] = [like[i - 1], like[i], like[i + 1]];
        let bend = a - 2. * b + c;
        let shift = if bend < 0. { 0.5 * (a - c) / bend } else { 0. };
        let hz = RATE / (i as f32 + shift);
        Some(69. + 12. * (hz / 440.).log2())
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut sum = [0f32; 8];
    let (a, b) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    for (a, b) in a.0.iter().zip(b.0) {
        for i in 0..8 {
            sum[i] += a[i] * b[i];
        }
    }
    let rest: f32 = a.1.iter().zip(b.1).map(|(a, b)| a * b).sum();
    sum.iter().sum::<f32>() + rest
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_voice_is_measured_to_a_few_cents() {
        for note in 37..=83 {
            let hz = 440. * 2f32.powf((note as f32 - 69.) / 12.);
            for harmonics in [1, 2, 9] {
                let mut p = Pitch::default();
                let mut phase = 0f32;
                let mut last = None;
                for _ in 0..12 {
                    let hop = std::array::from_fn(|_| {
                        phase = (phase + hz / 48_000.).fract();
                        // The second harmonic is the strongest, as in many voices.
                        let one = |k: usize| {
                            let a = if k == 2 { 2. } else { 1. / k as f32 };
                            a * (std::f32::consts::TAU * phase * k as f32).sin()
                        };
                        (1..=harmonics).map(one).sum::<f32>() * 0.05
                    });
                    last = p.hear(&hop).pitch;
                }
                let found = last.expect("a pitch");
                assert!(
                    (found - note as f32).abs() < 0.06,
                    "{note} {harmonics} {found}"
                );
            }
        }
    }
    #[test]
    fn noise_and_silence_have_no_pitch() {
        let mut p = Pitch::default();
        let mut seed = 1u32;
        let mut clear = 0;
        for i in 0..400 {
            let hop = std::array::from_fn(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed as f32 / u32::MAX as f32 - 0.5) * if i < 200 { 0.2 } else { 0. }
            });
            clear += u32::from(p.hear(&hop).pitch.is_some());
        }
        assert_eq!(clear, 0);
    }
}
