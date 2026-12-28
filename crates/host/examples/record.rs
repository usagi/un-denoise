//! Research recording: raw input and processed output of one live route.
//! Opens the selected devices. Get endpoint IDs from `undenoise-service devices`.
#[cfg(all(windows, target_arch = "x86_64"))]
struct Voice(undenoise_dpdf::Engine);
#[cfg(all(windows, target_arch = "x86_64"))]
impl undenoise_host::Effect for Voice {
    fn latency(&self) -> u32 {
        undenoise_dpdf::DELAY as u32
    }
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> std::io::Result<()> {
        let frame = input.try_into().map_err(std::io::Error::other)?;
        output.copy_from_slice(&self.0.step(frame)?);
        Ok(())
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn main() -> std::io::Result<()> {
    use std::{io, path::PathBuf, sync::atomic::Ordering::Relaxed, thread, time::Duration};
    let args: Vec<_> = std::env::args().skip(1).collect();
    let bad = || io::Error::other("record MODEL.unmodel INPUT_ID OUTPUT_ID SECONDS NEW_DIR");
    let [model, input, output, seconds, dir] = &args[..] else {
        return Err(bad());
    };
    let seconds: u64 = seconds.parse().map_err(|_| bad())?;
    let controls = undenoise_host::Controls::default();
    let frames = thread::scope(|s| {
        s.spawn(|| {
            thread::sleep(Duration::from_secs(seconds));
            controls.stop.store(true, Relaxed);
        });
        undenoise_host::record(
            || {
                let engine = undenoise_dpdf::Engine::open(model.as_ref())?;
                Ok(Box::new(Voice(engine)))
            },
            input,
            output,
            &controls,
            &PathBuf::from(dir),
        )
    })?;
    println!("{:.1} s", frames as f64 / 48000.);
    Ok(())
}
#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {}
