//! What the service remembers of the sound, and how it is played back.
use crate::protocol::{Endpoint, NOTHING_KEPT, Replay, TakeStatus};
use std::sync::{Arc, atomic::Ordering::Relaxed};
use undenoise_host::{Player, Take, Tape};

/// Samples in a millisecond.
const MS: usize = 48;
/// Parts of the drawn overview.
const BARS: usize = 120;
/// Less than this is not worth playing.
const LEAST: usize = 500 * MS;

/// Without a tape, no memory is used for it.
#[derive(Default)]
pub struct Memory {
    tape: Option<Arc<Tape>>,
    held: Option<Held>,
    problem: Option<String>,
}
struct Held {
    take: Arc<Take>,
    player: Arc<Player>,
    /// A thread is playing it.
    playing: bool,
    input: Vec<u8>,
    sent: Vec<u8>,
}

impl Memory {
    /// Turning it off forgets everything at once.
    pub fn keep(&mut self, on: bool) {
        if on {
            self.tape.get_or_insert_default();
        } else {
            self.pause();
            *self = Self::default();
        }
    }
    pub fn tape(&self) -> Option<Arc<Tape>> {
        self.tape.clone()
    }
    /// Hold what is kept now.
    pub fn hold(&mut self) -> Result<(), String> {
        let take = self.tape.as_ref().and_then(|t| t.take());
        let take = take
            .filter(|t| t.len() >= LEAST)
            .ok_or_else(|| NOTHING_KEPT.to_string())?;
        self.pause();
        let raw = self
            .held
            .as_ref()
            .is_some_and(|h| h.player.raw.load(Relaxed));
        let [input, sent] = take.bars(BARS);
        let player = Player::default();
        player.raw.store(raw, Relaxed);
        self.held = Some(Held {
            take: Arc::new(take),
            player: Arc::new(player),
            playing: false,
            input,
            sent,
        });
        Ok(())
    }
    pub fn place(&mut self, at: u32) -> Result<(), String> {
        let held = self.held.as_ref().ok_or(NOTHING_KEPT)?;
        let sample = (at as usize * MS).min(held.take.len());
        held.player.seek(sample as u32);
        Ok(())
    }
    pub fn pause(&self) {
        if let Some(h) = &self.held {
            h.player.stop.store(true, Relaxed);
        }
    }
    /// Stop on the device in use. The next start may be on another one, so its thread is not kept.
    pub fn leave(&mut self) {
        self.pause();
        if let Some(h) = &mut self.held {
            let next = Player::default();
            next.raw.store(h.player.raw.load(Relaxed), Relaxed);
            next.at.store(h.player.at.load(Relaxed), Relaxed);
            next.stop.store(true, Relaxed);
            (h.player, h.playing) = (Arc::new(next), false);
        }
    }
    pub fn track(&self, raw: bool) -> Result<(), String> {
        let held = self.held.as_ref().ok_or(NOTHING_KEPT)?;
        held.player.raw.store(raw, Relaxed);
        Ok(())
    }
    /// What a new thread has to play. None if one is at it already.
    pub fn begin(&mut self) -> Option<(Arc<Take>, Arc<Player>)> {
        self.problem = None;
        let held = self.held.as_mut()?;
        (!std::mem::replace(&mut held.playing, true))
            .then(|| (held.take.clone(), held.player.clone()))
    }
    pub fn ended(&mut self, player: &Arc<Player>, problem: Option<String>) {
        // A newer take may be there by now.
        if let Some(h) = &mut self.held
            && Arc::ptr_eq(&h.player, player)
        {
            h.playing = false;
            self.problem = problem;
        }
    }
    pub fn status(&self, output: Option<Endpoint>) -> Replay {
        let ms = |samples: usize| (samples / MS) as u32;
        let take = |h: &Held| TakeStatus {
            length: ms(h.take.len()),
            at: ms(h.player.at.load(Relaxed) as usize),
            playing: h.playing && !h.player.stop.load(Relaxed),
            raw: h.player.raw.load(Relaxed),
            input: h.input.clone(),
            sent: h.sent.clone(),
        };
        Replay {
            on: self.tape.is_some(),
            held: self.tape.as_ref().map_or(0, |t| ms(t.held())),
            output,
            take: self.held.as_ref().map(take),
            problem: self.problem.clone(),
        }
    }
}
