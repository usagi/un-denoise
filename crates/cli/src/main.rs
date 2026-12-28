//! Clean recorded files with the noise removal of the app, and compare two renders.
#![forbid(unsafe_code)]
mod audio;

use std::{
    env,
    ffi::OsString,
    fs::File,
    io::{self, BufReader, Read},
    path::Path,
    process::ExitCode,
};
use undenoise_dpdf::{DELAY, Engine, Frame, HOP, RATE};

const HELP: &str = "undenoise denoise INPUT OUTPUT [--model FILE.unmodel]
undenoise compare REF.f32 OUT.f32
Without --model, dpdfnet2-48k.unmodel beside the program is used.
Audio: 48 kHz mono, .wav (PCM16 or float32 in, PCM16 out) or raw little-endian .f32.
The output must be a new file.";

fn sample(r: &mut impl Read) -> io::Result<Option<f32>> {
    let mut b = [0; 4];
    if r.read(&mut b[..1])? == 0 {
        return Ok(None);
    }
    r.read_exact(&mut b[1..])?;
    let v = f32::from_le_bytes(b);
    if !v.is_finite() {
        return Err(io::Error::other("non-finite sample"));
    }
    Ok(Some(v))
}
#[derive(Default, Debug)]
struct Metrics {
    n: u64,
    errors: u64,
    peak: f64,
    sum: f64,
    first: Option<u64>,
}
fn compare(mut a: impl Read, mut b: impl Read) -> io::Result<Metrics> {
    let mut m = Metrics::default();
    loop {
        match (sample(&mut a)?, sample(&mut b)?) {
            (None, None) if m.n > 0 => return Ok(m),
            (None, None) => return Err(io::Error::other("empty input")),
            (Some(x), Some(y)) => {
                let d = f64::from(x) - f64::from(y);
                if d != 0. {
                    m.errors += 1;
                    m.first.get_or_insert(m.n);
                }
                m.peak = m.peak.max(d.abs());
                m.sum += d * d;
                m.n += 1;
            }
            _ => return Err(io::Error::other("length mismatch")),
        }
    }
}

/// The same length as the input, without the delay of the engine.
fn render(x: &[f32], mut step: impl FnMut(&Frame) -> io::Result<Frame>) -> io::Result<Vec<f32>> {
    let mut y = Vec::with_capacity(x.len() + DELAY + HOP);
    let mut rest = x;
    while y.len() < x.len() + DELAY {
        let mut frame = [0.; HOP];
        let (now, later) = rest.split_at(rest.len().min(HOP));
        frame[..now.len()].copy_from_slice(now);
        rest = later;
        y.extend(step(&frame)?);
    }
    y.drain(..DELAY);
    y.truncate(x.len());
    Ok(y)
}
fn denoise(input: &Path, output: &Path, model: Option<&Path>) -> io::Result<ExitCode> {
    audio::is_wave(output)?;
    if output.try_exists()? {
        return Err(io::Error::other("output already exists"));
    }
    let x = audio::read(input)?;
    let beside = env::current_exe()?.with_file_name("dpdfnet2-48k.unmodel");
    let model = model.unwrap_or(&beside);
    let mut engine = Engine::open(model)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", model.display())))?;
    let y = render(&x, |frame| engine.step(frame))?;
    let clipped = audio::write(output, &y)?;
    println!("samples={} clipped={clipped}", y.len());
    Ok(ExitCode::SUCCESS)
}
fn run(args: &[OsString]) -> io::Result<ExitCode> {
    if matches!(args,[op] if op=="--help" || op=="-h") {
        println!("{HELP}");
        return Ok(ExitCode::SUCCESS);
    }
    match args {
        [op, x, y] if op == "denoise" => return denoise(x.as_ref(), y.as_ref(), None),
        [op, x, y, flag, model] if op == "denoise" && flag == "--model" => {
            return denoise(x.as_ref(), y.as_ref(), Some(model.as_ref()));
        }
        _ => {}
    }
    let [op, x, y] = args else {
        return Err(io::Error::other(HELP));
    };
    if op != "compare" {
        return Err(io::Error::other(HELP));
    }
    let m = compare(
        BufReader::new(File::open(x)?),
        BufReader::new(File::open(y)?),
    )?;
    println!(
        "samples={} seconds={:.6} differences={} first={} peak={:.9e} rms={:.9e}",
        m.n,
        m.n as f64 / RATE as f64,
        m.errors,
        m.first.map_or_else(|| "none".to_owned(), |v| v.to_string()),
        m.peak,
        (m.sum / m.n as f64).sqrt()
    );
    Ok(ExitCode::from(u8::from(m.errors > 0)))
}
fn main() -> ExitCode {
    run(&env::args_os().skip(1).collect::<Vec<_>>()).unwrap_or_else(|e| {
        eprintln!("{e}");
        ExitCode::from(2)
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_render_keeps_length_and_place() {
        for n in [1, HOP - 1, HOP, HOP + 1, 7 * HOP + 17] {
            let x: Vec<f32> = (1..=n).map(|i| i as f32).collect();
            let mut line = std::collections::VecDeque::from(vec![0.; DELAY]);
            let y = render(&x, |frame| {
                line.extend(frame);
                Ok(std::array::from_fn(|_| line.pop_front().unwrap()))
            });
            assert_eq!(y.unwrap(), x);
        }
    }
    #[test]
    fn validation() {
        let data = 1f32.to_le_bytes();
        assert!(compare(&[][..], &[][..]).is_err());
        assert!(compare(&data[..], &[][..]).is_err());
        assert!(compare(&data[..3], &data[..3]).is_err());
        assert!(compare(&f32::NAN.to_le_bytes()[..], &data[..]).is_err());
        assert_eq!(compare(&data[..], &data[..]).unwrap().errors, 0);
        let m = compare(&data[..], &(-1f32).to_le_bytes()[..]).unwrap();
        assert_eq!((m.errors, m.first, m.peak, m.sum), (1, Some(0), 2., 4.));
    }
}
