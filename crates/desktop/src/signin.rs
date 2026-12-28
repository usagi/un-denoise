//! Starting with Windows, only if the person asks for it. The choice lives in the registry alone,
//! so that Task Manager and this program always tell the same story.
use std::{io, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::*,
};

const NAME: &str = "U.N. DeNoise";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Task Manager notes here what was switched off. An odd first byte means off.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

/// Tells the program that nobody opened it by hand.
pub const QUIET: &str = "--quiet";

pub struct SignIn {
    run: Vec<u16>,
    approved: Vec<u16>,
    command: Vec<u16>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn check(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

impl SignIn {
    pub fn new() -> io::Result<Self> {
        let program = std::env::current_exe()?;
        let program = program
            .to_str()
            .ok_or_else(|| io::Error::other("the program path is not Unicode"))?;
        Ok(Self::at(RUN, APPROVED, program))
    }
    fn at(run: &str, approved: &str, program: &str) -> Self {
        Self {
            run: wide(run),
            approved: wide(approved),
            command: wide(&format!("\"{program}\" {QUIET}")),
        }
    }

    /// Whether this very program starts at the next sign-in.
    pub fn on(&self) -> bool {
        let command: Vec<u8> = self.command.iter().flat_map(|c| c.to_le_bytes()).collect();
        read(&self.run, RRF_RT_REG_SZ).is_some_and(|v| v == command)
            && read(&self.approved, RRF_RT_REG_BINARY)
                .and_then(|v| v.first().copied())
                .is_none_or(|b| b & 1 == 0)
    }

    pub fn set(&self, on: bool) -> io::Result<()> {
        if !on {
            return remove(&self.run);
        }
        check(unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                self.run.as_ptr(),
                wide(NAME).as_ptr(),
                REG_SZ,
                self.command.as_ptr().cast(),
                (self.command.len() * 2) as u32,
            )
        })?;
        remove(&self.approved)
    }
}

fn read(key: &[u16], kind: u32) -> Option<Vec<u8>> {
    let mut data = vec![0u8; 4096];
    let mut size = data.len() as u32;
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            wide(NAME).as_ptr(),
            kind,
            null_mut(),
            data.as_mut_ptr().cast(),
            &mut size,
        )
    };
    data.truncate(size as usize);
    (code == ERROR_SUCCESS).then_some(data)
}

fn remove(key: &[u16]) -> io::Result<()> {
    let mut open: HKEY = null_mut();
    let code = unsafe {
        let code = RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, KEY_SET_VALUE, &mut open);
        if code == ERROR_SUCCESS {
            let code = RegDeleteValueW(open, wide(NAME).as_ptr());
            RegCloseKey(open);
            code
        } else {
            code
        }
    };
    if code == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    check(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key of its own. The real list is never touched.
    struct Trial(String);
    impl Drop for Trial {
        fn drop(&mut self) {
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(&self.0).as_ptr()) };
        }
    }

    #[test]
    fn the_choice_follows_the_registry_and_task_manager() {
        let trial = Trial(format!(r"Software\UNDeNoise-test-{}", std::process::id()));
        let (run, approved) = (format!(r"{}\Run", trial.0), format!(r"{}\Ok", trial.0));
        let here = SignIn::at(&run, &approved, r"\\pc\a b\undenoise-desktop.exe");
        assert!(!here.on());
        here.set(false).unwrap();
        here.set(true).unwrap();
        assert!(here.on());
        // A copy in another folder is not the one that starts.
        assert!(!SignIn::at(&run, &approved, r"\\pc\old\undenoise-desktop.exe").on());
        let note = |first: u8| {
            let data = [first, 0, 0, 0];
            check(unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    here.approved.as_ptr(),
                    wide(NAME).as_ptr(),
                    REG_BINARY,
                    data.as_ptr().cast(),
                    4,
                )
            })
            .unwrap();
        };
        note(2);
        assert!(here.on());
        note(3);
        assert!(!here.on());
        here.set(true).unwrap();
        assert!(here.on());
        here.set(false).unwrap();
        assert!(!here.on());
        // No key at all.
        assert_eq!(read(&wide("Software\\UNDeNoise-none"), RRF_RT_REG_SZ), None);
    }
}
