//! Started by the audio service with `run`, `listen` or `fetch`, the engine and the folder of its parts.
#[cfg(all(windows, target_arch = "x86_64"))]
mod ear;
#[cfg(all(windows, target_arch = "x86_64"))]
mod fetch;
#[cfg(all(windows, target_arch = "x86_64"))]
mod vosk;
#[cfg(all(windows, target_arch = "x86_64"))]
use undenoise_caption::web;
#[cfg(all(windows, target_arch = "x86_64"))]
mod whisper;

#[cfg(all(windows, target_arch = "x86_64"))]
use undenoise_caption::{Engine, PORT, Say, parts};

#[cfg(all(windows, target_arch = "x86_64"))]
mod app {
    use super::*;
    use std::{
        fs,
        io::{self, Read, Seek, Write},
        path::{Path, PathBuf},
        thread,
        time::{Duration, Instant},
    };
    use windows::Win32::System::Threading::{
        BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, SetPriorityClass,
    };

    pub fn say(what: &Say) {
        let mut out = io::stdout().lock();
        let sent = serde_json::to_writer(&mut out, what).map_err(io::Error::from);
        if sent
            .and_then(|()| writeln!(out))
            .and_then(|()| out.flush())
            .is_err()
        {
            // Nobody listens any more.
            std::process::exit(0);
        }
    }

    /// Without a `page`, only the service gets the words.
    fn run(engine: Engine, folder: &Path, page: bool) -> io::Result<()> {
        let sources = parts::sources(engine);
        for source in sources {
            source.check(folder)?;
        }
        let of = |i: usize| folder.join(sources[i].folder);
        let recogniser: Box<dyn ear::Recogniser> = match engine {
            Engine::Light => Box::new(vosk::Vosk::open(&of(0), &of(1))?),
            Engine::Exact | Engine::ExactEnglish => {
                let name = sources[0].names().next().unwrap_or_default();
                let english = engine == Engine::ExactEnglish;
                Box::new(whisper::Whisper::open(&of(0).join(name), english)?)
            }
        };
        let mut ear = ear::Ear::new(recogniser);
        let board = web::Board::default();
        let (address, mut problem) = match page.then(|| web::serve(PORT, board.clone())) {
            None => (None, None),
            Some(Ok(port)) => (Some(format!("http://127.0.0.1:{port}/")), None),
            Some(Err(e)) => (None, Some(e.to_string())),
        };
        // Listen-only mode is private to the speech synthesizer.
        let link =
            address
                .as_ref()
                .and_then(|_| match web::CaptionsLink::open("undenoise-captions") {
                    Ok(link) => Some(link),
                    Err(e) => {
                        problem = Some(format!("UNLink: {e}"));
                        None
                    }
                });
        say(&Say::Ready { address, problem });
        let mut sound = io::stdin().lock();
        let mut block = [0u8; 480 * 4];
        while let Ok(()) = sound.read_exact(&mut block) {
            let unit = |x: u32| f32::from(x as u16 as i16) / 32767.;
            let pairs = block.as_chunks::<4>().0.iter().map(|b| {
                let x = u32::from_le_bytes(*b);
                (unit(x), unit(x >> 16))
            });
            ear.hear(pairs, |words| {
                if let Say::Words { text, last } = &words {
                    board.write(text, *last);
                    if let Some(link) = &link {
                        link.write(text, *last);
                    }
                }
                say(&words);
            });
        }
        Ok(())
    }

    /// Where U.N. Connect keeps the same model.
    fn shared(source: &parts::Source) -> Option<PathBuf> {
        let name = source.names().next().filter(|_| source.whole())?;
        let folder = Path::new(&std::env::var_os("LOCALAPPDATA")?).join("virtual-avatar-connect");
        Some(folder.join(source.folder).join(name)).filter(|p| p.is_file())
    }
    fn get(engine: Engine, folder: &Path) -> io::Result<()> {
        // The service closes this stream to break off.
        thread::spawn(|| {
            let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
            std::process::exit(0);
        });
        if engine != Engine::Light {
            whisper::usable()?;
        }
        fs::create_dir_all(folder)?;
        let mut missing: Vec<_> = parts::sources(engine).iter().collect();
        missing.retain(|s| s.check(folder).is_err());
        missing.retain(|s| shared(s).is_none_or(|file| s.adopt(&file, folder).is_err()));
        let total = missing.iter().map(|s| s.size).sum();
        let mut before = 0;
        let mut told = Instant::now();
        say(&Say::Progress { got: 0, total });
        for source in missing {
            let path = folder.join("download.part");
            let mut file = fs::File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(true)
                .open(&path)?;
            fetch::get(source.host, source.path, &mut file, |got| {
                if told.elapsed() > Duration::from_millis(200) {
                    told = Instant::now();
                    let got = before + got.min(source.size);
                    say(&Say::Progress { got, total });
                }
            })?;
            let unpacked = if source.whole() {
                drop(file);
                source.adopt(&path, folder)
            } else {
                file.rewind()?;
                source.unpack(io::BufReader::new(file), folder)
            };
            let _ = fs::remove_file(path);
            unpacked?;
            before += source.size;
        }
        say(&Say::Fetched);
        Ok(())
    }

    pub fn start() -> io::Result<()> {
        // The sound must never wait for this.
        let _ = unsafe { SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS) };
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        match &args[..] {
            [what, engine, folder] => {
                let engine = Engine::ALL.into_iter().find(|e| engine == e.name());
                let engine = engine.ok_or_else(|| io::Error::other("unknown engine"))?;
                match what.to_str() {
                    Some("run") => run(engine, folder.as_ref(), true),
                    Some("listen") => run(engine, folder.as_ref(), false),
                    Some("fetch") => get(engine, folder.as_ref()),
                    _ => Err(io::Error::other("run, listen or fetch")),
                }
            }
            _ => Err(io::Error::other(
                "undenoise-caption run|listen|fetch light|exact|exact_english FOLDER",
            )),
        }
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn main() {
    if let Err(e) = app::start() {
        app::say(&Say::Failed {
            detail: e.to_string(),
        });
        std::process::exit(1);
    }
}
#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {
    eprintln!("Windows x64 required");
    std::process::exit(1)
}
