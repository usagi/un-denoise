//! Buttons, switches, lists and text in the look of this window.
use crate::star::{self, Tier, color::*};
use unuit::{Bounds, area};
use unuit_shell::{
    Frame,
    canvas::{Align, Surface, TextStyle},
};

pub use un_artdesign_theme::denoise::{BORDER, FACE};
use un_artdesign_theme::denoise::{CHOSEN, DARK, FAINT, FOCUS};

#[test]
fn release_palette_preserves_controls_and_signal_classification() {
    assert_eq!(
        [FACE, BORDER, FAINT, FOCUS, CHOSEN, DARK],
        [0x121a2e, 0x4b5d80, 0x7a85a3, 0xc5acff, 0x2a3560, 0x1d1216]
    );
    assert_eq!(
        [NIGHT, GOLD, TEXT, QUIET, EDGE, GLOW, WARN],
        [
            0x0b1020, 0xffcf39, 0xfff6e7, 0xc1c5db, 0x829ec9, 0xf2b54d, 0xffb59e
        ]
    );
    assert_eq!([KEPT, OTHER, REMOVED], [0x89e6ff, 0xc5acff, 0xf08cc8]);
}

const ROUND: f32 = 13.;
pub const LOW: f32 = 38.;
pub const HIGH: f32 = 46.;
pub const GAP: f32 = 8.;
/// Height of a row in a list.
pub const ROW: f32 = 36.;

pub fn has<A>(f: &mut Frame<'_, A>, b: Bounds, text: &str, style: &TextStyle, ink: u32) -> f32 {
    #[cfg(test)]
    tests::check(f, b, text, style);
    let drawn = f.canvas.styled_text(b, text, style, ink);
    debug_assert!(drawn.is_ok(), "{text}: {drawn:?}");
    drawn.unwrap_or(0.)
}
/// One line, in the middle of the height of `b`.
pub fn line<A>(f: &mut Frame<'_, A>, b: Bounds, text: &str, size: f32, ink: u32, align: Align) {
    let style = TextStyle::new(size).align(align).valign(Align::Center);
    has(f, b, text, &style, ink);
}
/// Wrapped text from the top of `b`. Returns its height.
pub fn prose<A>(f: &mut Frame<'_, A>, b: Bounds, text: &str) -> f32 {
    let style = TextStyle::new(13.).line_height(20.).lines(usize::MAX);
    has(f, b, text, &style, QUIET)
}
/// Equal parts of a width.
pub fn parts<const N: usize>(b: Bounds) -> [Bounds; N] {
    let w = (b.w - GAP * (N - 1) as f32) / N as f32;
    std::array::from_fn(|i| b.local(i as f32 * (w + GAP), 0., w, b.h))
}

pub(crate) fn around<A: Copy + PartialEq>(f: &mut Frame<'_, A>, act: A, b: Bounds, round: f32) {
    if f.focused(act) {
        let ring = area(b.x - 4., b.y - 4., b.w + 8., b.h + 8.);
        f.canvas.rect(ring, round + 4., FOCUS, 2.);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Mute,
    Stop,
    Quiet,
    Selected,
    Plain,
    /// The one step that matters most now.
    Gold,
}
impl Tier {
    fn raised(self) -> bool {
        matches!(self, Self::Rich | Self::Middle)
    }
    pub fn button<A: Copy + PartialEq>(
        self,
        f: &mut Frame<'_, A>,
        act: A,
        b: Bounds,
        label: &str,
        look: Look,
        on: bool,
    ) {
        let (hot, down) = (on && f.hot(act), on && f.down(act));
        let gold = on && look == Look::Gold;
        let moon = on && look == Look::Mute;
        let chosen = on && look == Look::Selected;
        let rich = self == Self::Rich;

        let radius = if moon || gold { b.h * 0.5 } else { 10. };
        let ink = match look {
            _ if !on => FAINT,
            Look::Gold => DARK,
            Look::Mute => 0xffedc5,
            Look::Stop => WARN,
            Look::Quiet => 0xbcecff,
            Look::Selected => 0xc0f4ff,
            _ => TEXT,
        };
        let (top, base, edge) = if gold {
            (0xffeeb3, 0xe89a32, 0xffd477)
        } else if moon {
            (0x323653, 0x14152c, 0xe5b965)
        } else if chosen {
            (0x214563, 0x102239, 0x78cce8)
        } else if look == Look::Quiet {
            (0x253f59, 0x12223a, 0x598aa8)
        } else {
            (0x2b3957, 0x101629, 0x627da1)
        };
        let size = match look {
            Look::Mute => 16.,
            Look::Quiet => 12.,
            _ => 14.,
        };
        let c = &mut f.canvas;
        if self.raised() && on {
            c.rect_alpha(b.local(0., 1.5, b.w, b.h), radius, 0x020415, 0.82, 0.);
            c.rect_gradient(b, radius, top, base, 90., 1.);
            if rich && !down {
                let inset = b.local(2., 2., b.w - 4., b.h - 4.);
                c.rect_alpha(
                    inset,
                    radius - 2.,
                    if gold { 0x784017 } else { 0x050919 },
                    0.64,
                    1.,
                );
                c.line(
                    b.x + radius,
                    b.y + 3.,
                    b.right() - radius,
                    b.y + 3.,
                    1.,
                    0xfff6dc,
                    if gold { 0.64 } else { 0.18 },
                );
            }
        } else {
            c.rect(
                b,
                radius,
                if gold {
                    GLOW
                } else if chosen {
                    0x183950
                } else {
                    FACE
                },
                0.,
            );
        }
        c.rect_alpha(
            b,
            radius,
            if hot { TEXT } else { edge },
            if on { 1. } else { 0.42 },
            1.,
        );
        if down {
            c.rect_alpha(b, radius, 0, 0.24, 0.);
        } else if hot {
            c.rect_alpha(b, radius, 0xffffff, 0.085, 0.);
        }
        if (moon || gold) && self.raised() && b.w > 290. {
            // Leave the label clear in both languages and at every DPI.
            let width = c
                .text_extent(label, &TextStyle::new(size), 1e4)
                .map_or(b.w, |v| v.0);
            let arm = ((b.w - width) * 0.5 - 39.).min(44.);
            let y = b.y + b.h / 2.;
            for side in [-1., 1.] {
                if arm < 5. {
                    break;
                }
                let x = b.x + b.w / 2. + side * (b.w / 2. - 25.);
                let metal = if gold { 0x693c11 } else { 0xffd485 };
                c.circle(x, y, 7., metal, 0.96, 1.2);
                if moon {
                    c.circle(x + 2., y - 1., 5., metal, 0.92, 0.);
                }
                if rich {
                    c.circle(x, y, 10., metal, 0.42, 0.7);
                    if arm > 17. {
                        c.line(x - side * 10., y, x - side * arm, y, 0.8, metal, 0.6);
                        star::star(c, [x - side * arm, y], 3.5, metal);
                    }
                }
            }
        }
        let inner = b.local(6., 0., b.w - 12., b.h);
        line(f, inner, label, size, ink, Align::Center);
        if on {
            f.press(act, b);
            around(f, act, b, radius);
        }
    }
}
pub const SWITCH: [f32; 2] = [44., 40.];
impl Tier {
    /// The knob tells the state by its place.
    pub fn switch<A: Copy + PartialEq>(
        self,
        f: &mut Frame<'_, A>,
        act: A,
        [x, y]: [f32; 2],
        on: bool,
    ) {
        let all = area(x, y, SWITCH[0], SWITCH[1]);
        let track = all.local(3., 10., 38., 20.);
        let hot = f.hot(act);
        let c = &mut f.canvas;
        let tint = if on { KEPT } else { 0x8396bb };
        let (cx, cy) = (track.x + if on { 28. } else { 10. }, y + 20.);
        if self.raised() {
            c.rect_gradient(
                track,
                10.,
                0x060914,
                if on { 0x14425c } else { 0x20253a },
                90.,
                1.,
            );
            c.line(
                track.x + 10.,
                cy + 8.,
                track.x + 28.,
                cy + 8.,
                0.8,
                tint,
                0.32,
            );
        } else {
            c.rect(track, 10., if on { 0x184560 } else { 0x0d1426 }, 0.);
        }
        if self == Tier::Rich {
            c.circle(cx, cy, 8., tint, 0.5, 0.75);
            c.circle(cx, cy, 6.3, if on { 0xffdfa0 } else { QUIET }, 1., 0.);
            if !on {
                c.circle(cx + 2., cy - 1., 5.8, 0x141a2f, 1., 0.);
            }
            if on {
                star::star(c, [track.x + 10., cy], 4., KEPT);
            }
        } else {
            c.circle(
                cx,
                cy,
                6.,
                if on { KEPT } else { QUIET },
                1.,
                if on { 0. } else { 1.5 },
            );
            if self == Tier::Middle && on {
                c.line(cx, cy - 3., cx, cy + 3., 1.5, NIGHT, 1.);
            }
        }
        c.rect(track, 10., if hot { TEXT } else { tint }, 1.);
        f.press(act, all);
        around(f, act, track, 10.);
    }

    /// `share` is from 0 to 1. `steps` marks the places where the handle can rest.
    pub fn slider<A: Copy + PartialEq>(
        self,
        f: &mut Frame<'_, A>,
        act: A,
        b: Bounds,
        share: f32,
        steps: usize,
    ) {
        let y = b.y + b.h / 2.;
        let x = b.x + b.w * share;
        f.canvas.rect(area(b.x, y - 2., b.w, 4.), 2., 0x2b3757, 0.);
        f.canvas.rect(area(b.x, y - 2., x - b.x, 4.), 2., GLOW, 0.);
        for i in 0..=steps {
            let x = b.x + b.w * i as f32 / steps as f32;
            f.canvas.circle(x, y + 13., 1.3, EDGE, 0.8, 0.);
        }
        let held = f.down(act) || f.hot(act);
        f.canvas
            .circle(x, y, if held { 9. } else { 8. }, GLOW, 1., 0.);
        f.canvas.circle(x, y, 3., DARK, 1., 0.);
        if self.raised() {
            f.canvas.circle(x, y, 10., GLOW, 0.7, 1.);
        }
        if self == Tier::Rich {
            star::star(&mut f.canvas, [x, y], 4., TEXT);
        }
        f.slider(act, b);
        around(f, act, area(x - 9., y - 9., 18., 18.), 9.);
    }
}
pub struct Line {
    pub text: String,
    pub quiet: bool,
}
impl Tier {
    /// A list where Tab stops once and the arrow keys choose. `aside` stays free at the right of each row.
    #[allow(clippy::too_many_arguments)]
    pub fn list<A: Copy + PartialEq>(
        self,
        f: &mut Frame<'_, A>,
        region: A,
        b: Bounds,
        rows: &[Line],
        chosen: Option<usize>,
        act: impl Fn(usize) -> A,
        aside: f32,
    ) {
        if self.raised() {
            f.canvas.rect_gradient(b, ROUND, 0x151f35, NIGHT, 90., 1.);
        } else {
            f.canvas.rect(b, ROUND, FACE, 0.);
        }
        let inside = b.local(3., 3., b.w - 6., b.h - 6.);
        f.scroll(region, inside, |f, top| {
            for (i, row) in rows.iter().enumerate() {
                let r = area(inside.x, top + i as f32 * ROW, inside.w, ROW);
                let is = chosen == Some(i);
                if r.bottom() > inside.y && r.y < inside.bottom() {
                    if is {
                        if self.raised() {
                            f.canvas
                                .rect_gradient(r, ROUND - 3., 0x223e58, 0x151f39, 0., 1.);
                            star::star(
                                &mut f.canvas,
                                [r.x + 5., r.y + ROW / 2.],
                                if self == Tier::Rich { 4. } else { 2. },
                                KEPT,
                            );
                        } else {
                            f.canvas.rect(r, ROUND - 3., CHOSEN, 0.);
                        }
                        f.canvas.rect(r, ROUND - 3., EDGE, 1.);
                        line(f, r.local(10., 0., 14., ROW), "✓", 13., TEXT, Align::Start);
                    } else if f.hot(act(i)) {
                        f.canvas.rect_alpha(r, ROUND - 3., 0xffffff, 0.06, 0.);
                    }
                    let style = TextStyle::new(14.)
                        .valign(Align::Center)
                        .cut(unuit_shell::canvas::Cut::Middle);
                    let ink = if row.quiet { FAINT } else { TEXT };
                    let label = r.local(28., 0., r.w - 36. - aside, ROW);
                    has(f, label, &row.text, &style, ink);
                }
                let hit = r.local(0., 0., r.w - aside, ROW);
                if is || (chosen.is_none() && i == 0) {
                    f.press(act(i), hit);
                } else {
                    f.backdrop(act(i), hit);
                }
                if f.focused(act(i)) {
                    f.canvas.rect(r, ROUND - 3., FOCUS, 2.);
                }
            }
            rows.len() as f32 * ROW
        });
        let track = area(b.right() - 6., inside.y + 4., 3., inside.h - 8.);
        if let Some(thumb) = f.scrolled(region).thumb(track) {
            f.canvas.rect(thumb, 1.5, EDGE, 0.);
        }
        f.canvas.rect(b, ROUND, BORDER, 1.);
    }
}
#[cfg(test)]
pub mod tests {
    use super::*;
    use std::cell::RefCell;
    thread_local! {
        static CUT: RefCell<Vec<String>> = const { RefCell::new(vec![]) };
    }
    /// Notes every text that its place cannot hold.
    pub fn check<A>(f: &mut Frame<'_, A>, b: Bounds, text: &str, style: &TextStyle) {
        let wraps = style.lines != 1;
        let (w, h) = f
            .canvas
            .text_extent(text, style, if wraps { b.w } else { 1e4 })
            .unwrap();
        if w > b.w + 0.5 || wraps && h > b.h + 0.5 {
            let note = format!("{text}: {w:.0} x {h:.0} in {:.0} x {:.0}", b.w, b.h);
            CUT.with_borrow_mut(|c| {
                if !c.contains(&note) {
                    c.push(note)
                }
            });
        }
    }
    pub fn cut() -> Vec<String> {
        CUT.take()
    }
}
