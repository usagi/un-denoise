//! Tells other apps on this PC the shape of the mouth, made from the voice that is sent. The
//! process that talks to them exists only while it is wanted.
use crate::protocol::{Avatar, AvatarStage, AvatarTarget};
use std::{
    io::{self, BufRead, BufReader, Write},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};
use undenoise_host::{Controls, Tape};
use undenoise_lips::{HOP, Lips, Mouth, Say, Shape};

const NO_WINDOW: u32 = 0x0800_0000;
const BEAT: Duration = Duration::from_millis(5);
/// A shape is passed on so often, also during silence.
const PACE: Duration = Duration::from_millis(20);
/// Without sound for so long, what comes next is something new.
const GAP: Duration = Duration::from_millis(100);

/// The program, and where it meets the other apps. None is the place that all of them share.
#[derive(Clone)]
pub struct Teller {
    pub program: PathBuf,
    pub place: Option<String>,
}
struct State {
    stage: AvatarStage,
    detail: Option<String>,
    heard: bool,
    shape: Shape,
}
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Link {
    teller: Teller,
    run: Option<Run>,
}
struct Run {
    tape: Arc<Tape>,
    /// The session whose voice it is.
    voice: Arc<Mutex<Option<Arc<Controls>>>>,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
}
impl Drop for Run {
    fn drop(&mut self) {
        // The thread leaves, which closes the input of the process and so ends it.
        self.stop.store(true, Relaxed);
    }
}
impl Link {
    pub fn new(teller: Teller) -> Self {
        Self { teller, run: None }
    }
    pub fn tape(&self) -> Option<Arc<Tape>> {
        self.run.as_ref().map(|r| r.tape.clone())
    }
    /// The session that runs now.
    pub fn follow(&self, voice: Option<Arc<Controls>>) {
        if let Some(r) = &self.run {
            *lock(&r.voice) = voice;
        }
    }
    /// On also starts it again after a failure.
    pub fn switch(&mut self, on: bool, target: &AvatarTarget) -> Result<(), String> {
        let good = |r: &Run| lock(&r.state).stage != AvatarStage::Failed;
        if on && self.run.as_ref().is_some_and(good) {
            return Ok(());
        }
        self.run = None;
        if on {
            if !target.valid() {
                return Err("invalid dedicated UNMF key".into());
            }
            self.run = Some(self.start(target).map_err(|e| e.to_string())?);
        }
        Ok(())
    }
    fn start(&self, target: &AvatarTarget) -> io::Result<Run> {
        let program = &self.teller.program;
        let mut child = Command::new(program)
            .arg("join")
            .args(&self.teller.place)
            .args(
                target
                    .route()
                    .into_iter()
                    .flat_map(|(mode, key)| ["--target", mode, key]),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(NO_WINDOW)
            .spawn()
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", program.display())))?;
        let input = child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let run = Run {
            tape: Arc::default(),
            voice: Arc::default(),
            state: Arc::new(Mutex::new(State {
                stage: AvatarStage::Starting,
                detail: None,
                heard: false,
                shape: Shape::default(),
            })),
            stop: Arc::default(),
        };
        let state = run.state.clone();
        thread::Builder::new()
            .name("Avatar".into())
            .spawn(move || listen(child, &state))?;
        let (tape, voice) = (run.tape.clone(), run.voice.clone());
        let (state, stop) = (run.state.clone(), run.stop.clone());
        thread::Builder::new()
            .name("Lips".into())
            .spawn(move || tell(&tape, &voice, &state, &stop, input))?;
        Ok(run)
    }
    pub fn status(&self, on: bool, target: &AvatarTarget) -> Avatar {
        let Some(r) = &self.run else {
            return Avatar {
                target: target.clone(),
                on,
                ..Avatar::default()
            };
        };
        let s = lock(&r.state);
        let Mouth { vowels, closed } = s.shape.mouth;
        Avatar {
            target: target.clone(),
            on,
            stage: s.stage,
            detail: s.detail.clone(),
            heard: s.heard,
            vowels,
            closed,
        }
    }
}

/// Until the process ends.
fn listen(mut child: Child, state: &Mutex<State>) {
    let mut detail = None;
    if let Some(out) = child.stdout.take() {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            match Say::from_line(&line) {
                Some(Say::Ready { heard }) => {
                    let mut s = lock(state);
                    (s.stage, s.heard) = (AvatarStage::Ready, heard);
                }
                Some(Say::Trouble { detail: d }) => detail = Some(d),
                None => break,
            }
        }
    }
    // Also when it talks nonsense.
    let _ = child.kill();
    let ended = child.wait();
    let mut s = lock(state);
    s.stage = AvatarStage::Failed;
    (s.heard, s.shape) = (false, Shape::default());
    s.detail = Some(detail.unwrap_or_else(|| match ended {
        Ok(status) => format!("ended unexpectedly ({status})"),
        Err(e) => e.to_string(),
    }));
}

fn tell(
    tape: &Tape,
    voice: &Mutex<Option<Arc<Controls>>>,
    state: &Mutex<State>,
    stop: &AtomicBool,
    mut out: ChildStdin,
) {
    let mut lips = Lips::default();
    let mut left: Vec<f32> = vec![];
    let mut at = 0;
    let (mut heard, mut told) = (Instant::now(), Instant::now());
    let mut shape = None;
    while !stop.load(Relaxed) {
        thread::sleep(BEAT);
        let sound = tape.since(&mut at);
        let muted = lock(voice)
            .as_ref()
            .is_some_and(|c| c.running.load(Relaxed) && c.mute.load(Relaxed));
        if !sound.is_empty() {
            if heard.elapsed() > GAP {
                lips = Lips::default();
                left.clear();
            }
            heard = Instant::now();
            // The high half is what was sent.
            left.extend(sound.iter().map(|&x| f32::from((x >> 16) as i16) / 32767.));
            let (hops, rest) = left.as_chunks::<HOP>();
            for hop in hops {
                let mouth = lips.hear(hop);
                shape = Some(Shape {
                    muted: false,
                    mouth,
                });
            }
            left = rest.to_vec();
        }
        if muted {
            shape = Some(Shape {
                muted: true,
                ..Shape::default()
            });
        } else if heard.elapsed() > GAP {
            // No sound at all: the voice has stopped, which is told by telling nothing.
            shape = None;
        }
        if told.elapsed() < PACE {
            continue;
        }
        told = Instant::now();
        {
            let mut current = lock(state);
            // The reader can report a dead child between analysis and publication.
            // Its terminal state and neutral shape must win together.
            if current.stage == AvatarStage::Failed {
                return;
            }
            current.shape = shape.unwrap_or_default();
        }
        if stop.load(Relaxed) {
            break;
        }
        if let Some(shape) = shape
            && out.write_all(&shape.to_bytes()).is_err()
        {
            // It has ended, and says why by itself.
            return;
        }
    }
}
