//! undenoise-plugin LINK PLUGIN.vst3 SETTINGS
//!
//! undenoise-plugin --kind PLUGIN.vst3    ends with 20 effect, 21 instrument, 22 neither, 1 no answer
//!
//! Started by the audio service or the window, never by hand. Runs one external VST3 effect, so that its faults end
//! this process and nothing else.
#![windows_subsystem = "windows"]

#[cfg(all(windows, target_arch = "x86_64"))]
mod objects;
#[cfg(all(windows, target_arch = "x86_64"))]
mod vst;
#[cfg(all(windows, target_arch = "x86_64"))]
mod window;

#[cfg(all(windows, target_arch = "x86_64"))]
fn main() {
    use std::{
        io,
        path::PathBuf,
        sync::Arc,
        thread,
        time::{Duration, Instant},
    };
    use undenoise_rack::{Link, serve};
    use windows::Win32::{
        System::{
            Diagnostics::Debug::{
                SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX, SetErrorMode,
            },
            Ole::OleInitialize,
            Threading::{GetCurrentProcess, TerminateProcess},
        },
        UI::{
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
            WindowsAndMessaging::{
                DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE,
                PeekMessageW, QS_ALLINPUT, TranslateMessage,
            },
        },
    };

    /// Wait this long after the last change before writing the settings.
    const SETTLE: Duration = Duration::from_secs(1);

    fn run(link: &Arc<Link>, plugin: PathBuf, settings: PathBuf) -> io::Result<()> {
        let mut plugin = vst::Plugin::open(&plugin)?;
        if let Some(bytes) = vst::load(&settings)? {
            plugin.restore(&bytes)?;
        }
        let mut sound = plugin.sound()?;
        let other = link.clone();
        let audio = thread::Builder::new()
            .name("Audio".into())
            .spawn(move || serve(&other, &mut sound))?;
        let mut editor: Option<window::Editor> = None;
        let (mut shown, mut saved, mut seen) = (0, plugin.changes(), plugin.changes());
        let mut quiet = Instant::now();
        while !audio.is_finished() {
            // SAFETY: the usual message loop of this thread.
            unsafe {
                MsgWaitForMultipleObjectsEx(None, 30, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                let mut message = MSG::default();
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            plugin.follow();
            if shown != link.shown() {
                shown = link.shown();
                match (&editor, &plugin.controller) {
                    (Some(e), _) => e.front(),
                    // Without a window the effect still works, so this is no reason to end.
                    (None, Some(c)) => editor = window::Editor::open(c, &plugin.name).ok(),
                    (None, None) => {}
                }
                if editor.is_none() {
                    link.cannot_show(shown);
                }
            }
            if editor.as_ref().is_some_and(|e| !e.follow()) {
                editor = None;
            }
            link.editing(editor.is_some());
            if seen != plugin.changes() {
                (seen, quiet) = (plugin.changes(), Instant::now());
            } else if saved != seen && quiet.elapsed() > SETTLE {
                // A full disk is no reason to lose the sound. Try again a little later.
                match vst::save(&settings, &plugin.state()) {
                    Ok(()) => saved = seen,
                    Err(_) => quiet = Instant::now(),
                }
            }
        }
        let editor_was_open = editor.is_some();
        drop(editor);
        let result = audio
            .join()
            .map_err(|_| io::Error::other("the audio thread failed"))?;
        if saved != plugin.changes() || editor_was_open {
            vst::save(&settings, &plugin.state())?;
        }
        result
    }

    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [flag, file] = &args[..]
        && flag == "--kind"
    {
        // SAFETY: as below. The end skips the plug-in's own farewell, where some crash.
        unsafe {
            SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
            let _ = OleInitialize(None);
            let _ = TerminateProcess(GetCurrentProcess(), vst::kind(file.as_ref()));
        }
        return;
    }
    let [link, plugin, settings] = &args[..] else {
        return;
    };
    let Some(Ok(link)) = link.to_str().map(Link::inherit) else {
        return;
    };
    let link = Arc::new(link);
    // SAFETY: process-wide settings, before anything else runs.
    unsafe {
        // A crash must not leave a dialog behind.
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // Effects use COM and drag and drop on their window's thread.
        let _ = OleInitialize(None);
    }
    if let Err(e) = run(&link, plugin.into(), settings.into()) {
        link.fail(&e.to_string());
    }
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {}
