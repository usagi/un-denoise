//! Time per hop while a loud sound fades into exact silence, 10 ms every 10 ms as in real use: quiet UNMODEL
use std::time::{Duration, Instant};

fn main() -> std::io::Result<()> {
    let path = std::env::args().nth(1).expect("model file");
    let mut engine = undenoise_dpdf::Engine::open(path.as_ref())?;
    let mut seed = 1u32;
    let begin = Instant::now();
    let mut times = vec![];
    for hop in 0..2400u32 {
        let gain = if hop < 400 { 0.2 } else { 0. };
        let x = std::array::from_fn(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed as f32 / u32::MAX as f32 - 0.5) * gain
        });
        std::thread::sleep(
            (begin + Duration::from_millis(10) * hop).saturating_duration_since(Instant::now()),
        );
        let start = Instant::now();
        engine.step(&x)?;
        times.push(start.elapsed().as_secs_f64() * 1e3);
        if hop % 400 == 399 {
            times.sort_by(f64::total_cmp);
            println!(
                "{:>2} s  median {:.3} ms  99% {:.3}  worst {:.3}",
                (hop + 1) / 100,
                times[200],
                times[395],
                times[399]
            );
            times.clear();
        }
    }
    Ok(())
}
