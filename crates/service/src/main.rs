#[cfg(all(windows, target_arch = "x86_64"))]
mod app {
    use std::{ffi::OsString, io, path::PathBuf, sync::Arc, thread, time::Duration};
    use undenoise_service::*;

    const HELP: &str =
        "undenoise-service serve [--processor MODEL.unmodel] [--settings FILE] [--resume]
undenoise-service status | diagnostics | history | devices | start [INPUT_ID OUTPUT_ID] | start-asio | stop | quit
undenoise-service mute on|off
undenoise-service sound voice|original
undenoise-service shape on|off PITCH FORMANT WARMTH CLARITY DEESS LEVEL TRIM CEILING
undenoise-service bright TENTHS_OF_A_SEMITONE (0 to 30, 0 is off)
undenoise-service plugin add ABSOLUTE_PATH.vst3
undenoise-service plugin remove|on|off|show|retry NUMBER
undenoise-service plugin move NUMBER PLACE
undenoise-service plugin guard NUMBER on|off
undenoise-service plugin restore
undenoise-service plugins on|off
undenoise-service guest FROM_OUTPUT_ID TO_OUTPUT_ID
undenoise-service guest on|off|stop
undenoise-service tune on|off|forget
undenoise-service tune outputs
undenoise-service tune to [OUTPUT]
undenoise-service tune save FILE
undenoise-service avatar on|off|shared|owner KEY|companion KEY|local KEY
undenoise-service speak on|off
undenoise-service speak by voicevox|coeiroink|aivis|voicepeak|windows ID NAME
undenoise-service speak speed PERCENT (50 to 200)
undenoise-service speak try|quiet
undenoise-service caption on|off|fetch|light|exact|exact_english
undenoise-service remember on|off
undenoise-service replay take|pause|sent|microphone
undenoise-service replay from MILLISECONDS
undenoise-service replay on [OUTPUT_ID]
Append --pipe NAME to any command to use a separate instance.";

    fn usage() -> io::Error {
        io::Error::new(io::ErrorKind::InvalidInput, HELP)
    }

    fn serve(pipe: &str, args: Vec<OsString>) -> io::Result<()> {
        let (mut processor, mut settings, mut resume) = (None, None, false);
        // Only for trials beside the real apps.
        let mut place = None;
        let mut args = args.into_iter();
        while let Some(a) = args.next() {
            match a.to_str() {
                Some("--resume") => resume = true,
                Some("--processor") => processor = Some(args.next().ok_or_else(usage)?),
                Some("--place") => {
                    let name = args.next().ok_or_else(usage)?;
                    place = Some(name.into_string().map_err(|_| usage())?);
                }
                Some("--settings") => settings = Some(args.next().ok_or_else(usage)?),
                _ => return Err(usage()),
            }
        }
        undenoise_service::whole_install()?;
        let processor = match processor {
            Some(p) => PathBuf::from(p),
            None => std::env::current_exe()?.with_file_name("dpdfnet2-48k.unmodel"),
        };
        if !processor.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--processor needs an absolute path",
            ));
        }
        let settings = match settings {
            Some(s) => PathBuf::from(s),
            None => default_path()?,
        };
        // Take the name before touching settings or devices, so that a second
        // instance changes nothing.
        let server = Server::bind(pipe).map_err(|e| {
            io::Error::new(e.kind(), format!("the service may already be running: {e}"))
        })?;
        let program = std::env::current_exe()?;
        let scribe = Scribe {
            program: program.with_file_name("undenoise-caption.exe"),
            parts: settings.with_file_name("captions"),
        };
        let studio = Studio::new(
            processor,
            program.with_file_name("undenoise-plugin.exe"),
            settings.with_file_name("plugins"),
            scribe,
            Speaker::new(program.with_file_name("undenoise-speak.exe")),
            Teller {
                program: program.with_file_name("undenoise-mouth.exe"),
                place,
            },
        )?;
        let service = Arc::new(Service::new(studio, settings, resume)?);
        let s = service.clone();
        let listener = thread::Builder::new()
            .name("Control".into())
            .spawn(move || {
                let result = server.serve(&s);
                // Without a control channel nobody could mute or stop audio.
                s.quit();
                result
            })?;
        let closed = service.wait(Duration::from_secs(3));
        if listener.is_finished() {
            listener
                .join()
                .map_err(|_| io::Error::other("control channel panicked"))??;
        }
        if closed {
            Ok(())
        } else {
            Err(io::Error::other("audio did not close in time"))
        }
    }

    pub fn run() -> io::Result<()> {
        let mut args: Vec<OsString> = std::env::args_os().skip(1).collect();
        let pipe = match args.iter().position(|a| a == "--pipe") {
            Some(i) if i + 1 < args.len() => {
                let name = args.remove(i + 1);
                args.remove(i);
                let name = name.into_string().map_err(|_| usage())?;
                if name.is_empty() || name.contains(['\\', '/']) {
                    return Err(usage());
                }
                format!(r"\\.\pipe\{name}")
            }
            Some(_) => return Err(usage()),
            None => default_pipe()?,
        };
        if args.first().is_some_and(|a| a == "serve") {
            return serve(&pipe, args.split_off(1));
        }
        let words: Vec<&str> = args
            .iter()
            .map(|a| a.to_str().ok_or_else(usage))
            .collect::<Result<_, _>>()?;
        if words == ["tune", "outputs"] {
            let names = undenoise_service::midi::outputs();
            names.iter().for_each(|n| println!("{n}"));
            return Ok(());
        }
        let by = |engine| Request::CaptionBy { engine };
        let request = match words[..] {
            ["status"] | ["diagnostics"] => Request::Status,
            ["history"] => Request::History { before: u64::MAX },
            ["devices"] => Request::Devices,
            ["start"] => Request::Start,
            ["start-asio"] => Request::StartAsio,
            ["start", input, output] => Request::StartRoute {
                input: input.into(),
                output: output.into(),
            },
            ["stop"] => Request::Stop,
            ["mute", on @ ("on" | "off")] => Request::Mute { on: on == "on" },
            ["sound", "voice"] => Request::Sound {
                sound: Sound::Voice,
            },
            ["sound", "original"] => Request::Sound {
                sound: Sound::Original,
            },
            ["shape", state @ ("on" | "off"), ref values @ ..] if values.len() == 8 => {
                let mut raw = [0i8; 8];
                for (v, t) in raw.iter_mut().zip(values) {
                    *v = t.parse().map_err(|_| usage())?;
                }
                Request::ShapeVoice {
                    on: state == "on",
                    controls: VoiceShape::from_values(raw),
                }
            }
            ["bright", amount] => Request::Brighten {
                amount: amount.parse().map_err(|_| usage())?,
            },
            ["plugins", on @ ("on" | "off")] => Request::SwitchPlugins { on: on == "on" },
            ["guest", "stop"] => Request::GuestStop,
            ["guest", on @ ("on" | "off")] => Request::Guest { clean: on == "on" },
            ["guest", from, to] => Request::GuestRoute {
                from: from.into(),
                to: to.into(),
            },
            ["caption", "light"] => by(Engine::Light),
            ["caption", "exact"] => by(Engine::Exact),
            ["caption", "exact_english"] => by(Engine::ExactEnglish),
            ["caption", "fetch"] => Request::FetchCaption { speak: false },
            ["tune", on @ ("on" | "off")] => Request::Tune { on: on == "on" },
            ["avatar", "shared"] => Request::AvatarTo {
                target: AvatarTarget::Shared,
            },
            ["avatar", "owner", k] => Request::AvatarTo {
                target: AvatarTarget::Owner((*k).into()),
            },
            ["avatar", "companion", k] => Request::AvatarTo {
                target: AvatarTarget::Companion((*k).into()),
            },
            ["avatar", "local", k] => Request::AvatarTo {
                target: AvatarTarget::Local((*k).into()),
            },
            ["avatar", on @ ("on" | "off")] => Request::Avatar { on: on == "on" },
            ["tune", "forget"] => Request::ForgetTune,
            ["tune", "to"] => Request::TuneTo { output: None },
            ["tune", "to", output] => Request::TuneTo {
                output: Some(output.into()),
            },
            ["tune", "save", path] => Request::SaveTune {
                path: std::path::absolute(path)?,
            },
            ["speak", on @ ("on" | "off")] => Request::Speak { on: on == "on" },
            ["speak", what @ ("try" | "quiet")] => Request::TryVoice { on: what == "try" },
            ["speak", "speed", percent] => Request::SpeakSpeed {
                percent: percent.parse().map_err(|_| usage())?,
            },
            ["speak", "by", program, id, name] => Request::SpeakBy {
                voice: Voice {
                    program: serde_json::from_value(program.into()).map_err(|_| usage())?,
                    id: id.into(),
                    name: name.into(),
                },
            },
            ["caption", on @ ("on" | "off")] => Request::Caption { on: on == "on" },
            ["remember", on @ ("on" | "off")] => Request::Remember { on: on == "on" },
            ["replay", "take"] => Request::Take,
            ["replay", "pause"] => Request::Pause,
            ["replay", track @ ("sent" | "microphone")] => Request::Track {
                raw: track == "microphone",
            },
            ["replay", "from", at] => Request::Play {
                at: at.parse().map_err(|_| usage())?,
            },
            ["replay", "on"] => Request::HearOn { output: None },
            ["replay", "on", output] => Request::HearOn {
                output: Some(output.into()),
            },
            ["plugin", "restore"] => Request::RestorePlugin,
            ["plugin", "add", path] => Request::AddPlugin { path: path.into() },
            ["plugin", "move", id, to] => Request::MovePlugin {
                id: id.parse().map_err(|_| usage())?,
                to: to.parse().map_err(|_| usage())?,
            },
            ["plugin", "guard", id, on @ ("on" | "off")] => Request::GuardPlugin {
                id: id.parse().map_err(|_| usage())?,
                on: on == "on",
            },
            ["plugin", what, id] => {
                let id = id.parse().map_err(|_| usage())?;
                match what {
                    "remove" => Request::RemovePlugin { id },
                    "on" | "off" => Request::SwitchPlugin {
                        id,
                        on: what == "on",
                    },
                    "show" => Request::ShowPlugin { id },
                    "retry" => Request::RetryPlugin { id },
                    _ => return Err(usage()),
                }
            }
            ["quit"] => Request::Quit,
            _ => return Err(usage()),
        };
        let mut client = Client::connect(&pipe).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                io::Error::new(e.kind(), "the service is not running")
            } else {
                e
            }
        })?;
        if words == ["history"] {
            let mut before = u64::MAX;
            let mut rows = Vec::new();
            loop {
                let reply = client.call(Request::History { before })?;
                let page = reply
                    .history
                    .ok_or_else(|| io::Error::other("history unavailable"))?;
                let Some(last) = page.last() else { break };
                if last.sequence >= before {
                    return Err(io::Error::other("invalid history cursor"));
                }
                before = last.sequence;
                rows.extend(page);
                if before <= 1 {
                    break;
                }
            }
            rows.reverse();
            println!("{}", serde_json::to_string(&rows)?);
            return Ok(());
        }
        let reply = client.call(request)?;
        if words == ["diagnostics"] {
            // Explicit allowlist: never serialize endpoint IDs, user text, paths or error details.
            let s = &reply.status;
            let effects: Vec<_> = s
                .plugins
                .iter()
                .map(|p| {
                    serde_json::json!({
                        "on": p.plugin.on, "guard": p.plugin.guard, "condition": p.condition,
                        "late_hops": p.late, "swallowed": p.swallowed
                    })
                })
                .collect();
            let report = serde_json::json!({
                "schema": 1, "protocol": reply.v, "phase": s.phase,
                "reason": s.problem.as_ref().map(|p|p.reason),
                "mute": s.mute, "delivering": s.delivering, "sound": s.sound,
                "input_gaps": s.input_gaps, "output_refills": s.output_refills,
                "reconnects": s.reconnects, "cpu_ms": s.cpu_ms,
                "delay_samples_48k": s.delay, "settings_error": s.settings_error.is_some(),
                "plugins_on": s.plugins_on, "plugins": effects
            });
            if reply.error.is_some() {
                return Err(io::Error::other("diagnostic snapshot unavailable"));
            }
            println!("{}", serde_json::to_string_pretty(&report)?);
            return Ok(());
        }
        println!("{}", serde_json::to_string_pretty(&reply)?);
        match reply.error {
            Some(e) => Err(io::Error::other(e)),
            None => Ok(()),
        }
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn main() {
    if let Err(e) = app::run() {
        eprintln!("{e}");
        std::process::exit(1)
    }
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {
    eprintln!("Windows x64 required");
    std::process::exit(1)
}
