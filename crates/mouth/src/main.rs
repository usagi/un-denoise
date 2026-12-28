//! Passes the shape of the mouth on as UNMF 2, to the U.N. apps of the same user on this PC.
//! It joins them over named pipes and opens no network port.
#[cfg(all(windows, target_arch = "x86_64"))]
fn main() -> std::process::ExitCode {
    app::main()
}
#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {
    eprintln!("undenoise-mouth needs 64-bit Windows");
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod app {
    use std::{
        io::{self, Read, Write},
        process::ExitCode,
        sync::{Arc, Condvar, Mutex, mpsc},
        thread,
        time::{Duration, Instant},
    };
    use un_link_session::Wait;
    use un_motion_frame::{
        MouthMotion, MouthOrigin, MouthState, Subject, SubjectKind, TimestampBasis, UNMotionFrame,
    };
    use un_motion_frame_zenoh::{
        ZenohTopicStrategy, encode_frame,
        local::{Place, Role, open_in},
    };
    use undenoise_lips::{Say, Shape};

    const HELP: &str = "undenoise-mouth join [PLACE] [--target owner|companion|local KEY]\n\
        Reads shapes from its input. U.N. DeNoise starts it by itself.";
    /// From the middle of the sound that a shape was made of until it arrives here.
    const AGE: Duration = Duration::from_millis(20);
    const LOOK: Duration = Duration::from_secs(1);

    pub fn main() -> ExitCode {
        let args: Vec<_> = std::env::args().skip(1).collect();
        let (args, target) = match &args[..] {
            [head @ .., flag, mode, key]
                if flag == "--target"
                    && matches!(mode.as_str(), "owner" | "companion" | "local")
                    && undenoise_lips::dedicated_key(key) =>
            {
                (head, Some((mode.as_str(), key.as_str())))
            }
            other => (other, None),
        };
        // An isolated test place must never start a configured host on a different bus.
        if args.len() != 1 && matches!(target, Some(("local", _))) {
            let _ = say(&Say::Trouble {
                detail: "local routes cannot use a separate session place".into(),
            });
            return ExitCode::FAILURE;
        }
        let place = match args {
            [join] if join == "join" => Ok(Place::shared()),
            // For trials beside the real apps.
            [join, name] if join == "join" => Place::new(name.as_str(), 16),
            _ => {
                eprintln!("{HELP}");
                return ExitCode::from(2);
            }
        };
        let run = place.map_err(|e| e.to_string());
        match run.and_then(|p| join(&p, target).map_err(|e| e.to_string())) {
            Ok(()) => ExitCode::SUCCESS,
            Err(detail) => {
                let _ = say(&Say::Trouble { detail });
                ExitCode::FAILURE
            }
        }
    }
    fn say(what: &Say) -> io::Result<()> {
        let mut out = io::stdout().lock();
        writeln!(out, "{}", what.to_line())?;
        out.flush()
    }

    /// Only the newest shape matters.
    #[derive(Default)]
    struct Next(Mutex<Option<io::Result<Option<Shape>>>>, Condvar);
    impl Next {
        fn put(&self, new: io::Result<Option<Shape>>) {
            *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(new);
            self.1.notify_one();
        }
        /// None once the input has closed.
        fn take(&self) -> io::Result<Option<Shape>> {
            let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(new) = slot.take() {
                    return new;
                }
                slot = self.1.wait(slot).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
    fn read(next: &Next) -> io::Result<Option<Shape>> {
        let mut input = io::stdin().lock();
        let mut bytes = [0; Shape::SIZE];
        loop {
            match input.read_exact(&mut bytes) {
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
                other => other?,
            }
            let shape = Shape::from_bytes(bytes);
            next.put(Ok(Some(shape.ok_or(io::ErrorKind::InvalidData)?)));
        }
    }

    fn join(
        place: &Place,
        target: Option<(&str, &str)>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let next = Arc::new(Next::default());
        let reader = next.clone();
        // Before the others are met, which may take a moment, so that nothing piles up.
        thread::Builder::new().name("Input".into()).spawn(move || {
            let end = read(&reader);
            reader.put(end);
        })?;
        if let Some(("local", key)) = target {
            use un_motion_frame_link::{
                Output,
                host::Local,
                motion::live::{Channel, Controls},
            };
            let route = Local::configured(key)?.ok_or("missing UNLink local route")?;
            if route.subject.is_some() {
                return Err("microphone input requires an owner route".into());
            }
            let sender = format!("undenoise-{}", std::process::id());
            let mut output = Output::voice(sender.clone(), "un-denoise/mouth".into())?;
            let mut routes = un_motion_frame_link::link::Routes::default();
            output.expose(&mut routes, key)?;
            let _server = route.serve(routes)?;
            say(&Say::Ready { heard: false })?;
            while let Some(shape) = next.take()? {
                output.send(frame(0, shape, &sender), Controls::default())?;
            }
            output.release(&[Channel::Voice])?;
            return Ok(());
        }
        // The seat is free again as soon as this process ends.
        let session = open_in(place, &[], Role::Sender, None)?.session;
        let mut strategy = ZenohTopicStrategy::default();
        if let Some((_, key)) = target {
            strategy.base_key_expr = key.into();
        }
        let key = strategy.versioned_prefix();
        let publisher = session.declare_publisher(key).wait()?;
        let sender = format!("undenoise-{}", session.id());
        let mut heard = None;
        let mut look = Instant::now();
        let mut sequence = 0;
        while let Some(shape) = next.take()? {
            if heard.is_none() || look.elapsed() >= LOOK {
                look = Instant::now();
                let now = publisher.matching_status().wait()?.matching();
                if heard.replace(now) != Some(now) {
                    say(&Say::Ready { heard: now })?;
                }
            }
            sequence += 1;
            let mut f = frame(sequence, shape, &sender);
            if let Some(("companion", key)) = target {
                f.subject = Subject {
                    kind: SubjectKind::Companion,
                    id: Some(key.into()),
                };
            }
            publisher.put(encode_frame(&f)?).wait()?;
        }
        // A frozen connection must not keep the process.
        let (done, wait) = mpsc::channel();
        thread::spawn(move || done.send(session.close().wait().is_ok()));
        let _ = wait.recv_timeout(Duration::from_secs(1));
        Ok(())
    }

    include!("frame.rs");

    #[cfg(test)]
    mod tests {
        use super::*;
        use undenoise_lips::Mouth;
        #[test]
        fn silence_and_mute_are_told_apart() {
            let mut shape = Shape::default();
            let state = |s| frame(1, s, "x").mouth.unwrap().state;
            assert_eq!(state(shape), MouthState::Silent);
            shape.muted = true;
            assert_eq!(state(shape), MouthState::Muted);
            shape = Shape {
                muted: false,
                mouth: Mouth {
                    vowels: [0.9, 0., 0., 0., 0.2],
                    closed: 0.,
                },
            };
            let f = frame(1, shape, "x");
            assert!(!f.moves_body() && f.face.is_none());
            let m = f.mouth.unwrap();
            assert_eq!(m.state, MouthState::Active);
            assert!(m.vowels.iter().sum::<f32>() <= 1.0001);
        }
    }
}
