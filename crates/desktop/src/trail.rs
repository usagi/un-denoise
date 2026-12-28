//! The voice as one long line that crosses itself many times.
//!
//! The general line of UN-UIT 3.1 looks at every pixel of the area for each call. Here only the pixels
//! beside the line are touched, and glow and line go on in one pass, which takes a fraction of the time.
use unuit_shell::canvas::Canvas;

/// Place in logical units, and how strong the line is there, 0 to 1.
pub type Point = [f32; 3];

pub struct Style {
    pub color: u32,
    pub thickness: f32,
    /// Radius and strength of the light around the points from this index on.
    pub glow: Option<(usize, f32, f32)>,
}

/// Room for the next picture, kept so that a picture allocates nothing.
#[derive(Default)]
pub struct Trail {
    line: Layer,
    glow: Layer,
}

/// Strength per pixel. Where the line crosses itself the stronger part counts, so an old dim turn
/// never hides a new bright one and joints are not drawn twice.
#[derive(Default)]
struct Layer {
    width: usize,
    cells: Vec<f32>,
    /// Touched part of each row. Everything outside is zero.
    spans: Vec<[usize; 2]>,
}

impl Layer {
    fn fit(&mut self, width: usize, height: usize) {
        if self.width != width || self.spans.len() != height {
            self.width = width;
            self.cells.clear();
            self.cells.resize(width * height, 0.);
            self.spans.clear();
            self.spans.resize(height, [width, 0]);
        }
    }
    /// One straight piece in pixels. `shape` turns the distance from it into a strength.
    #[inline(always)]
    fn piece(&mut self, [a, b]: [Point; 2], reach: f32, shape: impl Fn(f32) -> f32) {
        let (vx, vy) = (b[0] - a[0], b[1] - a[1]);
        let square = vx * vx + vy * vy;
        let per = if square > 1e-6 { square.recip() } else { 0. };
        // Half the width of a row's part that lies within reach of the endless line.
        let half = if vy.abs() > 1e-3 {
            reach * square.sqrt() / vy.abs()
        } else {
            f32::INFINITY
        };
        // The centre of pixel n is at n + 0.5. The casts stop at zero.
        let first = |low: f32| (low - reach - 0.5).ceil() as usize;
        let end = |high: f32| (high + reach + 0.5).floor().max(0.) as usize;
        let rows = first(a[1].min(b[1]))..end(a[1].max(b[1])).min(self.spans.len());
        for y in rows {
            let dy = y as f32 + 0.5 - a[1];
            let middle = a[0] + dy * vx / if vy.abs() > 1e-3 { vy } else { 1. };
            let low = a[0].min(b[0]).max(middle - half);
            let high = a[0].max(b[0]).min(middle + half);
            // Beyond the ends the band is cut, but the round cap still needs its pixels.
            let low = first(low.min(a[0].max(b[0])));
            let high = end(high.max(a[0].min(b[0]))).min(self.width);
            if low >= high {
                continue;
            }
            let span = &mut self.spans[y];
            *span = [span[0].min(low), span[1].max(high)];
            let row = &mut self.cells[y * self.width..][low..high];
            for (x, cell) in row.iter_mut().enumerate() {
                let dx = (low + x) as f32 + 0.5 - a[0];
                let along = ((dx * vx + dy * vy) * per).clamp(0., 1.);
                let (ex, ey) = (dx - along * vx, dy - along * vy);
                let near = shape((ex * ex + ey * ey).sqrt());
                *cell = cell.max(near * (a[2] + (b[2] - a[2]) * along));
            }
        }
    }
    /// Hand each touched pixel and its strength to `put`, and leave everything at zero.
    fn empty(&mut self, mut put: impl FnMut(usize, usize, f32)) {
        for (y, span) in self.spans.iter_mut().enumerate() {
            let [low, high] = std::mem::replace(span, [self.width, 0]);
            if low >= high {
                continue;
            }
            for (x, cell) in self.cells[y * self.width..][low..high]
                .iter_mut()
                .enumerate()
            {
                if *cell > 0. {
                    put(low + x, y, *cell);
                    *cell = 0.;
                }
            }
        }
    }
}

impl Trail {
    pub fn draw(&mut self, c: &mut Canvas<'_>, points: &[Point], style: &Style) {
        let (pixels, stride, [left, top, right, bottom], scale) = c.pixels_mut();
        if left >= right || top >= bottom || points.iter().flatten().any(|v| !v.is_finite()) {
            return;
        }
        let place = |p: &Point| [p[0] * scale - left as f32, p[1] * scale - top as f32, p[2]];
        let pieces = |points: &'_ [Point]| -> Vec<[Point; 2]> {
            points
                .windows(2)
                .map(|w| [place(&w[0]), place(&w[1])])
                .collect()
        };
        let color = [16, 8, 0].map(|s| (style.color >> s & 255) as f32);
        if let Some((from, radius, strength)) = style.glow {
            let reach = radius * scale;
            self.glow.fit(right - left, bottom - top);
            for piece in pieces(&points[from..]) {
                self.glow.piece(piece, reach, |d| {
                    let near = (1. - d / reach).max(0.);
                    near * near * strength
                });
            }
            self.glow.empty(|x, y, a| {
                let p = &mut pixels[(top + y) * stride + left + x];
                *p = [16, 8, 0].iter().zip(color).fold(0, |to, (&s, ink)| {
                    let light = (*p >> s & 255) as f32 + ink * a;
                    to | ((light + 0.5).min(255.) as u32) << s
                });
            });
        }
        let edge = style.thickness * scale / 2. + 0.5;
        self.line.fit(right - left, bottom - top);
        for piece in pieces(points) {
            self.line.piece(piece, edge, |d| (edge - d).clamp(0., 1.));
        }
        self.line.empty(|x, y, a| {
            let p = &mut pixels[(top + y) * stride + left + x];
            *p = [16, 8, 0].iter().zip(color).fold(0, |to, (&s, ink)| {
                let under = (*p >> s & 255) as f32;
                to | ((under + (ink - under) * a + 0.5) as u32) << s
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unuit_shell::canvas::{Fonts, PolyPoint};

    const W: usize = 160;
    fn picture(draw: impl FnOnce(&mut Canvas<'_>)) -> Vec<u32> {
        let (mut pixels, mut fonts) = (vec![0x0b1020; W * 120], Fonts::empty());
        draw(&mut Canvas::new(&mut pixels, W, 1.5, &mut fonts).unwrap());
        pixels
    }
    fn apart(a: &[u32], b: &[u32]) -> u32 {
        let part = |v: u32, s: u32| v >> s & 255;
        let far = |(&a, &b)| [0, 8, 16].map(|s| part(a, s).abs_diff(part(b, s)));
        a.iter().zip(b).flat_map(far).max().unwrap()
    }
    const PLAIN: Style = Style {
        color: 0x89e6ff,
        thickness: 1.5,
        glow: None,
    };

    #[test]
    fn it_looks_like_the_general_line() {
        // Steep, flat, slanted, a point that stands still, and a part outside. No crossings.
        let points: [Point; 8] = [
            [10., 10., 0.2],
            [12., 60., 0.4],
            [40., 70., 0.6],
            [40., 70., 0.6],
            [70., 58., 0.8],
            [72., 20., 1.],
            [95., 20., 1.],
            [130., 45., 1.],
        ];
        let mine = picture(|c| Trail::default().draw(c, &points, &PLAIN));
        let theirs = picture(|c| {
            let points = points.map(|[x, y, alpha]| PolyPoint {
                x,
                y,
                color: PLAIN.color,
                alpha,
            });
            c.polyline_alpha(&points, PLAIN.thickness, false);
        });
        assert!(mine.iter().filter(|&&p| p != 0x0b1020).count() > 700);
        let far = apart(&mine, &theirs);
        assert!(far <= 3, "{far}");
    }
    #[test]
    fn a_dim_turn_does_not_hide_a_bright_one() {
        let bright: [Point; 2] = [[10., 40., 1.], [90., 40., 1.]];
        let one = picture(|c| Trail::default().draw(c, &bright, &PLAIN));
        let back: [Point; 4] = [bright[0], bright[1], [90., 10., 0.], [50., 70., 0.]];
        let both = picture(|c| Trail::default().draw(c, &back, &PLAIN));
        let row = 60 * W + 20..60 * W + 130;
        assert_eq!(one[row.clone()], both[row]);
    }
    #[test]
    fn nothing_stays_for_the_next_picture() {
        let mut trail = Trail::default();
        let style = Style {
            glow: Some((0, 4., 0.6)),
            ..PLAIN
        };
        picture(|c| trail.draw(c, &[[10., 10., 1.], [90., 70., 1.]], &style));
        let short: [Point; 2] = [[50., 10., 1.], [60., 10., 1.]];
        let after = picture(|c| trail.draw(c, &short, &style));
        assert_eq!(after, picture(|c| Trail::default().draw(c, &short, &style)));
        let far = [[-50., -50., 1.], [-40., 900., 1.]];
        assert_eq!(picture(|c| trail.draw(c, &far, &style)), picture(|_| ()));
        let broken = [[f32::NAN, 0., 1.], [1., 1., 1.]];
        assert_eq!(picture(|c| trail.draw(c, &broken, &style)), picture(|_| ()));
    }
}
