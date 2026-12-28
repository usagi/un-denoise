//! Run one plug-in the way the service does, on a made-up sound and without any device:
//! try_plugin PLUGIN.vst3 SETTINGS SECONDS [editor]
//! try_plugin PLUGIN.vst3 SETTINGS SECONDS INPUT OUTPUT [guard]
//! INPUT is raw f32 at 48 kHz, one channel, repeated as needed. OUTPUT is all
//! that would be sent, also while the plug-in does not work.
#[cfg(all(windows, target_arch = "x86_64"))]
fn main() -> std::io::Result<()> {
    use std::time::{Duration, Instant};
    use undenoise_host::{Effect, HOP};
    use undenoise_rack::{Health, Remote};
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let seconds: u32 = args[2]
        .to_str()
        .and_then(|s| s.parse().ok())
        .expect("seconds");
    let read = |path| -> std::io::Result<Vec<f32>> {
        let bytes = std::fs::read(path)?;
        let (samples, _) = bytes.as_chunks::<4>();
        Ok(samples.iter().map(|&b| f32::from_le_bytes(b)).collect())
    };
    let voice = args.get(4).map(|_| read(&args[3])).transpose()?;
    let (mut made, mut at) = (vec![], 0);
    let mut program = std::env::current_exe()?;
    program.pop();
    program.pop();
    let mut remote = Remote::open(
        program.join("undenoise-plugin.exe"),
        args[..2].to_vec(),
        args.get(5).is_some(),
    )?;
    let monitor = remote.monitor();
    let (begin, mut health, mut worst) = (Instant::now(), Health::Starting, Duration::ZERO);
    let mut swallowed = false;
    let (mut times, mut before, mut after, mut hops) = (vec![], 0f64, 0f64, 0u32);
    for hop in 0..seconds * 100 {
        let x: [f32; HOP] = std::array::from_fn(|i| {
            if let Some(v) = &voice {
                return v[(at + i) % v.len()];
            }
            let t = (hop as usize * HOP + i) as f32 / 48_000.;
            0.1 * [200., 1000., 5000.]
                .map(|f| (std::f32::consts::TAU * f * t).sin())
                .iter()
                .sum::<f32>()
        });
        std::thread::sleep(
            (begin + Duration::from_millis(10) * hop).saturating_duration_since(Instant::now()),
        );
        let mut y = [0f32; HOP];
        let start = Instant::now();
        remote.process(&x, &mut y)?;
        let spent = start.elapsed();
        made.extend(y.iter().flat_map(|v| v.to_le_bytes()));
        at += HOP;
        if monitor.swallowed() != swallowed {
            swallowed = !swallowed;
            println!(
                "{:5.1} s  swallowed: {swallowed}",
                begin.elapsed().as_secs_f32()
            );
        }
        if monitor.health() != health {
            health = monitor.health();
            println!(
                "{:5.1} s  {health:?}  delay {}",
                begin.elapsed().as_secs_f32(),
                remote.latency()
            );
            if health == Health::Working && args.get(3).is_some() && voice.is_none() {
                monitor.show();
            }
        }
        if health == Health::Working {
            worst = worst.max(spent);
            times.push(spent);
            hops += 1;
            let energy = |s: &[f32]| s.iter().map(|v| (v * v) as f64).sum::<f64>();
            before += energy(&x);
            after += energy(&y);
        }
    }
    if let Some(path) = args.get(4) {
        std::fs::write(path, made)?;
    }
    times.sort();
    if hops > 0 {
        let middle = times[times.len() / 2];
        println!(
            "round trip: median {middle:?}, worst {worst:?}; late hops {}; level {:+.2} dB",
            monitor.late(),
            10. * (after / before).log10()
        );
    }
    Ok(())
}
#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {}
