//! Opt-in input only. The selected WASAPI endpoint remains open and clocks
//! every hop. Never retry an adapter within a running session.
use super::HOP;
use std::{
    io::{self, Read},
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{sync_channel, Receiver, TryRecvError},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
pub(crate) const ARMED: u32 = 1;
const ACTIVE: u32 = 2;
pub(crate) const FALLBACK: u32 = 3;

pub(crate) fn executable(id: &str) -> io::Result<std::path::PathBuf> {
    if id.is_empty() || std::env::var("UNDENOISE_ASIO_INPUT_ID").as_deref() != Ok(id) {
        return Err(io::Error::other(
            "configure the matching UNDENOISE_ASIO_INPUT_ID first",
        ));
    }
    let p = std::env::current_exe()?.with_file_name("undenoise-asio.exe");
    if !p.is_file() {
        return Err(io::Error::other(
            "optional undenoise-asio.exe is not installed",
        ));
    }
    Ok(p)
}

struct Frame {
    at: Instant,
    pcm: [f32; HOP],
}
fn read_frame(input: &mut impl Read) -> io::Result<Frame> {
    let mut data = [0u8; 8 + 4 * HOP];
    input.read_exact(&mut data)?;
    let pcm = std::array::from_fn(|i| {
        f32::from_le_bytes(data[8 + i * 4..12 + i * 4].try_into().unwrap())
    });
    if pcm.iter().any(|x| !x.is_finite()) {
        return Err(io::Error::other("invalid ASIO samples"));
    }
    Ok(Frame {
        at: Instant::now(),
        pcm,
    })
}
pub(crate) struct Input {
    rx: Receiver<Frame>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
    last: Instant,
    started: Instant,
    ready: bool,
    discard_before: Instant,
}
impl Input {
    pub(crate) fn open(id: &str) -> io::Result<Self> {
        let path = executable(id)?;
        let (tx, rx) = sync_channel(8);
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let worker = thread::Builder::new()
            .name("asio-supervisor".into())
            .spawn(move || {
                let Ok(mut child) = Command::new(path)
                    .args(["80", "engine"])
                    .creation_flags(0x08000000)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                else {
                    return;
                };
                let mut pipe = child.stdout.take().unwrap();
                let reader = thread::Builder::new()
                    .name("asio-input".into())
                    .spawn(move || {
                        while let Ok(block) = read_frame(&mut pipe) {
                            if matches!(
                                tx.try_send(block),
                                Err(std::sync::mpsc::TrySendError::Disconnected(_))
                            ) {
                                break;
                            }
                        }
                    });
                if let Ok(handle) = reader {
                    while !done.load(Ordering::Acquire) && !handle.is_finished() {
                        thread::sleep(Duration::from_millis(5));
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = handle.join();
                } else {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            })?;
        let now = Instant::now();
        Ok(Self {
            rx,
            stop,
            worker: Some(worker),
            last: now,
            started: now,
            ready: false,
            discard_before: now,
        })
    }
    // ASIO creation can invalidate already open shared endpoints. Do this
    // on startup, before either client starts, never inside the audio loop.
    pub(crate) fn prime(&mut self, stop: &AtomicBool) -> bool {
        let mut count = 0;
        while !stop.load(Ordering::Acquire) && self.started.elapsed() < Duration::from_secs(5) {
            match self.rx.recv_timeout(Duration::from_millis(10)) {
                Ok(_) => {
                    count += 1;
                    if count >= 140 {
                        self.discard_before = Instant::now();
                        return true;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
        false
    }
    pub(crate) fn select(&mut self, hop: &mut [f32; HOP], muted: bool) -> u32 {
        if self.stop.load(Ordering::Acquire) {
            return FALLBACK;
        }
        let now = Instant::now();
        if muted {
            self.discard_before = now;
            hop.fill(0.);
        }
        let mut frame = None;
        // Bounded catch-up after delayed capture notifications.
        for _ in 0..8 {
            match self.rx.try_recv() {
                Ok(v) => {
                    if now.saturating_duration_since(v.at) <= Duration::from_millis(35) {
                        frame = Some(v);
                        break;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return self.fail(),
            }
        }

        if let Some(v) = frame {
            self.last = now;
            self.ready = true;
            if !muted && v.at >= self.discard_before {
                *hop = v.pcm;
            } else {
                hop.fill(0.);
            }
            ACTIVE
        } else if (self.ready && now.duration_since(self.last) >= Duration::from_millis(35))
            || (!self.ready && now.duration_since(self.started) >= Duration::from_secs(5))
        {
            self.fail()
        } else if self.ready {
            4
        } else {
            ARMED
        }
    }
    fn fail(&self) -> u32 {
        self.stop.store(true, Ordering::Release);
        FALLBACK
    }
}
impl Drop for Input {
    fn drop(&mut self) {
        self.fail();
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (std::sync::mpsc::SyncSender<Frame>, Input) {
        let (tx, rx) = sync_channel(8);
        let now = Instant::now();
        (
            tx,
            Input {
                rx,
                stop: Arc::new(AtomicBool::new(false)),
                worker: None,
                last: now,
                started: now,
                ready: false,
                discard_before: now,
            },
        )
    }
    #[test]
    fn disconnect_latches_and_keeps_standby() {
        let (tx, mut input) = fixture();
        let mut out = [0.1; HOP];
        tx.send(Frame {
            at: Instant::now(),
            pcm: [0.2; HOP],
        })
        .unwrap();
        assert_eq!(input.select(&mut out, false), ACTIVE);
        assert_eq!(out[0], 0.2);
        drop(tx);
        out.fill(0.1);
        assert_eq!(input.select(&mut out, false), FALLBACK);
        assert_eq!(out[0], 0.1);
        assert_eq!(input.select(&mut out, false), FALLBACK);
    }
    #[test]
    fn timeout_rejects_late_frame() {
        let (tx, mut input) = fixture();
        let mut out = [0.1; HOP];
        input.ready = true;
        input.last -= Duration::from_millis(40);
        assert_eq!(input.select(&mut out, false), FALLBACK);
        tx.send(Frame {
            at: Instant::now(),
            pcm: [0.2; HOP],
        })
        .unwrap();
        assert_eq!(input.select(&mut out, false), FALLBACK);
        assert_eq!(out[0], 0.1);
    }
    #[test]
    fn muted_backlog_is_discarded() {
        let (tx, mut input) = fixture();
        let mut out = [0.1; HOP];
        for _ in 0..2 {
            tx.send(Frame {
                at: Instant::now() - Duration::from_millis(2),
                pcm: [0.2; HOP],
            })
            .unwrap();
        }
        input.select(&mut out, true);
        assert_eq!(out, [0.; HOP]);
        input.select(&mut out, false);
        assert_eq!(out, [0.; HOP]);
    }
    #[test]
    fn invalid_input_rejected() {
        let mut data = [0; 8 + 4 * HOP];
        data[8..12].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(read_frame(&mut &data[..]).is_err());
        assert!(read_frame(&mut &data[..6]).is_err());
    }
}
