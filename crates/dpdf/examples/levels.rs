//! Speed and agreement of the instruction sets this PC offers, on made-up sound: levels UNMODEL [SECONDS]
use std::time::Instant;
use undenoise_dpdf::{Engine, HOP, Level};

type Step<'a> = dyn FnMut(&[f32; HOP]) -> std::io::Result<[f32; HOP]> + 'a;

fn run(name: &str, x: &[f32], step: &mut Step) -> std::io::Result<Vec<f32>> {
    let (mut out, mut times) = (Vec::with_capacity(x.len()), Vec::new());
    for frame in x.as_chunks::<HOP>().0 {
        let start = Instant::now();
        out.extend(step(frame)?);
        times.push(start.elapsed().as_secs_f64() * 1e3);
    }
    times.sort_by(f64::total_cmp);
    let at = |q: usize| times[(times.len() - 1) * q / 100];
    println!(
        "{name:12} ms per 10 ms of sound: 10% {:.3}  median {:.3}  99% {:.3}",
        at(10),
        at(50),
        at(99)
    );
    Ok(out)
}

fn main() -> std::io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let model = args.first().expect("levels UNMODEL [SECONDS]");
    let seconds: usize = args.get(1).map_or(20, |v| v.parse().expect("seconds"));
    // A gliding, gated tone stack for the voice, and noise that comes and goes.
    let mut seed = 1u32;
    let mut phase = 0f32;
    let x: Vec<f32> = (0..seconds * 48_000)
        .map(|i| {
            let t = i as f32 / 48_000.;
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let noise = (seed as f32 / u32::MAX as f32 - 0.5) * 0.08 * (1. + (t * 0.9).sin());
            phase += (140. + 50. * (t * 2.1).sin()) / 48_000.;
            let voice: f32 = (1..24)
                .map(|k| (std::f32::consts::TAU * phase * k as f32).sin() / k as f32)
                .sum();
            noise + 0.08 * voice * (t * 3.).sin().max(0.)
        })
        .collect();
    let mut reference = Vec::new();
    for level in [Level::Base, Level::Avx2, Level::Avx512] {
        let mut engine = Engine::open(model.as_ref())?;
        engine.limit(level);
        if engine.level() != level {
            continue;
        }
        let y = run(&format!("{level:?}"), &x, &mut |f| engine.step(f))?;
        if reference.is_empty() {
            reference = y;
            continue;
        }
        let worst = y
            .iter()
            .zip(&reference)
            .map(|(a, b)| (a - b).abs())
            .fold(0., f32::max);
        let peak = y.iter().fold(0f32, |m, v| m.max(v.abs()));
        println!(
            "             loudest output {peak:.3}, largest difference {worst:.2e} ({:.1} steps of 16-bit sound)",
            worst * 32768.
        );
    }
    Ok(())
}
