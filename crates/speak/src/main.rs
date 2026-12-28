//! Started by the audio service with `run`, and by the window with `voices`.
#[cfg(all(windows, target_arch = "x86_64"))]
mod http;
#[cfg(all(windows, target_arch = "x86_64"))]
mod programs;
#[cfg(all(windows, target_arch = "x86_64"))]
mod sound;

#[cfg(all(windows, target_arch = "x86_64"))]
mod app {
    use super::*;
    use std::{
        collections::VecDeque,
        io::{self, BufRead, Write},
        sync::mpsc::{RecvTimeoutError, channel},
        thread,
        time::{Duration, Instant},
    };
    use undenoise_speak::{FASTEST, Order, SLOWEST, Say, Voice};

    /// How often a program that does not answer is asked again.
    const AGAIN: Duration = Duration::from_secs(3);

    /// Letters that are said in one go.
    const BREATH: usize = 130;

    fn say(what: &Say, sound: &[f32]) {
        let mut out = io::stdout().lock();
        let mut bytes = serde_json::to_vec(what).unwrap_or_default();
        bytes.push(b'\n');
        let pcm = |x: &f32| ((x.clamp(-1., 1.) * 32767.) as i16).to_le_bytes();
        bytes.extend(sound.iter().flat_map(pcm));
        if out.write_all(&bytes).and_then(|()| out.flush()).is_err() {
            // Nobody listens any more.
            std::process::exit(0);
        }
    }

    #[derive(Default)]
    struct Mouth {
        manner: Option<(Voice, u32)>,
        ready: bool,
        waiting: VecDeque<(u64, String)>,
    }
    impl Mouth {
        fn follow(&mut self, order: Order) {
            match order {
                Order::Use { voice, speed } => {
                    let same = self.manner.as_ref().is_some_and(|m| m.0 == voice);
                    self.ready &= same;
                    self.manner = Some((voice, speed.clamp(SLOWEST, FASTEST)));
                }
                Order::Say { id, text } => self.waiting.push_back((id, text)),
                Order::Forget => self.waiting.clear(),
            }
        }
        /// Everything that waits, as far as it can be said in one go. A program that needs seconds
        /// for each start would never catch up otherwise.
        fn breath(&mut self) -> Option<(u64, String)> {
            let (mut id, mut all) = self.waiting.pop_front()?;
            while let Some((next, text)) = self.waiting.front()
                && all.chars().count() + text.chars().count() < BREATH
            {
                match all.chars().last() {
                    Some(c) if c.is_ascii_alphanumeric() => all.push_str(". "),
                    Some(c) if c.is_alphanumeric() => all.push('。'),
                    _ => {}
                }
                all.push_str(text);
                id = *next;
                self.waiting.pop_front();
            }
            Some((id, all))
        }
        fn work(&mut self) {
            let Some((voice, speed)) = self.manner.clone() else {
                return;
            };
            let result = if !self.ready {
                programs::warm(&voice, speed).map(|()| {
                    self.ready = true;
                    say(&Say::Ready, &[]);
                })
            } else if let Some((id, text)) = self.breath() {
                programs::make(&voice, speed, &text).map(|sound| {
                    let samples = sound.len();
                    say(&Say::Sound { id, samples }, &sound);
                })
            } else {
                Ok(())
            };
            if let Err(e) = result {
                // Late sentences would only confuse.
                self.ready = false;
                self.waiting.clear();
                let detail = format!("{}: {e}", voice.program.name());
                say(&Say::Trouble { detail }, &[]);
            }
        }
    }

    fn run() -> io::Result<()> {
        let (tell, orders) = channel();
        thread::spawn(move || {
            for line in io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if let Ok(order) = serde_json::from_str(&line)
                    && tell.send(order).is_err()
                {
                    break;
                }
            }
            // Also breaks off a sentence that is being made.
            programs::leave();
        });
        let mut mouth = Mouth::default();
        programs::tidy();
        // After a failure, the next attempt comes no earlier than this.
        let mut retry: Option<Instant> = None;
        loop {
            let pause = match (&mouth.manner, retry) {
                (Some(_), Some(at)) => at.saturating_duration_since(Instant::now()),
                (Some(_), None) if !mouth.ready || !mouth.waiting.is_empty() => Duration::ZERO,
                _ => Duration::from_secs(3600),
            };
            match orders.recv_timeout(pause) {
                Ok(order) => {
                    // Another voice is tried at once, more words are not.
                    if matches!(order, Order::Use { .. }) {
                        retry = None;
                    }
                    mouth.follow(order);
                    if retry.is_some() {
                        mouth.waiting.clear();
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    mouth.work();
                    let failed = mouth.manner.is_some() && !mouth.ready;
                    retry = failed.then(|| Instant::now() + AGAIN);
                }
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }

    pub fn start() -> io::Result<()> {
        let args: Vec<_> = std::env::args().skip(1).collect();
        match args.iter().map(|a| &**a).collect::<Vec<_>>()[..] {
            ["run"] => run(),
            ["voices"] => {
                programs::cast(|found| {
                    let mut out = io::stdout().lock();
                    let _ = serde_json::to_writer(&mut out, &found);
                    let _ = writeln!(out);
                });
                Ok(())
            }
            _ => Err(io::Error::other("undenoise-speak run|voices")),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn sentences_that_wait_are_said_together() {
            let mut mouth = Mouth::default();
            let long = "あ".repeat(BREATH);
            for (id, text) in ["はい", "そう？", "ok", &long, "次"]
                .into_iter()
                .enumerate()
            {
                let (id, text) = (id as u64, text.into());
                mouth.follow(Order::Say { id, text });
            }
            let first = (2, "はい。そう？ok".to_string());
            assert_eq!(mouth.breath(), Some(first));
            assert_eq!(mouth.breath(), Some((3, long)));
            mouth.follow(Order::Forget);
            assert_eq!(mouth.breath(), None);
        }
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn main() {
    if let Err(e) = app::start() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {
    eprintln!("Windows x64 required");
    std::process::exit(1)
}
