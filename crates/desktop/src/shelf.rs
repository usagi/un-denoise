//! The VST3 files on this computer, without those that cannot treat a voice.
//!
//! A file does not tell its kind, so it has to be asked. Each is loaded for a moment by a process of its
//! own, on a desktop that nobody sees, and never gets a sound. Answers are kept until the file changes.
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    ffi::OsStr,
    fs, io, mem,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::null,
    sync::Mutex,
    thread,
    time::UNIX_EPOCH,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, GENERIC_ALL, WAIT_OBJECT_0},
    System::{
        StationsAndDesktops::{CloseDesktop, CreateDesktopW},
        Threading::{
            BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW, CreateProcessW, GetExitCodeProcess,
            PROCESS_INFORMATION, STARTUPINFOW, TerminateProcess, WaitForSingleObject,
        },
    },
};

/// Some look for a licence first.
const PATIENCE: u32 = 15_000;
const AT_ONCE: usize = 4;

/// The exit codes of `undenoise-plugin --kind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Effect,
    Unfit,
    /// It gave no answer. It stays in the list, since it may still work.
    Unknown,
}

/// What the window shows of it.
#[derive(Clone, Debug, Default)]
pub struct Shelf {
    pub files: Vec<PathBuf>,
    /// Left out: instruments and files without an effect.
    pub unfit: usize,
    /// Still to be asked.
    pub left: usize,
}

type Known = HashMap<PathBuf, (u64, Kind)>;

pub fn name(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// The folders where installers put VST3 files.
fn files() -> Vec<PathBuf> {
    fn look(folder: &Path, depth: u32, found: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("vst3"))
            {
                found.push(path);
            } else if depth > 0 && path.is_dir() {
                look(&path, depth - 1, found);
            }
        }
    }
    let mut found = vec![];
    for (root, folder) in [
        ("CommonProgramW6432", "VST3"),
        ("LOCALAPPDATA", "Programs/Common/VST3"),
    ] {
        if let Some(root) = std::env::var_os(root) {
            look(&PathBuf::from(root).join(folder), 2, &mut found);
        }
    }
    found.sort_by_key(|p| name(p).to_lowercase());
    found
}

/// Changes when the file does.
fn stamp(path: &Path) -> u64 {
    let inner = path
        .join("Contents/x86_64-win")
        .join(path.file_name().unwrap_or_default());
    let data = fs::metadata(if path.is_dir() { &inner } else { path });
    data.and_then(|d| Ok((d.len(), d.modified()?)))
        .map_or(0, |(size, time)| {
            let time = time.duration_since(UNIX_EPOCH).unwrap_or_default();
            time.as_secs().wrapping_mul(31).wrapping_add(size)
        })
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

fn ask(program: &Path, desktop: &str, file: &Path) -> Kind {
    // Windows allows no quotation mark in a path.
    let mut line = OsStr::new("\"").to_owned();
    line.push(program);
    line.push("\" --kind \"");
    line.push(file);
    line.push("\"");
    let mut line = wide(&line);
    let mut desktop = wide(OsStr::new(desktop));
    let start = STARTUPINFOW {
        cb: mem::size_of::<STARTUPINFOW>() as u32,
        lpDesktop: desktop.as_mut_ptr(),
        ..Default::default()
    };
    let mut made = PROCESS_INFORMATION::default();
    // SAFETY: every pointer outlives the call, and both handles are closed once.
    unsafe {
        let flags = CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS;
        if CreateProcessW(
            wide(program.as_os_str()).as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            0,
            flags,
            null(),
            null(),
            &start,
            &mut made,
        ) == 0
        {
            return Kind::Unknown;
        }
        let mut code = u32::MAX;
        if WaitForSingleObject(made.hProcess, PATIENCE) == WAIT_OBJECT_0 {
            GetExitCodeProcess(made.hProcess, &mut code);
        } else {
            TerminateProcess(made.hProcess, 1);
        }
        CloseHandle(made.hThread);
        CloseHandle(made.hProcess);
        match code {
            20 => Kind::Effect,
            21 | 22 => Kind::Unfit,
            _ => Kind::Unknown,
        }
    }
}

fn view(files: &[(PathBuf, u64)], known: &Known) -> Shelf {
    let mut shelf = Shelf::default();
    for (file, stamp) in files {
        match known.get(file).filter(|k| k.0 == *stamp).map(|k| k.1) {
            Some(Kind::Unfit) => shelf.unfit += 1,
            kind => {
                shelf.left += usize::from(kind.is_none());
                shelf.files.push(file.clone());
            }
        }
    }
    shelf
}

/// Tells what is known at once, then again as the answers come in. Blocks its thread.
/// `tell` returns false once nobody listens.
pub fn look(memory: &Path, tell: impl Fn(Shelf) -> bool + Sync) {
    // One at a time. A second visit waits and then finds the answers.
    static TURN: Mutex<()> = Mutex::new(());
    let files: Vec<_> = files()
        .into_iter()
        .map(|f| (stamp(&f), f))
        .map(|(s, f)| (f, s))
        .collect();
    let recall = || -> Known {
        let raw = fs::read(memory).unwrap_or_default();
        serde_json::from_slice(&raw).unwrap_or_default()
    };
    if !tell(view(&files, &recall())) {
        return;
    }
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let known = recall();
    let open: Vec<_> = files
        .iter()
        .filter(|(f, s)| known.get(f).is_none_or(|k| k.0 != *s))
        .collect();
    if open.is_empty() {
        tell(view(&files, &known));
        return;
    }
    let name = format!("UNDeNoise.{}", std::process::id());
    let program = std::env::current_exe().map(|p| p.with_file_name("undenoise-plugin.exe"));
    // SAFETY: a plain call. Without this desktop nothing is asked, since a plug-in might show a window.
    let desktop = unsafe {
        CreateDesktopW(
            wide(OsStr::new(&name)).as_ptr(),
            null(),
            null(),
            0,
            GENERIC_ALL,
            null(),
        )
    };
    let Some(program) = program.ok().filter(|p| p.is_file() && !desktop.is_null()) else {
        let all = view(&files, &known);
        tell(Shelf { left: 0, ..all });
        return;
    };
    // The list keeps still under the hand until all have answered.
    let first = view(&files, &known);
    let known = Mutex::new(known);
    let next = Mutex::new(open.iter());
    thread::scope(|s| {
        for _ in 0..AT_ONCE {
            s.spawn(|| {
                loop {
                    let Some((file, stamp)) = next.lock().unwrap_or_else(|e| e.into_inner()).next()
                    else {
                        break;
                    };
                    let kind = ask(&program, &name, file);
                    let mut known = known.lock().unwrap_or_else(|e| e.into_inner());
                    known.insert(file.clone(), (*stamp, kind));
                    let left = view(&files, &known).left;
                    if !tell(Shelf {
                        left,
                        ..first.clone()
                    }) {
                        break;
                    }
                }
            });
        }
    });
    // SAFETY: opened above and closed once.
    unsafe { CloseDesktop(desktop) };
    let mut known = known.into_inner().unwrap_or_else(|e| e.into_inner());
    tell(view(&files, &known));
    known.retain(|f, _| files.iter().any(|(g, _)| f == g));
    // Without this memory the next visit only takes longer.
    let _: io::Result<()> = serde_json::to_vec(&known)
        .map_err(io::Error::from)
        .and_then(|raw| fs::write(memory, raw));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unfit_files_are_left_out_until_they_change() {
        let file = |n: &str, stamp| (PathBuf::from(n), stamp);
        let files = [
            file("eq", 1),
            file("synth", 1),
            file("odd", 1),
            file("new", 1),
        ];
        let mut known = Known::from([
            ("eq".into(), (1, Kind::Effect)),
            ("synth".into(), (1, Kind::Unfit)),
            ("odd".into(), (1, Kind::Unknown)),
        ]);
        let shelf = view(&files, &known);
        assert_eq!((shelf.files.len(), shelf.unfit, shelf.left), (3, 1, 1));
        known.insert("synth".into(), (0, Kind::Unfit));
        let shelf = view(&files, &known);
        assert_eq!((shelf.files.len(), shelf.unfit, shelf.left), (4, 0, 2));
    }
}
