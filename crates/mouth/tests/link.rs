//! The program itself meets a receiver at a place of its own, away from the real apps.
#![cfg(all(windows, target_arch = "x86_64"))]
use std::{
    io::{BufRead, BufReader, Write},
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use un_link_session::Wait;
use un_motion_frame::{MouthOrigin, MouthState, SubjectKind};
use un_motion_frame_zenoh::{
    ZenohTopicStrategy, decode_frame,
    local::{Place, Role, open_in},
};
use undenoise_lips::{Mouth, Say, Shape};

const LONG: Duration = Duration::from_secs(15);
const NO_WINDOW: u32 = 0x0800_0000;

#[test]
fn a_receiver_that_comes_later_gets_the_mouth() {
    let name = format!("undenoise-test-{}", std::process::id());
    let mut child = Command::new(env!("CARGO_BIN_EXE_undenoise-mouth"))
        .args(["join", &name])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .creation_flags(NO_WINDOW)
        .spawn()
        .unwrap();
    let (tell, said) = mpsc::channel();
    let out = BufReader::new(child.stdout.take().unwrap());
    thread::spawn(move || {
        for line in out.lines().map_while(Result::ok) {
            let _ = tell.send(Say::from_line(&line).unwrap());
        }
    });
    let mut input = child.stdin.take().unwrap();
    let (stop, stopped) = mpsc::channel::<()>();
    let writer = thread::spawn(move || {
        let mut n = 0;
        while stopped.try_recv().is_err() {
            n += 1;
            // Muted at first, then an open mouth.
            let muted = n < 50;
            let mut mouth = Mouth::default();
            mouth.vowels[4] = if muted { 0. } else { 0.6 };
            input.write_all(&Shape { muted, mouth }.to_bytes()).unwrap();
            thread::sleep(Duration::from_millis(20));
        }
    });
    assert_eq!(said.recv_timeout(LONG), Ok(Say::Ready { heard: false }));

    let place = Place::new(name, 16).unwrap();
    let opened = open_in(&place, &[], Role::Receiver, None).unwrap();
    let key = ZenohTopicStrategy::default().subscribe_key_expr();
    let heard = opened.session.declare_subscriber(key).wait().unwrap();
    assert_eq!(said.recv_timeout(LONG), Ok(Say::Ready { heard: true }));
    let end = Instant::now() + LONG;
    let mut times = vec![];
    while times.len() < 50 {
        assert!(Instant::now() < end, "only {} arrived", times.len());
        let Ok(Some(sample)) = heard.recv_timeout(Duration::from_millis(100)) else {
            continue;
        };
        let f = decode_frame(&sample.payload().to_bytes()).unwrap();
        assert!(!f.moves_body() && f.subject.kind == SubjectKind::Owner);
        let m = f.mouth.unwrap();
        assert_eq!(m.origin, MouthOrigin::Voice);
        if m.state == MouthState::Active {
            assert!((m.vowels[4] - 0.6).abs() < 0.01);
            times.push(f.header.sequence);
        } else {
            assert_eq!(m.state, MouthState::Muted);
        }
    }
    assert!(times.windows(2).all(|w| w[0] < w[1]));
    // It ends by itself once nobody tells it anything.
    stop.send(()).unwrap();
    writer.join().unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "still running");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(child.wait().unwrap().success());
}
