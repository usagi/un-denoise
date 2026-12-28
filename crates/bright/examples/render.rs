//! Raw mono f32 at 48 kHz, with the time per hop: render IN OUT TENTHS_OF_A_SEMITONE
use std::{error::Error, fs, time::Instant};
use undenoise_bright::{Brighter, HOP};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, output, amount] = &args[..] else {
        return Err("render IN OUT TENTHS_OF_A_SEMITONE".into());
    };
    let amount = amount.parse()?;
    let raw = fs::read(input)?;
    let sound: Vec<f32> = raw
        .as_chunks()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    let mut effect = Brighter::default();
    let (mut all, mut times) = (vec![], vec![]);
    for hop in sound.as_chunks::<HOP>().0 {
        let mut out = [0.; HOP];
        let start = Instant::now();
        effect.process(hop, &mut out, amount);
        times.push(start.elapsed().as_secs_f64() * 1e3);
        all.extend(out.iter().flat_map(|v| v.to_le_bytes()));
    }
    fs::write(output, all)?;
    let mean = times.iter().sum::<f64>() / times.len() as f64;
    times.sort_by(f64::total_cmp);
    let worst = times.last().ok_or("empty input")?;
    println!(
        "mean {mean:.4} ms of 10  worst {worst:.4}  = {:.2} % of a core",
        mean * 10.
    );
    Ok(())
}
