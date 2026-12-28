//! From the sound file of any program to what is sent: mono, 48 kHz, equally loud.
use std::{f32::consts::PI, io};

pub const RATE: usize = 48_000;

/// Effective level of the parts with a voice.
const LEVEL: f32 = 0.1;
const TOP: f32 = 0.9;
/// Quieter ends are cut off, apart from this many samples.
const HUSH: f32 = 0.002;
const EDGE: usize = RATE / 50;

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the sound {what}"))
}

/// The samples of a WAV file, and their rate.
pub fn read(file: &[u8]) -> io::Result<(Vec<f32>, usize)> {
    if file.get(..4) != Some(b"RIFF") || file.get(8..12) != Some(b"WAVE") {
        return Err(bad("is not a WAV file"));
    }
    let u16 = |b: &[u8], i: usize| usize::from(u16::from_le_bytes([b[i], b[i + 1]]));
    let u32 =
        |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as usize;
    let mut format = None;
    let mut rest = &file[12..];
    while rest.len() >= 8 {
        let (head, body) = rest.split_at(8);
        // Written before the length was known.
        let size = u32(head, 4).min(body.len());
        let part = &body[..size];
        match &head[..4] {
            b"fmt " if size >= 16 => {
                let kind = match u16(part, 0) {
                    0xfffe if size >= 26 => u16(part, 24),
                    kind => kind,
                };
                format = Some((kind, u16(part, 2), u32(part, 4), u16(part, 14)));
            }
            b"data" => {
                let (kind, channels, rate, bits) = format.ok_or_else(|| bad("has no format"))?;
                let one: fn(&[u8]) -> f32 = match (kind, bits) {
                    (1, 16) => |b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.,
                    (1, 24) => {
                        |b| i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2_147_483_648.
                    }
                    (1, 32) => {
                        |b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.
                    }
                    (3, 32) => |b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                    _ => return Err(bad("has an unknown format")),
                };
                if !(1..=8).contains(&channels) || !(8000..=192_000).contains(&rate) {
                    return Err(bad("has an unknown format"));
                }
                let bytes = bits / 8;
                let frame =
                    |f: &[u8]| f.chunks_exact(bytes).map(one).sum::<f32>() / channels as f32;
                let sound = part.chunks_exact(bytes * channels).map(frame);
                let sound = sound.map(|x| if x.is_finite() { x } else { 0. });
                return Ok((sound.collect(), rate));
            }
            _ => {}
        }
        rest = body.get(size + size % 2..).unwrap_or_default();
    }
    Err(bad("is empty"))
}

/// To 48 kHz.
pub fn resample(sound: &[f32], rate: usize) -> Vec<f32> {
    /// Input samples on each side, at the lower of the two rates.
    const SIDE: usize = 24;
    let common = gcd(rate, RATE);
    let (up, down) = (RATE / common, rate / common);
    if up == down {
        return sound.to_vec();
    }
    let band = (RATE as f32 / rate as f32).min(1.) * 0.94;
    let side = (SIDE as f32 / band).ceil() as usize;
    // One row for each place that an output can have between two inputs.
    let table: Vec<f32> = (0..up)
        .flat_map(|phase| {
            let row: Vec<f32> = (0..2 * side)
                .map(|k| {
                    let x = k as f32 - (side as f32 - 1.) - phase as f32 / up as f32;
                    let window = 0.5 + 0.5 * (PI * x / side as f32).clamp(-PI, PI).cos();
                    let y = PI * x * band;
                    window * if y.abs() < 1e-4 { 1. } else { y.sin() / y }
                })
                .collect();
            let sum: f32 = row.iter().sum();
            row.into_iter().map(move |v| v / sum)
        })
        .collect();
    let count = sound.len() * up / down;
    let at = |i: isize| usize::try_from(i).ok().and_then(|i| sound.get(i)).copied();
    (0..count)
        .map(|n| {
            let place = n * down;
            let first = (place / up) as isize - side as isize + 1;
            let row = &table[place % up * 2 * side..][..2 * side];
            let near = row.iter().zip(first..);
            near.map(|(w, i)| w * at(i).unwrap_or(0.)).sum()
        })
        .collect()
}
fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Without silence at its ends, and as loud as every other voice.
pub fn even(sound: &[f32]) -> Vec<f32> {
    let loud = |x: &f32| x.abs() > HUSH;
    let Some(from) = sound.iter().position(loud) else {
        return Vec::new();
    };
    let to = sound.iter().rposition(loud).unwrap_or(from) + 1;
    let sound = &sound[from.saturating_sub(EDGE)..(to + EDGE).min(sound.len())];
    let top = sound.iter().fold(0f32, |m, x| m.max(x.abs()));
    // Pauses between words do not count.
    let powers: Vec<f32> = (sound.chunks(RATE / 50))
        .map(|c| c.iter().map(|x| x * x).sum::<f32>() / c.len() as f32)
        .filter(|p| p.sqrt() > top / 20.)
        .collect();
    let level = (powers.iter().sum::<f32>() / powers.len().max(1) as f32).sqrt();
    let gain = (LEVEL / level.max(1e-4)).min(TOP / top);
    let fade = (EDGE / 4).min(sound.len() / 2);
    let last = sound.len();
    (sound.iter().enumerate())
        .map(|(i, x)| x * gain * (i.min(last - 1 - i) as f32 / fade.max(1) as f32).min(1.))
        .collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    /// A 16-bit file as most programs write it.
    pub fn file(rate: u32, channels: u16, sound: impl Iterator<Item = f32>) -> Vec<u8> {
        let data: Vec<u8> = sound
            .flat_map(|x| ((x * 32767.) as i16).to_le_bytes())
            .collect();
        let mut out = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0".to_vec();
        out.extend(channels.to_le_bytes());
        out.extend(rate.to_le_bytes());
        out.extend((rate * u32::from(channels) * 2).to_le_bytes());
        out.extend((channels * 2).to_le_bytes());
        out.extend(b"\x10\0LIST\x03\0\0\0abc\0data");
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }
    pub fn tone(hz: f32, rate: usize, seconds: f32, level: f32) -> impl Iterator<Item = f32> {
        let count = (rate as f32 * seconds) as usize;
        (0..count).map(move |i| (2. * PI * hz * i as f32 / rate as f32).sin() * level)
    }
    #[test]
    fn files_are_read_and_broken_ones_refused() {
        let stereo = [0.5, 0.1, -0.5, -0.1];
        let (sound, rate) = read(&file(24_000, 2, stereo.into_iter())).unwrap();
        assert!(rate == 24_000 && sound.len() == 2);
        assert!((sound[0] - 0.3).abs() < 1e-3 && (sound[1] + 0.3).abs() < 1e-3);
        let whole = file(24_000, 1, [0.5; 9].into_iter());
        for cut in 0..whole.len() {
            let _ = read(&whole[..cut]);
        }
        assert!(read(b"<html>").is_err() && read(&whole[..30]).is_err());
    }
    #[test]
    fn every_rate_keeps_tone_length_and_adds_no_other() {
        for rate in [16_000, 22_050, 24_000, 44_100, 48_000, 96_000] {
            let sound: Vec<f32> = tone(1000., rate, 1., 0.5).collect();
            let out = resample(&sound, rate);
            assert!(out.len().abs_diff(RATE) <= 1, "{rate}");
            let wanted: Vec<f32> = tone(1000., RATE, 1., 0.5).collect();
            let off = out[2000..46_000].iter().zip(&wanted[2000..]);
            let off = off.fold(0f32, |m, (a, b)| m.max((a - b).abs()));
            assert!(off < 3e-3, "{rate}: {off}");
        }
        // What 48 kHz cannot hold is left out instead of coming back as another tone.
        let high: Vec<f32> = tone(30_000., 96_000, 0.5, 0.5).collect();
        let out = resample(&high, 96_000);
        assert!(out[2000..20_000].iter().all(|x| x.abs() < 5e-3));
    }
    #[test]
    fn quiet_and_loud_voices_become_equal() {
        for level in [0.02, 0.2, 0.9] {
            let hush = || vec![0.; RATE];
            let voice: Vec<f32> = tone(200., RATE, 1., level).collect();
            let sound = [hush(), voice, hush()].concat();
            let out = even(&sound);
            assert!(out.len().abs_diff(RATE + 2 * EDGE) < 40);
            let top = out.iter().fold(0f32, |m, x| m.max(x.abs()));
            assert!((top - LEVEL * 2f32.sqrt()).abs() < 5e-3, "{level}: {top}");
            assert!(out[0] == 0. && out[out.len() - 1] == 0.);
        }
        assert!(even(&[0.; 999]).is_empty() && even(&[]).is_empty());
    }
}
