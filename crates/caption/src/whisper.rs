//! Whisper on the graphics chip, in the worker program of U.N. Connect beside this one. It hears
//! whole sentences, so the words so far come from hearing the same sentence again and again.
use crate::{ear::Recogniser, vosk::join};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    os::windows::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    sync::mpsc::{Receiver, TryRecvError, channel},
    thread,
    time::{Duration, Instant},
};

const PROGRAM: &str = "vac-stt-worker-vulkan.exe";
const NO_WINDOW: u32 = 0x0800_0000;
const RATE: usize = 16_000;
/// A sentence without a pause is cut at its quietest place between these.
const CUT: std::ops::Range<usize> = 12 * RATE..20 * RATE;
/// The worker refuses less.
const LEAST: usize = RATE / 10;
/// The words so far are asked for this often at most, and rarely enough that the graphics chip is
/// left to the game for at least four fifths of the time.
const EVERY: Duration = Duration::from_millis(700);
const REST: u32 = 5;

/// The messages of the worker, as in `vac-stt-protocol` of U.N. Connect, version 1.
#[derive(Debug, Serialize, Deserialize)]
enum Ask {
    Transcribe {
        request_id: u64,
        pcm_16khz: Vec<f32>,
    },
}
#[derive(Debug, Serialize, Deserialize)]
enum Answer {
    Ready {
        protocol_version: u32,
        backend: String,
    },
    Transcript {
        request_id: u64,
        text: String,
        inference_ms: u64,
    },
    Error {
        request_id: Option<u64>,
        message: String,
    },
}
fn write(to: &mut impl Write, what: &impl Serialize) -> io::Result<()> {
    let bytes = rmp_serde::to_vec_named(what).map_err(io::Error::other)?;
    to.write_all(&(bytes.len() as u32).to_le_bytes())?;
    to.write_all(&bytes)?;
    to.flush()
}
fn read<T: DeserializeOwned>(from: &mut impl Read) -> io::Result<T> {
    let mut length = [0; 4];
    from.read_exact(&mut length)?;
    let mut bytes = Vec::new();
    let length = u64::from(u32::from_le_bytes(length));
    from.take(length).read_to_end(&mut bytes)?;
    rmp_serde::from_slice(&bytes).map_err(io::Error::other)
}

fn command(model: &Path, english: bool) -> io::Result<Command> {
    let mut c = Command::new(std::env::current_exe()?.with_file_name(PROGRAM));
    c.arg("--model")
        .arg(model)
        .args(["--language", if english { "en" } else { "ja" }])
        .args(["--threads", "2"])
        // Much faster for short sentences.
        .env("VAC_WHISPER_SHORT_CONTEXT", "1")
        .creation_flags(NO_WINDOW);
    Ok(c)
}
/// Whether this PC can run it. Asked before a large download.
pub fn usable() -> io::Result<()> {
    // It looks for the graphics chip before the model.
    let out = command(Path::new("none"), false)?
        .stdin(Stdio::null())
        .output()?;
    let told = String::from_utf8_lossy(&out.stderr);
    if told.contains(" selected ") {
        return Ok(());
    }
    Err(io::Error::other(reason(&told)))
}
/// The worker's own words among those of the drivers.
fn reason(told: &str) -> String {
    let own = |l: &&str| l.starts_with("vac-stt-worker: ");
    let line = told.lines().rfind(own);
    let line = line.or_else(|| told.lines().last()).unwrap_or_default();
    line.trim_start_matches("vac-stt-worker: ").into()
}

pub struct Whisper {
    to: Box<dyn Write>,
    answers: Receiver<io::Result<Answer>>,
    sentence: Vec<f32>,
    so_far: String,
    waiting: bool,
    next: Instant,
    asked: u64,
}
impl Whisper {
    pub fn open(model: &Path, english: bool) -> io::Result<Self> {
        let mut child = command(model, english)?
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| io::Error::new(e.kind(), format!("{PROGRAM}: {e}")))?;
        let gone = || io::Error::other("no pipe");
        let (to, from) = (child.stdin.take(), child.stdout.take());
        let mut told = BufReader::new(child.stderr.take().ok_or_else(gone)?);
        let log = thread::spawn(move || {
            let (mut last, mut line) = (String::new(), Vec::new());
            while told.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                let text = String::from_utf8_lossy(&line);
                if text.starts_with("vac-stt-worker: ") || last.is_empty() {
                    last = text.trim().into();
                }
                line.clear();
            }
            last
        });
        let (to, from) = (to.ok_or_else(gone)?, from.ok_or_else(gone)?);
        Self::over(to, from).map_err(|e| {
            let _ = child.kill();
            match log.join().map(|told| reason(&told)) {
                Ok(told) if !told.is_empty() => io::Error::other(told),
                _ => e,
            }
        })
    }
    fn over(to: impl Write + 'static, from: impl Read + Send + 'static) -> io::Result<Self> {
        let mut from = BufReader::new(from);
        match read(&mut from)? {
            Answer::Ready {
                protocol_version: 1,
                ..
            } => {}
            other => return Err(io::Error::other(format!("unexpected worker: {other:?}"))),
        }
        let (tell, answers) = channel();
        thread::spawn(move || {
            loop {
                let answer = read(&mut from);
                let ended = answer.is_err();
                if tell.send(answer).is_err() || ended {
                    return;
                }
            }
        });
        Ok(Self {
            to: Box::new(BufWriter::new(to)),
            answers,
            sentence: Vec::new(),
            so_far: String::new(),
            waiting: false,
            next: Instant::now(),
            asked: 0,
        })
    }
    fn ask(&mut self, sound: Vec<f32>) {
        self.asked += 1;
        let request_id = self.asked;
        let ask = Ask::Transcribe {
            request_id,
            pcm_16khz: sound,
        };
        write(&mut self.to, &ask).unwrap_or_else(|e| lost(e));
        self.waiting = true;
    }
    fn take(&mut self, answer: io::Result<Answer>) -> String {
        self.waiting = false;
        match answer {
            Ok(Answer::Transcript {
                text, inference_ms, ..
            }) => {
                let busy = Duration::from_millis(inference_ms);
                self.next = Instant::now() + EVERY.max(busy * (REST - 1));
                clean(&text)
            }
            Ok(Answer::Error { message, .. }) => lost(io::Error::other(message)),
            Ok(Answer::Ready { .. }) => String::new(),
            Err(e) => lost(e),
        }
    }
    fn wait(&mut self) -> String {
        match self.answers.recv() {
            Ok(answer) => self.take(answer),
            Err(e) => lost(io::Error::other(e)),
        }
    }
    /// The words of the first `n` samples. The rest begins the next sentence.
    fn finish(&mut self, n: usize) -> String {
        if self.waiting {
            self.wait();
        }
        self.so_far.clear();
        let rest = self.sentence.split_off(n);
        let whole = std::mem::replace(&mut self.sentence, rest);
        if whole.len() < LEAST {
            return String::new();
        }
        self.ask(whole);
        self.wait()
    }
}
/// The service shows the reason and offers to start again.
fn lost(e: io::Error) -> ! {
    crate::app::say(&crate::Say::Failed {
        detail: format!("{PROGRAM}: {e}"),
    });
    std::process::exit(1)
}
impl Recogniser for Whisper {
    fn hear(&mut self, sound: &[i16]) -> Option<String> {
        let units = sound.iter().map(|&x| f32::from(x) / 32768.);
        self.sentence.extend(units);
        (self.sentence.len() >= CUT.end).then(|| self.finish(quietest(&self.sentence)))
    }
    fn so_far(&mut self) -> String {
        if self.waiting {
            match self.answers.try_recv() {
                Ok(answer) => self.so_far = self.take(answer),
                Err(TryRecvError::Empty) => {}
                Err(e) => lost(io::Error::other(e)),
            }
        }
        if !self.waiting && Instant::now() >= self.next && self.sentence.len() >= RATE / 2 {
            self.ask(self.sentence.clone());
        }
        self.so_far.clone()
    }
    fn end(&mut self) -> String {
        self.finish(self.sentence.len())
    }
}

/// Where a cut hurts least.
fn quietest(sound: &[f32]) -> usize {
    const STEP: usize = RATE / 10;
    let power = |at: &usize| sound[*at..][..STEP].iter().map(|x| x * x).sum::<f32>();
    let places = (CUT.start..sound.len() - STEP).step_by(STEP);
    let best = places.min_by(|a, b| power(a).total_cmp(&power(b)));
    best.map_or(sound.len(), |at| at + STEP / 2)
}
/// Without what it writes about sounds that are no words, such as （拍手） or [Music].
fn clean(text: &str) -> String {
    let mut depth = 0u32;
    let words: String = text
        .chars()
        .filter(|c| match c {
            '(' | '[' | '（' | '【' => {
                depth += 1;
                false
            }
            ')' | ']' | '）' | '】' => {
                depth = depth.saturating_sub(1);
                false
            }
            _ => depth == 0 && !matches!(c, '♪' | '♫'),
        })
        .collect();
    join(&words)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers with the length of what it got, in tenths of a second.
    fn fake() -> Whisper {
        let (mut asks, to) = io::pipe().unwrap();
        let (from, mut answers) = io::pipe().unwrap();
        thread::spawn(move || {
            let ready = Answer::Ready {
                protocol_version: 1,
                backend: "vulkan".into(),
            };
            write(&mut answers, &ready).unwrap();
            while let Ok(Ask::Transcribe {
                request_id,
                pcm_16khz,
            }) = read(&mut asks)
            {
                let text = format!("（拍手）{}", pcm_16khz.len() / LEAST);
                let answer = Answer::Transcript {
                    request_id,
                    text,
                    inference_ms: 1,
                };
                if write(&mut answers, &answer).is_err() {
                    return;
                }
            }
        });
        Whisper::over(to, from).unwrap()
    }
    #[test]
    fn the_whole_sentence_counts_and_the_next_one_begins_empty() {
        let mut w = fake();
        let block = [1000i16; LEAST];
        assert_eq!(w.end(), "");
        for _ in 0..7 {
            assert_eq!(w.hear(&block), None);
        }
        assert_eq!(w.so_far(), "");
        while w.so_far().is_empty() {
            thread::yield_now();
        }
        assert_eq!(w.so_far, "7");
        w.hear(&block);
        assert_eq!((w.end(), w.so_far.len()), ("8".into(), 0));
        w.hear(&block);
        assert_eq!(w.end(), "1");
    }
    #[test]
    fn endless_talk_is_cut_where_it_is_quietest() {
        let mut w = fake();
        let mut said = None;
        for i in 0..200 {
            assert_eq!(said, None);
            said = w.hear(&[if i == 150 { 10 } else { 1000 }; LEAST]);
        }
        assert_eq!(said.as_deref(), Some("150"));
        assert_eq!(w.sentence.len(), 49 * LEAST + LEAST / 2);
    }
    #[test]
    fn only_words_are_kept() {
        assert_eq!(clean(" [Music] so good (laughs)♪ "), "so good");
        assert_eq!(
            clean("（笑）今日は OBS を使う。 はい"),
            "今日はOBSを使う。はい"
        );
        assert_eq!(clean(" Hi, all. It's on."), "Hi, all. It's on.");
        let told = "ggml_vulkan: x\nvac-stt-worker: no usable Vulkan GPU\nmore\n";
        assert_eq!(reason(told), "no usable Vulkan GPU");
    }
}
