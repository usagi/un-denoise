use super::{run_inner, Controls, Effect};
use std::{
    fs::{self, File},
    io::{self, BufWriter, Seek, Write},
    path::Path,
    sync::{atomic::Ordering::Relaxed, mpsc},
    thread,
};

struct Block {
    raw: [f32; 480],
    wet: [f32; 480],
    n: usize,
    delay: u32,
    gaps: u32,
    restarts: u32,
    mute: bool,
    bypass: bool,
}

struct Wave(BufWriter<File>);
impl Wave {
    fn new(path: &Path) -> io::Result<Self> {
        let mut w = Self(BufWriter::new(File::create_new(path)?));
        w.header(0)?;
        Ok(w)
    }
    fn header(&mut self, n: u32) -> io::Result<()> {
        let mut h = *b"RIFF....WAVEfmt ....................fact........data....";
        h[4..8].copy_from_slice(&(48 + n * 4).to_le_bytes());
        h[16..20].copy_from_slice(&16u32.to_le_bytes());
        h[20..24].copy_from_slice(&[3, 0, 1, 0]);
        h[24..28].copy_from_slice(&48000u32.to_le_bytes());
        h[28..32].copy_from_slice(&192000u32.to_le_bytes());
        h[32..36].copy_from_slice(&[4, 0, 32, 0]);
        h[40..44].copy_from_slice(&4u32.to_le_bytes());
        h[44..48].copy_from_slice(&n.to_le_bytes());
        h[52..56].copy_from_slice(&(n * 4).to_le_bytes());
        self.0.write_all(&h)
    }
    fn append(&mut self, v: &[f32]) -> io::Result<()> {
        for x in v {
            self.0.write_all(&x.to_le_bytes())?;
        }
        Ok(())
    }
    fn finish(&mut self, n: u32) -> io::Result<()> {
        self.0.rewind()?;
        self.header(n)?;
        self.0.flush()?;
        self.0.get_ref().sync_data()
    }
}

fn save(dir: &Path, rx: mpsc::Receiver<Block>) -> io::Result<u32> {
    let mut raw = Wave::new(&dir.join("input.wav"))?;
    let mut wet = Wave::new(&dir.join("phase.wav"))?;
    let mut log = BufWriter::new(File::create_new(dir.join("blocks.csv"))?);
    writeln!(
        log,
        "sample,count,latency_samples,input_gaps,output_restarts,mute,bypass"
    )?;
    let mut n = 0u32;
    let result = (|| -> io::Result<()> {
        for b in rx {
            if n + b.n as u32 > (u32::MAX - 48) / 4 {
                return Err(io::Error::other("WAV size limit"));
            }
            raw.append(&b.raw[..b.n])?;
            wet.append(&b.wet[..b.n])?;
            writeln!(
                log,
                "{n},{},{},{},{},{},{}",
                b.n, b.delay, b.gaps, b.restarts, b.mute, b.bypass
            )?;
            n += b.n as u32;
        }
        Ok(())
    })();
    let a = raw.finish(n);
    let b = wet.finish(n);
    result.and(a).and(b)?;
    log.flush()?;
    Ok(n)
}

/// Explicit opt-in only. A new directory per take prevents overwriting recordings.
pub fn record(
    open: impl FnOnce() -> io::Result<Box<dyn Effect>>,
    input: &str,
    output: &str,
    c: &Controls,
    dir: &Path,
) -> io::Result<u32> {
    fs::create_dir(dir)?;
    let (tx, rx) = mpsc::sync_channel(512);
    let path = dir.to_owned();
    let writer = thread::Builder::new()
        .name("WAV".into())
        .spawn(move || save(&path, rx))?;
    let audio = run_inner(
        open,
        input,
        false,
        output,
        c,
        |x, y, delay, mute, bypass| {
            let mut b = Block {
                raw: [0.; 480],
                wet: [0.; 480],
                n: x.len(),
                delay,
                gaps: c.capture_gaps.load(Relaxed),
                restarts: c.reprimes.load(Relaxed),
                mute,
                bypass,
            };
            b.raw[..x.len()].copy_from_slice(x);
            b.wet[..y.len()].copy_from_slice(y);
            tx.try_send(b)
                .map_err(|_| io::Error::other("recording writer stopped or queue full"))
        },
    );
    drop(tx);
    let count = writer
        .join()
        .map_err(|_| io::Error::other("recording thread failed"))??;
    audio?;
    if count == 0 {
        return Err(io::Error::other("no audio recorded"));
    }
    fs::write(
        dir.join("complete.txt"),
        format!("samples={count}\nrate=48000\n"),
    )?;
    Ok(count)
}

#[test]
fn paired_float_wave() {
    let dir = std::env::temp_dir().join(format!(
        "undenoise-wav-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let (tx, rx) = mpsc::channel();
    for n in [480, 13] {
        tx.send(Block {
            raw: [0.25; 480],
            wet: [-0.125; 480],
            n,
            delay: 960,
            gaps: 1,
            restarts: 2,
            mute: false,
            bypass: true,
        })
        .unwrap();
    }
    drop(tx);
    assert_eq!(save(&dir, rx).unwrap(), 493);
    for (name, x) in [("input.wav", 0.25f32), ("phase.wav", -0.125)] {
        let bytes = fs::read(dir.join(name)).unwrap();
        assert_eq!(bytes.len(), 56 + 493 * 4);
        assert_eq!(&bytes[36..40], b"fact");
        assert_eq!(&bytes[48..52], b"data");
        assert_eq!(&bytes[52..56], &1972u32.to_le_bytes());
        assert!(bytes[56..]
            .as_chunks::<4>()
            .0
            .iter()
            .all(|s| *s == x.to_le_bytes()));
    }
    assert!(fs::read_to_string(dir.join("blocks.csv"))
        .unwrap()
        .contains("480,13,960,1,2,false,true"));
    assert!(Wave::new(&dir.join("input.wav")).is_err());
    fs::remove_dir_all(dir).unwrap();
}
