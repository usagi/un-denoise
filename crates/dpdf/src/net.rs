//! Runs the single supported DPDFNet2 graph, one 10 ms hop at a time.
//! Shapes, padding, gates and constants below hold only for that graph; its digest is checked first.
use crate::math::{
    AVX2, AVX512, BASE, Matrix, PANEL, affine, fused, normalize, pointwise, separate, sigmoid,
    tanh, transpose,
};
use crate::model::{Graph, Node, Values};
use std::{collections::HashMap, io};

fn error(text: impl Into<String>) -> io::Error {
    io::Error::other(text.into())
}

struct TensorData {
    shape: Vec<usize>,
    values: Vec<f32>,
    indices: Vec<i64>,
}
impl TensorData {
    fn blank(shape: Vec<usize>) -> Self {
        let values = vec![0.; shape.iter().product()];
        Self {
            shape,
            values,
            indices: vec![],
        }
    }
}
/// `len` values of a buffer from `start` on.
#[derive(Clone, Copy)]
struct View {
    slot: usize,
    start: usize,
    len: usize,
}
impl View {
    fn whole(slot: usize, len: usize) -> Self {
        Self {
            slot,
            start: 0,
            len,
        }
    }
    #[inline(always)]
    fn of(self, slots: &[Vec<f32>]) -> &[f32] {
        &slots[self.slot][self.start..][..self.len]
    }
}
struct Step {
    /// Shapes of the first input and the first output.
    input_shape: Vec<usize>,
    output_shape: Vec<usize>,
    src: Vec<View>,
    /// At most `OUTPUTS`, each at the start of its buffer.
    out: Vec<View>,
    op: Op,
}
const OUTPUTS: usize = 3;
/// Up to this many places of a filter are spread out into rows.
const PLACES: usize = 9;
type Map = Vec<usize>;
enum Binary {
    Add,
    Mul,
    Div,
    Sub,
}
#[derive(Clone, Copy)]
enum Unary {
    Relu,
    Sigmoid,
    Tanh,
    Sqrt,
    Log,
    Square,
}
enum Op {
    Copy,
    Map(Map),
    /// Runs of one length, which start at these places.
    Runs(usize, Map),
    /// Rows become columns. The number of rows in the output.
    Transpose(usize),
    Concat(usize),
    Split,
    Reduce(usize),
    Unary(Unary),
    Binary(Binary, Map, Map),
    Conv {
        groups: usize,
        stride: usize,
        pad: usize,
        kernel: usize,
    },
    /// The same matrix for every row.
    Matrix(Matrix),
    /// A matrix of its own for every row.
    MatMul,
    Norm,
    /// Per direction: from the input, and from the state.
    Gru([[Matrix; 2]; 2]),
}
// Dispatch once per tensor so simple operations vectorize.
#[inline(always)]
fn unary(x: &[f32], out: &mut [f32], op: impl Fn(f32) -> f32) {
    for (y, &v) in out.iter_mut().zip(x) {
        *y = op(v);
    }
}
fn axis(i: i64, rank: usize) -> usize {
    i.rem_euclid(rank as i64) as usize
}
fn index(shape: &[usize], coord: &[usize]) -> usize {
    shape
        .iter()
        .zip(coord)
        .fold(0, |offset, (&width, &x)| offset * width + x)
}
fn mapping(shape: &[usize], mut f: impl FnMut(&[usize]) -> usize) -> Map {
    let mut c = vec![0; shape.len()];
    (0..shape.iter().product())
        .map(|mut i: usize| {
            for (v, n) in c.iter_mut().zip(shape).rev() {
                *v = i % n;
                i /= n
            }
            f(&c)
        })
        .collect()
}
fn broadcast(input: &[usize], out: &[usize]) -> Map {
    if input == out {
        return vec![];
    }
    mapping(out, |c| {
        input
            .iter()
            .rev()
            .zip(c.iter().rev())
            .rev()
            .fold(0, |off, (&width, &x)| off * width + x % width)
    })
}
fn compile(node: &Node, src: &[usize], data: &[TensorData], shape: &[usize]) -> io::Result<Op> {
    let arg = |i: usize| &data[src[i]];
    let a = &arg(0).shape;
    let attr = |name: &str| {
        node.attrs
            .iter()
            .find(|v| v.0 == name)
            .expect("verified attribute")
    };
    let bin = |f| Op::Binary(f, broadcast(a, shape), broadcast(&arg(1).shape, shape));
    Ok(match node.kind.as_str() {
        "Reshape" | "Flatten" | "Squeeze" | "Unsqueeze" => Op::Copy,
        "Add" => bin(Binary::Add),
        "Mul" => bin(Binary::Mul),
        "Div" => bin(Binary::Div),
        "Sub" => bin(Binary::Sub),
        "Relu" => Op::Unary(Unary::Relu),
        "Sigmoid" => Op::Unary(Unary::Sigmoid),
        "Tanh" => Op::Unary(Unary::Tanh),
        "Sqrt" => Op::Unary(Unary::Sqrt),
        "Log" => Op::Unary(Unary::Log),
        "Pow" => Op::Unary(Unary::Square),
        "Transpose" => {
            let perm = &attr("perm").2;
            let mut input = vec![0; a.len()];
            Op::Map(mapping(shape, |c| {
                for (&i, &v) in perm.iter().zip(c) {
                    input[i as usize] = v
                }
                index(a, &input)
            }))
        }
        "Slice" => {
            let mut start = vec![0; a.len()];
            for (&ax, &offset) in arg(3).indices.iter().zip(&arg(1).indices) {
                start[axis(ax, a.len())] = offset as usize
            }
            Op::Map(mapping(shape, |c| {
                a.iter()
                    .enumerate()
                    .fold(0, |off, (i, n)| off * n + c[i] + start[i])
            }))
        }
        "Gather" => {
            let n = *a.last().unwrap();
            let i = arg(1).indices[0] as usize;
            Op::Map(
                (0..shape.iter().product::<usize>())
                    .map(|k| k * n + i)
                    .collect(),
            )
        }
        "Pad" => Op::Map((0..480).chain([478]).collect()),
        "Concat" => Op::Concat(axis(attr("axis").1, a.len())),
        "Split" => Op::Split,
        "ReduceSum" => Op::Reduce(axis(arg(1).indices[0], a.len())),
        "Conv" => Op::Conv {
            groups: attr("group").1 as usize,
            stride: attr("strides").2[1] as usize,
            pad: attr("pads").2[1] as usize,
            kernel: arg(1).shape[3],
        },
        "Gemm" => {
            let w = arg(1);
            let (outputs, inputs) = (w.shape[0], w.shape[1]);
            Op::Matrix(Matrix::new(inputs, outputs, |i, o| {
                w.values[o * inputs + i]
            }))
        }
        "MatMul" => {
            let w = arg(1);
            let (inputs, outputs) = (*a.last().unwrap(), *shape.last().unwrap());
            if w.values.len() == inputs * outputs && outputs.is_multiple_of(PANEL) {
                Op::Matrix(Matrix::new(inputs, outputs, |i, o| {
                    w.values[i * outputs + o]
                }))
            } else {
                Op::MatMul
            }
        }
        "LayerNormalization" => Op::Norm,
        "GRU" => Op::Gru([0, 1].map(|direction| {
            [1, 2].map(|k| {
                let w = &arg(k).values[direction * 192 * 64..];
                Matrix::new(64, 192, |i, o| w[o * 64 + i])
            })
        })),
        other => return Err(error(format!("unsupported operator {other}"))),
    })
}
/// The same reordering in a form that moves more than one value at a time, if there is one.
fn simplify(map: Map) -> Op {
    let rows = map.get(1).copied().unwrap_or(0);
    if rows > 1 && map.len().is_multiple_of(rows) {
        let cols = map.len() / rows;
        if map
            .iter()
            .enumerate()
            .all(|(i, &k)| k == i % cols * rows + i / cols)
        {
            return Op::Transpose(rows);
        }
    }
    let run = 1 + map.windows(2).take_while(|w| w[1] == w[0] + 1).count();
    let even = |part: &[usize]| part.iter().enumerate().all(|(i, &k)| k == part[0] + i);
    if run >= 8 && map.len().is_multiple_of(run) && map.chunks(run).all(even) {
        return Op::Runs(run, map.chunks(run).map(|part| part[0]).collect());
    }
    Op::Map(map)
}

/// Let values that are not needed at the same time share a buffer. Fewer of them stay closer to
/// the CPU. `slots` are the buffers so far; those in `keep` stay as they are.
fn share(steps: &mut [Step], slots: Vec<Vec<f32>>, keep: &[bool]) -> (Vec<usize>, Vec<Vec<f32>>) {
    let mut last = vec![0; slots.len()];
    for (at, step) in steps.iter().enumerate() {
        for v in step.src.iter().chain(&step.out) {
            last[v.slot] = at;
        }
    }
    let mut place = vec![usize::MAX; slots.len()];
    let mut size: Vec<usize> = vec![];
    let mut fixed = vec![];
    for (i, values) in slots.into_iter().enumerate() {
        if keep[i] {
            place[i] = fixed.len();
            size.push(values.len());
            fixed.push(values);
        }
    }
    let mut free: Vec<usize> = vec![];
    for (at, step) in steps.iter().enumerate() {
        for v in &step.out {
            if keep[v.slot] {
                continue;
            }
            // The tightest fit, and of those the one that was used last.
            let best = (0..free.len())
                .rev()
                .filter(|&i| size[free[i]] >= v.len)
                .min_by_key(|&i| size[free[i]]);
            place[v.slot] = match best {
                Some(i) => free.remove(i),
                None => {
                    size.push(v.len);
                    size.len() - 1
                }
            };
        }
        let mut done: Vec<_> = step.src.iter().chain(&step.out).map(|v| v.slot).collect();
        done.sort_unstable();
        done.dedup();
        free.extend(
            done.into_iter()
                .filter(|&slot| !keep[slot] && last[slot] == at)
                .map(|slot| place[slot]),
        );
    }
    for v in steps
        .iter_mut()
        .flat_map(|s| s.src.iter_mut().chain(&mut s.out))
    {
        v.slot = place[v.slot];
    }
    let new = size[fixed.len()..].iter().map(|&n| vec![0.; n]);
    let slots = fixed.into_iter().chain(new).collect();
    (place, slots)
}

pub(super) struct Network {
    slots: Vec<Vec<f32>>,
    steps: Vec<Step>,
    spec: View,
    state: View,
    enhanced: View,
    next: View,
    level: Level,
}

/// Sets the thread's flush-to-zero and denormals-are-zero bits, and puts the old value back.
struct TinyAsZero(#[cfg(target_arch = "x86_64")] u32);

impl TinyAsZero {
    fn enter() -> Self {
        #[cfg(target_arch = "x86_64")]
        {
            let mut old = 0u32;
            // SAFETY: only stores and loads the floating-point control word. Rounding and
            // exception masks stay as they were, and `drop` restores the rest.
            unsafe {
                core::arch::asm!("stmxcsr [{}]", in(reg) &mut old, options(nostack));
                let new = old | 0x8040;
                core::arch::asm!("ldmxcsr [{}]", in(reg) &new, options(nostack, readonly));
            }
            Self(old)
        }
        #[cfg(not(target_arch = "x86_64"))]
        Self()
    }
}

impl Drop for TinyAsZero {
    fn drop(&mut self) {
        // SAFETY: restores the value read in `enter`.
        #[cfg(target_arch = "x86_64")]
        unsafe {
            core::arch::asm!("ldmxcsr [{}]", in(reg) &self.0, options(nostack, readonly));
        }
    }
}

/// Instruction set, chosen once when the model is loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// Every 64-bit PC.
    Base,
    /// AVX2 with fused multiply-add (Intel since 2013, AMD since 2015).
    Avx2,
    Avx512,
}

impl Level {
    pub fn detect() -> Self {
        #[cfg(target_arch = "x86_64")]
        {
            let avx2 = is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma");
            if avx2
                && is_x86_feature_detected!("avx512f")
                && is_x86_feature_detected!("avx512bw")
                && is_x86_feature_detected!("avx512vl")
                && is_x86_feature_detected!("avx512dq")
            {
                return Self::Avx512;
            }
            if avx2 {
                return Self::Avx2;
            }
        }
        Self::Base
    }
}

#[inline(always)]
fn execute<const L: u8>(steps: &[Step], slots: &mut [Vec<f32>]) {
    for step in steps {
        step.execute::<L>(slots);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
fn execute_avx2(steps: &[Step], slots: &mut [Vec<f32>]) {
    execute::<AVX2>(steps, slots);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma,avx512f,avx512bw,avx512vl,avx512dq")]
fn execute_avx512(steps: &[Step], slots: &mut [Vec<f32>]) {
    execute::<AVX512>(steps, slots);
}

impl Network {
    pub(crate) fn load(g: Graph) -> io::Result<Self> {
        let mut shapes: HashMap<_, _> = g.shapes.into_iter().collect();
        let mut data = Vec::new();
        let mut ids = HashMap::new();
        for name in ["spec", "state_in"] {
            ids.insert(name.to_owned(), data.len());
            data.push(TensorData::blank(
                shapes
                    .remove(name)
                    .ok_or_else(|| error("missing input shape"))?,
            ));
        }
        for t in g.constants {
            let (values, indices) = match t.values {
                Values::Float(v) => (v, vec![]),
                Values::Index(v) => (vec![], v),
            };
            ids.insert(t.name, data.len());
            data.push(TensorData {
                shape: t.dims,
                values,
                indices,
            });
        }
        // Reshaped and cut out values keep their own shapes, but stay where they are.
        let mut views: Vec<View> = data
            .iter()
            .enumerate()
            .map(|(i, t)| View::whole(i, t.values.len()))
            .collect();
        let given = data.len();
        let mut steps = vec![];
        for node in g.nodes {
            let mut src = node
                .inputs
                .iter()
                .map(|s| if s.is_empty() { 0 } else { ids[s] })
                .collect::<Vec<_>>();
            let mut op = compile(&node, &src, &data, &shapes[&node.outputs[0]])?;
            let shape = &shapes[&node.outputs[0]];
            // These hold their weights themselves.
            match op {
                Op::Matrix(_) => drop(src.remove(1)),
                Op::Gru(_) => src = vec![src[0], src[3], src[5]],
                _ => {}
            }
            let first = match &op {
                Op::Copy => Some(0),
                Op::Map(map) if map.windows(2).all(|w| w[1] == w[0] + 1) => Some(map[0]),
                _ => None,
            };
            if let Some(first) = first {
                let from = views[src[0]];
                ids.insert(node.outputs[0].clone(), data.len());
                views.push(View {
                    slot: from.slot,
                    start: from.start + first,
                    len: shape.iter().product(),
                });
                data.push(TensorData {
                    shape: shape.clone(),
                    values: vec![],
                    indices: vec![],
                });
                continue;
            }
            if let Op::Map(map) = op {
                op = simplify(map);
            }
            assert!(node.outputs.len() <= OUTPUTS);
            let mut out = vec![];
            for name in &node.outputs {
                ids.insert(name.clone(), data.len());
                let value = TensorData::blank(shapes[name].clone());
                out.push(View::whole(data.len(), value.values.len()));
                data.push(value);
            }
            views.extend(&out);
            steps.push(Step {
                input_shape: data[src[0]].shape.clone(),
                output_shape: shape.clone(),
                src: src.iter().map(|&i| views[i]).collect(),
                out,
                op,
            });
        }
        let mut ends = ["spec", "state_in", "spec_e", "state_out"].map(|name| views[ids[name]]);
        let mut keep: Vec<_> = (0..data.len()).map(|i| i < given).collect();
        for v in &ends {
            keep[v.slot] = true;
        }
        let mut used = keep.clone();
        used[..given].fill(false);
        for v in steps.iter().flat_map(|s| &s.src).chain(&ends) {
            used[v.slot] = true;
        }
        let values = data.into_iter().zip(used);
        let values = values.map(|(t, used)| if used { t.values } else { vec![] });
        let values = values.collect();
        let (place, slots) = share(&mut steps, values, &keep);
        for v in &mut ends {
            v.slot = place[v.slot];
        }
        let [spec, state, enhanced, next] = ends;
        // `commit` exchanges these two.
        if [state, next]
            .iter()
            .any(|v| v.start != 0 || v.len != slots[v.slot].len())
        {
            return Err(error("unexpected state layout"));
        }
        Ok(Self {
            slots,
            steps,
            spec,
            state,
            enhanced,
            next,
            level: Level::detect(),
        })
    }
    /// Use a lower instruction set than the PC offers. Asking for a higher one changes nothing.
    pub(crate) fn limit(&mut self, level: Level) {
        self.level = match (level, Level::detect()) {
            (Level::Base, _) => Level::Base,
            (Level::Avx2, Level::Avx512) => Level::Avx2,
            (_, best) => best,
        };
    }
    pub(crate) fn level(&self) -> Level {
        self.level
    }
    /// After speech the averages in the state decay towards zero. Numbers too small for the normal
    /// format cost many times more, so they count as zero while the network runs.
    /// Returns the result and the next state, which counts only after `commit`.
    pub(crate) fn run(&mut self, spec: &[f32]) -> (&[f32], &[f32]) {
        self.slots[self.spec.slot].copy_from_slice(spec);
        let _tiny = TinyAsZero::enter();
        match self.level {
            // SAFETY: `level` never exceeds what this CPU reported.
            #[cfg(target_arch = "x86_64")]
            Level::Avx512 => unsafe { execute_avx512(&self.steps, &mut self.slots) },
            // SAFETY: as above.
            #[cfg(target_arch = "x86_64")]
            Level::Avx2 => unsafe { execute_avx2(&self.steps, &mut self.slots) },
            _ => execute::<BASE>(&self.steps, &mut self.slots),
        }
        (self.enhanced.of(&self.slots), self.next.of(&self.slots))
    }
    /// Go on from the state that the last `run` returned.
    pub(crate) fn commit(&mut self) {
        self.slots.swap(self.state.slot, self.next.slot);
    }
    pub(crate) fn set_state(&mut self, state: &[f32]) {
        self.slots[self.state.slot].copy_from_slice(state);
    }
}

#[inline(always)]
fn gru<const L: u8>(
    x: &[f32],
    weights: &[[Matrix; 2]; 2],
    b: &[f32],
    initial: &[f32],
    out: &mut [f32],
    last: &mut [f32],
) {
    let len = x.len() / 64;
    for (direction, [from_input, from_state]) in weights.iter().enumerate() {
        let mut h = [0.; 64];
        h.copy_from_slice(&initial[direction * 64..][..64]);
        let bias = &b[direction * 384..];
        let (mut a, mut z) = ([0.; 192], [0.; 192]);
        for i in 0..len {
            let at = if direction == 0 { i } else { len - 1 - i };
            from_input.apply::<L>(&x[at * 64..][..64], &bias[..192], &mut a);
            from_state.apply::<L>(&h, &bias[192..384], &mut z);
            let mut gate = [0.; 128];
            for k in 0..128 {
                gate[k] = sigmoid::<L>(a[k] + z[k]);
            }
            for k in 0..64 {
                let candidate = tanh::<L>(fused::<L>(gate[64 + k], z[128 + k], a[128 + k]));
                h[k] = fused::<L>(gate[k], h[k] - candidate, candidate);
            }
            out[at * 128 + direction * 64..][..64].copy_from_slice(&h);
        }
        last[direction * 64..][..64].copy_from_slice(&h);
    }
}
impl Step {
    #[inline(always)]
    fn execute<const L: u8>(&self, slots: &mut [Vec<f32>]) {
        // Taken out for the moment, so that the inputs can be read meanwhile. Nothing is allocated.
        let mut held = [const { Vec::new() }; OUTPUTS];
        for (buffer, v) in held.iter_mut().zip(&self.out) {
            *buffer = std::mem::take(&mut slots[v.slot]);
        }
        self.compute::<L>(slots, &mut held);
        for (buffer, v) in held.into_iter().zip(&self.out) {
            slots[v.slot] = buffer;
        }
    }
    #[inline(always)]
    fn compute<const L: u8>(&self, slots: &[Vec<f32>], held: &mut [Vec<f32>; OUTPUTS]) {
        let (y, rest) = held.split_first_mut().unwrap();
        let get = |i: usize| self.src[i].of(slots);
        let x = get(0);
        let shape = &self.input_shape;
        let out = &mut y[..self.out[0].len];
        match &self.op {
            Op::Copy => unreachable!("views are resolved at load"),
            Op::Runs(run, starts) => {
                for (d, &i) in out.chunks_exact_mut(*run).zip(starts) {
                    d.copy_from_slice(&x[i..][..*run]);
                }
            }
            Op::Transpose(rows) => transpose::<L>(x, out, *rows),
            Op::Map(map) => {
                for (d, &i) in out.iter_mut().zip(map) {
                    *d = x[i]
                }
            }
            Op::Unary(kind) => match kind {
                Unary::Relu => unary(x, out, |x| x.max(0.)),
                Unary::Sigmoid => unary(x, out, sigmoid::<L>),
                Unary::Tanh => unary(x, out, tanh::<L>),
                Unary::Sqrt => unary(x, out, f32::sqrt),
                Unary::Log => unary(x, out, f32::ln),
                Unary::Square => unary(x, out, |x| x * x),
            },
            Op::Binary(f, l, r) => {
                let b = get(1);
                #[inline(always)]
                fn apply(
                    a: &[f32],
                    b: &[f32],
                    l: &[usize],
                    r: &[usize],
                    out: &mut [f32],
                    f: impl Fn(f32, f32) -> f32,
                ) {
                    if l.is_empty() && r.is_empty() {
                        for ((d, &x), &y) in out.iter_mut().zip(a).zip(b) {
                            *d = f(x, y);
                        }
                    } else if l.is_empty() && b.len() == 1 {
                        for (d, &x) in out.iter_mut().zip(a) {
                            *d = f(x, b[0]);
                        }
                    } else {
                        for (i, d) in out.iter_mut().enumerate() {
                            *d = f(
                                a[l.get(i).copied().unwrap_or(i)],
                                b[r.get(i).copied().unwrap_or(i)],
                            );
                        }
                    }
                }
                match f {
                    Binary::Add => apply(x, b, l, r, out, |x, y| x + y),
                    Binary::Mul => apply(x, b, l, r, out, |x, y| x * y),
                    Binary::Div => apply(x, b, l, r, out, |x, y| x / y),
                    Binary::Sub => apply(x, b, l, r, out, |x, y| x - y),
                }
            }
            Op::Reduce(axis) => {
                let stride = shape[axis + 1..].iter().product::<usize>();
                let size = shape[*axis];
                for (d, block) in out
                    .chunks_exact_mut(stride)
                    .zip(x.chunks_exact(stride * size))
                {
                    d.fill(0.);
                    for row in block.chunks_exact(stride) {
                        for (v, s) in d.iter_mut().zip(row) {
                            *v += s;
                        }
                    }
                }
            }
            Op::Concat(axis) => {
                let rows = shape[..*axis].iter().product::<usize>();
                let mut pos = 0;
                for row in 0..rows {
                    for v in &self.src {
                        let b = v.of(slots);
                        let n = b.len() / rows;
                        out[pos..pos + n].copy_from_slice(&b[row * n..][..n]);
                        pos += n;
                    }
                }
            }
            Op::Split => {
                let n = shape[1] / 3;
                for (k, d) in [out, &mut rest[0][..self.out[1].len]]
                    .into_iter()
                    .enumerate()
                {
                    for (row, part) in x.chunks_exact(n * 3).zip(d.chunks_exact_mut(n)) {
                        part.copy_from_slice(&row[n * k..][..n]);
                    }
                }
                for (row, part) in x
                    .chunks_exact(n * 3)
                    .zip(rest[1][..self.out[2].len].chunks_exact_mut(n))
                {
                    part.copy_from_slice(&row[2 * n..]);
                }
            }
            Op::Matrix(w) => {
                let bias = if self.src.len() == 2 { get(1) } else { &[] };
                let k = *shape.last().unwrap();
                let n = *self.output_shape.last().unwrap();
                for (a, d) in x.chunks_exact(k).zip(out.chunks_exact_mut(n)) {
                    w.apply::<L>(a, bias, d);
                }
            }
            Op::MatMul => {
                let k = *shape.last().unwrap();
                let n = *self.output_shape.last().unwrap();
                for (i, (a, d)) in x.chunks_exact(k).zip(out.chunks_exact_mut(n)).enumerate() {
                    affine::<L>(a, &get(1)[i * n * k..][..n * k], d);
                }
            }
            Op::Norm => {
                let n = *shape.last().unwrap();
                for (a, d) in x.chunks_exact(n).zip(out.chunks_exact_mut(n)) {
                    normalize::<L>(a, get(1), get(2), d);
                }
            }
            Op::Gru(w) => gru::<L>(x, w, get(1), get(2), out, &mut rest[0]),
            Op::Conv {
                groups,
                stride,
                pad,
                kernel,
            } => {
                let (kernel, pad) = (*kernel, *pad);
                // In this graph each convolution spans the entire input height.
                let width = shape[3];
                let n = self.output_shape[3];
                let rows = shape[1] * shape[2] / groups;
                let weights = get(1);
                let bias = if self.src.len() == 3 { get(2) } else { &[] };
                if *groups > 1 {
                    return match (kernel, stride) {
                        (1, 1) => separate::<L, 1, 1>(x, weights, bias, out, pad),
                        (3, 1) => separate::<L, 3, 1>(x, weights, bias, out, pad),
                        (3, 2) => separate::<L, 3, 2>(x, weights, bias, out, pad),
                        (3, 3) => separate::<L, 3, 3>(x, weights, bias, out, pad),
                        _ => unreachable!("not in this graph"),
                    };
                }
                if kernel == 1 {
                    return pointwise::<L>(x, weights, bias, out, n);
                }
                // The input once per place in the filter, moved so that the filter has one place.
                let moved = |to: &mut [f32], row: usize, j: usize| {
                    let a = &x[row * width..][..width];
                    let (skip, start) = (j.saturating_sub(pad), pad.saturating_sub(j));
                    let count = (width - skip).min(n - start);
                    to[start..][..count].copy_from_slice(&a[skip..][..count]);
                };
                if rows * kernel <= PLACES {
                    let mut all = [0.; PLACES * 480];
                    let all = &mut all[..rows * kernel * n];
                    for (at, to) in all.chunks_exact_mut(n).enumerate() {
                        moved(to, at / kernel, at % kernel);
                    }
                    return pointwise::<L>(all, weights, bias, out, n);
                }
                for (k, d) in out.chunks_exact_mut(n).enumerate() {
                    d.fill(bias.get(k).copied().unwrap_or(0.));
                    for (at, &weight) in weights[k * rows * kernel..][..rows * kernel]
                        .iter()
                        .enumerate()
                    {
                        let mut to = [0.; 480];
                        moved(&mut to[..n], at / kernel, at % kernel);
                        for (v, s) in d.iter_mut().zip(&to) {
                            *v = fused::<L>(*s, weight, *v);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn broadcast_across_singleton_and_batch() {
        assert_eq!(
            broadcast(&[2, 1], &[2, 2, 3]),
            vec![0, 0, 0, 1, 1, 1, 0, 0, 0, 1, 1, 1]
        );
        assert_eq!(broadcast(&[], &[2]), vec![0, 0]);
    }
    #[test]
    fn zero_weights_decay_in_both_directions() {
        let zero = || Matrix::new(64, 192, |_, _| 0.);
        let w = [0; 2].map(|_| [zero(), zero()]);
        let mut out = [0.; 4 * 128];
        let mut last = [0.; 128];
        gru::<BASE>(
            &[0.; 4 * 64],
            &w,
            &[0.; 768],
            &[1.; 128],
            &mut out,
            &mut last,
        );
        for (position, row) in out.as_chunks::<128>().0.iter().enumerate() {
            assert!((row[0] - 0.5f32.powi(position as i32 + 1)).abs() < 1e-6);
            assert!((row[64] - 0.5f32.powi(4 - position as i32)).abs() < 1e-6);
        }
        assert!(last.iter().all(|v| (v - 0.0625).abs() < 1e-6));
    }
}
