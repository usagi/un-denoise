//! Another voice instead of the user's own. The process that makes it exists only while it is
//! wanted. While it is, the own voice is never sent, whatever goes wrong: silence is safer.
use crate::protocol::{SpeechStage, Voice};
use std::{
    collections::VecDeque,
    io::{self, BufRead, BufReader, Read, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
    thread,
};
use undenoise_host::{Effect, HOP, Reel};
use undenoise_speak::{Order, Say};

const NO_WINDOW: u32 = 0x0800_0000;
/// Five minutes. More than any sentence, less than a mistaken length.
const LONGEST: usize = 300 * 48_000;
/// 5 ms.
const STEP: f32 = 1. / 240.;
/// Sentences that wait for their turn.
const ROOM: usize = 32;

/// The program, and the place in the sound where its voice comes out.
#[derive(Clone)]
pub struct Speaker {
    pub program: PathBuf,
    mouth: Arc<Mouth>,
}
impl Speaker {
    pub fn new(program: PathBuf) -> Self {
        let mouth = Arc::default();
        Self { program, mouth }
    }
    /// For the audio thread: `clean` as it is, or the other voice.
    pub fn stage(&self, clean: Box<dyn Effect>) -> Box<dyn Effect> {
        Box::new(Instead::new(clean, self.mouth.clone()))
    }
}

pub(crate) struct Mouth {
    /// The own voice must not pass.
    on: AtomicBool,
    /// Counts the orders to be silent at once.
    epoch: AtomicU32,
    speaking: AtomicBool,
    queue: Mutex<Queue>,
    /// Where the recogniser listens, before the voice is replaced.
    pub ear: Reel,
}
struct Queue {
    next: VecDeque<Vec<f32>>,
    /// Memory that the audio thread must not give back itself.
    spent: Vec<Vec<f32>>,
}
impl Default for Mouth {
    fn default() -> Self {
        Self {
            on: AtomicBool::new(false),
            epoch: AtomicU32::new(0),
            speaking: AtomicBool::new(false),
            queue: Mutex::new(Queue {
                next: VecDeque::with_capacity(ROOM),
                spent: Vec::with_capacity(2 * ROOM),
            }),
            ear: Reel::default(),
        }
    }
}
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
impl Mouth {
    pub fn replace(&self, on: bool) {
        self.on.store(on, Relaxed);
        if !on {
            self.hush();
        }
    }
    fn hush(&self) {
        let old = {
            let mut q = lock(&self.queue);
            self.epoch.fetch_add(1, Relaxed);
            std::mem::replace(&mut q.next, VecDeque::with_capacity(ROOM))
        };
        drop(old);
    }
    fn push(&self, sound: Vec<f32>) {
        let mut old = Vec::with_capacity(2 * ROOM);
        let mut q = lock(&self.queue);
        std::mem::swap(&mut q.spent, &mut old);
        if q.next.len() < ROOM {
            q.next.push_back(sound);
        }
        drop(q);
    }
}

struct Instead {
    clean: Box<dyn Effect>,
    mouth: Arc<Mouth>,
    /// The microphone, as late as the cleaned sound.
    raw: VecDeque<f32>,
    /// How much of the own voice passes.
    own: f32,
    sound: Option<Vec<f32>>,
    at: usize,
    gain: f32,
    epoch: u32,
}
impl Instead {
    fn new(clean: Box<dyn Effect>, mouth: Arc<Mouth>) -> Self {
        let late = clean.latency() as usize;
        let mut raw = VecDeque::with_capacity(late + HOP);
        raw.resize(late, 0.);
        Self {
            clean,
            raw,
            own: if mouth.on.load(Relaxed) { 0. } else { 1. },
            sound: None,
            at: 0,
            gain: 0.,
            epoch: mouth.epoch.load(Relaxed),
            mouth,
        }
    }
    /// Hand back what has been said, and take the next sentence. If the lock is held elsewhere,
    /// which takes a moment, the next one begins 10 ms later.
    fn turn(&mut self) {
        let done = self.sound.as_ref().is_none_or(|s| self.at >= s.len());
        if !done {
            return;
        }
        if let Ok(mut q) = self.mouth.queue.try_lock() {
            if let Some(old) = self.sound.take() {
                // There is room: whoever fills the queue empties this.
                q.spent.push(old);
            }
            self.sound = q.next.pop_front();
            (self.at, self.gain) = (0, 1.);
            self.epoch = self.mouth.epoch.load(Relaxed);
        }
    }
}
impl Effect for Instead {
    fn latency(&self) -> u32 {
        self.clean.latency()
    }
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> io::Result<()> {
        self.clean.process(input, output)?;
        self.raw.extend(input);
        let raw = self.raw.drain(..input.len());
        let on = self.mouth.on.load(Relaxed);
        if on {
            self.mouth.ear.write(raw.zip(output.iter().copied()));
        } else {
            drop(raw);
            if self.own == 1. && self.sound.is_none() {
                return Ok(());
            }
        }
        self.turn();
        let leave = self.epoch != self.mouth.epoch.load(Relaxed);
        for y in output {
            self.own = (self.own + if on { -STEP } else { STEP }).clamp(0., 1.);
            let mut other = 0.;
            if let Some(s) = &self.sound
                && let Some(x) = s.get(self.at)
            {
                if leave {
                    self.gain = (self.gain - STEP).max(0.);
                }
                other = x * self.gain;
                self.at = if self.gain > 0. { self.at + 1 } else { s.len() };
            }
            *y = *y * self.own + other;
        }
        let more = self.sound.as_ref().is_some_and(|s| self.at < s.len());
        self.mouth.speaking.store(more, Relaxed);
        Ok(())
    }
}

/// One run of the process. The recogniser tells it what was said.
pub struct Line {
    mouth: Arc<Mouth>,
    state: Mutex<State>,
}
struct State {
    /// The process ends once this is closed.
    input: Option<ChildStdin>,
    stage: SpeechStage,
    detail: Option<String>,
    /// Sentences are numbered from one.
    last: u64,
    made: u64,
    /// Up to this one, they are no longer wanted.
    dropped: u64,
    muted: bool,
}
impl State {
    fn order(&mut self, order: &Order) {
        let Some(input) = &mut self.input else { return };
        let mut line = serde_json::to_vec(order).unwrap_or_default();
        line.push(b'\n');
        if input.write_all(&line).is_err() {
            self.input = None;
        }
    }
}
impl Line {
    pub fn say(&self, text: &str) {
        let mut s = lock(&self.state);
        if s.muted || !matches!(s.stage, SpeechStage::Starting | SpeechStage::Ready) {
            return;
        }
        s.last += 1;
        let (id, text) = (s.last, text.into());
        s.order(&Order::Say { id, text });
    }
    fn hush(&self, muted: bool) {
        let mut s = lock(&self.state);
        s.muted = muted;
        (s.dropped, s.made) = (s.last, s.last);
        s.order(&Order::Forget);
        self.mouth.hush();
    }
    fn hear(&self, say: Say, sound: Vec<f32>) {
        let mut s = lock(&self.state);
        match say {
            Say::Ready => (s.stage, s.detail) = (SpeechStage::Ready, None),
            Say::Sound { id, .. } => {
                if id > s.dropped && s.input.is_some() {
                    s.made = id;
                    // Under the lock, so that nothing slips in after an order to be silent.
                    self.mouth.push(sound);
                }
            }
            Say::Trouble { detail } => {
                (s.stage, s.detail) = (SpeechStage::Waiting, Some(detail));
                (s.dropped, s.made) = (s.last, s.last);
            }
        }
    }
    fn read(&self, mut child: Child) {
        let result = child.stdout.take().map(|out| self.listen(out));
        // Also when it talks nonsense.
        let _ = child.kill();
        let ended = child.wait();
        let mut s = lock(&self.state);
        s.input = None;
        (s.dropped, s.made) = (s.last, s.last);
        s.stage = SpeechStage::Failed;
        s.detail = Some(match (result, ended) {
            (Some(Err(e)), _) | (_, Err(e)) => e.to_string(),
            (_, Ok(status)) => format!("ended unexpectedly ({status})"),
        });
    }
    fn listen(&self, out: impl Read) -> io::Result<()> {
        listen(out, |say, sound| {
            self.hear(say, sound);
            true
        })
    }
}
/// Until its end, or until `tell` has heard enough.
fn listen(out: impl Read, mut tell: impl FnMut(Say, Vec<f32>) -> bool) -> io::Result<()> {
    let mut out = BufReader::new(out);
    let mut line = String::new();
    loop {
        line.clear();
        if out.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let say: Say = serde_json::from_str(&line)?;
        let mut sound = Vec::new();
        if let Say::Sound { samples, .. } = say {
            if samples > LONGEST {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut bytes = vec![0; samples * 2];
            out.read_exact(&mut bytes)?;
            let one = |b: &[u8; 2]| f32::from(i16::from_le_bytes(*b)) / 32767.;
            sound.extend(bytes.as_chunks::<2>().0.iter().map(one));
        }
        if !tell(say, sound) {
            return Ok(());
        }
    }
}
fn spawn(program: &Path) -> io::Result<Child> {
    Command::new(program)
        .arg("run")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(NO_WINDOW)
        .spawn()
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", program.display())))
}
/// One sentence, for the user to try a voice.
pub fn once(program: &Path, voice: Voice, speed: u32, text: &str) -> io::Result<Vec<f32>> {
    let mut child = spawn(program)?;
    let mut heard = Err(io::ErrorKind::UnexpectedEof.into());
    let mut input = child.stdin.take();
    let text = text.into();
    for order in [Order::Use { voice, speed }, Order::Say { id: 1, text }] {
        let mut line = serde_json::to_vec(&order)?;
        line.push(b'\n');
        input.as_mut().map_or(Ok(()), |i| i.write_all(&line))?;
    }
    let result = child.stdout.take().map(|out| {
        listen(out, |say, sound| match say {
            Say::Ready => true,
            Say::Sound { .. } => {
                heard = Ok(sound);
                false
            }
            Say::Trouble { detail } => {
                heard = Err(io::Error::other(detail));
                false
            }
        })
    });
    drop(input);
    child.wait()?;
    result.unwrap_or(Ok(())).and(heard)
}

pub struct Speech {
    speaker: Speaker,
    line: Option<Arc<Line>>,
    muted: bool,
}
impl Drop for Speech {
    fn drop(&mut self) {
        self.end();
    }
}
impl Speech {
    pub fn new(speaker: Speaker) -> Self {
        Self {
            speaker,
            line: None,
            muted: false,
        }
    }
    pub fn program(&self) -> PathBuf {
        self.speaker.program.clone()
    }
    pub fn mouth(&self) -> &Mouth {
        &self.speaker.mouth
    }
    pub fn line(&self) -> Option<Arc<Line>> {
        self.line.clone()
    }
    pub fn begin(&mut self, voice: Voice, speed: u32) -> Result<(), String> {
        if self.status().0 != SpeechStage::Failed && self.line.is_some() {
            self.manner(voice, speed);
            return Ok(());
        }
        self.end();
        let mut child = spawn(&self.speaker.program).map_err(|e| e.to_string())?;
        let line = Arc::new(Line {
            mouth: self.speaker.mouth.clone(),
            state: Mutex::new(State {
                input: child.stdin.take(),
                stage: SpeechStage::Starting,
                detail: None,
                last: 0,
                made: 0,
                dropped: 0,
                muted: self.muted,
            }),
        });
        let l = line.clone();
        let reader = thread::Builder::new().name("Speech".into());
        reader
            .spawn(move || l.read(child))
            .map_err(|e| e.to_string())?;
        self.line = Some(line);
        self.manner(voice, speed);
        Ok(())
    }
    pub fn manner(&self, voice: Voice, speed: u32) {
        if let Some(l) = &self.line {
            lock(&l.state).order(&Order::Use { voice, speed });
        }
    }
    /// Silent at once. While muted, nothing new is said either.
    pub fn hush(&mut self, muted: bool) {
        self.muted = muted;
        if let Some(l) = &self.line {
            l.hush(muted);
        }
    }
    pub fn end(&mut self) {
        if let Some(l) = self.line.take() {
            l.hush(true);
            lock(&l.state).input = None;
        }
    }
    /// Its stage, why, and the sentences that wait.
    pub fn status(&self) -> (SpeechStage, Option<String>, u32) {
        let Some(l) = &self.line else {
            return (SpeechStage::Idle, None, 0);
        };
        let s = lock(&l.state);
        let queued = lock(&self.speaker.mouth.queue).next.len() as u64;
        let waiting = s.last - s.made + queued;
        (s.stage, s.detail.clone(), waiting as u32)
    }
    pub fn speaking(&self) -> bool {
        self.speaker.mouth.speaking.load(Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use undenoise_host::Tape;

    /// Half as loud, one hop late.
    struct Half([f32; HOP]);
    impl Effect for Half {
        fn latency(&self) -> u32 {
            HOP as u32
        }
        fn process(&mut self, input: &[f32], output: &mut [f32]) -> io::Result<()> {
            output.copy_from_slice(&self.0.map(|x| x / 2.));
            self.0.copy_from_slice(input);
            Ok(())
        }
    }
    /// Runs hops of a constant own voice. The other voice is negative.
    struct Bench {
        stage: Box<dyn Effect>,
        last: f32,
    }
    impl Bench {
        fn run(&mut self, hops: usize) -> Vec<f32> {
            let mut all = Vec::new();
            for _ in 0..hops {
                let mut out = [0.; HOP];
                self.stage.process(&[0.8; HOP], &mut out).unwrap();
                for y in out {
                    assert!((y - self.last).abs() < 0.41, "{} {y}", self.last);
                    self.last = y;
                }
                all.extend(out);
            }
            all
        }
    }
    fn bench(on: bool) -> (Speaker, Bench) {
        let speaker = Speaker::new("none".into());
        speaker.mouth.replace(on);
        let stage = speaker.stage(Box::new(Half([0.; HOP])));
        (speaker, Bench { stage, last: 0. })
    }
    #[test]
    fn the_own_voice_never_passes_while_another_one_is_wanted() {
        let (speaker, mut b) = bench(true);
        assert!(b.run(20).iter().all(|&y| y == 0.));
        speaker.mouth.push(vec![-0.3; 1000]);
        speaker.mouth.push(vec![-0.2; 1000]);
        let out = b.run(10);
        assert!(out.iter().all(|&y| y <= 0.));
        for (level, count) in [(-0.3, 1000), (-0.2, 1000)] {
            assert_eq!(out.iter().filter(|&&y| y == level).count(), count);
        }
        assert_eq!(out.last(), Some(&0.));
        speaker.mouth.replace(false);
        let out = b.run(2);
        assert!(out.is_sorted() && out[HOP..].iter().all(|&y| (y - 0.4).abs() < 1e-6));
        speaker.mouth.replace(true);
        let out = b.run(2);
        assert!(out[240..].iter().all(|&y| y == 0.));
    }
    #[test]
    fn an_order_to_be_silent_ends_the_word_and_all_that_waits() {
        let (speaker, mut b) = bench(true);
        speaker.mouth.push(vec![-0.3; 48_000]);
        speaker.mouth.push(vec![-0.3; 48_000]);
        b.run(3);
        assert!(speaker.mouth.speaking.load(Relaxed));
        speaker.mouth.hush();
        assert!(b.run(5)[240..].iter().all(|&y| y == 0.));
        assert!(!speaker.mouth.speaking.load(Relaxed));
        speaker.mouth.push(vec![-0.2; 480]);
        assert!(b.run(2).contains(&-0.2));
    }
    #[test]
    fn the_recogniser_hears_the_own_voice_before_it_is_replaced() {
        let (speaker, mut b) = bench(true);
        let tape = Arc::new(Tape::default());
        speaker.mouth.ear.load(Some(tape.clone()));
        b.run(1);
        b.run(4);
        // 16 bits round down.
        let bars = tape.take().unwrap().bars(5);
        assert_eq!(bars, [[0, 203, 203, 203, 203], [0, 101, 101, 101, 101]]);
    }
}
