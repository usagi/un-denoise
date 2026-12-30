//! The microphone route on Windows x64, and loading of VST3 modules the user chose.
//! A loaded module has the same permissions as its process.
//! No scanning, fallback device selection or implicit microphone activation.
#![cfg(all(windows, target_arch = "x86_64"))]

use std::{
    io, mem,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use vst3::{ComPtr, Steinberg::IPluginFactory};
use windows::{
    core::{s, PCWSTR},
    Win32::{
        Foundation::{FreeLibrary, HMODULE},
        System::LibraryLoader::{
            GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        },
    },
};

/// A loaded module. Everything made by its factory must be released before it is dropped.
pub struct Module {
    handle: HMODULE,
    exit: Option<unsafe extern "system" fn() -> bool>,
}
impl Drop for Module {
    fn drop(&mut self) {
        // The processor, component and factory must all be released first.
        unsafe {
            if let Some(exit) = self.exit {
                exit();
            }
            let _ = FreeLibrary(self.handle);
        }
    }
}
fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, reason)
}
fn module_path(path: &Path) -> io::Result<PathBuf> {
    if !path.is_absolute()
        || !path
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("vst3"))
    {
        return Err(invalid("select an absolute .vst3 path"));
    }
    let mut dll = path.to_owned();
    if path.is_dir() {
        dll.push("Contents/x86_64-win");
        dll.push(
            path.file_name()
                .ok_or_else(|| invalid("missing module name"))?,
        );
    }
    if !dll.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "missing plug-in file",
        ));
    }
    // Not `canonicalize`: plug-ins read their own path, and Melodyne finds nothing beside `\\?\` paths.
    std::path::absolute(dll)
}
impl Module {
    /// Runs the native code of an absolute `.vst3` path. Only for a file the user chose.
    pub fn load(path: &Path) -> io::Result<(Self, ComPtr<IPluginFactory>)> {
        let name: Vec<_> = module_path(path)?
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        // Explicitly trusted VST3 entry points use the Windows system ABI.
        unsafe {
            let handle = LoadLibraryExW(
                PCWSTR(name.as_ptr()),
                None,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
            .map_err(io::Error::other)?;
            let mut module = Self { handle, exit: None };
            type RawProc = unsafe extern "system" fn() -> isize;
            type Lifecycle = unsafe extern "system" fn() -> bool;
            type Factory = unsafe extern "system" fn() -> *mut IPluginFactory;
            // Only the factory is required. RX 10 has neither of the other two.
            let create = GetProcAddress(handle, s!("GetPluginFactory"))
                .ok_or_else(|| invalid("missing GetPluginFactory"))?;
            let init = GetProcAddress(handle, s!("InitDll"));
            if init.is_some_and(|init| !mem::transmute::<RawProc, Lifecycle>(init)()) {
                return Err(io::Error::other("InitDll failed"));
            }
            module.exit = GetProcAddress(handle, s!("ExitDll"))
                .map(|exit| mem::transmute::<RawProc, Lifecycle>(exit));
            let factory = ComPtr::from_raw(mem::transmute::<RawProc, Factory>(create)())
                .ok_or_else(|| invalid("missing factory"))?;
            Ok((module, factory))
        }
    }
}

/// One stage of the microphone path: mono, 48 kHz, called with whole hops of `HOP` samples.
/// It is opened, used and dropped on the audio thread, so it need not be `Send`.
pub trait Effect {
    /// Samples between an input and its output.
    fn latency(&self) -> u32;
    /// Must not allocate, wait or touch files. An error ends the session.
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> io::Result<()>;
}
/// 10 ms.
pub const HOP: usize = 480;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_implicit_module_discovery() {
        assert!(module_path(Path::new("plugin.vst3")).is_err());
        assert!(module_path(&std::env::temp_dir().join("plugin.dll")).is_err());
    }
}
mod asio;
mod audio;
mod placement;
mod scope;
mod tape;
pub use audio::{
    available, default_output, default_roles, devices, play, record, run, run_played,
    watch_devices, Controls, Device,
};
pub use scope::{Scope, SCOPE_READ};
pub use tape::{Player, Reel, Take, Tape};
