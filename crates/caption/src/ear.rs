//! From the sound of the service to sentences.
use crate::Say;
use std::{collections::VecDeque, f32::consts::PI};

pub trait Recogniser {
    /// 16 kHz. The text of a sentence if it heard the end of one.
    fn hear(&mut self, sound: &[i16]) -> Option<String>;
    fn so_far(&mut self) -> String;
    /// The sentence is over. The next sound begins another one.
    fn end(&mut self) -> String;
}

impl<R: Recogniser + ?Sized> Recogniser for Box<R> {
    fn hear(&mut self, sound: &[i16]) -> Option<String> {
        (**self).hear(sound)
    }
    fn so_far(&mut self) -> String {
        (**self).so_far()
    }
    fn end(&mut self) -> String {
        (**self).end()
    }
}

/// Samples at 16 kHz in a block of 100 ms.
const BLOCK: usize = 1600;
/// The sent sound is louder than this while someone talks. Noise was removed before.
const LOUD: f32 = 0.003;
/// Blocks without a voice that end a sentence.
const PAUSE: u32 = 6;
/// Blocks heard again from before the voice rose above `LOUD`.
const LEAD: usize = 3;
/// How much of the microphone is mixed in. The noise removal also takes a little of the voice, and
/// the recogniser misses that more than it minds some noise. See docs/architecture.md.
const RAW: f32 = 0.2;
/// Complete silence makes the recogniser slower than speech. This much noise prevents it.
const HISS: f32 = 0.0005;
const TAPS: usize = 48;

pub struct Ear<R> {
    recogniser: R,
    filter: [f32; TAPS],
    /// The last `TAPS` samples at 48 kHz, oldest first.
    past: VecDeque<f32>,
    third: u8,
    block: Vec<i16>,
    peak: f32,
    seed: u32,
    lead: VecDeque<Vec<i16>>,
    /// Blocks since a voice was heard. The recogniser rests from `PAUSE` on.
    quiet: u32,
    odd: bool,
    told: String,
}
impl<R: Recogniser> Ear<R> {
    pub fn new(recogniser: R) -> Self {
        // A low-pass at 7.2 kHz, so that nothing folds back at 16 kHz.
        let mut filter = std::array::from_fn(|i| {
            let x = i as f32 - (TAPS as f32 - 1.) / 2.;
            let window = 0.5 + 0.5 * (2. * PI * x / TAPS as f32).cos();
            (2. * PI * 0.15 * x).sin() / (PI * x) * window
        });
        let sum: f32 = filter.iter().sum();
        filter.iter_mut().for_each(|f| *f /= sum);
        Self {
            recogniser,
            filter,
            past: VecDeque::from(vec![0.; TAPS]),
            third: 0,
            block: Vec::with_capacity(BLOCK),
            peak: 0.,
            seed: 1,
            lead: VecDeque::new(),
            quiet: PAUSE,
            odd: false,
            told: String::new(),
        }
    }
    /// Pairs of the microphone and the sent sound at 48 kHz.
    pub fn hear(&mut self, pairs: impl Iterator<Item = (f32, f32)>, mut say: impl FnMut(Say)) {
        for (raw, sent) in pairs {
            self.peak = self.peak.max(sent.abs());
            self.past.pop_front();
            self.past.push_back(sent + RAW * raw);
            self.third = (self.third + 1) % 3;
            if self.third > 0 {
                continue;
            }
            let x: f32 = self.past.iter().zip(&self.filter).map(|(x, f)| x * f).sum();
            self.seed = self
                .seed
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223);
            let hiss = (self.seed as i32 as f32 / i32::MAX as f32) * HISS;
            self.block.push(((x + hiss) * 32767.) as i16);
            if self.block.len() == BLOCK {
                let block = std::mem::replace(&mut self.block, Vec::with_capacity(BLOCK));
                let loud = std::mem::take(&mut self.peak) > LOUD;
                self.step(block, loud, &mut say);
            }
        }
    }
    fn step(&mut self, block: Vec<i16>, loud: bool, say: &mut impl FnMut(Say)) {
        let rested = self.quiet >= PAUSE;
        self.quiet = if loud { 0 } else { (self.quiet + 1).min(PAUSE) };
        if rested && !loud {
            self.lead.push_back(block);
            if self.lead.len() > LEAD {
                self.lead.pop_front();
            }
            return;
        }
        for sound in std::mem::take(&mut self.lead).into_iter().chain([block]) {
            if let Some(text) = self.recogniser.hear(&sound) {
                self.last(text, say);
            }
        }
        if self.quiet == PAUSE {
            let text = self.recogniser.end();
            self.last(text, say);
            return;
        }
        // Asking costs time too, and nobody reads faster than this.
        self.odd = !self.odd;
        if self.odd {
            let text = self.recogniser.so_far();
            if !text.is_empty() && text != self.told {
                self.told.clone_from(&text);
                say(Say::Words { text, last: false });
            }
        }
    }
    fn last(&mut self, text: String, say: &mut impl FnMut(Say)) {
        // An empty one takes back words that turned out to be none.
        let told = !std::mem::take(&mut self.told).is_empty();
        if told || !text.is_empty() {
            say(Say::Words { text, last: true });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// "Hears" one letter per block.
    #[derive(Default)]
    struct Fake {
        blocks: usize,
        all: Vec<i16>,
    }
    impl Recogniser for Fake {
        fn hear(&mut self, sound: &[i16]) -> Option<String> {
            assert_eq!(sound.len(), BLOCK);
            self.blocks += 1;
            self.all.extend(sound);
            None
        }
        fn so_far(&mut self) -> String {
            "a".repeat(self.blocks)
        }
        fn end(&mut self) -> String {
            "a".repeat(std::mem::take(&mut self.blocks))
        }
    }
    fn tone(hz: f32, seconds: f32, level: f32) -> impl Iterator<Item = (f32, f32)> {
        (0..(seconds * 48000.) as usize).map(move |i| {
            let x = (2. * PI * hz * i as f32 / 48000.).sin() * level;
            (0., x)
        })
    }
    #[test]
    fn it_rests_in_pauses_and_ends_sentences_there() {
        let mut ear = Ear::new(Fake::default());
        let mut said = Vec::new();
        ear.hear(tone(300., 5., 0.), |s| said.push(s));
        assert!(said.is_empty() && ear.recogniser.all.is_empty());
        ear.hear(tone(300., 1., 0.1), |s| said.push(s));
        assert!(matches!(&said[0], Say::Words { last: false, .. }));
        ear.hear(tone(300., 30., 0.), |s| said.push(s));
        let text = "a".repeat(LEAD + 10 + PAUSE as usize);
        assert_eq!(said.last(), Some(&Say::Words { text, last: true }));
        assert_eq!(
            ear.recogniser.all.len(),
            (LEAD + 10 + PAUSE as usize) * BLOCK
        );
        assert_eq!(
            said.iter()
                .filter(|s| matches!(s, Say::Words { last: true, .. }))
                .count(),
            1
        );
    }
    #[test]
    fn the_sound_keeps_its_level_and_nothing_folds_back() {
        for (hz, least, most) in [(1000., 0.069, 0.073), (12000., 0., 0.002)] {
            let mut ear = Ear::new(Fake::default());
            ear.hear(tone(hz, 1., 0.1), |_| ());
            let part = &ear.recogniser.all[LEAD * BLOCK..];
            let power = part
                .iter()
                .map(|&x| (f32::from(x) / 32767.).powi(2))
                .sum::<f32>();
            let rms = (power / part.len() as f32).sqrt();
            assert!((least..=most).contains(&rms), "{hz}: {rms}");
        }
    }
}
