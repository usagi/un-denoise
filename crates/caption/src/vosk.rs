//! The few calls of the Vosk library that are needed. It is loaded only after its files were
//! checked, so nothing of it is required to build or start the program.
use crate::ear::Recogniser;
use std::{
    ffi::{CStr, CString, c_char, c_float, c_int, c_void},
    io,
    path::Path,
};
use windows::{
    Win32::{
        Foundation::HMODULE,
        System::LibraryLoader::{GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW},
    },
    core::{HSTRING, PCSTR},
};

type Any = *mut c_void;
pub struct Vosk {
    recogniser: Any,
    accept: unsafe extern "C" fn(Any, *const i16, c_int) -> c_int,
    result: unsafe extern "C" fn(Any) -> *const c_char,
    partial: unsafe extern "C" fn(Any) -> *const c_char,
    flush: unsafe extern "C" fn(Any) -> *const c_char,
}

/// # Safety
/// `F` must be the type of that function.
unsafe fn find<F: Copy>(library: HMODULE, name: &CStr) -> io::Result<F> {
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    let found = unsafe { GetProcAddress(library, PCSTR(name.as_ptr().cast())) };
    let found = found.ok_or_else(|| io::Error::other(format!("{name:?} is missing")))?;
    Ok(unsafe { std::mem::transmute_copy(&found) })
}

impl Vosk {
    /// Both live until the process ends, so nothing is ever unloaded.
    pub fn open(engine: &Path, model: &Path) -> io::Result<Self> {
        unsafe {
            let path = HSTRING::from(engine.join("libvosk.dll").as_os_str());
            // Its companions are looked for beside it.
            let library = LoadLibraryExW(&path, None, LOAD_WITH_ALTERED_SEARCH_PATH)?;
            let quiet: unsafe extern "C" fn(c_int) = find(library, c"vosk_set_log_level")?;
            let new_model: unsafe extern "C" fn(*const c_char) -> Any =
                find(library, c"vosk_model_new")?;
            let new: unsafe extern "C" fn(Any, c_float) -> Any =
                find(library, c"vosk_recognizer_new")?;
            quiet(-1);
            // It opens files with the C library, which needs the path in the code page of Windows.
            // The current folder avoids any path but a plain one.
            std::env::set_current_dir(model)?;
            let here = CString::new(".")?;
            let model = new_model(here.as_ptr());
            if model.is_null() {
                return Err(io::Error::other("the model could not be read"));
            }
            let recogniser = new(model, 16000.);
            if recogniser.is_null() {
                return Err(io::Error::other("the recogniser did not start"));
            }
            Ok(Self {
                recogniser,
                accept: find(library, c"vosk_recognizer_accept_waveform_s")?,
                result: find(library, c"vosk_recognizer_result")?,
                partial: find(library, c"vosk_recognizer_partial_result")?,
                flush: find(library, c"vosk_recognizer_final_result")?,
            })
        }
    }
    fn read(&self, call: unsafe extern "C" fn(Any) -> *const c_char, key: &str) -> String {
        let answer = unsafe { call(self.recogniser) };
        if answer.is_null() {
            return String::new();
        }
        let answer = unsafe { CStr::from_ptr(answer) }.to_bytes();
        let json: serde_json::Value = serde_json::from_slice(answer).unwrap_or_default();
        join(json[key].as_str().unwrap_or_default())
    }
}
impl Recogniser for Vosk {
    fn hear(&mut self, sound: &[i16]) -> Option<String> {
        let n = sound.len() as c_int;
        let ended = unsafe { (self.accept)(self.recogniser, sound.as_ptr(), n) } > 0;
        ended.then(|| self.read(self.result, "text"))
    }
    fn so_far(&mut self) -> String {
        self.read(self.partial, "partial")
    }
    fn end(&mut self) -> String {
        self.read(self.flush, "text")
    }
}

/// Words come with spaces between them, which Japanese does not use.
pub fn join(words: &str) -> String {
    let mut text = String::with_capacity(words.len());
    for word in words
        .split_whitespace()
        .filter(|w| !w.starts_with(['[', '<']))
    {
        let latin = |c: Option<char>| c.is_some_and(|c| c.is_ascii_graphic());
        if latin(text.chars().last()) && latin(word.chars().next()) {
            text.push(' ');
        }
        text.push_str(word);
    }
    text
}

#[test]
fn spaces_stay_between_latin_words_only() {
    assert_eq!(join("今日 は obs studio を 使う"), "今日はobs studioを使う");
    assert_eq!(join(" [unk] "), "");
}
