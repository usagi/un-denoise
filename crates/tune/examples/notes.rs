//! Raw mono f32 at 48 kHz to notes, one per line: start and end in units of 10 ms, key, force.
use std::{error::Error, fs, time::Instant};
use undenoise_tune::{Event, HOP, Listener};

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::args().nth(1).ok_or("notes FILE")?;
    let raw = fs::read(path)?;
    let bytes = raw.as_chunks().0.iter();
    let sound: Vec<f32> = bytes.map(|b| f32::from_le_bytes(*b)).collect();
    let mut listener = Listener::default();
    let mut tell = |e| {
        if let Event::Off(n) = e {
            println!("{} {} {} {}", n.start, n.end, n.key, n.force);
        }
    };
    let start = Instant::now();
    for hop in sound.as_chunks::<HOP>().0 {
        listener.hear(hop, &mut tell);
    }
    listener.end(&mut tell);
    let spent = start.elapsed().as_secs_f64();
    eprintln!("{:.3}% of the time", spent / sound.len() as f64 * 48e5);
    Ok(())
}
