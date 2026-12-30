//! The only thread that talks to the audio service. The window never waits
//! for a reply. While hidden it only learns whether the state changed.
use crate::words::Language;
use std::{
    ffi::OsString,
    io::{self, BufRead},
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::mpsc::{Receiver, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};
use undenoise_service::{
    Cast, Client, Condition, Device, Phase, Problem, Reply, Request, Route, Sound, SpeechStage,
    Status,
};

pub enum Ask {
    Do(Request),
    Export(crate::clip::Clip),
    /// The window appeared or disappeared.
    Shown(bool),
    /// Whether the window draws live audio.
    Stars(bool),
    /// Start the audio service again after it was lost.
    Revive,
    Quit,
}

pub enum News {
    Setup(Result<(), String>),
    Status(Box<Status>),
    Devices(Vec<Device>),
    /// Plug-in files found in the usual folders.
    Shelf(crate::shelf::Shelf),
    Refused(String),
    Samples(Vec<(f32, f32)>),
    /// The MIDI outputs of this PC.
    Ports(Vec<String>),
    Exported(crate::clip::Clip),
    /// Voices of one program, or the end of the search.
    Cast(Option<Cast>),
    CastFailed,
    /// The audio service cannot be reached.
    Lost(String),
    /// Chosen in the menu of the icon.
    Language(Option<Language>),
    Quit,
}

pub struct Launch {
    pub pipe: String,
    /// Arguments for a service started from here.
    pub args: Vec<OsString>,
}
impl Launch {
    fn connect(&self) -> io::Result<Client> {
        match Client::connect(&self.pipe) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            other => return other,
        }
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let program = std::env::current_exe()?.with_file_name("undenoise-service.exe");
        let mut child: Child = Command::new(&program)
            .args(&self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| io::Error::new(e.kind(), format!("undenoise-service.exe: {e}")))?;
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            match Client::connect(&self.pipe) {
                Err(e) if e.kind() == io::ErrorKind::NotFound && Instant::now() < end => {
                    if let Some(code) = child.try_wait()? {
                        return Err(io::Error::other(format!("undenoise-service.exe: {code}")));
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                other => return other,
            }
        }
    }
}

/// Everybody who can speak on this PC. Blocks until the slowest program has answered.
pub fn voices(mut tell: impl FnMut(Cast)) -> io::Result<()> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let program = std::env::current_exe()?;
    let asked = Command::new(program.with_file_name("undenoise-speak.exe"))
        .arg("voices")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    let mut child = asked?;
    let mut invalid = false;
    if let Some(out) = child.stdout.take() {
        for line in io::BufReader::new(out).lines() {
            match line.and_then(|line| serde_json::from_str(&line).map_err(io::Error::other)) {
                Ok(found) => tell(found),
                Err(_) => invalid = true,
            }
        }
    }
    if child.wait()?.success() && !invalid {
        Ok(())
    } else {
        Err(io::Error::other("voice discovery failed"))
    }
}

/// Everything a person could notice. Counters and meters are left out.
type Face = (
    Phase,
    bool,
    Sound,
    bool,
    Option<Problem>,
    Option<Route>,
    Option<(bool, SpeechStage)>,
    // Plug-ins that hold the voice back or lose it.
    Vec<(u32, Condition, bool)>,
);
fn face(s: &Status) -> Face {
    (
        s.phase,
        s.mute,
        s.sound,
        s.delivering,
        s.problem.clone(),
        s.route.clone(),
        s.speech.as_ref().map(|p| (p.on, p.stage)),
        (s.plugins.iter())
            .filter(|p| p.plugin.guard || p.swallowed)
            .map(|p| (p.plugin.id, p.condition, p.swallowed))
            .collect(),
    )
}

/// Runs until a quit request. `tell` returns false once the window is gone.
pub fn run(launch: &Launch, asks: &Receiver<Ask>, tell: impl Fn(News) -> bool) {
    let mut client: Option<Client> = None;
    let (mut shown, mut stars) = (false, true);
    let mut last: Option<Face> = None;
    let mut next = 0;
    let mut live = false;
    let mut due = Instant::now();
    // The first round connects and reports the state.
    let mut ask = Some(Ask::Revive);
    loop {
        // A command interrupts the timer. Do not add another period to a future
        // deadline, especially the one-second poll left over from a hidden view.
        if ask.is_some() {
            due = Instant::now();
        }
        let mut export = None;
        let request = match ask {
            Some(Ask::Export(clip)) => {
                let path = clip.path();
                export = Some(clip);
                Request::SaveTune { path }
            }
            Some(Ask::Quit) => {
                // Quitting the application also ends audio.
                if let Some(c) = client.take() {
                    let _ = c.quit();
                }
                tell(News::Quit);
                return;
            }
            Some(Ask::Shown(on)) => {
                shown = on;
                Request::Status
            }
            Some(Ask::Stars(on)) => {
                stars = on;
                Request::Status
            }
            Some(Ask::Revive) => {
                if client.is_none() {
                    match launch.connect() {
                        Ok(c) => client = Some(c),
                        Err(e) => {
                            if !tell(News::Lost(e.to_string())) {
                                return;
                            }
                        }
                    }
                    last = None;
                }
                Request::Status
            }
            Some(Ask::Do(request)) => request,
            None if shown && stars && live => Request::Scope { after: next },
            None => Request::Status,
        };
        if let Some(c) = &mut client {
            match c.call(request) {
                Ok(reply) => {
                    if reply.error.is_none()
                        && let Some(clip) = export
                    {
                        tell(News::Exported(clip));
                    }
                    live = reply.status.phase == Phase::Running && !reply.status.mute;
                    if !pass_on(reply, &mut next, shown, &mut last, &tell) {
                        return;
                    }
                }
                Err(e) => {
                    client = None;
                    live = false;
                    if !tell(News::Lost(e.to_string())) {
                        return;
                    }
                }
            }
        }
        let pace = match shown {
            true if stars && live => Duration::from_nanos(1_000_000_000 / 60),
            true => Duration::from_millis(250),
            false => Duration::from_secs(1),
        };
        due = (due + pace).max(Instant::now());
        ask = if client.is_none() {
            // Only the person decides to start it again.
            match asks.recv() {
                Ok(a) => Some(a),
                Err(_) => return,
            }
        } else {
            match asks.recv_timeout(due - Instant::now()) {
                Ok(a) => Some(a),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        };
    }
}

fn pass_on(
    reply: Reply,
    next: &mut u64,
    shown: bool,
    last: &mut Option<Face>,
    tell: &impl Fn(News) -> bool,
) -> bool {
    let mut ok = true;
    if let Some(e) = reply.error {
        ok &= tell(News::Refused(e));
    }
    if let Some(d) = reply.devices {
        ok &= tell(News::Devices(d));
    }
    if let Some(wave) = reply.scope {
        *next = wave.next;
        ok &= tell(News::Samples(wave.samples().collect()));
    }
    let now = Some(face(&reply.status));
    if shown || now != *last {
        *last = now;
        ok &= tell(News::Status(Box::new(reply.status)));
    }
    ok
}
