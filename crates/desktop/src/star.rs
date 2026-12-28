//! The round window. Everything drawn inside comes from the sound that is
//! being sent: radius is momentary amplitude, angle is momentary phase.
//! The kept sound draws the line, the removed sound the scattered dots.
use crate::trail::{self, Trail};
use serde::{Deserialize, Serialize};
use std::f32::consts::TAU;
use unuit::Bounds;
use unuit_shell::canvas::{Canvas, PolyPoint, mix_rgb};

pub const WIDTH: f32 = 332.;
pub const HEIGHT: f32 = 316.;
const R: f32 = 132.;
/// Trace length, one point per three samples: 30 ms.
const POINTS: usize = 480;
const STEP: usize = 3;
/// Half length of the quadrature filter, in points.
const HALF: usize = 31;
const NEED: usize = (POINTS + 2 * HALF) * STEP;
/// The note search looks further back than the trace.
const KEEP: usize = 2048;

pub mod color {
    pub use un_artdesign_theme::denoise::{EDGE, GLOW, GOLD, NIGHT, QUIET, TEXT, WARN};
    pub const KEPT: u32 = 0x89e6ff;
    /// Another voice than the user's own.
    pub const OTHER: u32 = 0xc5acff;
    pub const REMOVED: u32 = 0xf08cc8;
}
use crate::words::tr;
use color::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    #[default]
    Rich,
    Middle,
    Simple,
    /// Still picture, no audio is requested.
    Off,
}
impl Tier {
    pub fn name(self) -> &'static str {
        match self {
            Self::Rich => tr("リッチ", "Rich"),
            Self::Middle => tr("ミドル", "Mid"),
            Self::Simple => tr("シンプル", "Simple"),
            Self::Off => tr("OFF", "off"),
        }
    }
    #[cfg(test)]
    pub fn next(self) -> Self {
        match self {
            Self::Rich => Self::Middle,
            Self::Middle => Self::Simple,
            Self::Simple => Self::Off,
            Self::Off => Self::Rich,
        }
    }
}

/// Recent sound and its display gain.
pub struct Trace {
    kept: Vec<f32>,
    removed: Vec<f32>,
    /// Slowly falling peak of the input. Quiet rooms are not blown up.
    peak: f32,
    quadrature: [f32; 2 * HALF + 1],
}
const FLOOR: f32 = 0.03;
impl Default for Trace {
    fn default() -> Self {
        let pi = TAU / 2.;
        Self {
            kept: Vec::new(),
            removed: Vec::new(),
            peak: FLOOR,
            quadrature: std::array::from_fn(|i| {
                let k = i as f32 - HALF as f32;
                if (i + HALF).is_multiple_of(2) {
                    return 0.;
                }
                2. / (pi * k) * (0.54 + 0.46 * (pi * k / HALF as f32).cos())
            }),
        }
    }
}
impl Trace {
    pub fn is_empty(&self) -> bool {
        self.kept.is_empty()
    }
    /// Too quiet to move anything by a visible amount.
    pub fn is_still(&self) -> bool {
        let top = |v: &[f32]| v.iter().fold(0f32, |m, x| m.max(x.abs()));
        top(&self.kept).max(top(&self.removed)) * R < 0.3 * self.peak
    }
    pub fn clear(&mut self) {
        self.kept.clear();
        self.removed.clear();
        self.peak = FLOOR;
    }
    pub fn push(&mut self, samples: &[(f32, f32)]) {
        let top = samples.iter().fold(0f32, |m, (x, _)| m.max(x.abs()));
        // Halves in about three seconds.
        let fall = 0.5f32.powf(samples.len() as f32 / 144_000.);
        self.peak = (self.peak * fall).max(top).max(FLOOR);
        for &(input, sent) in samples {
            self.kept.push(sent);
            self.removed.push(input - sent);
        }
        for v in [&mut self.kept, &mut self.removed] {
            v.drain(..v.len().saturating_sub(KEEP));
        }
    }
    /// Position in the unit disc of point `k`, oldest first.
    fn at(&self, s: &[f32], k: usize) -> [f32; 2] {
        let s = &s[s.len() - NEED + k * STEP..];
        let x = s[HALF * STEP] / self.peak;
        let y = self
            .quadrature
            .iter()
            .enumerate()
            .map(|(i, h)| h * s[i * STEP])
            .sum::<f32>()
            / self.peak;
        let r = x.hypot(y).max(1.);
        [x / r, y / r]
    }
    /// Pitch class of a clearly periodic kept sound, 0 = C.
    fn note(&self) -> Option<usize> {
        const DOWN: usize = 4;
        const LAGS: usize = 170;
        let tail = &self.kept[self.kept.len().checked_sub(KEEP)?..];
        let v: Vec<f32> = tail
            .as_chunks::<DOWN>()
            .0
            .iter()
            .map(|c| c.iter().sum::<f32>())
            .collect();
        let n = v.len() - LAGS - 1;
        let fit = |lag: usize| {
            let (mut cross, mut power) = (0., 1e-9);
            for (a, b) in v[..n].iter().zip(&v[lag..]) {
                cross += a * b;
                power += (a * a + b * b) / 2.;
            }
            (cross / power, power / n as f32)
        };
        if fit(0).1.sqrt() < 0.01 * DOWN as f32 {
            return None;
        }
        // 70 to 400 Hz. The shortest strong lag avoids an octave too low.
        let scores: Vec<f32> = (30..LAGS).map(|l| fit(l).0).collect();
        let best = scores.iter().copied().fold(0f32, f32::max);
        if best < 0.7 {
            return None;
        }
        let i = (1..scores.len() - 1).find(|&i| {
            scores[i] > best * 0.92 && scores[i] >= scores[i - 1] && scores[i] >= scores[i + 1]
        })?;
        // Refine between lags with a parabola.
        let [a, b, c] = [scores[i - 1], scores[i], scores[i + 1]];
        let bend = a - 2. * b + c;
        let shift = if bend < 0. { 0.5 * (a - c) / bend } else { 0. };
        let hz = 48000. / DOWN as f32 / (30. + i as f32 + shift);
        let note = (12. * (hz / 440.).log2()).round() as i32 + 69;
        Some(note.rem_euclid(12) as usize)
    }
}

fn polar(cx: f32, cy: f32, r: f32, a: f32) -> [f32; 2] {
    [cx + r * a.cos(), cy + r * a.sin()]
}
fn jewel(cx: f32, cy: f32, i: usize) -> [f32; 2] {
    polar(cx, cy, R + 13., i as f32 * TAU / 12. - TAU / 4.)
}
pub fn star(c: &mut Canvas<'_>, [x, y]: [f32; 2], r: f32, ink: u32) {
    let v: [[f32; 2]; 8] = std::array::from_fn(|i| {
        let d = if i % 2 == 1 { r * 0.2 } else { r };
        polar(x, y, d, i as f32 * TAU / 8. - TAU / 4.)
    });
    c.polygon_alpha(&v, ink, 1.);
}
/// Brushed gold along the diagonal.
fn metal(cx: f32, cy: f32, [x, y]: [f32; 2]) -> u32 {
    const M: [u32; 7] = [
        0x8e5526, 0xffe7a2, 0xb57033, 0xfff0b8, 0xe5a056, 0x8a4e27, 0xffd789,
    ];
    let u = (((x - cx + y - cy) / (R * 2.) + 1.) / 2.).clamp(0., 0.9999) * 6.;
    let i = u as usize;
    mix_rgb(M[i], M[i + 1], u.fract())
}
fn ring(c: &mut Canvas<'_>, cx: f32, cy: f32, r: f32, width: f32) {
    let v: Vec<_> = (0..180)
        .map(|i| {
            let [x, y] = polar(cx, cy, r, i as f32 * TAU / 180.);
            let color = metal(cx, cy, [x, y]);
            PolyPoint {
                x,
                y,
                color,
                alpha: 1.,
            }
        })
        .collect();
    c.polyline_alpha(&v, width, true);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Light {
    /// Sound may flow.
    Open,
    /// Eclipse: the user muted the sound.
    Muted,
    /// Nothing is running.
    Dark,
}

/// The night behind everything. `b` is the main column; its light also reaches a column beside it.
pub fn night(c: &mut Canvas<'_>, b: Bounds, tier: Tier) {
    let a = match tier {
        Tier::Rich => 0.6,
        Tier::Middle => 0.28,
        _ => return,
    };
    for (x, y, color) in [
        (35., 80., 0x183f68),
        (b.w - 12., 248., 0x472d66),
        (60., b.h, 0x492a37),
    ] {
        if y == b.h && tier == Tier::Middle {
            continue;
        }
        c.radial_gradient(b.x + x, b.y + y, 330., 330., color, a, color, 0.);
    }
}
/// Under the title bar.
pub fn edge(c: &mut Canvas<'_>, b: Bounds) {
    let (l, r, y) = (b.x + 20., b.right() - 20., b.y + 0.5);
    c.line(l, y, r, y, 1., GOLD, 0.55);
}

/// The round window without its voice. It never moves, so it is drawn once and kept.
pub fn still(c: &mut Canvas<'_>, b: Bounds, light: Light, tier: Tier) {
    let plain = matches!(tier, Tier::Simple | Tier::Off);
    let (cx, cy) = (b.x + b.w / 2., b.y + b.h / 2.);
    if tier == Tier::Rich {
        c.radial_gradient(cx, cy, R + 26., R + 26., 0x1f3668, 1., 0x1f3668, 0.);
    }
    c.circle(cx, cy, R, 0x070b1e, 1., 0.);
    if !plain {
        c.radial_gradient(cx, cy, R, R, 0x142a63, 1., 0x070b1e, 1.);
        let count = if tier == Tier::Rich { 120 } else { 40 };
        for i in 0..count {
            let d = (R - 8.) * (i as f32 / count as f32).sqrt();
            let [x, y] = polar(cx, cy, d, i as f32 * 2.4);
            c.circle(x, y, 0.35 + (i % 5) as f32 * 0.14, 0xfff2d6, 0.3, 0.);
        }
    }
    for k in [0.33, 0.66] {
        c.circle(cx, cy, R * k, 0xccc1ee, 0.19, 0.7);
    }
    if light == Light::Muted {
        if !plain {
            // Cache the corona with the bezel. No animated signal while muted.
            let rim = R * 0.8;
            for i in 0..18 {
                let t = i as f32 / 18.;
                c.circle(
                    cx,
                    cy,
                    rim + 1. + i as f32,
                    0xffb54c,
                    0.42 * (1. - t).powi(3),
                    1.6,
                );
            }
            if tier == Tier::Rich {
                for i in 0..80 {
                    let angle = TAU * i as f32 / 80.;
                    let [x, y] = polar(cx, cy, rim, angle);
                    let length = 5. + 9. * (angle * 3.).sin().abs().powi(6);
                    c.radial_gradient(x, y, length, length, 0xffae4d, 0.26, 0xe98f30, 0.);
                }
            }
        }
        c.circle(cx, cy, R * 0.8, 0x05060d, 1., 0.);
        c.circle(cx, cy, R * 0.8 + 1., GOLD, 1., 2.);
        if tier == Tier::Rich {
            let [x, y] = polar(cx, cy, R * 0.8 + 1., -TAU * 0.345);
            c.radial_gradient(x, y, 23., 23., 0xffdf8a, 1., 0xffbe51, 0.);
            star(c, [x, y], 14., 0xfff8d2);
            c.circle(x, y, 3., 0xfffbea, 1., 0.);
        }
    }
    if tier == Tier::Rich {
        ring(c, cx, cy, R + 5., 4.);
        c.circle(cx, cy, R - 6., 0x9dbbf3, 0.36, 0.7);
        c.circle(cx, cy, R + 9., 0xffcf80, 0.46, 0.8);
        for i in 0..4 {
            let p = polar(cx, cy, R + 13., (i as f32 + 0.5) * TAU / 4.);
            star(c, p, 5., 0xffebad);
        }
        for i in 0..120 {
            let a = TAU * i as f32 / 120.;
            let q = |r: f32, d: f32| polar(cx, cy, r, a + TAU * d / 120.);
            let teeth = [
                q(R + 4., -0.3),
                q(R - 2.5, -0.2),
                q(R - 2.5, 0.2),
                q(R + 4., 0.3),
            ];
            c.polygon_alpha(&teeth, metal(cx, cy, q(R, 0.)), 1.);
        }
        ring(c, cx, cy, R + 19., 2.2);
    } else if tier == Tier::Middle {
        c.circle(cx, cy, R, GOLD, 1., 1.6);
    } else {
        c.circle(cx, cy, R, EDGE, 0.5, 1.);
    }
    for i in 0..12 {
        let [x, y] = jewel(cx, cy, i);
        match tier {
            Tier::Rich => {
                c.circle(x, y, 3.2, 0xffe7a2, 1., 0.);
                c.circle(x, y, 2.2, 0x33508f, 1., 0.);
                c.circle(x - 0.6, y - 0.8, 0.85, 0xb4f4ff, 0.96, 0.);
            }
            Tier::Middle => c.circle(x, y, 3.2, EDGE, 0.4, 0.),
            _ => c.circle(x, y, 1.6, EDGE, 0.4, 0.),
        }
    }
}

/// A thin arc outside the ring, as long as the share of the replay that is remembered.
pub fn memory(c: &mut Canvas<'_>, b: Bounds, share: f32) {
    let (cx, cy) = (b.x + b.w / 2., b.y + b.h / 2.);
    let steps = (share.clamp(0., 1.) * 180.) as usize;
    let v: Vec<_> = (0..=steps)
        .map(|i| {
            let [x, y] = polar(cx, cy, R + 23.5, i as f32 * TAU / 180. - TAU / 4.);
            PolyPoint {
                x,
                y,
                color: KEPT,
                alpha: 0.75,
            }
        })
        .collect();
    if steps > 0 {
        c.polyline_alpha(&v, 1.4, false);
    }
}

/// The voices of the others: a small moon at the lower right. `level` is from 0 to 1.
pub fn moon(c: &mut Canvas<'_>, b: Bounds, level: f32) {
    let (cx, cy) = (b.x + b.w / 2., b.y + b.h / 2.);
    let [x, y] = polar(cx, cy, R * 0.78, TAU / 8.);
    if level > 0. {
        let r = 15. + 15. * level;
        c.radial_gradient(x, y, r, r, 0xfff1c2, 0.7, GLOW, 0.);
    }
    c.circle(x, y, 12., NIGHT, 1., 0.);
    c.circle(x, y, 9., 0xfff1c2, 0.25 + 0.75 * level, 0.);
    c.circle(x, y, 12., GOLD, 1., 1.4);
}

/// The mouth that an avatar gets, at the lower left, across from the moon.
pub fn lips(c: &mut Canvas<'_>, b: Bounds, vowels: &[f32; 5]) {
    let (cx, cy) = (b.x + b.w / 2., b.y + b.h / 2.);
    let [x, y] = polar(cx, cy, R * 0.78, TAU * 3. / 8.);
    c.circle(x, y, 15., NIGHT, 1., 0.);
    c.circle(x, y, 15., GOLD, 1., 1.4);
    mouth(c, [x, y], 9., vowels, KEPT);
}
/// A mouth for the vowels A, I, U, E, O. `half` is half its width at rest.
pub fn mouth(c: &mut Canvas<'_>, [x, y]: [f32; 2], half: f32, vowels: &[f32; 5], ink: u32) {
    let sum = |by: [f32; 5]| vowels.iter().zip(by).map(|(v, k)| v * k).sum::<f32>();
    let wide = half * (1. + sum([-0.15, 0.3, -0.7, 0.15, -0.5])).clamp(0.4, 1.3);
    let high = half * sum([1.2, 0.3, 0.4, 0.6, 0.9]).clamp(0.02, 1.);
    const N: usize = 32;
    let shape: [[f32; 2]; N] = std::array::from_fn(|i| {
        let (sin, cos) = (TAU * i as f32 / N as f32).sin_cos();
        // The corners stay narrow, as those of lips do.
        [x + wide * cos, y + high * sin * sin.abs().sqrt()]
    });
    c.polygon_alpha(&shape, ink, 0.22);
    for (i, [ax, ay]) in shape.iter().enumerate() {
        let [bx, by] = shape[(i + 1) % N];
        c.line(*ax, *ay, bx, by, (half / 14.).max(1.4), ink, 1.);
    }
}

/// The moving part, over the backdrop. `removed`: the dots mean something.
pub fn live(
    c: &mut Canvas<'_>,
    b: Bounds,
    t: &Trace,
    trail: &mut Trail,
    tier: Tier,
    removed: bool,
    ink: u32,
) {
    if t.kept.len() < NEED || tier == Tier::Off {
        return;
    }
    let (cx, cy) = (b.x + b.w / 2., b.y + b.h / 2.);
    let reach = R - 6.;
    let place = |[x, y]: [f32; 2]| [cx + x * reach, cy - y * reach];
    const DOTS: usize = 150;
    for i in 0..if removed { DOTS } else { 0 } {
        let [x, y] = place(t.at(&t.removed, i * POINTS / DOTS));
        let age = i as f32 / DOTS as f32;
        c.circle(x, y, 1., REMOVED, 0.25 + 0.6 * age, 0.);
    }
    let line: Vec<_> = (0..POINTS)
        .map(|k| {
            let [x, y] = place(t.at(&t.kept, k));
            [x, y, (k as f32 / (POINTS - 1) as f32).powf(1.6)]
        })
        .collect();
    let style = trail::Style {
        color: ink,
        thickness: 1.5,
        // The newest quarter shines.
        glow: (tier == Tier::Rich).then_some((POINTS * 3 / 4 - 1, 4., 0.6)),
    };
    trail.draw(c, &line, &style);
    let [x, y, _] = line[POINTS - 1];
    let tip = [x, y];
    let note = t.note().map(|i| jewel(cx, cy, i));
    for (at, size) in [(Some(tip), 11.), (note, 10.)] {
        let Some(at) = at else { continue };
        if tier == Tier::Rich {
            c.glow_disc_additive(at[0], at[1], size + 6., GLOW, 0.8);
        }
        if tier == Tier::Simple {
            c.circle(at[0], at[1], 3., GOLD, 1., 0.);
        } else {
            star(c, at, size, if size > 10. { 0xfff1c2 } else { GOLD });
        }
    }
}

/// The notes of a tune in the order in which they were sung, along the twelve jewels.
pub fn melody(c: &mut Canvas<'_>, b: Bounds, names: &[usize]) {
    let (cx, cy) = (b.x + b.w / 2., b.y + b.h / 2.);
    let points: Vec<_> = names.iter().map(|&i| jewel(cx, cy, i)).collect();
    for (i, w) in points.windows(2).enumerate() {
        let new = (i + 2) as f32 / points.len() as f32;
        let ([x, y], [to_x, to_y]) = (w[0], w[1]);
        c.line(x, y, to_x, to_y, 1.2, GOLD, 0.15 + 0.5 * new * new);
    }
    for &[x, y] in &points {
        c.circle(x, y, 3.6, GOLD, 1., 0.);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unuit_shell::canvas::Fonts;
    fn tone(hz: f32, level: f32, n: usize) -> Vec<(f32, f32)> {
        (0..n)
            .map(|i| {
                let x = level * (TAU * hz * i as f32 / 48000.).sin();
                (x, x)
            })
            .collect()
    }
    #[test]
    fn a_tone_draws_a_circle_and_lights_its_note() {
        // The note search covers the usual range of speaking voices.
        for (hz, note) in [(110., 9), (130.81, 0), (220., 9), (246.94, 11), (349.23, 5)] {
            let mut t = Trace::default();
            t.push(&tone(hz, 0.5, 6000));
            assert_eq!(t.note(), Some(note), "{hz}");
        }
        let mut t = Trace::default();
        t.push(&tone(1000., 0.5, 6000));
        for k in (0..POINTS).step_by(17) {
            let [x, y] = t.at(&t.kept, k);
            assert!((x.hypot(y) - 1.).abs() < 0.06, "{}", x.hypot(y));
            assert_eq!(t.at(&t.removed, k), [0., 0.]);
        }
    }
    #[test]
    fn silence_stays_small_and_loud_sound_stays_inside() {
        let mut t = Trace::default();
        t.push(&tone(200., 0.001, 6000));
        assert_eq!(t.note(), None);
        assert!(t.at(&t.kept, 100)[0].abs() < 0.05);
        let mut square = tone(200., 1., 6000);
        square.iter_mut().for_each(|x| x.1 = x.1.signum());
        t.push(&square);
        for k in 0..POINTS {
            let [x, y] = t.at(&t.kept, k);
            assert!(x.hypot(y) <= 1.0001);
        }
    }
    #[test]
    fn every_tier_draws_at_every_scale() {
        let mut t = Trace::default();
        t.push(&tone(200., 0.5, 6000));
        for scale in [1., 1.5, 2.] {
            for tier in [Tier::Rich, Tier::Middle, Tier::Simple, Tier::Off] {
                let w = (WIDTH * scale) as usize;
                let mut px = vec![0; w * (HEIGHT * scale) as usize];
                let mut fonts = Fonts::empty();
                let mut c = Canvas::new(&mut px, w, scale, &mut fonts).unwrap();
                let all = unuit::area(0., 0., WIDTH, HEIGHT);
                night(&mut c, all, tier);
                still(&mut c, all, Light::Open, tier);
                let before = c.pixels().0.to_vec();
                live(&mut c, all, &t, &mut Trail::default(), tier, true, KEPT);
                assert_eq!(c.pixels().0 != before, tier != Tier::Off);
            }
        }
    }
}
