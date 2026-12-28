//! The sound must go on whatever a plug-in does. Runs at real speed, 10 ms per hop.
#![cfg(all(windows, target_arch = "x86_64"))]
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use undenoise_host::{Effect, HOP};
use undenoise_rack::{Entry, Health, Monitor, Rack, Remote};

fn faulty() -> PathBuf {
    let mut path = std::env::current_exe().unwrap();
    path.pop();
    while !path.join("examples/faulty.exe").is_file() {
        assert!(path.pop(), "build the examples first");
    }
    path.join("examples/faulty.exe")
}

type Process = dyn FnMut(&[f32], &mut [f32]) -> std::io::Result<()>;

struct Run {
    /// Plays a slow sine of amplitude 0.5 and keeps what came out.
    process: Box<Process>,
    monitor: Option<std::sync::Arc<Monitor>>,
    latency: std::rc::Rc<std::cell::Cell<u32>>,
    out: Vec<f32>,
    slowest: Duration,
    begin: Instant,
    hop: u32,
}

impl Run {
    fn new(args: &[&str]) -> Self {
        Self::start(args, false)
    }
    /// The original must never be heard.
    fn guarded(args: &[&str]) -> Self {
        Self::start(args, true)
    }
    fn start(args: &[&str], guard: bool) -> Self {
        let args = args.iter().map(Into::into).collect();
        let mut remote = Remote::open(faulty(), args, guard).unwrap();
        let monitor = remote.monitor();
        let latency = std::rc::Rc::new(std::cell::Cell::new(0));
        let told = latency.clone();
        let run = Self::with(move |x, y| {
            let result = remote.process(x, y);
            told.set(remote.latency());
            result
        });
        Self {
            monitor: Some(monitor),
            latency,
            ..run
        }
    }
    fn with(process: impl FnMut(&[f32], &mut [f32]) -> std::io::Result<()> + 'static) -> Self {
        Self {
            process: Box::new(process),
            monitor: None,
            latency: Default::default(),
            out: vec![],
            slowest: Duration::ZERO,
            begin: Instant::now(),
            hop: 0,
        }
    }
    fn input(n: usize) -> f32 {
        0.5 * (n as f32 * std::f32::consts::TAU * 200. / 48_000.).sin()
    }
    fn step(&mut self) {
        let from = self.out.len();
        let x: Vec<f32> = (from..from + HOP).map(Self::input).collect();
        std::thread::sleep(
            (self.begin + Duration::from_millis(10) * self.hop)
                .saturating_duration_since(Instant::now()),
        );
        self.hop += 1;
        let mut y = [f32::NAN; HOP];
        let start = Instant::now();
        (self.process)(&x, &mut y).unwrap();
        self.slowest = self.slowest.max(start.elapsed());
        self.out.extend(y);
    }
    fn health(&self) -> Health {
        self.monitor.as_ref().unwrap().health()
    }
    fn late(&self) -> u32 {
        self.monitor.as_ref().unwrap().late()
    }
    fn until(&mut self, limit: u32, what: impl Fn(&Health) -> bool) {
        let end = self.hop + limit;
        while !what(&self.health()) {
            assert!(self.hop < end, "still {:?}", self.health());
            self.step();
        }
    }
    fn hops(&mut self, n: u32) {
        (0..n).for_each(|_| self.step());
    }
    /// Loudest sample of the last ten hops: 0.5 for the original, 0.25 through the plug-in.
    fn level(&self) -> f32 {
        self.out[self.out.len() - 10 * HOP..]
            .iter()
            .fold(0f32, |m, v| m.max(v.abs()))
    }
    /// The sine itself moves by 0.013 per sample. A click would be a larger step.
    fn smooth(&self) {
        let step = self
            .out
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0f32, f32::max);
        assert!(step < 0.02, "a click of {step}");
        assert!(self.out.iter().all(|v| v.is_finite()));
    }
}

const WORKING: fn(&Health) -> bool = |h| *h == Health::Working;
const FAILED: fn(&Health) -> bool = |h| matches!(h, Health::Failed(_));

#[test]
fn a_sound_plug_in_is_used_and_the_start_is_not_waited_for() {
    let mut run = Run::new(&["gain"]);
    run.hops(1);
    assert!(run.slowest < Duration::from_millis(5), "{:?}", run.slowest);
    run.until(500, WORKING);
    run.hops(50);
    assert!((run.level() - 0.25).abs() < 0.01, "{}", run.level());
    run.smooth();
}

#[test]
fn a_crash_lets_the_original_through_and_one_restart_repairs_it() {
    let mark = std::env::temp_dir().join(format!("undenoise-crash-{}", std::process::id()));
    let _ = std::fs::remove_file(&mark);
    let mut run = Run::new(&["crash", "30", mark.to_str().unwrap()]);
    run.until(500, WORKING);
    run.until(500, |h| matches!(h, Health::Restarting(_)));
    run.until(500, WORKING);
    run.hops(50);
    std::fs::remove_file(&mark).unwrap();
    assert!((run.level() - 0.25).abs() < 0.01);
    run.smooth();
    assert!(run.slowest < Duration::from_millis(8), "{:?}", run.slowest);
}

#[test]
fn a_plug_in_that_keeps_crashing_is_left_out() {
    let mut run = Run::new(&["crash", "5"]);
    run.until(1000, FAILED);
    run.hops(20);
    assert!((run.level() - 0.5).abs() < 0.01);
    run.smooth();
}

#[test]
fn a_hanging_plug_in_costs_one_wait_and_is_replaced() {
    let mut run = Run::new(&["hang", "20"]);
    run.until(500, WORKING);
    run.until(1000, FAILED);
    run.hops(20);
    assert!((run.level() - 0.5).abs() < 0.01);
    run.smooth();
    assert!(run.slowest < Duration::from_millis(8), "{:?}", run.slowest);
}

#[test]
fn a_plug_in_slower_than_the_sound_never_delays_it() {
    let mut run = Run::new(&["slow", "14"]);
    run.until(500, WORKING);
    run.hops(150);
    assert!(run.late() > 100);
    assert!((run.level() - 0.5).abs() < 0.01);
    assert!(run.slowest < Duration::from_millis(8), "{:?}", run.slowest);
    run.smooth();
}

#[test]
fn a_single_late_hop_is_covered_without_a_click() {
    let mut run = Run::new(&["stumble", "40"]);
    run.until(500, WORKING);
    run.hops(200);
    let late = run.late();
    assert!((4..=20).contains(&late), "{late}");
    run.smooth();
}

#[test]
fn refusals_are_told_and_bad_numbers_are_not_passed_on() {
    let mut run = Run::new(&["refuse"]);
    run.until(500, FAILED);
    assert_eq!(run.health(), Health::Failed("no licence".into()));
    let mut run = Run::new(&["nan"]);
    run.until(500, WORKING);
    run.hops(20);
    run.smooth();
    assert!((run.level() - 0.5).abs() < 0.01);
}

#[test]
fn the_original_is_delayed_like_the_plug_in() {
    let mut run = Run::new(&["delay", "700"]);
    run.until(500, WORKING);
    run.hops(30);
    assert_eq!(run.latency.get(), 700);
    let from = run.out.len() - 1000;
    for (n, y) in run.out.iter().enumerate().skip(from) {
        assert!((y - 0.5 * Run::input(n - 700)).abs() < 1e-3);
    }
}

/// The list changes while the sound runs: put in, reorder, switch off, take out.
#[test]
fn the_chain_changes_without_a_click_or_a_restart_of_the_others() {
    let folder = std::env::temp_dir().join(format!("undenoise-rack-{}", std::process::id()));
    let rack = Rack::new(faulty(), folder);
    let mut chain = rack.stage();
    let mut run = Run::with(move |x, y| chain.process(x, y));
    // The stand-in takes its mode where a real one takes the path of the plug-in.
    let one = |id: u32, on: bool| Entry {
        id,
        plugin: "gain".into(),
        on,
        guard: false,
    };
    let wait = |run: &mut Run, id: u32| {
        let working = || {
            rack.monitor(id)
                .is_some_and(|m| m.health() == Health::Working)
        };
        for _ in 0..500 {
            if working() {
                return;
            }
            run.step();
        }
        panic!("{:?}", rack.monitor(id).map(|m| m.health()));
    };
    let expect = |run: &mut Run, level: f32| {
        run.hops(20);
        assert!(
            (run.level() - level).abs() < 0.01,
            "{} instead of {level}",
            run.level()
        );
    };
    expect(&mut run, 0.5);
    rack.arrange(&[one(1, true)]).unwrap();
    wait(&mut run, 1);
    expect(&mut run, 0.25);
    let first = rack.monitor(1).unwrap();
    rack.arrange(&[one(2, true), one(1, true)]).unwrap();
    wait(&mut run, 2);
    expect(&mut run, 0.125);
    assert!(
        std::sync::Arc::ptr_eq(&first, &rack.monitor(1).unwrap()),
        "the first was restarted"
    );
    rack.arrange(&[one(2, false), one(1, true)]).unwrap();
    expect(&mut run, 0.25);
    rack.arrange(&[]).unwrap();
    expect(&mut run, 0.5);
    run.smooth();
    assert!(run.slowest < Duration::from_millis(8), "{:?}", run.slowest);
}

/// Never louder than the plug-in makes it, from the first sample on. The original has 0.5.
fn hidden(run: &Run) {
    let peak = run.out.iter().fold(0f32, |m, v| m.max(v.abs()));
    assert!(peak < 0.26, "the original was heard: {peak}");
    run.smooth();
}
#[test]
fn a_guarded_plug_in_never_lets_the_original_through() {
    std::thread::scope(|s| {
        for args in [
            &["crash", "20"][..],
            &["hang", "20"],
            &["refuse"],
            &["nan"],
            &["stumble", "40"],
            &["slow", "14"],
        ] {
            s.spawn(move || {
                let mut run = Run::guarded(args);
                run.until(500, |h| *h != Health::Starting);
                if matches!(args[0], "crash" | "hang") {
                    run.until(1500, FAILED);
                }
                run.hops(100);
                hidden(&run);
                if args[0] != "stumble" {
                    assert!(run.level() < 0.01, "{args:?}: {}", run.level());
                }
            });
        }
    });
}
#[test]
fn a_restart_by_hand_and_a_missing_program_let_nothing_past_the_guard() {
    let folder = std::env::temp_dir().join(format!("undenoise-guard-{}", std::process::id()));
    let entry = |guard| Entry {
        id: 1,
        plugin: "gain".into(),
        on: true,
        guard,
    };
    let rack = Rack::new(faulty(), folder.clone());
    rack.arrange(&[entry(true)]).unwrap();
    let mut chain = rack.stage();
    let mut run = Run::with(move |x, y| chain.process(x, y));
    let working = |run: &mut Run| {
        for _ in 0..500 {
            if rack.monitor(1).unwrap().health() == Health::Working {
                return run.hops(20);
            }
            run.step();
        }
        panic!("never worked");
    };
    working(&mut run);
    for _ in 0..3 {
        rack.retry(1).unwrap();
        run.hops(2);
        working(&mut run);
    }
    hidden(&run);
    assert!((run.level() - 0.25).abs() < 0.01);
    // The guard comes and goes without a restart.
    let first = rack.monitor(1).unwrap();
    rack.arrange(&[entry(false)]).unwrap();
    assert!(std::sync::Arc::ptr_eq(&first, &rack.monitor(1).unwrap()));

    let rack = Rack::new(folder.join("nothing.exe"), folder);
    let _ = rack.arrange(&[entry(true)]);
    let mut chain = rack.stage();
    let mut run = Run::with(move |x, y| chain.process(x, y));
    run.hops(100);
    assert!(run.level() == 0.);
    assert!(matches!(
        rack.monitor(1).unwrap().health(),
        Health::Failed(_) | Health::Starting | Health::Restarting(_)
    ));
}
#[test]
fn a_plug_in_that_swallows_the_voice_is_noticed() {
    let mut run = Run::new(&["swallow", "300"]);
    run.until(500, WORKING);
    let swallowed = |run: &Run| run.monitor.as_ref().unwrap().swallowed();
    run.hops(150);
    assert!(!swallowed(&run));
    run.hops(100);
    assert!(swallowed(&run));
    // From the 300th hop on it gives a sound.
    run.hops(100);
    assert!(!swallowed(&run));
}

#[test]
fn moving_a_guard_before_a_delay_must_not_replay_its_unprotected_input() {
    let folder = std::env::temp_dir().join(format!("undenoise-cross-{}", std::process::id()));
    let rack = Rack::new(faulty(), folder);
    let entry = |id, plugin: &str, guard| Entry {
        id,
        plugin: plugin.into(),
        on: true,
        guard,
    };
    let delay = entry(1, "delay700", false);
    let guard = entry(2, "gain", true);
    rack.arrange(&[delay.clone(), guard.clone()]).unwrap();
    let mut chain = rack.stage();
    let mut run = Run::with(move |x, y| chain.process(x, y));
    for _ in 0..500 {
        run.step();
        if [1, 2]
            .iter()
            .all(|&id| rack.monitor(id).unwrap().health() == Health::Working)
        {
            break;
        }
    }
    run.hops(25);
    assert!((run.level() - 0.125).abs() < 0.005);
    let from = run.out.len();
    rack.arrange(&[guard, delay]).unwrap();
    run.hops(15);
    let retained = run.out[from..from + 700]
        .iter()
        .filter(|v| v.abs() > 1e-6)
        .count();
    assert_eq!(retained, 0);
    assert!((run.level() - 0.125).abs() < 0.005);
}

#[test]
fn switching_to_a_zero_latency_guard_does_not_reuse_the_previous_sample() {
    let rack = Rack::new(
        faulty(),
        std::env::temp_dir().join(format!("undenoise-no-seed-{}", std::process::id())),
    );
    let mut chain = rack.stage();
    let mut out = [0.; HOP];
    chain.process(&[0.75; HOP], &mut out).unwrap();
    rack.arrange(&[Entry {
        id: 1,
        plugin: "gain".into(),
        on: true,
        guard: true,
    }])
    .unwrap();
    chain.process(&[0.; HOP], &mut out).unwrap();
    assert_eq!(out, [0.; HOP]);
}

#[test]
fn unreported_history_cannot_follow_a_guard() {
    for mode in ["hidden", "tail"] {
        let rack = Rack::new(
            faulty(),
            std::env::temp_dir().join(format!("undr-history-{}", std::process::id())),
        );
        let entry = |id, plugin: &str, guard| Entry {
            id,
            plugin: plugin.into(),
            on: true,
            guard,
        };
        let buffer = entry(1, mode, false);
        let protect = entry(2, "gain", true);
        rack.arrange(&[buffer.clone(), protect.clone()]).unwrap();
        let mut chain = rack.stage();
        let mut out = [0.; HOP];
        for _ in 0..100 {
            chain.process(&[0.25; HOP], &mut out).unwrap();
            std::thread::sleep(Duration::from_millis(10));
            if out.iter().all(|x| *x > 0.05)
                && [1, 2]
                    .iter()
                    .all(|&id| rack.monitor(id).unwrap().health() == Health::Working)
            {
                break;
            }
        }
        assert!(out.iter().all(|x| *x > 0.05));
        assert_eq!(chain.latency(), 0);
        let old = rack.monitor(1).unwrap();
        rack.arrange(&[protect, buffer]).unwrap();
        assert!(!std::sync::Arc::ptr_eq(&old, &rack.monitor(1).unwrap()));
        for _ in 0..50 {
            chain.process(&[0.; HOP], &mut out).unwrap();
            assert_eq!(out, [0.; HOP], "{mode}");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(rack.monitor(1).unwrap().health(), Health::Working);
    }
}
