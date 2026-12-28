//! Keeps the whole window on a small screen or at a large display scale.
//!
//! The window has a fixed layout. When it is taller than the work area, it takes the largest scale
//! that fits in place of the scale of the monitor. Text, drawing and presses follow as they do on
//! any monitor, because the window library hears it as a change of the monitor's scale.
use std::{mem::size_of, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{HiDpi::*, Shell::*, WindowsAndMessaging::*},
};

/// Space kept free above and below, in physical pixels.
const GAP: i32 = 8;
const CHECK: u32 = WM_APP + 0x51;

/// The scale to use, in dots per inch, for a content `height` in logical pixels.
fn fitting(real: u32, room: i32, frame: i32, height: u32) -> u32 {
    let most = (room - frame - 2 * GAP).max(0) as u32 * 96 / height;
    real.min(most).max(48)
}

/// Call once on the thread that owns the window. `height` is that of its content.
pub fn attach(window: isize, height: u32) {
    // SAFETY: the window lives, and `watch` has the wanted form.
    unsafe { SetWindowSubclass(window as HWND, Some(watch), 2, height as usize) };
}

/// Fit the window to the screen it is on. Call from any thread, before the window is placed.
pub fn check(window: isize) {
    // SAFETY: the message carries no address. The limit keeps an ending window from holding the caller.
    unsafe {
        SendMessageTimeoutW(window as HWND, CHECK, 0, 0, SMTO_NORMAL, 500, null_mut());
    }
}

unsafe extern "system" fn watch(
    window: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    height: usize,
) -> LRESULT {
    // SAFETY: Windows passes the rectangle that belongs to this message.
    unsafe {
        if message == CHECK {
            let mut now = RECT::default();
            if GetWindowRect(window, &mut now) != 0 {
                // As if the window came to this screen just now. The branch below picks the scale.
                let real = GetDpiForWindow(window) as usize;
                let at = &raw const now as LPARAM;
                SendMessageW(window, WM_DPICHANGED, real | real << 16, at);
            }
            return 0;
        }
        if message != WM_DPICHANGED {
            return DefSubclassProc(window, message, w, l);
        }
        let real = (w & 0xffff) as u32;
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let monitor = MonitorFromRect(l as *const RECT, MONITOR_DEFAULTTONEAREST);
        let mut frame = RECT::default();
        let style = GetWindowLongPtrW(window, GWL_STYLE) as u32;
        let extra = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
        let known = GetMonitorInfoW(monitor, &mut info) != 0
            && AdjustWindowRectExForDpi(&mut frame, style, 0, extra, real) != 0;
        let scale = if known {
            let room = info.rcWork.bottom - info.rcWork.top;
            fitting(real, room, frame.bottom - frame.top, height as u32) as usize
        } else {
            real as usize
        };
        DefSubclassProc(window, message, scale | scale << 16, l)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_screen_that_is_too_small_changes_the_scale() {
        // Work areas with a taskbar of 48 logical pixels, and usual title bars.
        for (real, room, frame) in [(96, 720, 39), (144, 1008, 56), (144, 2088, 56)] {
            assert_eq!(fitting(real, room, frame, 604), real);
        }
        for (real, room, frame) in [
            (120, 708, 47),
            (168, 996, 64),
            (192, 984, 72),
            (240, 648, 88),
        ] {
            let scale = fitting(real, room, frame, 604);
            assert!(scale < real);
            let tall = 604. * scale as f32 / 96.;
            assert!(tall + frame as f32 <= room as f32);
            assert!(tall + frame as f32 > room as f32 - 24.);
        }
        assert_eq!(fitting(96, 0, 39, 604), 48);
    }
}
