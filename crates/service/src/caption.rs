//! The process that turns the sent voice into text, seen from the audio service. It exists only
//! while captions are on or their parts are being fetched.
use crate::{
    protocol::{Caption, Stage},
    speech::Line,
};
use std::{
    collections::VecDeque,
    io::{self, BufRead, BufReader, Write},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};
use undenoise_caption::{Engine, Say, parts};
use undenoise_host::Tape;

const NO_WINDOW: u32 = 0x0800_0000;
/// Finished sentences for the display.
const KEPT: usize = 3;
/// How often sound is handed over.
const BEAT: Duration = Duration::from_millis(50);
/// Samples of silence for a beat without sound, such as while muted.
const HUSH: usize = 2400;

/// The program, and the folder for what it needs besides.
#[derive(Clone)]
pub struct Scribe {
    pub program: PathBuf,
    pub parts: PathBuf,
}

#[derive(Default)]
struct State {
    stage: Option<Stage>,
    detail: Option<String>,
    now: String,
    lines: VecDeque<String>,
    address: Option<String>,
    /// Says every sentence with another voice.
    line: Option<Arc<Line>>,
}
/// One run of the process.
struct Run {
    /// The process ends once its input closes, which the feeding thread or `fetch` keeps open.
    stop: Arc<AtomicBool>,
    tape: Arc<Tape>,
    state: Arc<Mutex<State>>,
    /// Other programs may read along. A download has no such choice.
    page: Option<bool>,
}
impl Drop for Run {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Captions {
    scribe: Scribe,
    engine: Engine,
    run: Option<Run>,
}
impl Captions {
    pub fn new(scribe: Scribe, engine: Engine) -> Self {
        Self {
            scribe,
            engine,
            run: None,
        }
    }
    /// Ends the present run, or its download.
    pub fn choose(&mut self, engine: Engine) {
        if self.engine != engine {
            self.engine = engine;
            self.run = None;
        }
    }
    pub fn present(&self) -> bool {
        parts::present(self.engine, &self.scribe.parts)
    }
    /// Listens for the captions, for another voice, or for both. The words are forgotten when it
    /// is switched off.
    pub fn switch(&mut self, captions: bool, line: Option<Arc<Line>>) -> Result<(), String> {
        if !captions && line.is_none() {
            self.run = None;
            return Ok(());
        }
        if let Some(r) = self.run.as_ref().filter(|r| r.page == Some(captions)) {
            let mut state = lock(&r.state);
            if matches!(state.stage, Some(Stage::Starting | Stage::Listening)) {
                state.line = line;
                return Ok(());
            }
        }
        if !self.present() {
            self.run = None;
            return Err("the parts for captions are missing".into());
        }
        let what = if captions { "run" } else { "listen" };
        self.begin(what, Stage::Starting, Some(captions), line)
    }
    /// Download the parts. Switching captions off breaks it off.
    pub fn fetch(&mut self) -> Result<(), String> {
        if self.fetching() {
            return Ok(());
        }
        self.begin("fetch", Stage::Fetching { got: 0, total: 0 }, None, None)
    }
    pub(crate) fn fetching(&self) -> bool {
        let run = self.run.as_ref();
        run.is_some_and(|r| matches!(lock(&r.state).stage, Some(Stage::Fetching { .. })))
    }
    /// The user asked for the parts in order to use them.
    pub fn fetched(&self) -> bool {
        let run = self.run.as_ref();
        run.is_some_and(|r| matches!(lock(&r.state).stage, Some(Stage::Ready)))
    }
    /// Where the sound for it goes. Without a listener, nothing is copied.
    pub fn tape(&self) -> Option<Arc<Tape>> {
        let run = self.run.as_ref()?;
        let stage = lock(&run.state).stage.clone();
        matches!(stage, Some(Stage::Starting | Stage::Listening)).then(|| run.tape.clone())
    }
    /// What the recogniser is at, whoever wants it.
    pub fn stage(&self) -> (Option<Stage>, Option<String>) {
        let state = self.run.as_ref().map(|r| lock(&r.state));
        state.map_or((None, None), |s| (s.stage.clone(), s.detail.clone()))
    }
    /// The words of now, or else the last sentence.
    pub fn heard(&self) -> String {
        let state = self.run.as_ref().map(|r| lock(&r.state));
        let Some(s) = state else {
            return String::new();
        };
        if s.now.is_empty() {
            s.lines.back().cloned().unwrap_or_default()
        } else {
            s.now.clone()
        }
    }
    pub fn status(&self, on: bool) -> Caption {
        let empty = State::default();
        // It may be listening for another purpose.
        let run = self.run.as_ref().filter(|r| r.page != Some(false));
        let state = run.map(|r| lock(&r.state));
        let state = state.as_deref().unwrap_or(&empty);
        let rest = || {
            if self.present() {
                Stage::Ready
            } else {
                Stage::Absent
            }
        };
        Caption {
            on,
            engine: self.engine,
            stage: state.stage.clone().unwrap_or_else(rest),
            detail: state.detail.clone(),
            now: state.now.clone(),
            lines: state.lines.iter().cloned().collect(),
            address: state.address.clone(),
        }
    }

    fn begin(
        &mut self,
        what: &str,
        stage: Stage,
        page: Option<bool>,
        line: Option<Arc<Line>>,
    ) -> Result<(), String> {
        // Closes the input of an earlier process.
        self.run = None;
        let mut child = Command::new(&self.scribe.program)
            .arg(what)
            .arg(self.engine.name())
            .arg(&self.scribe.parts)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(NO_WINDOW)
            .spawn()
            .map_err(|e| format!("{}: {e}", self.scribe.program.display()))?;
        let run = Run {
            stop: Arc::default(),
            tape: Arc::default(),
            state: Arc::new(Mutex::new(State {
                stage: Some(stage),
                line,
                ..State::default()
            })),
            page,
        };
        let input = child.stdin.take();
        let (stop, tape) = (run.stop.clone(), run.tape.clone());
        let feeder = thread::Builder::new().name("Captions".into());
        let fed = feeder.spawn(move || input.map(|input| feed(input, &tape, &stop)));
        let state = run.state.clone();
        let reader = thread::Builder::new().name("Words".into());
        let read = reader.spawn(move || listen(child, &state));
        if let Err(e) = fed.map(drop).and(read.map(drop)) {
            return Err(e.to_string());
        }
        self.run = Some(run);
        Ok(())
    }
}

fn feed(mut input: ChildStdin, tape: &Tape, stop: &AtomicBool) {
    let mut at = 0;
    let mut bytes = Vec::new();
    while !stop.load(Relaxed) {
        thread::sleep(BEAT);
        let sound = tape.since(&mut at);
        bytes.clear();
        bytes.extend(sound.iter().flat_map(|x| x.to_le_bytes()));
        if sound.is_empty() {
            // Sentences end in silence, also when the microphone was muted in the middle.
            bytes.resize(HUSH * 4, 0);
        }
        if input.write_all(&bytes).is_err() {
            return;
        }
    }
}

fn listen(mut child: Child, state: &Mutex<State>) {
    if let Some(output) = child.stdout.take() {
        for line in BufReader::new(output).lines().map_while(io::Result::ok) {
            if let Ok(say) = serde_json::from_str(&line) {
                lock(state).hear(say);
            }
        }
    }
    let ended = child.wait();
    let mut s = lock(state);
    if !matches!(s.stage, Some(Stage::Ready | Stage::Failed)) {
        s.fail(match ended {
            Ok(status) => format!("ended unexpectedly ({status})"),
            Err(e) => e.to_string(),
        });
    }
}

impl State {
    fn fail(&mut self, detail: String) {
        *self = Self {
            stage: Some(Stage::Failed),
            detail: Some(detail),
            ..Self::default()
        };
    }
    fn hear(&mut self, say: Say) {
        match say {
            Say::Progress { got, total } => self.stage = Some(Stage::Fetching { got, total }),
            Say::Fetched => self.stage = Some(Stage::Ready),
            Say::Ready { address, problem } => {
                self.stage = Some(Stage::Listening);
                self.address = address;
                self.detail = problem;
            }
            Say::Words { text, last: false } => self.now = text,
            Say::Words { text, last: true } => {
                self.now.clear();
                if !text.is_empty() {
                    if let Some(line) = &self.line {
                        line.say(&text);
                    }
                    self.lines.push_back(text);
                    if self.lines.len() > KEPT {
                        self.lines.pop_front();
                    }
                }
            }
            Say::Failed { detail } => self.fail(detail),
        }
    }
}
