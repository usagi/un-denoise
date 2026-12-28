//! Strict mono audio file boundaries. Never replace an existing recording.
use std::{
    fs::{self, File},
    io::{self, Write},
    path::Path,
};
use undenoise_dpdf::RATE;
fn invalid(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}
fn u32le(x: &[u8]) -> usize {
    u32::from_le_bytes(x[..4].try_into().unwrap()) as usize
}
fn wav(bytes: &[u8]) -> io::Result<Vec<f32>> {
    if bytes.len() < 12
        || &bytes[..4] != b"RIFF"
        || &bytes[8..12] != b"WAVE"
        || u32le(&bytes[4..]) != bytes.len() - 8
    {
        return Err(invalid("invalid RIFF/WAVE length or header"));
    }
    let mut rest = &bytes[12..];
    let mut fmt = None;
    let mut data = None;
    while !rest.is_empty() {
        if rest.len() < 8 {
            return Err(invalid("short chunk header"));
        }
        let n = u32le(&rest[4..]);
        let content = rest[8..]
            .get(..n)
            .ok_or_else(|| invalid("truncated chunk"))?;
        match &rest[..4] {
            b"fmt " => {
                if fmt.is_some() || n < 16 || u32le(&content[4..]) != RATE {
                    return Err(invalid("expected one 48 kHz format chunk"));
                }
                let stride = match (&content[..4], &content[12..16]) {
                    ([1, 0, 1, 0], [2, 0, 16, 0]) => 2,
                    ([3, 0, 1, 0], [4, 0, 32, 0]) => 4,
                    _ => return Err(invalid("expected mono PCM16 or IEEE float32")),
                };
                if u32le(&content[8..]) != stride * RATE {
                    return Err(invalid("invalid byte rate"));
                }
                fmt = Some(stride);
            }
            b"data" => {
                if data.is_some() || !n.is_multiple_of(2) {
                    return Err(invalid("invalid PCM payload"));
                }
                data = Some(content);
            }
            _ => {}
        }
        rest = rest[8 + n..]
            .get(n % 2..)
            .ok_or_else(|| invalid("missing chunk padding"))?;
    }
    let stride = fmt.ok_or_else(|| invalid("missing WAV format"))?;
    if stride == 4 {
        return floats(data.ok_or_else(|| invalid("missing WAV data"))?);
    }
    Ok(data
        .ok_or_else(|| invalid("missing WAV data"))?
        .as_chunks::<2>()
        .0
        .iter()
        .map(|x| f32::from(i16::from_le_bytes([x[0], x[1]])) / 32768.)
        .collect())
}
pub fn is_wave(path: &Path) -> io::Result<bool> {
    match path.extension().and_then(|s| s.to_str()) {
        Some(s) if s.eq_ignore_ascii_case("wav") => Ok(true),
        Some(s) if s.eq_ignore_ascii_case("f32") => Ok(false),
        _ => Err(invalid("use .wav or .f32")),
    }
}
fn floats(raw: &[u8]) -> io::Result<Vec<f32>> {
    let (samples, partial) = raw.as_chunks::<4>();
    if !partial.is_empty() {
        return Err(invalid("partial float"));
    }
    Ok(samples.iter().copied().map(f32::from_le_bytes).collect())
}
pub fn read(path: &Path) -> io::Result<Vec<f32>> {
    let wave = is_wave(path)?;
    let raw = fs::read(path)?;
    let samples = if wave { wav(&raw)? } else { floats(&raw)? };
    if samples.is_empty() || samples.iter().any(|x| !x.is_finite() || x.abs() > 1.) {
        return Err(invalid("expected non-empty normalized audio in [-1,1]"));
    }
    Ok(samples)
}
pub fn write(path: &Path, signal: &[f32]) -> io::Result<usize> {
    if signal.is_empty() || signal.iter().any(|v| !v.is_finite()) {
        return Err(invalid("invalid render"));
    }
    let wave = is_wave(path)?;
    let mut clipped = 0;
    let mut bytes = Vec::new();
    if wave {
        let n = u32::try_from(signal.len())
            .ok()
            .and_then(|n| n.checked_mul(2))
            .filter(|n| *n <= u32::MAX - 36)
            .ok_or_else(|| invalid("WAV too large"))?;
        bytes.extend(b"RIFF");
        bytes.extend((36 + n).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend([16, 0, 0, 0, 1, 0, 1, 0]);
        bytes.extend((RATE as u32).to_le_bytes());
        bytes.extend((2 * RATE as u32).to_le_bytes());
        bytes.extend([2, 0, 16, 0]);
        bytes.extend(b"data");
        bytes.extend(n.to_le_bytes());
        for v in signal {
            let scaled = (v * 32768.).round();
            if !(-32768.0..=32767.0).contains(&scaled) {
                clipped += 1;
            }
            bytes.extend((scaled as i16).to_le_bytes());
        }
    } else {
        for v in signal {
            bytes.extend(v.to_le_bytes());
        }
    }
    let mut f = File::create_new(path)?;
    f.write_all(&bytes)?;
    f.flush()?;
    Ok(clipped)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_float_wave() {
        let mut h = *b"RIFF....WAVEfmt ....................fact........data............";
        for (offset, value) in [
            (4, 56u32),
            (16, 16),
            (24, 48000),
            (28, 192000),
            (40, 4),
            (44, 2),
            (52, 8),
        ] {
            h[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        h[20..24].copy_from_slice(&[3, 0, 1, 0]);
        h[32..36].copy_from_slice(&[4, 0, 32, 0]);
        h[56..60].copy_from_slice(&0.25f32.to_le_bytes());
        h[60..].copy_from_slice(&(-0.5f32).to_le_bytes());
        assert_eq!(wav(&h).unwrap(), [0.25, -0.5]);
        for k in [20, 22, 24, 28, 32, 34] {
            let mut x = h;
            x[k] ^= 1;
            assert!(wav(&x).is_err());
        }
        h[4] = 54;
        h[52] = 6;
        assert!(wav(&h[..62]).is_err());
    }
    #[test]
    fn malformed_chunks() {
        for n in 0..44 {
            assert!(wav(&[0; 44][..n]).is_err());
        }
        assert!(wav(b"RIFF\x0c\0\0\0WAVEdata\xff\xff\xff\xff").is_err());
    }
}
