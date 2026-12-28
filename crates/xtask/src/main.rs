mod unpm_pack;

use anyhow::{Context, Result, bail, ensure};
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};
use unpm_pack::{App, Options, USAGE};

const PROGRAMS: [(&str, &str); 6] = [
    ("undenoise-desktop", "undenoise-desktop.exe"),
    ("undenoise-service", "undenoise-service.exe"),
    ("undenoise-rack", "undenoise-plugin.exe"),
    ("undenoise-caption", "undenoise-caption.exe"),
    ("undenoise-speak", "undenoise-speak.exe"),
    ("undenoise-mouth", "undenoise-mouth.exe"),
];

/// The worker of U.N. Connect that was tried with this program.
const WHISPER: &str = "001fb0e9daabe30401cc9e16cc46704fbb19f1cbba5a615d3f6e0efcb31929d4";

fn main() -> Result<()> {
    let mut args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.first().is_none_or(|a| a != "make-unpm-package") {
        bail!("usage: cargo run -p xtask -- {USAGE}");
    }
    args.remove(0);
    let mut file = |flag: &str, reviewed: &str| {
        let at = args.iter().position(|a| a == flag).context(USAGE)?;
        ensure!(at + 1 < args.len(), "{flag} needs a value");
        let path = PathBuf::from(args.remove(at + 1));
        args.remove(at);
        let found = unpm_pack::sha256(&fs::read(&path).with_context(|| format!("read {flag}"))?);
        ensure!(found == reviewed, "{flag} is not the reviewed file");
        Ok(path)
    };
    let model = file("--model", undenoise_dpdf::MODEL_SHA256)?;
    let whisper = file("--whisper", WHISPER)?;

    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .context("repository folder")?;
    let o = Options::parse(repo, env!("CARGO_PKG_VERSION"), args)?;
    if !o.skip_build {
        let mut build = unpm_pack::cargo(repo, "un-denoise", &o.target, "3")?;
        build.arg("--offline");
        for (package, _) in PROGRAMS {
            build.args(["-p", package]);
        }
        unpm_pack::run(&mut build)?;
    }
    let mut files: Vec<_> = PROGRAMS.iter().map(|(_, p)| (*p, o.program(p))).collect();
    files.push(("dpdfnet2-48k.unmodel", model));
    files.push(("vac-stt-worker-vulkan.exe", whisper));
    let app = App {
        id: "un-denoise",
        repository: "usagi/un-denoise",
        files,
        docs: &[
            ("LICENSE", "LICENSE"),
            ("manual.ja.md", "docs/manual.ja.md"),
            ("manual.en.md", "docs/manual.en.md"),
            ("manual-home.png", "docs/images/manual-home.png"),
            ("manual-cable.png", "docs/images/manual-cable.png"),
            ("manual-cable-en.png", "docs/images/manual-cable-en.png"),
            ("manual-tone.png", "docs/images/manual-tone.png"),
            ("manual-tone-en.png", "docs/images/manual-tone-en.png"),
            ("manual-stars.png", "docs/images/manual-stars.png"),
            ("manual-home-en.png", "docs/images/manual-home-en.png"),
            ("manual-stars-en.png", "docs/images/manual-stars-en.png"),
            ("manual-caption.png", "docs/images/manual-caption.png"),
            ("manual-caption-en.png", "docs/images/manual-caption-en.png"),
            ("manual-speak.png", "docs/images/manual-speak.png"),
            ("manual-speak-en.png", "docs/images/manual-speak-en.png"),
            ("manual-tune.png", "docs/images/manual-tune.png"),
            ("manual-tune-en.png", "docs/images/manual-tune-en.png"),
            ("manual-avatar.png", "docs/images/manual-avatar.png"),
            ("manual-avatar-en.png", "docs/images/manual-avatar-en.png"),
            ("manual-guest.png", "docs/images/manual-guest.png"),
            ("manual-guest-en.png", "docs/images/manual-guest-en.png"),
            ("manual-replay.png", "docs/images/manual-replay.png"),
            ("manual-replay-en.png", "docs/images/manual-replay-en.png"),
        ],
        projects: &[
            "crates/desktop",
            "crates/service",
            "crates/rack",
            "crates/caption",
            "crates/speak",
            "crates/mouth",
        ],
        notices: vec![
            "licenses/branding.md".into(),
            "licenses/DPDFNet.md".into(),
            "licenses/whisper.md".into(),
            "licenses/vst3-rs.md".into(),
        ],
    };
    unpm_pack::package(repo, &app, &o)?;
    Ok(())
}
