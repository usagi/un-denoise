//! A Standard MIDI File with one track.
use crate::Note;

/// Per quarter note, at 120 quarters a minute: 960 in a second.
const DIVISION: u16 = 480;
const TEMPO: u32 = 500_000;

/// `notes` in the order of time. The silence before the first one is left out.
pub fn write(notes: &[Note]) -> Vec<u8> {
    let first = notes.first().map_or(0, |n| n.start);
    let ticks = |at: u32| ((at - first) * 96).div_ceil(10);
    let mut events: Vec<(u32, [u8; 3])> = notes
        .iter()
        .flat_map(|n| {
            [
                (ticks(n.start), [0x90, n.key, n.force]),
                (ticks(n.end), [0x80, n.key, 0]),
            ]
        })
        .collect();
    // An end before a beginning at the same time.
    events.sort_by_key(|(at, e)| (*at, e[0]));
    let mut track = vec![0, 0xff, 0x51, 3];
    track.extend_from_slice(&TEMPO.to_be_bytes()[1..]);
    let mut now = 0;
    for (at, event) in events {
        delay(&mut track, at - now);
        track.extend(event);
        now = at;
    }
    track.extend([0, 0xff, 0x2f, 0]);
    let mut file = b"MThd\0\0\0\x06\0\0\0\x01".to_vec();
    file.extend(DIVISION.to_be_bytes());
    file.extend(b"MTrk");
    file.extend((track.len() as u32).to_be_bytes());
    file.extend(track);
    file
}
/// Seven bits in a byte, the highest first.
fn delay(track: &mut Vec<u8>, ticks: u32) {
    for shift in [21, 14, 7] {
        if ticks >> shift > 0 {
            track.push((ticks >> shift) as u8 & 0x7f | 0x80);
        }
    }
    track.push(ticks as u8 & 0x7f);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_file_is_what_the_standard_says() {
        let note = |start, end, key| Note {
            start,
            end,
            key,
            force: 100,
        };
        // Two seconds in between take two bytes.
        let file = write(&[note(500, 550, 60), note(550, 600, 60), note(800, 850, 64)]);
        assert_eq!(&file[..18], &b"MThd\0\0\0\x06\0\0\0\x01\x01\xe0MTrk"[..18]);
        let mut want = vec![0, 0xff, 0x51, 3, 0x07, 0xa1, 0x20];
        want.extend([0, 0x90, 60, 100, 0x83, 0x60, 0x80, 60, 0, 0, 0x90, 60, 100]);
        want.extend([0x83, 0x60, 0x80, 60, 0, 0x8f, 0x00, 0x90, 64, 100]);
        want.extend([0x83, 0x60, 0x80, 64, 0, 0, 0xff, 0x2f, 0]);
        assert_eq!(file[22..], want);
        assert_eq!(file[18..22], (want.len() as u32).to_be_bytes());
        assert!(write(&[]).ends_with(&[0, 0xff, 0x2f, 0]));
    }
}
