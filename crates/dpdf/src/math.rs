//! Number kernels. Every function is generic over the instruction set `L` and always inlined, so one
//! source is compiled for each of them by the callers in `net.rs`.
//!
//! A sum can take one more product only when the last one is done, four cycles later. Two can start
//! per cycle, so about eight vectors of sums must be open at once to keep the CPU busy. How many
//! numbers that is depends on `L`; the order within each sum, and so its result, does not.
//! Sums of whole numbers wait one cycle only, so a `Matrix` needs no such care.

/// Every 64-bit PC: 16 registers of 4 numbers, no fused operation.
pub const BASE: u8 = 0;
/// 16 registers of 8 numbers.
pub const AVX2: u8 = 1;
/// 32 registers of 16 numbers.
pub const AVX512: u8 = 2;

/// Multiply and add. Without hardware support a fused operation would be a slow library call.
#[inline(always)]
pub fn fused<const L: u8>(a: f32, b: f32, c: f32) -> f32 {
    if L >= AVX2 {
        a.mul_add(b, c)
    } else {
        a * b + c
    }
}

/// `sum += v · row` in one register. Left to itself the compiler sometimes takes such loops apart into
/// single numbers, which is several times slower, so the full widths name their instruction.
#[inline(always)]
fn add_product<const L: u8, const V: usize>(v: f32, row: &[f32; V], sum: &mut [f32; V]) {
    #[cfg(target_arch = "x86_64")]
    {
        use core::arch::x86_64::*;
        let (from, to) = (row.as_ptr(), sum.as_mut_ptr());
        // SAFETY: both arrays hold the 16 or 8 numbers that are read and written. `L` names an
        // instruction set only inside the functions of `net.rs` that this CPU was checked for.
        unsafe {
            if L == AVX512 && V == 16 {
                let y = _mm512_fmadd_ps(
                    _mm512_set1_ps(v),
                    _mm512_loadu_ps(from),
                    _mm512_loadu_ps(to),
                );
                return _mm512_storeu_ps(to, y);
            }
            if L >= AVX2 && V == 8 {
                let y = _mm256_fmadd_ps(
                    _mm256_set1_ps(v),
                    _mm256_loadu_ps(from),
                    _mm256_loadu_ps(to),
                );
                return _mm256_storeu_ps(to, y);
            }
        }
    }
    for (y, &k) in sum.iter_mut().zip(row) {
        *y = fused::<L>(v, k, *y);
    }
}

/// `exp` for the range the gates use. Branch-free, so a loop over it becomes vector code.
/// Relative error stays below 3e-7 between -87 and 88; inputs outside are clamped.
#[inline(always)]
pub fn exp<const L: u8>(x: f32) -> f32 {
    // Adding this constant leaves the rounded exponent, already biased, in the low bits.
    const ROUND: f32 = 12_582_912.0 + 127.0;
    let x = x.clamp(-87.0, 88.0);
    let z = fused::<L>(x, std::f32::consts::LOG2_E, ROUND);
    let n = z - ROUND;
    let r = fused::<L>(n, -0.693_359_4, x);
    let r = fused::<L>(n, 2.121_944_4e-4, r);
    let p = fused::<L>(1.987_569_1e-4, r, 1.398_199_9e-3);
    let p = fused::<L>(p, r, 8.333_452e-3);
    let p = fused::<L>(p, r, 4.166_579_6e-2);
    let p = fused::<L>(p, r, 1.666_666_5e-1);
    let p = fused::<L>(p, r, 0.5);
    let y = fused::<L>(p * r, r, r) + 1.0;
    y * f32::from_bits(z.to_bits() << 23)
}

#[inline(always)]
pub fn sigmoid<const L: u8>(x: f32) -> f32 {
    1.0 / (1.0 + exp::<L>(-x))
}

#[inline(always)]
pub fn tanh<const L: u8>(x: f32) -> f32 {
    1.0 - 2.0 / (1.0 + exp::<L>(2.0 * x))
}

/// Outputs whose weights lie together in a `Matrix`.
pub const PANEL: usize = 64;

/// Add `x · w` to `W` neighbouring outputs. `w` holds `stride` weights per input and starts at the first of them.
/// `W` is chosen so that all sums stay in registers.
#[inline(always)]
fn columns<const L: u8, const W: usize>(x: &[f32], w: &[f32], stride: usize, acc: &mut [f32; W]) {
    // In pieces of one register: the compiler keeps those in registers, but not one long array.
    match L {
        AVX512 => pieces::<L, W, 16>(x, w, stride, acc),
        AVX2 => pieces::<L, W, 8>(x, w, stride, acc),
        _ => pieces::<L, W, 4>(x, w, stride, acc),
    }
}

#[inline(always)]
fn pieces<const L: u8, const W: usize, const V: usize>(
    x: &[f32],
    w: &[f32],
    stride: usize,
    acc: &mut [f32; W],
) {
    match W / V {
        8 => open::<L, W, V, 8>(x, w, stride, acc),
        4 => open::<L, W, V, 4>(x, w, stride, acc),
        2 => open::<L, W, V, 2>(x, w, stride, acc),
        1 => open::<L, W, V, 1>(x, w, stride, acc),
        _ => unreachable!("no kernel of this width"),
    }
}

#[inline(always)]
fn open<const L: u8, const W: usize, const V: usize, const N: usize>(
    x: &[f32],
    w: &[f32],
    stride: usize,
    acc: &mut [f32; W],
) {
    let mut sum: [[f32; V]; N] = std::array::from_fn(|n| std::array::from_fn(|j| acc[n * V + j]));
    for (&v, row) in x.iter().zip(w.chunks(stride)) {
        let row: &[f32; W] = row[..W].try_into().unwrap();
        for (n, sum) in sum.iter_mut().enumerate() {
            add_product::<L, V>(v, &row.as_chunks::<V>().0[n], sum);
        }
    }
    for (to, from) in acc.as_chunks_mut::<V>().0.iter_mut().zip(&sum) {
        *to = *from;
    }
}

/// `out = x · w`, with `w` stored as one row of `out.len()` weights per input.
#[inline(always)]
pub fn affine<const L: u8>(x: &[f32], w: &[f32], out: &mut [f32]) {
    let n = out.len();
    assert!(w.len() == x.len() * n);
    out.fill(0.);
    let mut done = 0;
    if L >= AVX2 {
        done = affine_by::<L, 64>(x, w, done, out);
    }
    done = affine_by::<L, 32>(x, w, done, out);
    done = affine_by::<L, 16>(x, w, done, out);
    if done < n {
        for (&v, row) in x.iter().zip(w.chunks_exact(n)) {
            for (y, &k) in out[done..].iter_mut().zip(&row[done..]) {
                *y = fused::<L>(v, k, *y);
            }
        }
    }
}

/// The outputs from `done` on, as far as whole blocks of `W` reach. Returns where they end.
#[inline(always)]
fn affine_by<const L: u8, const W: usize>(
    x: &[f32],
    w: &[f32],
    mut done: usize,
    out: &mut [f32],
) -> usize {
    let n = out.len();
    for acc in out[done..].as_chunks_mut::<W>().0 {
        columns::<L, W>(x, &w[done..], n, acc);
        done += W;
    }
    done
}

/// The largest input after scaling.
const INPUT: f32 = 8191.;
/// The largest sum of the sizes of the weights of one output, so that no sum can overflow 32 bits.
const WEIGHTS: f64 = 262_000.;

// Keep each packed row on cache-line boundaries, including in scalar builds.
#[repr(align(64))]
struct WeightRow([i16; 2 * PANEL]);

/// A matrix of 16-bit whole numbers. One instruction multiplies and adds twice as many of them as of
/// 32-bit numbers, and half the size is read in about half the time. Each output has its own scale.
pub struct Matrix {
    inputs: usize,
    /// For `PANEL` outputs at a time and two inputs at a time: both weights of each output.
    pairs: Vec<WeightRow>,
    scale: Vec<f32>,
}
impl Matrix {
    /// `weight(input, output)` for an even number of inputs and whole panels of outputs.
    pub fn new(inputs: usize, outputs: usize, weight: impl Fn(usize, usize) -> f32) -> Self {
        assert!(inputs.is_multiple_of(2) && outputs.is_multiple_of(PANEL));
        let scale: Vec<f64> = (0..outputs)
            .map(|o| {
                let sizes = (0..inputs).map(|i| f64::from(weight(i, o).abs()));
                let (sum, top) = sizes.fold((0., 1e-20), |(sum, top), v| (sum + v, v.max(top)));
                (sum / WEIGHTS).max(top / 32767.)
            })
            .collect();
        let pairs = (0..outputs / PANEL * (inputs / 2))
            .map(|at| {
                let (panel, pair) = (at / (inputs / 2), at % (inputs / 2));
                WeightRow(std::array::from_fn(|k| {
                    let o = panel * PANEL + k / 2;
                    (f64::from(weight(2 * pair + k % 2, o)) / scale[o]).round() as i16
                }))
            })
            .collect();
        Self {
            inputs,
            pairs,
            scale: scale.iter().map(|&v| v as f32).collect(),
        }
    }

    /// `out = bias + x · self`
    #[inline(always)]
    pub fn apply<const L: u8>(&self, x: &[f32], bias: &[f32], out: &mut [f32]) {
        assert!(x.len() == self.inputs && x.len() <= 256 && out.len() == self.scale.len());
        // Compared as whole numbers, a value that is not finite is the largest. It then makes the
        // whole result invalid, as it would without the scaling.
        let top = x
            .iter()
            .fold(1e-20f32.to_bits(), |top, v| top.max(v.abs().to_bits()));
        let top = f32::from_bits(top);
        let gain = INPUT / top;
        let mut whole = [0i16; 256];
        for (to, &v) in whole.iter_mut().zip(x) {
            // Adding 1.5 · 2^23 leaves the rounded number in the low bits.
            *to = (v * gain + 12_582_912.).to_bits() as i16;
        }
        let whole = &whole.as_chunks::<2>().0[..x.len() / 2];
        let step = top / INPUT;
        for (n, (out, rows)) in out
            .as_chunks_mut::<PANEL>()
            .0
            .iter_mut()
            .zip(self.pairs.chunks_exact(whole.len()))
            .enumerate()
        {
            let mut sum = [0i32; PANEL];
            #[cfg(target_arch = "x86_64")]
            // SAFETY: `L` names an instruction set only where this CPU was checked for it.
            unsafe {
                match L {
                    AVX512 => sums_avx512(whole, rows, &mut sum),
                    AVX2 => sums_avx2(whole, rows, &mut sum),
                    _ => sums_sse2(whole, rows, &mut sum),
                }
            }
            #[cfg(not(target_arch = "x86_64"))]
            sums(whole, rows, &mut sum);
            let scale = &self.scale[n * PANEL..][..PANEL];
            for ((y, &s), &k) in out.iter_mut().zip(&sum).zip(scale) {
                *y = s as f32 * (k * step);
            }
            if !bias.is_empty() {
                for (y, &b) in out.iter_mut().zip(&bias[n * PANEL..][..PANEL]) {
                    *y += b;
                }
            }
        }
    }
}

#[cfg(not(target_arch = "x86_64"))]
fn sums(x: &[[i16; 2]], rows: &[WeightRow], sum: &mut [i32; PANEL]) {
    for (x, row) in x.iter().zip(rows) {
        for (y, k) in sum.iter_mut().zip(row.0.as_chunks::<2>().0) {
            *y += i32::from(x[0]) * i32::from(k[0]) + i32::from(x[1]) * i32::from(k[1]);
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx512f,avx512bw")]
fn sums_avx512(x: &[[i16; 2]], rows: &[WeightRow], out: &mut [i32; PANEL]) {
    use core::arch::x86_64::*;
    // SAFETY: four registers of 32 weights are one row, and four of 16 sums are `out`.
    unsafe {
        let mut sum = [_mm512_setzero_si512(); 4];
        for (x, row) in x.iter().zip(rows) {
            let x = _mm512_set1_epi32(x.as_ptr().cast::<i32>().read_unaligned());
            for (n, y) in sum.iter_mut().enumerate() {
                let k = _mm512_loadu_si512(row.0.as_ptr().add(32 * n).cast());
                *y = _mm512_add_epi32(*y, _mm512_madd_epi16(x, k));
            }
        }
        for (n, y) in sum.into_iter().enumerate() {
            _mm512_storeu_si512(out.as_mut_ptr().add(16 * n).cast(), y);
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx2")]
fn sums_avx2(x: &[[i16; 2]], rows: &[WeightRow], out: &mut [i32; PANEL]) {
    use core::arch::x86_64::*;
    // SAFETY: eight registers of 16 weights are one row, and eight of 8 sums are `out`.
    unsafe {
        let mut sum = [_mm256_setzero_si256(); 8];
        for (x, row) in x.iter().zip(rows) {
            let x = _mm256_set1_epi32(x.as_ptr().cast::<i32>().read_unaligned());
            for (n, y) in sum.iter_mut().enumerate() {
                let k = _mm256_loadu_si256(row.0.as_ptr().add(16 * n).cast());
                *y = _mm256_add_epi32(*y, _mm256_madd_epi16(x, k));
            }
        }
        for (n, y) in sum.into_iter().enumerate() {
            _mm256_storeu_si256(out.as_mut_ptr().add(8 * n).cast(), y);
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "sse2")]
fn sums_sse2(x: &[[i16; 2]], rows: &[WeightRow], out: &mut [i32; PANEL]) {
    use core::arch::x86_64::*;
    // SAFETY: sixteen registers of 8 weights are one row, and sixteen of 4 sums are `out`.
    unsafe {
        // Half a row at a time, since there are only 16 registers.
        for half in 0..2 {
            let mut sum = [_mm_setzero_si128(); 8];
            for (x, row) in x.iter().zip(rows) {
                let x = _mm_set1_epi32(x.as_ptr().cast::<i32>().read_unaligned());
                for (n, y) in sum.iter_mut().enumerate() {
                    let k = _mm_loadu_si128(row.0.as_ptr().add(64 * half + 8 * n).cast());
                    *y = _mm_add_epi32(*y, _mm_madd_epi16(x, k));
                }
            }
            for (n, y) in sum.into_iter().enumerate() {
                _mm_storeu_si128(out.as_mut_ptr().add(32 * half + 4 * n).cast(), y);
            }
        }
    }
}

/// Mean 0 and variance 1 over one row, then the learned scale and offset.
#[inline(always)]
pub fn normalize<const L: u8>(x: &[f32], scale: &[f32], offset: &[f32], out: &mut [f32]) {
    // Eight running sums: a single one would force the additions to run one after another.
    #[inline(always)]
    fn total(x: &[f32], f: impl Fn(f32) -> f32) -> f32 {
        let (rows, tail) = x.as_chunks::<8>();
        let mut sum = [0f32; 8];
        for row in rows {
            for j in 0..8 {
                sum[j] += f(row[j]);
            }
        }
        sum.iter().sum::<f32>() + tail.iter().map(|&v| f(v)).sum::<f32>()
    }
    let n = x.len() as f32;
    let mean = total(x, |v| v) / n;
    let gain = (total(x, |v| (v - mean) * (v - mean)) / n + 1e-5)
        .sqrt()
        .recip();
    for (((y, &v), &a), &b) in out.iter_mut().zip(x).zip(scale).zip(offset) {
        *y = fused::<L>((v - mean) * gain, a, b);
    }
}

/// `transpose` for a few long rows in `x`.
#[inline(always)]
fn weave<const C: usize>(x: &[f32], out: &mut [f32]) {
    let rows = x.len() / C;
    let from: [&[f32]; C] = std::array::from_fn(|c| &x[c * rows..][..rows]);
    for (r, to) in out.as_chunks_mut::<C>().0[..rows].iter_mut().enumerate() {
        *to = std::array::from_fn(|c| from[c][r]);
    }
}

/// Every channel with its own filter of `K` weights, at every `S`-th position.
/// Beyond the ends of a channel are zeros, `pad` of them before the first position.
#[inline(always)]
pub fn separate<const L: u8, const K: usize, const S: usize>(
    x: &[f32],
    w: &[f32],
    bias: &[f32],
    out: &mut [f32],
    pad: usize,
) {
    let w = w.as_chunks::<K>().0;
    let (width, positions) = (x.len() / w.len(), out.len() / w.len());
    let rows = x.chunks_exact(width).zip(out.chunks_exact_mut(positions));
    for (k, ((a, d), w)) in rows.zip(w).enumerate() {
        let first = bias.get(k).copied().unwrap_or(0.);
        let sum = |a: [f32; K]| (0..K).fold(first, |sum, j| fused::<L>(a[j], w[j], sum));
        let edge = |i: usize| {
            let at = |j: usize| a.get((i * S + j).wrapping_sub(pad)).copied();
            sum(std::array::from_fn(|j| at(j).unwrap_or(0.)))
        };
        // The positions whose whole filter lies inside.
        let from = pad.div_ceil(S);
        let to = ((width + pad - K) / S + 1).min(positions);
        for (i, y) in d[..from].iter_mut().enumerate() {
            *y = edge(i);
        }
        for (i, y) in d[to..].iter_mut().enumerate() {
            *y = edge(to + i);
        }
        let inside = &a[from * S - pad..];
        let taps: [&[f32]; K] = std::array::from_fn(|j| &inside[j..][..(to - from - 1) * S + 1]);
        for (i, y) in d[from..to].iter_mut().enumerate() {
            *y = sum(std::array::from_fn(|j| taps[j][i * S]));
        }
    }
}

/// `out[r][c] = x[c][r]` with `rows` rows in `out`.
#[inline(always)]
pub fn transpose<const L: u8>(x: &[f32], out: &mut [f32], rows: usize) {
    let cols = out.len() / rows;
    assert!(x.len() == out.len() && out.len() == rows * cols);
    match cols {
        2 => return weave::<2>(x, out),
        3 => return weave::<3>(x, out),
        _ => {}
    }
    let wide = cfg!(target_arch = "x86_64") && L >= AVX2;
    let (low, left) = if wide {
        (rows / 8 * 8, cols / 8 * 8)
    } else {
        (0, 0)
    };
    #[cfg(target_arch = "x86_64")]
    if wide {
        for r in (0..low).step_by(8) {
            for c in (0..left).step_by(8) {
                // SAFETY: the last value read is `x[(c + 7) * rows + r + 7]` and the last one
                // written `out[(r + 7) * cols + c + 7]`, with `r + 7 < rows` and `c + 7 < cols`.
                // `L` names an instruction set only where this CPU was checked for it.
                unsafe {
                    eight_by_eight(
                        x.as_ptr().add(c * rows + r),
                        rows,
                        out.as_mut_ptr().add(r * cols + c),
                        cols,
                    );
                }
            }
        }
    }
    // What the squares leave over at the right and at the bottom.
    for r in 0..rows {
        for c in if r < low { left } else { 0 }..cols {
            out[r * cols + c] = x[c * rows + r];
        }
    }
}

/// # Safety
/// Eight rows of eight numbers must be readable `from` on and writable `to` on, `gap` apart.
#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx")]
unsafe fn eight_by_eight(from: *const f32, from_gap: usize, to: *mut f32, to_gap: usize) {
    use core::arch::x86_64::*;
    // SAFETY: the caller vouches for the memory.
    unsafe {
        let r: [__m256; 8] = std::array::from_fn(|i| _mm256_loadu_ps(from.add(i * from_gap)));
        let mut pairs = r;
        for i in 0..4 {
            pairs[2 * i] = _mm256_unpacklo_ps(r[2 * i], r[2 * i + 1]);
            pairs[2 * i + 1] = _mm256_unpackhi_ps(r[2 * i], r[2 * i + 1]);
        }
        let mut fours = pairs;
        for i in [0, 4] {
            fours[i] = _mm256_shuffle_ps::<0x44>(pairs[i], pairs[i + 2]);
            fours[i + 1] = _mm256_shuffle_ps::<0xee>(pairs[i], pairs[i + 2]);
            fours[i + 2] = _mm256_shuffle_ps::<0x44>(pairs[i + 1], pairs[i + 3]);
            fours[i + 3] = _mm256_shuffle_ps::<0xee>(pairs[i + 1], pairs[i + 3]);
        }
        for i in 0..4 {
            let (a, b) = (fours[i], fours[i + 4]);
            _mm256_storeu_ps(to.add(i * to_gap), _mm256_permute2f128_ps::<0x20>(a, b));
            _mm256_storeu_ps(
                to.add((i + 4) * to_gap),
                _mm256_permute2f128_ps::<0x31>(a, b),
            );
        }
    }
}

/// Pointwise convolution: `w[filter][channel] · x[channel][position]`.
#[inline(always)]
pub fn pointwise<const L: u8>(
    x: &[f32],
    w: &[f32],
    bias: &[f32],
    out: &mut [f32],
    positions: usize,
) {
    let depth = x.len() / positions;
    let filters = out.len() / positions;
    let whole = filters / 4 * 4;
    for base in (0..whole).step_by(4) {
        let w = &w[base * depth..][..4 * depth];
        let out = &mut out[base * positions..][..4 * positions];
        let first = std::array::from_fn(|k| bias.get(base + k).copied().unwrap_or(0.0));
        let mut col = 0;
        if L == AVX512 {
            col = tiles::<L, 16, 2>(x, w, first, out, positions, col);
            col = tiles::<L, 16, 1>(x, w, first, out, positions, col);
        }
        if L >= AVX2 {
            col = tiles::<L, 8, 2>(x, w, first, out, positions, col);
        }
        col = tiles::<L, 4, 2>(x, w, first, out, positions, col);
        tiles::<L, 1, 1>(x, w, first, out, positions, col);
    }
    for k in whole..filters {
        let dst = &mut out[k * positions..][..positions];
        dst.fill(bias.get(k).copied().unwrap_or(0.0));
        for (row, &v) in x.chunks_exact(positions).zip(&w[k * depth..]) {
            for (d, &s) in dst.iter_mut().zip(row) {
                *d = fused::<L>(v, s, *d);
            }
        }
    }
}

/// Four filters at `N` registers of `V` positions at once, from `col` as far as whole tiles reach. Returns where they end.
#[inline(always)]
fn tiles<const L: u8, const V: usize, const N: usize>(
    x: &[f32],
    w: &[f32],
    first: [f32; 4],
    out: &mut [f32],
    positions: usize,
    mut col: usize,
) -> usize {
    let depth = w.len() / 4;
    while col + V * N <= positions {
        let mut acc = first.map(|v| [[v; V]; N]);
        for (i, row) in x.chunks_exact(positions).enumerate() {
            let row = row[col..col + V * N].as_chunks::<V>().0;
            for (k, a) in acc.iter_mut().enumerate() {
                let v = w[k * depth + i];
                for (a, row) in a.iter_mut().zip(row) {
                    add_product::<L, V>(v, row, a);
                }
            }
        }
        for (k, a) in acc.iter().enumerate() {
            let to = &mut out[k * positions + col..][..V * N];
            for (to, a) in to.as_chunks_mut::<V>().0.iter_mut().zip(a) {
                *to = *a;
            }
        }
        col += V * N;
    }
    col
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(n: usize) -> Vec<f32> {
        (0..n).map(|i| ((i * 7 % 67) as f32 - 33.) / 47.).collect()
    }

    fn close(a: &[f32], b: &[f32]) {
        assert_eq!(a.len(), b.len());
        for (i, (x, y)) in a.iter().zip(b).enumerate() {
            assert!((x - y).abs() < 2e-4, "{i}: {x} {y}");
        }
    }

    /// The kernels for AVX2 may run here.
    fn avx2() -> bool {
        #[cfg(target_arch = "x86_64")]
        return is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma");
        #[cfg(not(target_arch = "x86_64"))]
        false
    }

    fn avx512() -> bool {
        #[cfg(target_arch = "x86_64")]
        return avx2()
            && is_x86_feature_detected!("avx512f")
            && is_x86_feature_detected!("avx512bw");
        #[cfg(not(target_arch = "x86_64"))]
        false
    }

    #[test]
    fn exponential_and_gates_match_the_standard_library() {
        for i in -8700..8800 {
            let x = i as f32 * 0.01;
            let (y, want) = (exp::<BASE>(x), x.exp());
            assert!((y / want - 1.).abs() < 5e-7, "{x}: {y} {want}");
            assert!((sigmoid::<BASE>(x) - 1. / (1. + (-x).exp())).abs() < 2e-7);
            assert!((tanh::<BASE>(x) - x.tanh()).abs() < 3e-7);
            assert!((exp::<AVX2>(x) / want - 1.).abs() < 5e-7);
        }
        assert_eq!(tanh::<BASE>(1e9), 1.);
        assert_eq!(sigmoid::<BASE>(1e9), 1.);
        assert!(sigmoid::<BASE>(-1e9) < 1e-30);
    }

    #[test]
    fn matrix_kernels_match_the_plain_sum() {
        for (k, n) in [(5, 16), (9, 60), (96, 80), (64, 192), (256, 768)] {
            let (x, w, b) = (values(k), values(k * n), values(n));
            let want = |j: usize| (0..k).map(|i| x[i] * w[i * n + j]).sum::<f32>();
            let want: Vec<f32> = (0..n).map(want).collect();
            let mut y = vec![f32::NAN; n];
            affine::<BASE>(&x, &w, &mut y);
            close(&y, &want);
            if avx2() {
                affine::<AVX2>(&x, &w, &mut y);
                close(&y, &want);
            }
            if !n.is_multiple_of(PANEL) {
                continue;
            }
            let m = Matrix::new(k, n, |i, o| w[i * n + o]);
            assert!(
                m.pairs
                    .iter()
                    .all(|row| row.0.as_ptr().align_offset(64) == 0)
            );
            let mut check = |bias: &[f32], apply: fn(&Matrix, &[f32], &[f32], &mut [f32])| {
                y.fill(f32::NAN);
                apply(&m, &x, bias, &mut y);
                for (j, (y, want)) in y.iter().zip(&want).enumerate() {
                    let want = want + bias.get(j).copied().unwrap_or(0.);
                    assert!((y - want).abs() < 5e-3, "{y} {want}");
                }
            };
            for bias in [&b[..], &[]] {
                check(bias, Matrix::apply::<BASE>);
                if avx2() {
                    check(bias, Matrix::apply::<AVX2>);
                }
                if avx512() {
                    check(bias, Matrix::apply::<AVX512>);
                }
            }
        }
    }

    #[test]
    fn whole_numbers_never_overflow_and_keep_bad_input_bad() {
        // The largest sums there can be, with equal weights and with a single large one.
        for few in [256, 1] {
            for sign in [1., -1.] {
                let m = Matrix::new(256, 64, |i, _| if i < few { 3e4 * sign } else { 0. });
                let mut y = [0.; 64];
                let want = 3e4 * sign * few as f32 * 1e3;
                m.apply::<BASE>(&[1e3; 256], &[], &mut y);
                assert!(y.iter().all(|y| (y / want - 1.).abs() < 1e-3), "{y:?}");
                if avx2() {
                    m.apply::<AVX2>(&[1e3; 256], &[], &mut y);
                    assert!(y.iter().all(|y| (y / want - 1.).abs() < 1e-3), "{y:?}");
                }
                if avx512() {
                    m.apply::<AVX512>(&[1e3; 256], &[], &mut y);
                    assert!(y.iter().all(|y| (y / want - 1.).abs() < 1e-3), "{y:?}");
                }
            }
        }
        let m = Matrix::new(64, 64, |i, o| if i == o { 1. } else { 0. });
        let mut y = [1.; 64];
        m.apply::<BASE>(&[0.; 64], &[], &mut y);
        assert_eq!(y, [0.; 64]);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut x = [1.; 64];
            x[7] = bad;
            m.apply::<BASE>(&x, &[], &mut y);
            assert!(y.iter().all(|y| !y.is_finite()), "{bad}: {y:?}");
        }
    }

    #[test]
    fn separate_filters_match_the_definition() {
        fn check<const K: usize, const S: usize>(width: usize) {
            let (channels, pad) = (3, K / 2);
            let n = (width + 2 * pad - K) / S + 1;
            let (x, w, b) = (
                values(channels * width),
                values(channels * K),
                values(channels),
            );
            let mut y = vec![f32::NAN; channels * n];
            separate::<BASE, K, S>(&x, &w, &b, &mut y, pad);
            for (at, &y) in y.iter().enumerate() {
                let (c, i) = (at / n, at % n);
                let want = (0..K).fold(b[c], |sum, j| {
                    let from = (i * S + j).checked_sub(pad).filter(|&p| p < width);
                    sum + from.map_or(0., |p| x[c * width + p] * w[c * K + j])
                });
                assert!((y - want).abs() < 1e-5, "{K} {S} {width} {at}: {y} {want}");
            }
        }
        check::<1, 1>(40);
        check::<3, 1>(40);
        check::<3, 2>(80);
        check::<3, 2>(81);
        check::<3, 3>(480);
        check::<3, 3>(7);
    }

    #[test]
    fn rows_become_columns_at_every_size() {
        for (rows, cols) in [(64, 48), (3, 40), (40, 3), (17, 9), (8, 8), (1, 5), (9, 2)] {
            let x: Vec<f32> = (0..rows * cols).map(|i| i as f32).collect();
            let mut y = vec![f32::NAN; x.len()];
            let check = |y: &[f32]| {
                for (i, &v) in y.iter().enumerate() {
                    assert_eq!(v, x[i % cols * rows + i / cols]);
                }
            };
            transpose::<BASE>(&x, &mut y, rows);
            check(&y);
            y.fill(f32::NAN);
            if avx2() {
                transpose::<AVX2>(&x, &mut y, rows);
                check(&y);
            }
        }
    }

    #[test]
    fn normalized_rows_match_the_definition() {
        for n in [64, 13] {
            let (x, a, b) = (values(n), vec![1.5; n], vec![-0.25; n]);
            let mean = x.iter().sum::<f32>() / n as f32;
            let var = x.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / n as f32;
            let want: Vec<f32> = x
                .iter()
                .map(|v| (v - mean) / (var + 1e-5).sqrt() * 1.5 - 0.25)
                .collect();
            let mut y = vec![f32::NAN; n];
            normalize::<BASE>(&x, &a, &b, &mut y);
            close(&y, &want);
        }
    }

    #[test]
    fn pointwise_covers_every_width_and_filter_count() {
        for (filters, positions) in [(8, 40), (6, 48), (1, 7), (64, 480)] {
            let (x, w, b) = (values(5 * positions), values(filters * 5), values(filters));
            let mut y = vec![f32::NAN; filters * positions];
            pointwise::<BASE>(&x, &w, &b, &mut y, positions);
            for k in 0..filters {
                for j in 0..positions {
                    let want = (0..5).fold(b[k], |a, i| a + x[i * positions + j] * w[k * 5 + i]);
                    assert!((y[k * positions + j] - want).abs() < 1e-5);
                }
            }
        }
    }
}
