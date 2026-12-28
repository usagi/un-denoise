use crate::protocol::{Endpoint, Engine, Key, Plugin, Route, Sound, Voice};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    version: u32,
    // Preserve other v1 extensions through a settings round trip.
    #[serde(flatten)]
    extensions: std::collections::BTreeMap<String, serde_json::Value>,
    pub route: Option<Route>,
    pub sound: Sound,
    pub mute: bool,
    /// See `Status::brightness`.
    #[serde(default)]
    pub brightness: u32,
    #[serde(default)]
    pub shaping: Option<crate::VoiceShape>,
    #[serde(default)]
    pub shaping_on: bool,
    /// The user's last start or stop choice. Failures do not change it.
    pub run: bool,
    #[serde(default)]
    pub plugins: Vec<Plugin>,
    /// All of them are off, whatever each one says.
    #[serde(default)]
    pub plugins_rest: bool,
    /// Number for the next plug-in. Numbers are not used again.
    #[serde(default)]
    pub next_plugin: u32,
    /// See `Replay::on` and `Replay::output`.
    #[serde(default)]
    pub remember: bool,
    #[serde(default)]
    pub ears: Option<Endpoint>,
    /// See `Caption::on`. What was said is never kept in a file.
    #[serde(default)]
    pub caption: bool,
    #[serde(default)]
    pub caption_engine: Engine,
    /// Files predating automatic selection keep their chosen recogniser.
    #[serde(default)]
    pub follow_voice: bool,
    /// See `Speech`. The own voice must not be sent, also right after a start.
    #[serde(default)]
    pub speak: bool,
    #[serde(default)]
    pub voice: Option<Voice>,
    #[serde(default = "usual")]
    pub speed: u32,
    /// See `Tune`.
    #[serde(default)]
    pub avatar: bool,
    #[serde(default)]
    pub avatar_target: crate::AvatarTarget,
    #[serde(default)]
    pub tune: bool,
    #[serde(default)]
    pub tune_output: Option<String>,
    #[serde(default)]
    pub tune_key: Key,
    #[serde(default)]
    pub tune_octaves: i8,
}
fn usual() -> u32 {
    100
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            version: VERSION,
            extensions: Default::default(),
            route: None,
            sound: Sound::default(),
            mute: false,
            brightness: 0,
            shaping: None,
            shaping_on: false,
            run: false,
            plugins: Vec::new(),
            plugins_rest: false,
            next_plugin: 0,
            remember: false,
            ears: None,
            caption: false,
            caption_engine: Engine::default(),
            follow_voice: true,
            speak: false,
            voice: None,
            speed: usual(),
            avatar: false,
            avatar_target: Default::default(),
            tune: false,
            tune_output: None,
            tune_key: Key::All,
            tune_octaves: 0,
        }
    }
}

pub fn default_path() -> io::Result<PathBuf> {
    let root = std::env::var_os("LOCALAPPDATA")
        .ok_or_else(|| io::Error::other("LOCALAPPDATA is not set"))?;
    Ok(PathBuf::from(root).join("USAGI.NETWORK/UNDeNoise/service.json"))
}

impl Settings {
    /// An unreadable file is set aside as `.bad`, never overwritten silently.
    pub fn load(path: &Path) -> (Self, Option<String>) {
        let raw = match fs::read(path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (Self::default(), None),
            Err(e) => return (Self::default(), Some(e.to_string())),
        };
        let problem = match serde_json::from_slice::<Self>(&raw) {
            Ok(s) if s.version == VERSION => return (s, None),
            Ok(s) => format!("unsupported settings version {}", s.version),
            Err(e) => e.to_string(),
        };
        let kept = match fs::rename(path, path.with_extension("bad")) {
            Ok(()) => "kept as .bad".to_string(),
            Err(e) => format!("could not be set aside: {e}"),
        };
        (Self::default(), Some(format!("{problem} ({kept})")))
    }
    /// Replaces the file in one step, so a crash leaves the old or the new one.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let temp = path.with_extension("tmp");
        fs::write(&temp, serde_json::to_vec_pretty(self)?)?;
        fs::rename(&temp, path)
    }
}
