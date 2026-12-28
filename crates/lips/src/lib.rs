//! The shape of the mouth from the sound of one voice: five vowels and how far the lips close.
//! Nothing is learned from the user, and nothing waits for later sound.
//!
//! The estimate comes from `un-motion-lipsync` and `un-motion-microphone` of U.N. Motion
//! (MIT, commit 13c7f07), so that a mouth moves alike whoever makes it.
/// A dedicated UNMF base key must not alias the shared topic or a wildcard.
pub fn dedicated_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key != "un-motion/frame"
        && key.split('/').all(|s| {
            !matches!(s, "" | "." | "..")
                && s.chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
        })
}
mod spectrum;
mod wire;
use spectrum::{Bands, Spectrum};
pub use wire::{Say, Shape};

/// 10 ms at 48 kHz.
pub const HOP: usize = 480;
/// The same at 16 kHz.
const SHORT: usize = 160;
const WINDOW: usize = SHORT * 3;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Mouth {
    /// A, I, U, E, O. The sum tells how far it opens, at most 1.
    pub vowels: [f32; 5],
    /// How far the lips close, not a probability.
    pub closed: f32,
}

#[derive(Default)]
pub struct Lips {
    estimator: Estimator,
    /// Windows until the voice counts as gone. It bridges a short closure of the lips.
    hang: u8,
}
impl Lips {
    /// The shape 15 ms before the end of this hop. Closed and at rest without a voice.
    pub fn hear(&mut self, sound: &[f32; HOP]) -> Mouth {
        let e = &mut self.estimator;
        e.pcm.copy_within(SHORT.., 0);
        for (y, x) in e.pcm[WINDOW - SHORT..]
            .iter_mut()
            .zip(sound.as_chunks::<3>().0)
        {
            let x = x.iter().sum::<f32>() / 3.;
            // Lifted, because the estimate has a fixed floor.
            *y = if x.is_finite() {
                (x * 2.5).clamp(-1., 1.)
            } else {
                0.
            };
        }
        self.hang = if periodic(&e.pcm) {
            8
        } else {
            self.hang.saturating_sub(1)
        };
        e.last = e.estimate(self.hang == 0);
        if self.hang > 0 {
            e.last
        } else {
            Mouth::default()
        }
    }
}

#[derive(Default)]
struct NoiseFloor {
    noise: Option<Bands>,
    ambient_ticks: u8,
    ambient_rms: f32,
}
impl NoiseFloor {
    fn filter(&mut self, background: bool, rms: f32, power: &mut Bands) -> f32 {
        // Require 7 consecutive inactive windows of similar level. Release
        // falling noise faster than rising noise to avoid learning an attack.
        if background && rms > 0.001 {
            if !(0.65 * self.ambient_rms..=1.5 * self.ambient_rms).contains(&rms) {
                self.ambient_ticks = 0;
                self.ambient_rms = rms;
            }
            self.ambient_ticks = self.ambient_ticks.saturating_add(1);
        } else {
            self.ambient_ticks = 0;
        }
        if background && rms < 0.0002 {
            self.noise = None;
        }
        if self.ambient_ticks >= 7 {
            let floor = self.noise.get_or_insert(*power);
            for (f, p) in floor.iter_mut().zip(*power) {
                *f += (p - *f) * if p < *f { 0.3 } else { 0.08 };
            }
        }
        if let Some(floor) = self.noise {
            let total = power.iter().sum::<f32>();
            for (p, n) in power.iter_mut().zip(floor) {
                // Attenuate bands near the floor. Leave power above 4x intact.
                let ratio = *p / n.max(1e-12);
                *p *= ((ratio - 1.) / 3.).clamp(0.001, 1.);
            }
            return rms * (power.iter().sum::<f32>() / total.max(1e-12)).sqrt();
        }

        rms
    }
}

struct Estimator {
    fft: Spectrum,
    floor: NoiseFloor,
    pcm: [f32; WINDOW],
    peak: f32,
    last: Mouth,
    nasal_ticks: u8,
    hold: u8,
    mid_history: [f32; 4],
    active_ticks: u8,
}
impl Default for Estimator {
    fn default() -> Self {
        Self {
            fft: Spectrum::new(),
            floor: NoiseFloor::default(),
            pcm: [0.; WINDOW],
            peak: 0.,
            last: Mouth::default(),
            nasal_ticks: 0,
            hold: 0,
            mid_history: [-50.; 4],
            active_ticks: 0,
        }
    }
}

// Rounded relative band powers (dB), two vocal ranges, ordered as VOWELS.
// Reference units and limitations are documented in README.md.
const REFERENCES: [[i8; 15]; 10] = [
    [
        0, -3, -1, -6, -13, -15, -18, -34, -36, -29, -34, -39, -45, -46, -50,
    ],
    [
        0, -15, -30, -37, -46, -50, -50, -50, -39, -31, -35, -40, -50, -50, -50,
    ],
    [
        0, -3, -20, -28, -31, -28, -28, -47, -43, -39, -50, -47, -50, -50, -50,
    ],
    [
        -3, 0, -9, -27, -34, -37, -38, -29, -22, -28, -38, -43, -49, -49, -50,
    ],
    [
        -1, 0, -3, -6, -16, -40, -50, -50, -50, -50, -44, -41, -50, -50, -50,
    ],
    [
        -1, -5, -1, -6, -11, -11, -29, -32, -20, -31, -36, -31, -47, -44, -41,
    ],
    [
        0, -9, -32, -42, -47, -47, -42, -24, -32, -25, -30, -38, -48, -43, -49,
    ],
    [
        0, -4, -22, -30, -27, -30, -43, -36, -40, -50, -43, -50, -50, -47, -50,
    ],
    [
        0, -1, -16, -29, -33, -28, -15, -20, -21, -33, -31, -41, -49, -45, -46,
    ],
    [
        -2, 0, -7, -14, -37, -48, -50, -50, -34, -42, -42, -50, -50, -49, -50,
    ],
];

fn vowel_mix(db: &Bands) -> [f32; 5] {
    let mut distances = [f32::MAX; 5];
    for (i, reference) in REFERENCES.iter().enumerate() {
        let mse = db
            .iter()
            .zip(reference)
            .map(|(b, &r)| (b - f32::from(r)).powi(2))
            .sum::<f32>()
            / db.len() as f32;
        distances[i % 5] = distances[i % 5].min(mse);
    }
    // Front vowels can shift above the reference bands. Compare the second
    // resonance with the intervening valley rather than absolute brightness.
    let contrast = db[8].max(db[9]).max(db[10]) - db[5].max(db[6]);
    let front = ((contrast - 2.) / 8.).clamp(0., 1.);
    let high = ((-db[2] - 5.) / 12.).clamp(0., 1.);
    distances[1] -= 82. * front * high;
    distances[3] -= 82. * front * (1. - high);
    let best = distances.iter().copied().fold(f32::MAX, f32::min);
    let scores = distances.map(|d| ((best - d) / 13.).exp());
    let total = scores.iter().sum::<f32>();
    scores.map(|s| s / total)
}

impl Estimator {
    // A short gap can be /k/ as easily as /p/. Narrow the preceding shape
    // smoothly without asserting lip contact. Do not feed a hard zero into
    // the smoother, even on avatars without a dedicated closure shape.
    fn narrow(&self) -> Mouth {
        let sum = self.last.vowels.iter().sum::<f32>();
        let scale = if sum > 0. {
            (0.18 / sum).clamp(0.56, 1.)
        } else {
            0.
        };
        Mouth {
            vowels: self.last.vowels.map(|v| v * scale),
            closed: (self.last.closed + 0.12).min(0.36),
        }
    }
    fn estimate(&mut self, quiet: bool) -> Mouth {
        let rms = (self.pcm.iter().map(|x| x * x).sum::<f32>() / WINDOW as f32).sqrt();
        let mut power = self.fft.power(&self.pcm);
        let rms = self.floor.filter(quiet, rms, &mut power);
        self.peak = rms.max(self.peak * 0.987);
        let relative = rms / self.peak.max(0.025);
        self.active_ticks = self.active_ticks.saturating_sub(1);
        self.hold = self.hold.saturating_sub(1);
        if rms < 0.002 || relative < 0.09 {
            self.nasal_ticks = 0;
            self.mid_history.fill(-50.);
            self.hold = 0;
            return if self.active_ticks > 0 {
                self.narrow()
            } else {
                Mouth::default()
            };
        }
        let db = Spectrum::relative(power);
        let mid = db[2..7].iter().sum::<f32>() / 5.;
        let fall = self.mid_history[0] - mid;
        self.mid_history.rotate_left(1);
        self.mid_history[3] = mid;
        // A low nasal murmur can still have high RMS. Require simultaneous
        // suppression of the lower mids and upper harmonics for two hops.
        let low_murmur = db[0] > -2.
            && db[1] < -5.
            && db[6] < -25.
            && ((db[2] < -17. && db[3] < -23.) || (db[1] < -14. && db[3] < -18.))
            && db[10..13].iter().all(|&v| v < -38.)
            && db[9] < -29.;
        // Higher-pitched nasal resonances may peak in the second band.
        // Still require both high-band attenuation and the temporal fall below.
        let nasal_transition = db[0].max(db[1]) > -2.
            && db[2] < -12.
            && db[3] < -18.
            && db[6] < -30.
            && db[7..].iter().all(|v| *v < -38.);
        self.nasal_ticks = if low_murmur || nasal_transition {
            self.nasal_ticks.saturating_add(1)
        } else {
            0
        };
        // A sustained /i/ or /u/ can have the same spectrum. Only trigger a
        // short closure on a transition, never suppress a sustained vowel.
        if self.active_ticks > 0 && self.nasal_ticks == 2 && fall > 7. {
            self.hold = 4;
        }

        if self.hold > 0 {
            return self.narrow();
        }
        let mix = vowel_mix(&db);
        let voiced = db[..6].iter().any(|&v| v > -12.);
        if voiced && relative > 0.22 {
            self.active_ticks = 6;
        }
        let level = if voiced { relative.sqrt() * 0.75 } else { 0.04 };
        let vowels = std::array::from_fn(|i| self.last.vowels[i] * 0.57 + mix[i] * level * 0.43);
        Mouth { vowels, closed: 0. }
    }
}

// Look for repeated waveform structure in the trailing 30 ms. A single
// sinusoid also repeats, but fits a second-order recurrence almost exactly.
fn periodic(x: &[f32; WINDOW]) -> bool {
    let energy = x.iter().map(|v| v * v).sum::<f32>();
    if energy < (2.5 * 0.0008f32).powi(2) * x.len() as f32 {
        return false;
    }
    let center = &x[1..x.len() - 1];
    let norm = center.iter().map(|v| v * v).sum::<f32>();
    let coef = x.windows(3).map(|w| (w[0] + w[2]) * w[1]).sum::<f32>() / norm.max(1e-12);
    if x.windows(3)
        .map(|w| (w[0] + w[2] - coef * w[1]).powi(2))
        .sum::<f32>()
        < energy * 1e-6
    {
        return false;
    }
    // Normalized correlation penalizes attacks confined to just one period.
    let mut filtered = [0.; WINDOW - 1];
    for (y, pair) in filtered.iter_mut().zip(x.windows(2)) {
        *y = pair[1] - 0.8 * pair[0];
    }
    let x = &filtered;
    // 80–500 Hz at 16 kHz. Only the correlation scan is decimated.
    for lag in 32..=200 {
        let (mut dot, mut power) = (0., 0.);
        for (&a, &b) in x.iter().zip(&x[lag..]).step_by(2) {
            dot += a * b;
            power += a * a + b * b;
        }
        if 2. * dot > 0.52 * power {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    #[test]
    fn every_reference_is_its_own_vowel() {
        for (i, reference) in REFERENCES.iter().enumerate() {
            let mix = vowel_mix(&reference.map(f32::from));
            assert!((mix.iter().sum::<f32>() - 1.).abs() < 1e-5);
            assert!(mix[i % 5] > 0.5, "{i}: {mix:?}");
        }
    }
    /// A buzz at 150 Hz with two resonances, as loud as asked.
    fn voice(t: usize, level: f32, [low, high]: [f32; 2]) -> [f32; HOP] {
        std::array::from_fn(|i| {
            let t = (t * HOP + i) as f32 / 48_000.;
            let tone = |k: usize| {
                let hz = 150. * k as f32;
                let near = |to: f32, wide: f32| (-((hz - to) / wide).powi(2)).exp();
                (near(low, 150.) + 0.5 * near(high, 250.) + 0.01) * (TAU * hz * t).sin()
            };
            level * (1..24).map(tone).sum::<f32>()
        })
    }
    #[test]
    fn a_voice_opens_the_mouth_and_silence_closes_it() {
        let mut lips = Lips::default();
        let mut shapes = |level, at| {
            let all: Vec<_> = (0..40).map(|t| lips.hear(&voice(t, level, at))).collect();
            all[39]
        };
        let open = shapes(0.1, [800., 1300.]);
        assert!(open.vowels[0] > 0.4, "{open:?}");
        let wide = shapes(0.1, [300., 2500.]);
        assert!(wide.vowels[1] > wide.vowels[0], "{wide:?}");
        assert_eq!(shapes(0., [800., 1300.]), Mouth::default());
        // Whatever comes in, the values stay in their range.
        let odd = lips.hear(&[f32::NAN; HOP]);
        assert!(odd.vowels.iter().sum::<f32>() <= 1.);
    }
    #[test]
    fn steady_noise_is_no_voice() {
        let mut lips = Lips::default();
        let mut seed = 1u32;
        for _ in 0..200 {
            let noise = std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 16) as f32 / 65_535. * 0.1 - 0.05
            });
            assert_eq!(lips.hear(&noise), Mouth::default());
        }
    }
}
