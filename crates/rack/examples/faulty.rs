//! A stand-in for a plug-in that misbehaves on purpose. Used by `tests/faults.rs`.
//! faulty LINK MODE [NUMBER] [FILE]: with FILE, the fault happens only while that file does not exist.
#[cfg(all(windows, target_arch = "x86_64"))]
fn main() -> std::io::Result<()> {
    use std::{io, thread::sleep, time::Duration};
    use undenoise_host::{Effect, HOP};
    use undenoise_rack::{Link, serve};

    struct Faulty {
        mode: String,
        number: u64,
        hop: u64,
        held: std::collections::VecDeque<f32>,
    }
    impl Effect for Faulty {
        fn latency(&self) -> u32 {
            if self.mode == "delay" {
                self.number as u32
            } else {
                0
            }
        }
        fn process(&mut self, input: &[f32], output: &mut [f32]) -> io::Result<()> {
            self.hop += 1;
            match self.mode.as_str() {
                "crash" if self.hop == self.number => std::process::abort(),
                "hang" if self.hop == self.number => loop {
                    sleep(Duration::from_secs(1));
                },
                "slow" => sleep(Duration::from_millis(self.number)),
                "stumble" if self.hop.is_multiple_of(self.number) => {
                    sleep(Duration::from_millis(15))
                }
                "nan" => {
                    output.fill(f32::NAN);
                    return Ok(());
                }
                "swallow" if self.hop < self.number => {
                    output.fill(0.);
                    return Ok(());
                }
                _ => {}
            }
            if self.mode == "tail" {
                for (y, x) in output.iter_mut().zip(input) {
                    *y = self.held.pop_front().unwrap();
                    self.held.push_back(x * 0.5 + *y * 0.8);
                }
                return Ok(());
            }
            self.held.extend(input);
            for (y, x) in output.iter_mut().zip(self.held.drain(..HOP)) {
                *y = x * 0.5;
            }
            Ok(())
        }
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    let link = Link::inherit(&args[0])?;
    let mut mode = args[1].clone();
    if let Some(mark) = args.get(3) {
        if std::path::Path::new(mark).exists() {
            mode = "gain".into();
        }
        std::fs::write(mark, "")?;
    }
    if mode == "refuse" {
        link.fail("no licence");
        return Ok(());
    }
    // A Rack supplies a state path as the second argument, not a frame count.
    let number = if mode == "delay700" {
        mode = "delay".into();
        700
    } else {
        args.get(2).and_then(|n| n.parse().ok()).unwrap_or(0)
    };
    let held = vec![
        0.;
        if mode == "tail" || mode == "hidden" {
            1700
        } else if mode == "delay" {
            number as usize
        } else {
            0
        }
    ]
    .into();
    serve(
        &link,
        &mut Faulty {
            mode,
            number,
            hop: 0,
            held,
        },
    )
}
#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {}
