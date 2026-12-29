//! Native copy-only MIDI drag. The service exports completed notes off the UI thread.
use crate::link::Ask;
use windows::{
    Win32::{
        System::{
            Com::IDataObject,
            Ole::{DROPEFFECT_COPY, OleInitialize, OleUninitialize},
        },
        UI::Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName, SHDoDragDrop},
    },
    core::{HSTRING, Result},
};
use winit::event::{ElementState, MouseButton, WindowEvent};
pub struct Clip(tempfile::TempDir);
impl Clip {
    pub fn new() -> std::io::Result<Self> {
        tempfile::Builder::new()
            .prefix("UNDeNoise-")
            .tempdir()
            .map(Self)
    }
    pub fn path(&self) -> std::path::PathBuf {
        self.0.path().join("DeNoise.mid")
    }
    fn with_data<T>(&self, use_data: impl FnOnce(&IDataObject) -> Result<T>) -> Result<T> {
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe { OleUninitialize() }
            }
        }
        // Drop COM objects before leaving the apartment.
        unsafe {
            OleInitialize(None)?;
            let _apartment = Apartment;
            let file: IShellItem =
                SHCreateItemFromParsingName(&HSTRING::from(self.path().as_os_str()), None)?;
            let data: IDataObject = file.BindToHandler(None, &BHID_DataObject)?;
            use_data(&data)
        }
    }
    fn drag(&self) -> Result<bool> {
        self.with_data(|data| unsafe {
            Ok(SHDoDragDrop(None, data, None, DROPEFFECT_COPY)? == DROPEFFECT_COPY)
        })
    }
}
pub fn guide() -> bool {
    open_site(windows::core::w!(
        "https://www.tobias-erichsen.de/software/loopmidi.html"
    ))
}
pub fn cable_guide() -> bool {
    open_site(windows::core::w!("https://vb-audio.com/Cable/"))
}
fn open_site(url: windows::core::PCWSTR) -> bool {
    use windows::{
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
        core::w,
    };
    let result = unsafe { ShellExecuteW(None, w!("open"), url, None, None, SW_SHOWNORMAL) };
    result.0 as isize > 32
}

#[derive(Default)]
pub struct Gesture {
    pub area: Option<unuit::Bounds>,
    cursor: (f32, f32),
    start: Option<(f32, f32)>,
    waiting: Option<std::path::PathBuf>,
    // A recipient may open the file after returning from Drop.
    delivered: Vec<Clip>,
}
impl Gesture {
    pub fn event(
        &mut self,
        event: &WindowEvent,
        scale: f64,
        asks: &std::sync::mpsc::Sender<Ask>,
        error: &mut Option<String>,
    ) -> bool {
        match event {
            WindowEvent::KeyboardInput { event, .. }
                if event.logical_key == winit::keyboard::NamedKey::Escape
                    && (self.start.is_some() || self.waiting.is_some()) =>
            {
                self.start = None;
                self.waiting = None;
                return true;
            }
            WindowEvent::CursorMoved { position, .. } => {
                let p = position.to_logical::<f32>(scale);
                self.cursor = (p.x, p.y);
                if self.area.is_some()
                    && let Some((x, y)) = self.start
                    && (x - p.x).hypot(y - p.y) >= 4.
                {
                    self.start = None;
                    match Clip::new() {
                        Ok(clip) => {
                            self.waiting = Some(clip.path());
                            if let Err(e) = asks.send(Ask::Export(clip)) {
                                self.waiting = None;
                                *error = Some(e.to_string());
                            }
                        }
                        Err(e) => *error = Some(e.to_string()),
                    }
                }
            }
            WindowEvent::MouseInput {
                button: MouseButton::Left,
                state: ElementState::Pressed,
                ..
            } => {
                if self
                    .area
                    .is_some_and(|a| a.contains(self.cursor.0, self.cursor.1))
                {
                    self.start = Some(self.cursor);
                    return true;
                }
            }
            WindowEvent::MouseInput {
                button: MouseButton::Left,
                state: ElementState::Released,
                ..
            }
            | WindowEvent::Focused(false) => {
                self.start = None;
                self.waiting = None;
            }
            _ => {}
        }
        false
    }
    pub fn ready(&mut self, clip: Clip) -> Result<()> {
        if self.area.is_some() && self.waiting.as_ref() == Some(&clip.path()) {
            self.waiting = None;
            if clip.drag()? {
                self.delivered.push(clip);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::{
        System::{
            Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL},
            Ole::{CF_HDROP, ReleaseStgMedium},
        },
        UI::Shell::{DragQueryFileW, HDROP},
    };
    #[test]
    fn shell_offers_the_export_as_a_file_and_cancel_releases_it() {
        let clip = Clip::new().unwrap();
        let path = clip.path();
        std::fs::write(&path, b"MThd").unwrap();
        clip.with_data(|data| unsafe {
            let format = FORMATETC {
                cfFormat: CF_HDROP.0,
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
                ..Default::default()
            };
            let mut medium = data.GetData(&format)?;
            let drop = HDROP(medium.u.hGlobal.0);
            let mut buf = vec![0; DragQueryFileW(drop, 0, None) as usize + 1];
            let n = DragQueryFileW(drop, 0, Some(&mut buf));
            ReleaseStgMedium(&mut medium);
            // The shell may expand an 8.3 component in the temporary path.
            let offered = String::from_utf16(&buf[..n as usize]).unwrap();
            assert_eq!(
                std::fs::canonicalize(offered).unwrap(),
                path.canonicalize().unwrap()
            );
            Ok(())
        })
        .unwrap();
        Gesture::default().ready(clip).unwrap();
        assert!(!path.exists());
    }
}
