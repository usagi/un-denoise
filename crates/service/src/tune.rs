//! A hummed tune as notes: sent to a MIDI output at once, and kept for a file. It hears the
//! microphone before noise removal, which takes humming for noise.
use crate::{
    midi::{Open, Port},
    protocol::{Key, SungNote, Tune, TuneStage},
};
use std::{
    collections::VecDeque,
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};
use undenoise_host::Tape;
use undenoise_tune::{Event, HOP, Listener, Note, Scale, midi_file};

const BEAT: Duration = Duration::from_millis(5);
/// Without sound for so long, the voice is muted or the devices are gone.
const HUSH: Duration = Duration::from_millis(100);
const AGAIN: Duration = Duration::from_secs(3);
/// More than half an hour of singing.
const MOST: usize = 5000;
/// For a drawing of the last seconds.
const SHOWN: usize = 40;

#[derive(Clone, Default, PartialEq)]
struct Want {
    output: Option<String>,
    key: Key,
    /// Up or down by so many.
    octaves: i8,
}
#[derive(Default)]
struct State {
    want: Want,
    stage: TuneStage,
    detail: Option<String>,
    notes: VecDeque<Note>,
    /// The note that sounds, and since when.
    now: Option<(u8, u32)>,
    clock: u32,
}
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Tuner {
    open: Open,
    state: Arc<Mutex<State>>,
    run: Option<Run>,
}
struct Run {
    tape: Arc<Tape>,
    stop: Arc<AtomicBool>,
}
impl Drop for Run {
    fn drop(&mut self) {
        // Not waited for: a driver may hang.
        self.stop.store(true, Relaxed);
    }
}
impl Tuner {
    pub fn new(open: Open) -> Self {
        Self {
            open,
            state: Arc::default(),
            run: None,
        }
    }
    pub fn tape(&self) -> Option<Arc<Tape>> {
        self.run.as_ref().map(|r| r.tape.clone())
    }
    pub fn want(&self, output: Option<String>, key: Key, octaves: i8) {
        lock(&self.state).want = Want {
            output,
            key,
            octaves,
        };
    }
    /// Starts a new tune. The old one is kept until then, so that it can still be saved.
    pub fn switch(&mut self, on: bool) -> Result<(), String> {
        if !on {
            self.run = None;
            // The thread may not say it any more.
            let mut s = lock(&self.state);
            (s.stage, s.detail) = (TuneStage::Idle, None);
            return Ok(());
        }
        if self.run.is_some() {
            return Ok(());
        }
        let (tape, stop) = (Arc::<Tape>::default(), Arc::<AtomicBool>::default());
        // A state of its own: a thread that hangs in a driver must not write into this one.
        let want = lock(&self.state).want.clone();
        let state = Arc::new(Mutex::new(State {
            want,
            ..State::default()
        }));
        let worker = Worker {
            open: self.open,
            state: state.clone(),
            port: None,
            sounding: None,
            retry: None,
        };
        let (t, s) = (tape.clone(), stop.clone());
        let started = thread::Builder::new().name("Tune".into());
        started
            .spawn(move || {
                let state = worker.state.clone();
                let run = catch_unwind(AssertUnwindSafe(|| worker.work(&t, &s)));
                if run.is_err() {
                    let mut s = lock(&state);
                    (s.stage, s.now) = (TuneStage::Failed, None);
                    s.detail = Some("the tune panicked".into());
                }
            })
            .map_err(|e| e.to_string())?;
        self.state = state;
        self.run = Some(Run { tape, stop });
        Ok(())
    }
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let notes: Vec<_> = lock(&self.state).notes.iter().copied().collect();
        if notes.is_empty() {
            return Err("nothing was sung yet".into());
        }
        std::fs::write(path, midi_file(&notes)).map_err(|e| e.to_string())
    }
    pub fn forget(&self) {
        lock(&self.state).notes.clear();
    }
    pub fn status(&self, on: bool) -> Tune {
        let s = lock(&self.state);
        let sung = |n: &Note| SungNote {
            key: n.key,
            start: n.start,
            end: Some(n.end),
        };
        let mut shown: Vec<_> = (s.notes.iter())
            .skip(s.notes.len().saturating_sub(SHOWN))
            .map(sung)
            .collect();
        shown.extend(s.now.map(|(key, start)| SungNote {
            key,
            start,
            end: None,
        }));
        Tune {
            on,
            stage: s.stage,
            detail: s.detail.clone(),
            output: s.want.output.clone(),
            key: s.want.key,
            octaves: s.want.octaves,
            count: s.notes.len() as u32,
            shown,
            clock: s.clock,
        }
    }
}

fn scale(key: Key) -> Scale {
    match key {
        Key::All => Scale::All,
        Key::Major { from } => Scale::Major(from),
        Key::Minor { from } => Scale::Minor(from),
    }
}
fn moved(key: u8, octaves: i8) -> u8 {
    let to = i32::from(key) + 12 * i32::from(octaves);
    // In the same octave as the end of the range, not on another note.
    let to = if to < 0 { to.rem_euclid(12) } else { to };
    let to = if to > 127 {
        to - (to - 116) / 12 * 12
    } else {
        to
    };
    to as u8
}

struct Worker {
    open: Open,
    state: Arc<Mutex<State>>,
    port: Option<(String, Box<dyn Port>)>,
    /// The note that began on this port.
    sounding: Option<u8>,
    retry: Option<Instant>,
}
impl Worker {
    fn work(mut self, tape: &Tape, stop: &AtomicBool) {
        let mut ears = Listener::default();
        let (mut at, mut last) = (0, Instant::now());
        let mut left: Vec<f32> = vec![];
        let mut want = Want::default();
        let mut octaves = 0;
        while !stop.load(Relaxed) {
            thread::sleep(BEAT);
            let new = lock(&self.state).want.clone();
            if new != want {
                // What sounds has to end where it began.
                self.finish(&mut ears, octaves);
                ears.scale(scale(new.key));
                octaves = new.octaves;
                want = new;
                self.retry = None;
            }
            self.connect(want.output.as_deref());
            let sound = tape.since(&mut at);
            if sound.is_empty() {
                if last.elapsed() > HUSH {
                    self.finish(&mut ears, octaves);
                    left.clear();
                }
                continue;
            }
            last = Instant::now();
            left.extend(sound.iter().map(|&x| f32::from(x as u16 as i16) / 32767.));
            let (hops, rest) = left.as_chunks::<HOP>();
            for hop in hops {
                let mut events = [None; 2];
                ears.hear(hop, |e| {
                    if let Some(slot) = events.iter_mut().find(|s| s.is_none()) {
                        *slot = Some(e);
                    }
                });
                for e in events.into_iter().flatten() {
                    self.tell(e, octaves, ears.now());
                }
            }
            lock(&self.state).clock = ears.now();
            left = rest.to_vec();
        }
        self.finish(&mut ears, octaves);
    }
    fn finish(&mut self, ears: &mut Listener, octaves: i8) {
        let now = ears.now();
        ears.end(|e| self.tell(e, octaves, now));
    }
    fn connect(&mut self, output: Option<&str>) {
        let same = self.port.as_ref().map(|(name, _)| &**name) == output;
        if same {
            if output.is_none() {
                let mut s = lock(&self.state);
                (s.stage, s.detail) = (TuneStage::Ready, None);
            }
            return;
        }
        (self.port, self.sounding) = (None, None);
        if self.retry.is_some_and(|at| Instant::now() < at) {
            return;
        }
        // May take long, so the state stays free.
        let opened = output.map(|name| (self.open)(name).map(|p| (name.to_string(), p)));
        let mut s = lock(&self.state);
        match opened.transpose() {
            Ok(port) => {
                self.port = port;
                (s.stage, s.detail) = (TuneStage::Ready, None);
            }
            Err(e) => {
                self.retry = Some(Instant::now() + AGAIN);
                (s.stage, s.detail) = (TuneStage::Waiting, Some(e.to_string()));
            }
        }
    }
    fn tell(&mut self, event: Event, octaves: i8, now: u32) {
        let message = match event {
            Event::On { key, force } => {
                let key = moved(key, octaves);
                lock(&self.state).now = Some((key, now));
                [0x90, key, force]
            }
            Event::Off(mut note) => {
                note.key = moved(note.key, octaves);
                let mut s = lock(&self.state);
                s.now = None;
                if s.notes.len() == MOST {
                    s.notes.pop_front();
                }
                s.notes.push_back(note);
                [0x80, note.key, 0]
            }
        };
        // A port that came in the middle of a note never heard it begin.
        let [kind, key, _] = message;
        if kind == 0x80 && self.sounding.take() != Some(key) {
            return;
        }
        if kind == 0x90 {
            self.sounding = self.port.is_some().then_some(key);
        }
        let sent: io::Result<()> = self.port.as_mut().map_or(Ok(()), |(_, p)| p.send(message));
        if let Err(e) = sent {
            // Unplugged, or its driver is gone. It is looked for again.
            (self.port, self.sounding) = (None, None);
            self.retry = Some(Instant::now() + AGAIN);
            let mut s = lock(&self.state);
            (s.stage, s.detail) = (TuneStage::Waiting, Some(e.to_string()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_note_beyond_the_range_keeps_its_name() {
        assert_eq!(moved(60, 1), 72);
        for (key, octaves) in [(40, -4), (72, 5), (127, 1), (11, -1)] {
            let to = moved(key, octaves);
            assert!(to <= 127 && to % 12 == key % 12, "{key} {octaves} {to}");
        }
    }
}
