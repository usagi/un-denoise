//! Raw f32 sound at 48 kHz to one line per 10 ms: a i u e o closed. Load goes to stderr.
use std::time::Instant;
use undenoise_lips::{HOP, Lips};

fn main() -> std::io::Result<()> {
    let path = std::env::args().nth(1).expect("a file of raw f32 sound");
    let bytes = std::fs::read(path)?;
    let sound: Vec<f32> = (bytes.as_chunks::<4>().0.iter())
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    let mut lips = Lips::default();
    let began = Instant::now();
    let shapes: Vec<_> = (sound.as_chunks::<HOP>().0.iter())
        .map(|hop| lips.hear(hop))
        .collect();
    let load = began.elapsed().as_secs_f64() / (sound.len() as f64 / 48_000.) * 100.;
    for m in shapes {
        let [a, i, u, e, o] = m.vowels;
        println!("{a:.3} {i:.3} {u:.3} {e:.3} {o:.3} {:.3}", m.closed);
    }
    eprintln!("{load:.3} % of one core");
    Ok(())
}
