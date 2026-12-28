//! The noise removal as a stage that can rest.
use std::{
    collections::VecDeque,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};
use undenoise_host::{Effect, HOP};

/// Hops that a rested model listens before it is heard again. It forgets old sound meanwhile.
const READY: u32 = 20;

/// While it rests, the sound passes with the same delay and the model does not run.
pub struct Clean {
    model: Box<dyn Effect>,
    rest: Arc<AtomicBool>,
    dry: VecDeque<f32>,
    heard: u32,
    /// The last hop ended with cleaned sound.
    open: bool,
}
impl Clean {
    pub fn new(model: Box<dyn Effect>, rest: Arc<AtomicBool>) -> Self {
        let delay = model.latency() as usize;
        let mut dry = VecDeque::with_capacity(delay + HOP);
        dry.resize(delay, 0.);
        Self {
            open: !rest.load(Relaxed),
            heard: READY,
            model,
            rest,
            dry,
        }
    }
}
impl Effect for Clean {
    fn latency(&self) -> u32 {
        self.model.latency()
    }
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> io::Result<()> {
        self.dry
            .extend(input.iter().map(|x| if x.is_finite() { *x } else { 0. }));
        let late = self.dry.drain(..input.len());
        let want = !self.rest.load(Relaxed);
        if !want && !self.open {
            self.heard = 0;
            output.iter_mut().zip(late).for_each(|(y, x)| *y = x);
            return Ok(());
        }
        self.model.process(input, output)?;
        self.heard = (self.heard + 1).min(READY);
        let open = want && self.heard == READY;
        let was = std::mem::replace(&mut self.open, open);
        if was && open {
            return Ok(());
        }
        let count = output.len() as f32;
        for (i, (y, x)) in output.iter_mut().zip(late).enumerate() {
            let t = (i + 1) as f32 / count;
            let share = match (was, open) {
                (false, true) => t,
                (true, false) => 1. - t,
                _ => 0.,
            };
            *y = x + (*y - x) * share;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    /// Half as loud, one hop late.
    struct Half([f32; HOP], Arc<AtomicU32>);
    impl Effect for Half {
        fn latency(&self) -> u32 {
            HOP as u32
        }
        fn process(&mut self, input: &[f32], output: &mut [f32]) -> io::Result<()> {
            output.copy_from_slice(&self.0.map(|x| x / 2.));
            self.0.copy_from_slice(input);
            self.1.fetch_add(1, Relaxed);
            Ok(())
        }
    }
    #[test]
    fn it_rests_without_a_jump_and_comes_back_ready() {
        let (runs, rest) = (
            Arc::new(AtomicU32::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        let mut stage = Clean::new(Box::new(Half([0.; HOP], runs.clone())), rest.clone());
        let mut out = [0.; HOP];
        let mut last = 0.;
        let mut step = |n: usize| {
            let mut ends = 0.;
            for _ in 0..n {
                stage.process(&[0.8; HOP], &mut out).unwrap();
                for y in out {
                    assert!((y - last).abs() <= 0.4 + 1e-6);
                    ends = y;
                    last = y;
                }
            }
            ends
        };
        // Cleaned from the first moment. Nothing raw slips out at the start.
        assert_eq!(step(3), 0.4);
        rest.store(true, Relaxed);
        assert_eq!(step(1), 0.8);
        let rested = runs.load(Relaxed);
        assert_eq!(step(50), 0.8);
        assert_eq!(runs.load(Relaxed), rested);
        rest.store(false, Relaxed);
        assert_eq!(step(READY as usize - 1), 0.8);
        assert_eq!(step(1), 0.4);
        assert_eq!(step(5), 0.4);
    }
    #[test]
    fn a_session_that_starts_at_rest_never_runs_the_model() {
        let runs = Arc::new(AtomicU32::new(0));
        let model = Box::new(Half([0.; HOP], runs.clone()));
        let mut stage = Clean::new(model, Arc::new(AtomicBool::new(true)));
        let mut out = [0.; HOP];
        for x in [0.1, 0.2, 0.3] {
            stage.process(&[x; HOP], &mut out).unwrap();
        }
        assert_eq!((out, stage.latency()), ([0.2; HOP], HOP as u32));
        assert_eq!(runs.load(Relaxed), 0);
    }
}
