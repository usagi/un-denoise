//! DPDFNet2 for 48 kHz speech, run by plain Rust code on the CPU.
//!
//! One `step` takes and returns 10 ms. The output is `DELAY` samples behind the input.
//! After `open`, `step` allocates nothing, takes no lock and touches no file.
mod math;
mod model;
mod net;

pub use model::{Graph, Node, Tensor, Values};
pub use net::Level;

use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use sha2::{Digest, Sha256};
use std::{io, path::Path, sync::Arc};

pub const RATE: usize = 48_000;
/// 10 ms.
pub const HOP: usize = 480;
pub type Frame = [f32; HOP];

const N: usize = HOP * 2;
/// 50 ms: 40 ms the network looks ahead, and 10 ms of overlap between frames.
pub const DELAY: usize = 5 * HOP;
const STATE: usize = 56_436;
/// SHA-256 of the one model file this engine runs.
pub const MODEL_SHA256: &str = "afcfe62bcaa44c6ad37748822a6baa1ca3dc01f604a541d834808cc3d7f64d33";
const MODEL_MAX: u64 = 16 << 20;

pub struct Engine {
    net: net::Network,
    initial: Vec<f32>,
    window: [f32; N],
    fft: Arc<dyn Fft<f32>>,
    ifft: Arc<dyn Fft<f32>>,
    scratch: Vec<Complex32>,
    previous: Frame,
    overlap: Frame,
}

impl Engine {
    pub fn open(model: &Path) -> io::Result<Self> {
        let size = std::fs::metadata(model)?.len();
        if size > MODEL_MAX {
            return Err(io::Error::other("not a U.N. DeNoise model"));
        }
        Self::from_bytes(&std::fs::read(model)?)
    }

    pub fn from_bytes(bytes: &[u8]) -> io::Result<Self> {
        // The graph itself is not validated, so only the reviewed file may run.
        if format!("{:x}", Sha256::digest(bytes)) != MODEL_SHA256 {
            return Err(io::Error::other("unknown or damaged model"));
        }
        let mut graph = Graph::from_bytes(bytes)?;
        let mut initial = std::mem::take(&mut graph.initial);
        initial.resize(STATE, 0.);
        let mut net = net::Network::load(graph)?;
        net.set_state(&initial);
        let mut planner = FftPlanner::new();
        let (fft, ifft) = (planner.plan_fft_forward(N), planner.plan_fft_inverse(N));
        let scratch = fft
            .get_inplace_scratch_len()
            .max(ifft.get_inplace_scratch_len());
        Ok(Self {
            net,
            initial,
            window: std::array::from_fn(|i| {
                let phase = std::f64::consts::PI * (i as f64 + 0.5) / N as f64;
                (std::f64::consts::FRAC_PI_2 * phase.sin().powi(2)).sin() as f32
            }),
            fft,
            ifft,
            scratch: vec![Complex32::default(); scratch],
            previous: [0.; HOP],
            overlap: [0.; HOP],
        })
    }

    pub fn level(&self) -> Level {
        self.net.level()
    }

    /// Run with a lower instruction set than this PC offers, to compare or to track down a fault.
    pub fn limit(&mut self, level: Level) {
        self.net.limit(level);
    }

    /// Forget everything heard so far.
    pub fn reset(&mut self) {
        self.net.set_state(&self.initial);
        self.previous.fill(0.);
        self.overlap.fill(0.);
    }

    /// Clean the next 10 ms. After an error the engine still holds its last good state.
    pub fn step(&mut self, x: &Frame) -> io::Result<Frame> {
        let mut buf = [Complex32::default(); N];
        for i in 0..HOP {
            buf[i].re = self.previous[i] * self.window[i];
            buf[i + HOP].re = x[i] * self.window[i + HOP];
        }
        self.fft.process_with_scratch(&mut buf, &mut self.scratch);
        let mut spec = [0f32; N + 2];
        for (v, z) in spec.as_chunks_mut::<2>().0.iter_mut().zip(&buf) {
            *v = [z.re, z.im];
        }
        let (bins, memory) = self.net.run(&spec);
        // Checks every value without leaving early, so the loop stays vector code.
        let bad = |list: &[f32]| list.iter().fold(0u32, |n, v| n | u32::from(!v.is_finite())) != 0;
        if bad(bins) || bad(memory) {
            return Err(io::Error::other("the model produced invalid values"));
        }
        for (z, v) in buf.iter_mut().zip(bins.as_chunks::<2>().0) {
            *z = Complex32::new(v[0], v[1]);
        }
        buf[0].im = 0.;
        buf[HOP].im = 0.;
        for i in HOP + 1..N {
            buf[i] = buf[N - i].conj();
        }
        self.ifft.process_with_scratch(&mut buf, &mut self.scratch);
        let frame: Frame =
            std::array::from_fn(|i| self.overlap[i] + buf[i].re * self.window[i] / N as f32);
        let tail: Frame =
            std::array::from_fn(|i| buf[HOP + i].re * self.window[HOP + i] / N as f32);
        if bad(&frame) || bad(&tail) {
            return Err(io::Error::other("the model produced invalid values"));
        }
        self.net.commit();
        self.previous = *x;
        self.overlap = tail;
        Ok(frame)
    }
}
