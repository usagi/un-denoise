//! Serves a made-up voice with noise for trying a display. No audio device
//! is listed or opened, and nothing is audible. Settings live in a new
//! temporary folder. The only argument is the pipe name.
#[cfg(all(windows, target_arch = "x86_64"))]
fn main() -> std::io::Result<()> {
    use std::{
        io,
        sync::{Arc, atomic::Ordering::Relaxed},
        thread,
        time::{Duration, Instant},
    };
    use undenoise_host::{Controls, Effect, Player, Take};
    use undenoise_service::*;

    let args: Vec<_> = std::env::args().skip(1).collect();
    if let [what] = &args[..]
        && what == "run"
    {
        return speak();
    }
    if let [what] = &args[..]
        && what == "join"
    {
        return join();
    }
    if let [what, engine, folder] = &args[..] {
        return words(what, engine, folder.as_ref());
    }

    /// True for the voices of the others. The other voice is made by this program too.
    struct Synthetic(bool, Speaker);
    /// The made-up voice needs no noise removal.
    struct Same;
    impl Effect for Same {
        fn latency(&self) -> u32 {
            0
        }
        fn process(&mut self, input: &[f32], output: &mut [f32]) -> io::Result<()> {
            output.copy_from_slice(input);
            Ok(())
        }
    }
    impl Backend for Synthetic {
        fn devices(&self) -> io::Result<Vec<Device>> {
            let device = |id: &str, name: &str, input| Device {
                id: id.into(),
                name: name.into(),
                input,
            };
            let list = vec![
                device("mic", "Microphone (synthetic voice)", true),
                device("line", "Line in (synthetic voice)", true),
                device("speaker", "Speakers (not real)", false),
                device("cable", "CABLE Input (not real)", false),
                device("unused", "Digital output (not real)", false),
            ];
            Ok(if self.0 {
                both_ends(list.into_iter())
            } else {
                list
            })
        }
        fn guest(&self) -> Option<Self> {
            (!self.0).then(|| Self(true, self.1.clone()))
        }
        /// This program takes that part too.
        fn scribe(&self) -> Option<Scribe> {
            let program = std::env::current_exe().ok()?;
            let parts = std::env::temp_dir();
            let parts = parts.join(format!(
                "undenoise-synthetic-{}/captions",
                std::process::id()
            ));
            (!self.0).then_some(Scribe { program, parts })
        }
        fn speaker(&self) -> Option<Speaker> {
            (!self.0).then(|| self.1.clone())
        }
        fn teller(&self) -> Option<Teller> {
            let program = std::env::var_os("UNDENOISE_SYNTHETIC_MOUTH")
                .map(std::path::PathBuf::from)
                .or_else(|| std::env::current_exe().ok())?;
            let place = None;
            (!self.0).then_some(Teller { program, place })
        }
        /// Notes go nowhere, whatever the port is called.
        fn midi(&self) -> Option<midi::Open> {
            struct Nowhere;
            impl midi::Port for Nowhere {
                fn send(&mut self, _: [u8; 3]) -> io::Result<()> {
                    Ok(())
                }
            }
            (!self.0).then_some(|name| match name {
                "gone" => Err(io::Error::other("no such MIDI output")),
                _ => Ok(Box::new(Nowhere)),
            })
        }
        fn available(&self, _: &str, _: bool) -> io::Result<bool> {
            Ok(true)
        }
        /// As much as the real noise removal.
        fn delay(&self) -> u32 {
            2400
        }
        fn usual_output(&self) -> io::Result<Endpoint> {
            let (id, name) = ("speaker".into(), "Speakers (not real)".into());
            Ok(Endpoint { id, name })
        }
        fn play(&self, _: &str, take: &Take, player: &Player) -> io::Result<()> {
            let mut at = 0;
            while !player.stop.load(Relaxed) && (at as usize) < take.len() {
                at = player.jump().unwrap_or(at + 960);
                player.at.store(at.min(take.len() as u32), Relaxed);
                thread::sleep(Duration::from_millis(20));
            }
            Ok(())
        }
        fn run(&self, _: &Route, c: &Controls) -> io::Result<()> {
            use std::f32::consts::TAU;
            thread::sleep(Duration::from_millis(600));
            c.running.store(true, Relaxed);
            let began = Instant::now();
            let (mut n, mut phase, mut seed) = (0u64, 0f32, 7u32);
            let mut stage = self.1.stage(Box::new(Same));
            while !c.stop.load(Relaxed) {
                let due = began + Duration::from_millis(n / 48);
                thread::sleep(due.saturating_duration_since(Instant::now()));
                let (mute, bypass) = (c.mute.load(Relaxed), c.bypass.load(Relaxed));
                let mut block: Vec<_> = (0..480)
                    .map(|i| {
                        let t = (n + i) as f32 / 48000.;
                        phase = (phase + (150. + 28. * (t * 1.7).sin()) / 48000.).fract();
                        let talking = f32::from(t % 4. < 3.);
                        let level = 0.3 * talking * (t * 4.2).sin().abs().sqrt();
                        let voice: f32 = [0.5, 0.17, 0.25, 0.12, 0.06, 0.05]
                            .iter()
                            .zip(1u8..)
                            .map(|(a, k)| {
                                let k = f32::from(k);
                                a * (TAU * phase * k + (k - 1.).powi(2) * 0.5).cos()
                            })
                            .sum();
                        seed ^= seed << 13;
                        seed ^= seed >> 17;
                        seed ^= seed << 5;
                        let noise = (seed as f32 / u32::MAX as f32 - 0.5) * 0.12;
                        let voice = voice * level;
                        match (mute, bypass) {
                            (true, _) => (0., 0.),
                            (_, true) => (voice + noise, voice + noise),
                            _ => (voice + noise, voice),
                        }
                    })
                    .collect();
                if !bypass {
                    let own: Vec<f32> = block.iter().map(|x| x.1).collect();
                    let mut sent = [0.; 480];
                    stage.process(&own, &mut sent)?;
                    let sent = sent.map(|x| if mute { 0. } else { x });
                    block.iter_mut().zip(sent).for_each(|(x, y)| x.1 = y);
                }
                let top = block.iter().fold(0f32, |m, x| m.max(x.0.abs()));
                c.input_peak.fetch_max(top.to_bits(), Relaxed);
                let hum = (0..480).map(|i| {
                    const TUNE: [f32; 8] = [60., 62., 64., 67., 64., 69., 67., 64.];
                    let t = (n + i) as f32 / 48000.;
                    let beat = t * 2.2 % 1.;
                    let key = TUNE[(t * 2.2) as usize % TUNE.len()] - 12.;
                    let hz = 440. * 2f32.powf((key - 69.) / 12.);
                    (
                        f32::from(beat < 0.8) * 0.1 * (TAU * hz * (t % 1000.)).sin(),
                        0.,
                    )
                });
                if !mute {
                    c.lips.write(block.iter().copied());
                    c.tune.write(hum);
                    c.reel.write(block.iter().copied());
                    c.ear.write(block.iter().copied());
                }
                c.scope.write(block.into_iter());
                n += 480;
            }
            c.running.store(false, Relaxed);
            Ok(())
        }
    }

    let name = std::env::args()
        .nth(1)
        .ok_or_else(|| io::Error::other("synthetic PIPE_NAME"))?;
    let server = Server::bind(&format!(r"\\.\pipe\{name}"))?;
    let dir = std::env::temp_dir().join(format!("undenoise-synthetic-{}", std::process::id()));
    let synthetic = Synthetic(false, Speaker::new(std::env::current_exe()?));
    let service = Arc::new(Service::new(synthetic, dir.join("s.json"), false)?);
    let s = service.clone();
    thread::spawn(move || server.serve(&s));
    service.wait(Duration::from_secs(2));
    std::fs::remove_dir_all(dir).or_else(|e| match e.kind() {
        io::ErrorKind::NotFound => Ok(()),
        _ => Err(e),
    })
}

/// Stands in for the program that tells other apps the mouth. One of them comes after a moment.
#[cfg(all(windows, target_arch = "x86_64"))]
fn join() -> std::io::Result<()> {
    use std::io::Read;
    use undenoise_lips::{Say, Shape};
    println!("{}", Say::Ready { heard: false }.to_line());
    let mut input = std::io::stdin().lock();
    let (mut bytes, mut voiced) = ([0; Shape::SIZE], 0);
    while input.read_exact(&mut bytes).is_ok() {
        let shape = Shape::from_bytes(bytes).expect("a shape");
        voiced += u32::from(shape.mouth.vowels.iter().sum::<f32>() > 0.1);
        if voiced == 40 {
            println!("{}", Say::Ready { heard: true }.to_line());
        }
    }
    Ok(())
}

/// Stands in for the program that makes the other voice: a tone for every letter.
#[cfg(all(windows, target_arch = "x86_64"))]
fn speak() -> std::io::Result<()> {
    use std::{io::Write, thread::sleep, time::Duration};
    use undenoise_speak::{Order, Say};
    let mut out = std::io::stdout();
    for line in std::io::stdin().lines() {
        let (say, sound) = match serde_json::from_str(&line?)? {
            Order::Use { voice, .. } if voice.id == "closed" => {
                let detail = "VOICEVOX: connection timed out".into();
                (Say::Trouble { detail }, vec![])
            }
            Order::Use { .. } => {
                sleep(Duration::from_millis(200));
                (Say::Ready, vec![])
            }
            Order::Say { id, text } => {
                sleep(Duration::from_millis(150));
                let samples = text.chars().count() * 7200;
                let tone = |i: usize| {
                    let t = i as f32 / 48000.;
                    let beat = (t * 21.).sin().abs();
                    ((t * 1885.).sin() * beat * 8000.) as i16
                };
                let sound = (0..samples).flat_map(|i| tone(i).to_le_bytes());
                (Say::Sound { id, samples }, sound.collect())
            }
            Order::Forget => continue,
        };
        writeln!(out, "{}", serde_json::to_string(&say)?)?;
        out.write_all(&sound)?;
        out.flush()?;
    }
    Ok(())
}

/// Stands in for the program that makes captions. The same sentences come while there is sound.
#[cfg(all(windows, target_arch = "x86_64"))]
fn words(what: &str, engine: &str, folder: &std::path::Path) -> std::io::Result<()> {
    use std::{fs, io::Read, thread::sleep, time::Duration};
    use undenoise_caption::{Engine, Say, parts};
    let engine = Engine::ALL.into_iter().find(|e| e.name() == engine);
    let engine = engine.unwrap_or_default();
    let say = |s: Say| println!("{}", serde_json::to_string(&s).unwrap());
    if what == "fetch" {
        // Match the actual downloader: closing stdin cancels an in-flight setup.
        std::thread::spawn(|| {
            let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
            std::process::exit(0);
        });
        for got in 0..20 {
            let (got, total) = (got * 3_250_000, 65_000_000);
            say(Say::Progress { got, total });
            sleep(Duration::from_millis(60));
        }
        for source in parts::sources(engine) {
            for name in source.names() {
                let to = folder.join(source.folder).join(name);
                fs::create_dir_all(to.parent().unwrap_or(folder))?;
                fs::write(to, "")?;
            }
        }
        say(Say::Fetched);
        return Ok(());
    }
    sleep(Duration::from_millis(400));
    // Only an explicit integration run starts the same loopback server as the recogniser.
    let board = undenoise_caption::web::Board::default();
    let (address, problem) = match (what, std::env::var("UNDENOISE_SYNTHETIC_CAPTION_PORT")) {
        ("run", Ok(port)) => {
            let port = port.parse::<u16>().map_err(std::io::Error::other)?;
            match undenoise_caption::web::serve(port, board.clone()) {
                Ok(port) => (Some(format!("http://127.0.0.1:{port}/")), None),
                Err(e) => (None, Some(e.to_string())),
            }
        }
        ("run", Err(_)) => (
            Some(format!("http://127.0.0.1:{}/", undenoise_caption::PORT)),
            None,
        ),
        _ => (None, None),
    };
    say(Say::Ready { address, problem });
    let text = [
        "こんばんは、今日も来てくれてありがとう",
        "今日は新しいゲームを、最後まで遊んでみる",
    ];
    let mut sound = std::io::stdin().lock();
    let mut block = vec![0u8; 48000 / 5 * 4];
    for line in text.iter().cycle() {
        let letters: Vec<char> = line.chars().collect();
        let mut n = 0;
        while n < letters.len() {
            if sound.read_exact(&mut block).is_err() {
                return Ok(());
            }
            if block.iter().any(|&b| b != 0) {
                n = (n + 3).min(letters.len());
                let text: String = letters[..n].iter().collect();
                board.write(&text, false);
                say(Say::Words { text, last: false });
            }
        }
        let text = line.to_string();
        board.write(&text, true);
        say(Say::Words { text, last: true });
    }
    Ok(())
}
#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {}
