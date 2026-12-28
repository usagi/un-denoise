//! Live voice controls. All allocation and FFT planning precede the audio callback.
use super::{Brighter, DELAY, HOP};
use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
const N: usize = 2 * HOP;

/// Pitch and formant in tenths of a semitone. Shelves and trim in dB.
/// De-essing and levelling in percent. A zero ceiling disables the sample limiter.
#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Shape {
    pub pitch: i8,
    pub formant: i8,
    pub warmth: i8,
    pub clarity: i8,
    pub deess: i8,
    pub level: i8,
    pub trim: i8,
    pub ceiling: i8,
}
impl Shape {
    pub const RANGES: [(i8, i8); 8] = [
        (-30, 30),
        (-30, 30),
        (-6, 6),
        (-6, 6),
        (0, 100),
        (0, 100),
        (-12, 12),
        (-12, 0),
    ];
    pub fn values(self) -> [i8; 8] {
        [
            self.pitch,
            self.formant,
            self.warmth,
            self.clarity,
            self.deess,
            self.level,
            self.trim,
            self.ceiling,
        ]
    }
    pub fn from_values(
        [pitch, formant, warmth, clarity, deess, level, trim, ceiling]: [i8; 8],
    ) -> Self {
        Self {
            pitch,
            formant,
            warmth,
            clarity,
            deess,
            level,
            trim,
            ceiling,
        }
    }
    pub fn valid(self) -> bool {
        self.values()
            .into_iter()
            .zip(Self::RANGES)
            .all(|(v, (lo, hi))| (lo..=hi).contains(&v))
    }
    pub fn linked(amount: u32) -> Self {
        let pitch = amount.min(super::MOST) as i8;
        Self {
            pitch,
            formant: pitch,
            ..Self::default()
        }
    }
    pub fn pack(self) -> u64 {
        u64::from_le_bytes(self.values().map(|x| x as u8))
    }
    pub fn unpack(bits: u64) -> Self {
        Self::from_values(bits.to_le_bytes().map(|x| x as i8))
    }
    pub fn latency(self) -> usize {
        (if self.pitch < 0 {
            1104
        } else if self.pitch > 0 {
            DELAY
        } else {
            0
        }) + if self.formant != self.pitch { HOP } else { 0 }
    }
}
struct Envelope {
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    work: Vec<Complex32>,
    bins: Vec<Complex32>,
    window: Vec<f32>,
    synthesis: Vec<f32>,
    past: [f32; HOP],
    tail: [f32; HOP],
    active: bool,
}
impl Default for Envelope {
    fn default() -> Self {
        let mut plan = FftPlanner::new();
        let forward = plan.plan_fft_forward(N);
        let inverse = plan.plan_fft_inverse(N);
        let work = vec![
            Complex32::default();
            forward
                .get_inplace_scratch_len()
                .max(inverse.get_inplace_scratch_len())
        ];
        // Complementary exponents retain sine-squared overlap while
        // reducing hop-rate modulation under frequency-dependent gains.
        let sine: Vec<_> = (0..N)
            .map(|i| (std::f32::consts::PI * (i as f32 + 0.5) / N as f32).sin())
            .collect();
        Self {
            forward,
            inverse,
            work,
            window: sine.iter().map(|x| x.powf(1.3)).collect(),
            synthesis: sine.iter().map(|x| x.powf(0.7)).collect(),
            bins: vec![Complex32::default(); N],
            past: [0.; HOP],
            tail: [0.; HOP],
            active: false,
        }
    }
}
impl Envelope {
    // Sine-window overlap-add. Move the smoothed spectral envelope, keeping
    // harmonic frequencies and phase. Limit correction in sparse or noisy bins.
    fn apply(&mut self, x: &mut [f32; HOP], difference: i8) {
        let active = difference != 0;
        if !active && !self.active {
            self.past.copy_from_slice(x);
            return;
        }
        for ((z, w), s) in self
            .bins
            .iter_mut()
            .zip(&self.window)
            .zip(self.past.iter().chain(x.iter()))
        {
            *z = Complex32::new(w * s, 0.);
        }
        // Gate the wider slope estimate by the strength of short-period
        // repetition. Dense harmonics already follow the local envelope.
        let mut periodicity = 0.0_f32;
        for lag in (144..=336).step_by(8) {
            let (mut cross, mut energy) = (0., 1e-9);
            for i in (0..HOP).step_by(4) {
                let a = x[i];
                let b = if i >= lag {
                    x[i - lag]
                } else {
                    self.past[HOP + i - lag]
                };
                cross += a * b;
                energy += a * a + b * b;
            }
            periodicity = periodicity.max(2. * cross / energy);
        }
        let sparse = ((periodicity - 0.55) * 3.).clamp(0., 1.);
        self.past.copy_from_slice(x);
        self.forward
            .process_with_scratch(&mut self.bins, &mut self.work);
        let mut env = [0.; HOP + 1];
        for (m, b) in env.iter_mut().zip(&self.bins) {
            *m = b.norm();
        }
        // Two running means keep individual harmonics out of the envelope.
        for radius in [2, 1] {
            let mut sum = [0.; HOP + 2];
            for (i, m) in env.iter().enumerate() {
                sum[i + 1] = sum[i] + m;
            }
            for (i, m) in env.iter_mut().enumerate() {
                let l = i.saturating_sub(radius);
                let r = (i + radius + 1).min(HOP + 1);
                *m = (sum[r] - sum[l]) / (r - l) as f32;
            }
        }
        let ratio = 2f32.powf(-f32::from(difference) / 120.);
        let floor = env.iter().copied().fold(0., f32::max) * 0.002 + 1e-8;
        // Only the low band needs a second pass. Keep the relative levels
        // of its harmonics while limiting energy drift against the upper band.
        const LOW: usize = 23;
        let weight = |k: usize| ((LOW - k) as f32 / 8.).min(1.);
        let mut low_gains = [0.; LOW];
        let (mut before, mut after) = (0., 0.);
        let raising_envelope = difference > 0;
        // Large upward envelope corrections (e.g. lowering pitch with
        // fixed resonance) otherwise average across narrow formant peaks.
        let amount = ((f32::from(difference) - 20.) / 10.).clamp(0., 1.);
        for k in 1..200 {
            let at = k as f32 * ratio;
            let i = at as usize;
            let target = env[i] + (env[i + 1] - env[i]) * at.fract();
            let blend = ((200 - k) as f32 / 80.).min(1.) * (k as f32 / 5.).min(1.);
            // Sparse low harmonics can bias the local envelope slope. Average
            // the slope across adjacent harmonics before moving the envelope.
            let mut correction = (target + floor) / (env[k] + floor);
            if k < LOW && sparse > 0. {
                let estimate = |center: usize, radius: usize| {
                    let lo = center.saturating_sub(radius);
                    let hi = center + radius;
                    ((env[hi] + floor) / (env[lo] + floor)).ln() / (hi - lo) as f32
                };
                let slope = |center| {
                    let wide = estimate(center, 4);
                    if amount > 0. {
                        wide + amount * (estimate(center, 3) - wide)
                    } else {
                        wide
                    }
                };
                let delta = at - k as f32;
                // Sample both ends at the actual frequencies. Rounding down
                // biases the slope on a steep resonance flank.
                let right = slope(i) + at.fract() * (slope(i + 1) - slope(i));
                let strength = if raising_envelope {
                    0.58 + 0.02 * amount
                } else {
                    0.65
                };
                let broad = ((slope(k) + right) * delta * strength)
                    .clamp(-1.2, 1.2)
                    .exp();
                let share = ((LOW - k) as f32 / 10.).min(1.) * (k as f32 / 8.).min(1.);
                correction += sparse * 0.65 * share * (broad - correction);
            }
            let exponent = if raising_envelope && k >= LOW {
                // Leave sibilants above 4 kHz at the original correction.
                1.35 + 0.15 * sparse * ((80. - k as f32) / 20.).clamp(0., 1.)
            } else {
                1.35
            };
            let g = 1. + blend * (correction.powf(exponent).clamp(0.25, 4.) - 1.);
            if let Some(slot) = low_gains.get_mut(k) {
                *slot = g;
                let power = self.bins[k].norm_sqr() * weight(k);
                before += power;
                after += power * g * g;
                continue;
            }
            self.bins[k] *= g;
            self.bins[N - k] *= g;
        }
        let balance = (((before + 1e-9) / (after + 1e-9)).sqrt().clamp(0.65, 1.5) - 1.) * 0.65;
        for (k, gain) in low_gains.iter().enumerate().skip(1) {
            let g = gain * (1. + balance * weight(k));
            self.bins[k] *= g;
            self.bins[N - k] *= g;
        }
        self.inverse
            .process_with_scratch(&mut self.bins, &mut self.work);
        for (i, y) in x.iter_mut().enumerate() {
            let wet = self.tail[i] + self.bins[i].re * self.synthesis[i] / N as f32;
            self.tail[i] = self.bins[i + HOP].re * self.synthesis[i + HOP] / N as f32;
            let t = i as f32 / (HOP - 1) as f32;
            let mix = if !active {
                1. - t
            } else if self.active {
                1.
            } else {
                t
            };
            *y += mix * (wet - *y);
        }
        self.active = active;
    }
}
fn gain(db: f32) -> f32 {
    10f32.powf(db / 20.)
}
#[derive(Default)]
struct Dynamics {
    low: f32,
    body: f32,
    mid: f32,
    split: f32,
    attenuation: f32,
    energy: f32,
    hiss: f32,
    reduction: f32,
    params: [f32; 5],
}
impl Dynamics {
    fn apply(&mut self, x: &mut [f32; HOP], s: Shape) {
        let target = [
            gain(s.warmth.into()) - 1.,
            gain(s.clarity.into()) - 1.,
            s.deess as f32 * 0.01,
            s.level as f32 * 0.01,
            gain(s.trim.into()) - 1.,
        ];
        if target == [0.; 5] && self.params == target && s.ceiling == 0 {
            return;
        }
        let ceiling = gain(s.ceiling.into());
        let step: [f32; 5] = std::array::from_fn(|i| (target[i] - self.params[i]) / HOP as f32);
        for y in x {
            for (v, d) in self.params.iter_mut().zip(step) {
                *v += d
            }
            let [warm, clear, ess, level, trim] = self.params;
            self.low += 0.035 * (*y - self.low);
            self.body += 0.24 * (*y - self.body);
            let z = *y + self.low * warm + (*y - self.body) * clear;
            self.mid += 0.48 * (z - self.mid);
            let high = z - self.mid;
            self.energy += 0.004 * (z * z - self.energy);
            self.hiss += 0.004 * (high * high - self.hiss);
            let sibilance = ((self.hiss / (self.energy + 1e-6) - 0.12) * 3.).clamp(0., 1.);
            // Separate the detector from the softer, lower crossover used for gain.
            // Attack in about 1 ms, release in about 8 ms at 48 kHz.
            self.split += 0.22 * (z - self.split);
            let depth = (sibilance * 1.55).min(1.);
            let speed = if depth > self.attenuation {
                0.021
            } else {
                0.0026
            };
            self.attenuation += speed * (depth - self.attenuation);
            let z = z - (z - self.split) * ess * self.attenuation * 0.91;
            // Downward compression only. Avoid raising the noise floor in pauses.
            let wanted = 1. - (0.08 / self.energy.sqrt().max(0.08)).sqrt();
            self.reduction += if wanted > self.reduction {
                0.005
            } else {
                0.00015
            } * (wanted - self.reduction);
            *y = z * (1. - self.reduction * level) * (1. + trim);
            if s.ceiling != 0 {
                *y = y.clamp(-ceiling, ceiling);
            }
        }
        self.params = target;
        if target == [0.; 5] {
            *self = Self::default();
        }
    }
}
#[derive(Default)]
pub struct Strip {
    pitch: Brighter,
    env: Envelope,
    dynamics: Dynamics,
}
impl Strip {
    pub fn process(&mut self, input: &[f32; HOP], output: &mut [f32; HOP], s: Shape) {
        let s = if s.valid() { s } else { Shape::default() };
        self.pitch.shift(input, output, s.pitch);
        self.env.apply(output, s.formant - s.pitch);
        self.dynamics.apply(output, s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn complementary_windows_keep_one_hop_delay() {
        let mut strip = Strip::default();
        for i in 0..HOP {
            let w = |j: usize| strip.env.window[j] * strip.env.synthesis[j];
            assert!((w(i) + w(i + HOP) - 1.).abs() < 0.000001);
        }
        let controls = Shape {
            formant: 30,
            ..Shape::default()
        };
        assert_eq!(controls.latency(), HOP);
        let mut y = [0.; HOP];
        let mut impulse = [0.; HOP];
        for _ in 0..4 {
            strip.process(&impulse, &mut y, controls);
        }
        impulse[HOP / 2] = 0.5;
        strip.process(&impulse, &mut y, controls);
        assert!(y.iter().all(|v| v.abs() < 0.00001));
        strip.process(&[0.; HOP], &mut y, controls);
        assert!((y[HOP / 2] - 0.5).abs() < 0.00001);
    }
    #[test]
    fn resonance_moves_energy_between_harmonics_without_moving_pitch() {
        // A periodic input with a broad peak centred on its third harmonic.
        let wave = |i: usize, n: usize| (std::f32::consts::TAU * (i * n) as f32 / 240.).cos();
        let x = std::array::from_fn(|i| 0.1 * (wave(i, 3) + 0.55 * (wave(i, 2) + wave(i, 4))));
        let mut out = [0.; HOP];
        for formant in [-20, 20] {
            let mut strip = Strip::default();
            let controls = Shape {
                formant,
                ..Shape::default()
            };
            for _ in 0..6 {
                strip.process(&x, &mut out, controls);
            }
            let magnitude = |n| {
                out.iter()
                    .enumerate()
                    .map(|(i, v)| wave(i, n) * v)
                    .sum::<f32>()
                    .abs()
            };
            assert_eq!(magnitude(4) > magnitude(2), formant > 0);
            assert!(magnitude(3) > magnitude(5));
            // Windowed gains can create hop-rate sidebands, so measure the
            // period and the spurious tones separately.
            let mismatch = |lag: usize| {
                out[lag..]
                    .iter()
                    .zip(&out[..HOP - lag])
                    .map(|(a, b)| (a - b).powi(2))
                    .sum::<f32>()
                    / (HOP - lag) as f32
            };
            assert!((200..280).all(|lag| lag == 240 || mismatch(lag) > mismatch(240)));
            let mut spectrum = out.map(|x| Complex32::new(x, 0.));
            FftPlanner::new()
                .plan_fft_forward(HOP)
                .process(&mut spectrum);
            let peak = spectrum[6].norm();
            for (i, bin) in spectrum[..=HOP / 2].iter().enumerate() {
                if !matches!(i, 4 | 6 | 8) {
                    assert!(bin.norm() < peak * gain(-44.));
                }
            }
        }
    }
    #[test]
    fn sibilance_control_preserves_low_tones_and_releases() {
        let mut strip = Strip::default();
        let mut y = [0.; HOP];
        let c = Shape {
            deess: 100,
            ..Shape::default()
        };
        let tone = |hz: f32| {
            std::array::from_fn(|i| 0.1 * (std::f32::consts::TAU * i as f32 * hz / 48000.).sin())
        };
        let power = |a: &[f32; HOP]| a.iter().map(|v| v * v).sum::<f32>();
        let low = tone(200.);
        let high = tone(7000.);
        for _ in 0..8 {
            strip.process(&low, &mut y, c);
        }
        assert_eq!(low, y);
        for _ in 0..8 {
            strip.process(&high, &mut y, c);
        }
        assert!(power(&y) < 0.24 * power(&high));
        for _ in 0..8 {
            strip.process(&low, &mut y, c);
        }
        assert!((power(&y) / power(&low) - 1.).abs() < 0.001);
    }
    #[test]
    fn consistent_snapshot_and_legacy_audio() {
        let mut strip = Strip::default();
        let mut old = Brighter::default();
        let (mut a, mut b) = ([0.; HOP], [0.; HOP]);
        for i in 0..150 {
            let x = std::array::from_fn(|k| ((i * HOP + k) as f32 * 0.019).sin());
            let n = [0, 5, 25, 30, 0][i / 30];
            let c = Shape::linked(n);
            strip.process(&x, &mut a, c);
            old.process(&x, &mut b, n);
            assert_eq!(a, b);
        }
    }
    #[test]
    fn signed_controls_and_fast_reversals() {
        let mut strip = Strip::default();
        let x = std::array::from_fn(|i| (i as f32 * 0.025).sin());
        let mut y = [0.; HOP];
        for i in 0..500 {
            let pitch = [-30, 30, 0, -15][i / 17 % 4];
            let c = Shape::from_values([pitch, -pitch, 6, -6, 100, 100, 12, -6]);
            assert_eq!(Shape::unpack(c.pack()), c);
            strip.process(&x, &mut y, c);
            assert!(y.iter().all(|s| s.abs() <= gain(-6.)));
        }
        for _ in 0..3 {
            strip.process(&x, &mut y, Shape::default());
        }
        assert_eq!(x, y);
    }
}
