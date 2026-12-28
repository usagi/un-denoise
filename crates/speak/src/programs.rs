//! The programs with voices, each by the way that its makers offer to others.
use crate::{http, sound};
use serde_json::{Value, json};
use std::{
    fs, io,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    thread,
    time::{Duration, Instant},
};
use undenoise_speak::{Cast, Program, Voice};
use windows::{
    Media::SpeechSynthesis::SpeechSynthesizer,
    Storage::Streams::DataReader,
    Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW},
    core::{HSTRING, w},
};

const NO_WINDOW: u32 = 0x0800_0000;
/// VOICEPEAK takes no more letters at once.
const PEAK_MOST: usize = 140;
const PEAK_PATIENCE: Duration = Duration::from_secs(60);

fn port(program: Program) -> u16 {
    match program {
        Program::Voicevox => 50021,
        Program::Coeiroink => 50032,
        _ => 10101,
    }
}
fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

/// Everybody who can speak on this PC now, as they answer. VOICEPEAK takes seconds. Programs that
/// are missing or closed are left out.
pub fn cast(tell: impl Fn(Cast) + Sync) {
    thread::scope(|s| {
        for program in Program::ALL {
            let tell = &tell;
            s.spawn(move || match voices(program) {
                Ok(voices) if !voices.is_empty() => tell(Cast { program, voices }),
                _ => {}
            });
        }
    });
}
fn voices(program: Program) -> io::Result<Vec<Voice>> {
    let voice = |id: String, name: String| Voice { program, id, name };
    match program {
        Program::Voicevox | Program::Aivis => {
            let list = serde_json::from_slice(&http::get(port(program), "/speakers")?)?;
            Ok(styles(&list, ["name", "styles", "name", "id"], |_, id| id)
                .map(|(id, name)| voice(id, name))
                .collect())
        }
        Program::Coeiroink => {
            let list = serde_json::from_slice(&http::get(port(program), "/v1/speakers")?)?;
            let keys = ["speakerName", "styles", "styleName", "styleId"];
            let id = |speaker: &Value, id| {
                format!(
                    "{}:{id}",
                    speaker["speakerUuid"].as_str().unwrap_or_default()
                )
            };
            Ok(styles(&list, keys, id)
                .map(|(id, name)| voice(id, name))
                .collect())
        }
        Program::Voicepeak => {
            let list = peak(&["--list-narrator"])?;
            let names = list.lines().map(str::trim).filter(|l| !l.is_empty());
            Ok(names.map(|n| voice(n.into(), n.into())).collect())
        }
        Program::Windows => {
            let all = SpeechSynthesizer::AllVoices()?;
            let one = |v| -> windows::core::Result<_> {
                let v: windows::Media::SpeechSynthesis::VoiceInformation = v;
                let name = format!("{} ({})", v.DisplayName()?, v.Language()?);
                Ok(voice(v.Id()?.to_string(), name))
            };
            Ok(all.into_iter().filter_map(|v| one(v).ok()).collect())
        }
    }
}
/// One entry for each way in which a speaker can talk.
fn styles(
    list: &Value,
    [name, styles, style, number]: [&str; 4],
    id: impl Fn(&Value, String) -> String,
) -> impl Iterator<Item = (String, String)> {
    let speakers = list.as_array().into_iter().flatten();
    speakers.flat_map(move |s| {
        let speaker = s[name].as_str().unwrap_or_default();
        let styles = s[styles].as_array().into_iter().flatten();
        // Others only sing.
        let talks = styles.filter(|t| t["type"].as_str().is_none_or(|t| t == "talk"));
        let all: Vec<_> = talks
            .filter_map(|t| {
                let full = format!("{speaker}（{}）", t[style].as_str()?);
                Some((id(s, t[number].as_i64()?.to_string()), full))
            })
            .collect();
        all
    })
}

/// The first sentence of a voice takes longer. Get that over with.
pub fn warm(voice: &Voice, speed: u32) -> io::Result<()> {
    if voice.program == Program::Voicepeak {
        // It starts anew for every sentence.
        return peak_program().map(drop);
    }
    make(voice, speed, "あ").map(drop)
}
/// Mono, 48 kHz. Nothing if there was nothing to pronounce.
pub fn make(voice: &Voice, speed: u32, text: &str) -> io::Result<Vec<f32>> {
    let rate = f64::from(speed) / 100.;
    let file = match voice.program {
        Program::Voicevox | Program::Aivis => {
            let port = port(voice.program);
            let (text, id) = (http::escape(text), http::escape(&voice.id));
            let asked = http::post(port, &format!("/audio_query?text={text}&speaker={id}"), &[])?;
            let mut query: Value = serde_json::from_slice(&asked)?;
            for (key, value) in [
                ("speedScale", rate),
                ("prePhonemeLength", 0.05),
                ("postPhonemeLength", 0.05),
            ] {
                query[key] = json!(value);
            }
            let path = format!("/synthesis?speaker={id}");
            http::post(port, &path, &serde_json::to_vec(&query)?)?
        }
        Program::Coeiroink => {
            let (speaker, style) = voice.id.split_once(':').ok_or_else(|| bad("no style"))?;
            let style: i64 = style.parse().map_err(|_| bad("no style"))?;
            let order = json!({
                "speakerUuid": speaker, "styleId": style, "text": text, "speedScale": rate,
                "volumeScale": 1., "pitchScale": 0., "intonationScale": 1.,
                "prePhonemeLength": 0.05, "postPhonemeLength": 0.05, "outputSamplingRate": 48000,
            });
            let order = serde_json::to_vec(&order)?;
            http::post(port(voice.program), "/v1/synthesis", &order)?
        }
        Program::Voicepeak => {
            let mut all = Vec::new();
            for part in pieces(text) {
                all.extend(peak_make(&voice.id, speed, &part)?);
            }
            return Ok(all);
        }
        Program::Windows => windows_make(&voice.id, rate, text)?,
    };
    finish(&file)
}
fn finish(file: &[u8]) -> io::Result<Vec<f32>> {
    let (samples, rate) = sound::read(file)?;
    Ok(sound::even(&sound::resample(&samples, rate)))
}

fn windows_make(id: &str, rate: f64, text: &str) -> io::Result<Vec<u8>> {
    let voices = SpeechSynthesizer::AllVoices()?;
    let same = |v: &windows::Media::SpeechSynthesis::VoiceInformation| {
        v.Id().is_ok_and(|found| found == *id)
    };
    let voice = voices.into_iter().find(same);
    let voice = voice.ok_or_else(|| bad("this voice is no longer in Windows"))?;
    let mouth = SpeechSynthesizer::new()?;
    mouth.SetVoice(&voice)?;
    mouth.Options()?.SetSpeakingRate(rate)?;
    let stream = mouth
        .SynthesizeTextToStreamAsync(&HSTRING::from(text))?
        .join()?;
    let size = u32::try_from(stream.Size()?).map_err(io::Error::other)?;
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    let mut file = vec![0; reader.LoadAsync(size)?.join()? as usize];
    reader.ReadBytes(&mut file)?;
    Ok(file)
}

fn peak_program() -> io::Result<PathBuf> {
    let mut text = [0u16; 512];
    let mut size = size_of_val(&text) as u32;
    // SAFETY: the size is that of the buffer. Windows ends the text with a zero.
    let found = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Voicepeak_is1"),
            w!("InstallLocation"),
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    let end = text.iter().position(|&c| c == 0).unwrap_or(0);
    let folder = if found.is_ok() && end > 0 {
        PathBuf::from(String::from_utf16_lossy(&text[..end]))
    } else {
        let all = std::env::var_os("ProgramFiles").unwrap_or_default();
        PathBuf::from(all).join("VOICEPEAK")
    };
    let program = folder.join("voicepeak.exe");
    if program.is_absolute() && program.is_file() {
        Ok(program)
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "VOICEPEAK is not installed",
        ))
    }
}
/// What it prints.
fn peak(args: &[&str]) -> io::Result<String> {
    let mut child = Command::new(peak_program()?)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(NO_WINDOW)
        .spawn()?;
    let end = Instant::now() + PEAK_PATIENCE;
    // It prints far less than a pipe holds.
    let ended = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() > end || ENDING.load(SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "VOICEPEAK did not finish",
            ));
        }
        thread::sleep(Duration::from_millis(10));
    };
    let mut said = String::new();
    if let Some(mut out) = child.stdout.take() {
        let mut raw = Vec::new();
        io::Read::read_to_end(&mut out, &mut raw)?;
        said = String::from_utf8_lossy(&raw).into_owned();
    }
    if ended.success() {
        Ok(said)
    } else {
        Err(io::Error::other(format!("VOICEPEAK ended with {ended}")))
    }
}
/// Nothing of what was said may stay behind.
static ENDING: AtomicBool = AtomicBool::new(false);
static WRITING: AtomicBool = AtomicBool::new(false);
/// Ends this program, after the file of a sentence in the making is gone.
pub fn leave() -> ! {
    ENDING.store(true, SeqCst);
    let end = Instant::now() + Duration::from_secs(3);
    while WRITING.load(SeqCst) && Instant::now() < end {
        thread::sleep(Duration::from_millis(5));
    }
    std::process::exit(0)
}
const TRACE: &str = "undenoise-speak-";
/// Files of an earlier run that was killed.
pub fn tidy() {
    let found = fs::read_dir(std::env::temp_dir()).into_iter().flatten();
    for file in found.flatten() {
        if file.file_name().to_string_lossy().starts_with(TRACE) {
            let _ = fs::remove_file(file.path());
        }
    }
}
/// It only writes files. This one is gone as soon as it has been read.
struct Trace(PathBuf);
impl Drop for Trace {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        WRITING.store(false, SeqCst);
    }
}
fn peak_make(narrator: &str, speed: u32, text: &str) -> io::Result<Vec<f32>> {
    WRITING.store(true, SeqCst);
    let name = format!("{TRACE}{}.wav", std::process::id());
    let file = Trace(std::env::temp_dir().join(name));
    let to = file.0.to_str().ok_or_else(|| bad("the temporary folder"))?;
    let speed = speed.to_string();
    let args = ["-s", text, "-n", narrator, "-o", to, "--speed", &speed];
    // It crashed once in thirty starts while the PC was busy.
    peak(&args).or_else(|e| {
        if ENDING.load(SeqCst) {
            Err(e)
        } else {
            peak(&args)
        }
    })?;
    finish(&fs::read(&file.0)?)
}
/// Cut at the ends of sentences where possible.
fn pieces(text: &str) -> Vec<String> {
    // It would take a leading hyphen for an option.
    let mut rest: Vec<char> = text.trim_start_matches(['-', ' ']).chars().collect();
    let mut out = Vec::new();
    while !rest.is_empty() {
        let mut end = rest.len().min(PEAK_MOST);
        if end < rest.len() {
            let stop = |c: &char| "。、！？.,!? ".contains(*c);
            end = rest[..end].iter().rposition(stop).map_or(end, |i| i + 1);
        }
        let later = rest.split_off(end);
        out.push(rest.into_iter().collect());
        rest = later;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_sentences_are_cut_where_one_breathes() {
        let text = format!("{}。{}", "あ".repeat(100), "い".repeat(200));
        let cut = pieces(&text);
        let lengths: Vec<_> = cut.iter().map(|p| p.chars().count()).collect();
        assert_eq!(lengths, [101, 140, 60]);
        assert_eq!(cut.concat(), text);
        assert_eq!(pieces("-- はい"), ["はい"]);
        assert!(pieces("").is_empty());
    }
    #[test]
    fn every_way_of_talking_is_listed_but_no_singing() {
        let list = json!([{"name": "A", "speaker_uuid": "u", "styles": [
            {"name": "N", "id": 3, "type": "talk"}, {"name": "S", "id": 9, "type": "sing"},
            {"name": "O", "id": 1}]}]);
        let all: Vec<_> = styles(&list, ["name", "styles", "name", "id"], |_, id| id).collect();
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(all, [pair("3", "A（N）"), pair("1", "A（O）")]);
        assert_eq!(styles(&json!({}), ["a"; 4], |_, id| id).count(), 0);
    }
}
