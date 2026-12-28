//! The plug-in's own window.
use std::{cell::Cell, io, ptr};
use vst3::{
    Class, ComPtr, ComWrapper,
    Steinberg::{Vst::*, *},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{COLOR_WINDOW, HBRUSH},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, PCWSTR, w},
};

thread_local! {
    static CLOSED: Cell<bool> = const { Cell::new(false) };
    static RESIZED: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "system" fn handle(window: HWND, message: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    match message {
        // The view must be taken out first, so only note the wish.
        WM_CLOSE => CLOSED.set(true),
        WM_SIZE => RESIZED.set(true),
        _ => return unsafe { DefWindowProcW(window, message, a, b) },
    }
    LRESULT(0)
}

struct Frame(HWND);
impl Class for Frame {
    type Interfaces = (IPlugFrame,);
}
impl IPlugFrameTrait for Frame {
    unsafe fn resizeView(&self, view: *mut IPlugView, size: *mut ViewRect) -> tresult {
        // SAFETY: both pointers come from the plug-in for the length of this call.
        unsafe {
            let (Some(view), Some(size)) = (vst3::ComRef::from_raw(view), size.as_mut()) else {
                return kInvalidArgument;
            };
            fit(self.0, size);
            view.onSize(size);
        }
        kResultOk
    }
}

/// Make the inside of the window as large as the view.
fn fit(window: HWND, size: &ViewRect) {
    // SAFETY: the window belongs to this thread.
    unsafe {
        let mut area = RECT {
            left: 0,
            top: 0,
            right: (size.right - size.left).max(1),
            bottom: (size.bottom - size.top).max(1),
        };
        let style = WINDOW_STYLE(GetWindowLongW(window, GWL_STYLE) as u32);
        let _ = AdjustWindowRectExForDpi(
            &mut area,
            style,
            false,
            WINDOW_EX_STYLE(0),
            GetDpiForWindow(window),
        );
        let _ = SetWindowPos(
            window,
            None,
            0,
            0,
            area.right - area.left,
            area.bottom - area.top,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

pub struct Editor {
    view: ComPtr<IPlugView>,
    window: HWND,
    _frame: ComWrapper<Frame>,
}

impl Editor {
    /// Opens the window in front.
    pub fn open(controller: &ComPtr<IEditController>, name: &str) -> io::Result<Self> {
        let none = || io::Error::other("this effect has no window of its own");
        // SAFETY: everything happens on the controller's thread, and the view is removed in `drop`
        // before its window goes away.
        unsafe {
            let view = ComPtr::<IPlugView>::from_raw(controller.createView(ViewType::kEditor))
                .ok_or_else(none)?;
            if view.isPlatformTypeSupported(kPlatformTypeHWND) != kResultOk {
                return Err(none());
            }
            let class = w!("UNDeNoisePlugin");
            let instance = GetModuleHandleW(None)?.into();
            // Registering twice fails without harm.
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(handle),
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as usize as _),
                lpszClassName: class,
                ..Default::default()
            });
            let fixed = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
            let style = if view.canResize() == kResultOk {
                fixed | WS_THICKFRAME | WS_MAXIMIZEBOX
            } else {
                fixed
            };
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                PCWSTR(HSTRING::from(format!("{name} - U.N. DeNoise")).as_ptr()),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                None,
                None,
                Some(instance),
                None,
            )?;
            let frame = ComWrapper::new(Frame(window));
            if let Some(f) = frame.as_com_ref::<IPlugFrame>() {
                view.setFrame(f.as_ptr());
            }
            if let Some(scale) = view.cast::<IPlugViewContentScaleSupport>() {
                scale.setContentScaleFactor(GetDpiForWindow(window) as f32 / 96.);
            }
            let mut size: ViewRect = std::mem::zeroed();
            view.getSize(&mut size);
            fit(window, &size);
            if view.attached(window.0, kPlatformTypeHWND) != kResultOk {
                view.setFrame(ptr::null_mut());
                let _ = DestroyWindow(window);
                return Err(io::Error::other("the effect could not open its window"));
            }
            // Some only know their size now.
            if view.getSize(&mut size) == kResultOk {
                fit(window, &size);
            }
            CLOSED.set(false);
            RESIZED.set(false);
            let editor = Self {
                view,
                window,
                _frame: frame,
            };
            editor.front();
            Ok(editor)
        }
    }

    pub fn front(&self) {
        // SAFETY: the window belongs to this thread.
        unsafe {
            let _ = ShowWindow(
                self.window,
                if IsIconic(self.window).as_bool() {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
            let _ = SetForegroundWindow(self.window);
        }
    }

    /// After the messages were handled. False when the user closed the window.
    pub fn follow(&self) -> bool {
        if RESIZED.take() {
            // SAFETY: the window belongs to this thread.
            unsafe {
                let mut area = RECT::default();
                let _ = GetClientRect(self.window, &mut area);
                if area.right > 0 && area.bottom > 0 {
                    let mut size = ViewRect {
                        left: 0,
                        top: 0,
                        right: area.right,
                        bottom: area.bottom,
                    };
                    self.view.onSize(&mut size);
                }
            }
        }
        !CLOSED.take()
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        // SAFETY: the reverse of `open`.
        unsafe {
            self.view.setFrame(ptr::null_mut());
            self.view.removed();
            let _ = DestroyWindow(self.window);
        }
    }
}
