//! Lets the window widen in one step.
//!
//! UN-UIT 4.1 first moves the window and then changes its size, and Windows keeps the old picture at
//! the left edge. A window that widens to the left would show its content jump. This joins both changes,
//! holds the picture at the edge that stays, and colors the new part until it is drawn.
//! Remove this file once `WindowExtension` does the same.
use std::cell::Cell;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Shell::*, WindowsAndMessaging::*},
};

#[derive(Clone, Copy, Default)]
struct Plan {
    /// A change of the width is about to come.
    armed: bool,
    /// The move that was held back.
    left: Option<i32>,
    /// The next picture belongs to the right edge.
    right: bool,
    /// Width of the new part, and whether it is at the left.
    fresh: Option<(i32, bool)>,
}
thread_local!(static PLAN: Cell<Plan> = const { Cell::new(Plan { armed: false, left: None, right: false, fresh: None }) });

/// Call on the window's thread before asking for another width.
pub fn arm() {
    PLAN.set(Plan {
        armed: true,
        ..Plan::default()
    });
}
/// Call once on the thread that owns the window. `back` is 0xrrggbb.
pub fn attach(window: isize, back: u32) {
    // SAFETY: the window lives, and `watch` has the wanted form.
    unsafe { SetWindowSubclass(window as HWND, Some(watch), 1, back as usize) };
}

unsafe extern "system" fn watch(
    window: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    back: usize,
) -> LRESULT {
    let mut plan = PLAN.get();
    // SAFETY: Windows passes the structure that belongs to each message.
    unsafe {
        match message {
            WM_WINDOWPOSCHANGING if plan.armed => {
                let to = &mut *(l as *mut WINDOWPOS);
                let (moves, sizes) = (to.flags & SWP_NOMOVE == 0, to.flags & SWP_NOSIZE == 0);
                if moves && !sizes {
                    // The size follows at once.
                    plan.left = Some(to.x);
                    to.flags |= SWP_NOMOVE;
                } else if sizes {
                    if let Some(x) = plan.left.take() {
                        let mut now = RECT::default();
                        GetWindowRect(window, &mut now);
                        (to.x, to.y) = (x, now.top);
                        to.flags &= !SWP_NOMOVE;
                        plan.right = true;
                    }
                    plan.armed = false;
                    plan.fresh = Some((0, plan.right));
                }
                PLAN.set(plan);
            }
            WM_NCCALCSIZE if w != 0 && plan.fresh.is_some() => {
                let old = (*(l as *const NCCALCSIZE_PARAMS)).rgrc[2];
                let result = DefSubclassProc(window, message, w, l);
                let p = &mut *(l as *mut NCCALCSIZE_PARAMS);
                let new = p.rgrc[0];
                let grown = (new.right - new.left) - (old.right - old.left);
                plan.fresh = (grown > 0).then_some((grown, plan.right));
                let right = std::mem::take(&mut plan.right);
                PLAN.set(plan);
                if !right {
                    return result;
                }
                let kept = (new.right - new.left).min(old.right - old.left);
                p.rgrc[1] = RECT {
                    left: new.right - kept,
                    ..new
                };
                p.rgrc[2] = RECT {
                    left: old.right - kept,
                    ..old
                };
                return WVR_VALIDRECTS as LRESULT;
            }
            WM_WINDOWPOSCHANGED => {
                if let Some((wide, left)) = plan.fresh.take()
                    && wide > 0
                {
                    let mut part = RECT::default();
                    GetClientRect(window, &mut part);
                    if left {
                        part.right = wide;
                    } else {
                        part.left = part.right - wide;
                    }
                    let c = back as u32;
                    let brush = CreateSolidBrush((c & 0xff) << 16 | c & 0xff00 | c >> 16);
                    let to = GetDC(window);
                    FillRect(to, &part, brush);
                    ReleaseDC(window, to);
                    DeleteObject(brush);
                }
                PLAN.set(plan);
            }
            _ => {}
        }
        DefSubclassProc(window, message, w, l)
    }
}
