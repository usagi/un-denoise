//! Notification-area icon on its own thread with its own hidden window, so
//! that it does not depend on how the user interface library owns its window.
use crate::{
    fit,
    signin::SignIn,
    words::{Language, say, tr},
};
use std::{
    cell::RefCell,
    mem::size_of,
    ptr::{null, null_mut},
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering::Relaxed},
        mpsc,
    },
    thread,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::{
        LibraryLoader::GetModuleHandleW,
        Threading::{OpenEventW, SYNCHRONIZATION_SYNCHRONIZE},
    },
    UI::{Shell::*, WindowsAndMessaging::*},
};
use windows_sys::core::w;

const EVENT: u32 = WM_APP + 1;
const REFRESH: u32 = WM_APP + 2;
/// Sent by a second launch.
const OPEN: u32 = WM_APP + 3;

/// Distinguished by shape, not only by color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Mark {
    /// Stop square.
    Stopped,
    /// Unobstructed app icon.
    Live,
    /// Slash badge.
    Muted,
    /// Exclamation mark.
    Alert,
}
impl Mark {
    fn tip(self) -> &'static str {
        match self {
            Self::Stopped => tr("U.N. DeNoise　停止中", "U.N. DeNoise – stopped"),
            Self::Live => tr("U.N. DeNoise　声を送信中", "U.N. DeNoise – sending voice"),
            Self::Muted => tr("U.N. DeNoise　ミュート中", "U.N. DeNoise – muted"),
            Self::Alert => tr("U.N. DeNoise　確認が必要", "U.N. DeNoise – needs attention"),
        }
    }
    fn now() -> Self {
        match MARK.load(Relaxed) {
            1 => Self::Live,
            2 => Self::Muted,
            3 => Self::Alert,
            _ => Self::Stopped,
        }
    }
}

pub enum Event {
    Toggle,
    Open,
    Mute(bool),
    Language(Option<Language>),
    Update,
    Quit,
}

static MARK: AtomicU8 = AtomicU8::new(0);
static MUTED: AtomicBool = AtomicBool::new(false);
pub(crate) fn startup() -> Option<&'static SignIn> {
    SIGN_IN.get()
}
static SIGN_IN: OnceLock<SignIn> = OnceLock::new();
/// The choice, not the language in use: 0 follows Windows, then the places in `LANGUAGES`.
static LANGUAGE: AtomicU8 = AtomicU8::new(0);
const LANGUAGES: [Option<Language>; 3] = [None, Some(Language::Japanese), Some(Language::English)];
static OWNER: AtomicIsize = AtomicIsize::new(0);

struct State {
    restarted: u32,
    icon: HICON,
    act: Box<dyn Fn(Event)>,
}
thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn alert(message: &str) {
    let message = wide(message);
    unsafe {
        MessageBoxW(
            null_mut(),
            message.as_ptr(),
            w!("U.N. DeNoise"),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// Adds the choice to start with Windows to the menu.
pub fn offer_sign_in(choice: SignIn) {
    let _ = SIGN_IN.set(choice);
}

/// Tells the icon which language was chosen, after it is in use.
pub fn language(choice: Option<Language>) {
    let at = LANGUAGES.iter().position(|&l| l == choice).unwrap_or(0);
    LANGUAGE.store(at as u8, Relaxed);
    post(REFRESH);
}

/// True if an earlier launch with this name was asked to open its window.
pub fn hand_over(name: &str) -> bool {
    unsafe {
        let other = FindWindowW(wide(name).as_ptr(), null());
        if other.is_null() {
            return false;
        }
        let mut process = 0;
        GetWindowThreadProcessId(other, &mut process);
        AllowSetForegroundWindow(process);
        PostMessageW(other, OPEN, 0, 0) != 0
    }
}

/// Starts the icon. `act` runs on the icon's thread and must not block.
pub fn start(name: &str, act: impl Fn(Event) + Send + 'static) -> std::io::Result<Tray> {
    let name = wide(name);
    let (ready, wait) = mpsc::channel();
    let thread = thread::Builder::new().name("Tray".into()).spawn(move || {
        let window = unsafe { open(&name) };
        OWNER.store(window as isize, Relaxed);
        if window.is_null() {
            let _ = ready.send(Err(std::io::Error::last_os_error()));
            return;
        }
        STATE.set(Some(State {
            restarted: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
            icon: null_mut(),
            act: Box::new(act),
        }));
        // The notification area may start later. TaskbarCreated adds it then.
        notify(window, NIM_ADD);
        let _ = ready.send(Ok(()));
        unsafe {
            let mut m = MSG::default();
            while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        OWNER.store(0, Relaxed);
    })?;
    wait.recv().map_err(std::io::Error::other)??;
    Ok(Tray(Some(thread)))
}

pub struct Tray(Option<thread::JoinHandle<()>>);
impl Drop for Tray {
    fn drop(&mut self) {
        post(WM_CLOSE);
        if let Some(t) = self.0.take() {
            let _ = t.join();
        }
    }
}

fn post(message: u32) {
    let owner = OWNER.load(Relaxed);
    if owner != 0 {
        unsafe {
            PostMessageW(owner as HWND, message, 0, 0);
        }
    }
}

pub fn set(mark: Mark, muted: bool) {
    let changed = MARK.swap(mark as u8, Relaxed) != mark as u8;
    if MUTED.swap(muted, Relaxed) != muted || changed {
        post(REFRESH);
    }
}

unsafe fn open(name: &[u16]) -> HWND {
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(callback),
            hInstance: GetModuleHandleW(null()),
            lpszClassName: name.as_ptr(),
            ..Default::default()
        };
        RegisterClassW(&class);
        // Not a message-only window: those never hear TaskbarCreated.
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            name.as_ptr(),
            null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            class.hInstance,
            null(),
        )
    }
}

fn notify(window: HWND, action: u32) {
    let mark = Mark::now();
    let icon = if action == NIM_DELETE {
        null_mut()
    } else {
        icon(mark, unsafe { GetSystemMetrics(SM_CXSMICON) })
    };
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: EVENT,
        hIcon: icon,
        ..Default::default()
    };
    for (v, c) in data.szTip.iter_mut().zip(mark.tip().encode_utf16()) {
        *v = c;
    }
    unsafe { Shell_NotifyIconW(action, &data) };
    let old = STATE.with_borrow_mut(|s| s.as_mut().map(|s| std::mem::replace(&mut s.icon, icon)));
    if let Some(old) = old.filter(|i| !i.is_null()) {
        unsafe { DestroyIcon(old) };
    }
}

/// Whether UNPM, and not a person, is asking this program to close.
/// It holds an event of this name from just before the request until the answer.
pub fn update_waits() -> bool {
    let name = wide(&format!(
        r"Local\UNPM.CancelClose.v1.{}",
        std::process::id()
    ));
    unsafe {
        let event = OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr());
        !event.is_null() && CloseHandle(event) != 0
    }
}

fn act(event: Event) {
    STATE.with_borrow(|s| {
        if let Some(s) = s {
            (s.act)(event)
        }
    });
}

unsafe extern "system" fn callback(window: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        EVENT => match l as u32 {
            WM_LBUTTONUP => act(Event::Toggle),
            WM_RBUTTONUP => menu(window),
            _ => {}
        },
        OPEN => act(Event::Open),
        REFRESH => notify(window, NIM_MODIFY),
        WM_CLOSE => unsafe {
            notify(window, NIM_DELETE);
            DestroyWindow(window);
        },
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ if m >= 0xc000 && STATE.with_borrow(|s| s.as_ref().is_some_and(|s| s.restarted == m)) => {
            notify(window, NIM_ADD)
        }
        _ => return unsafe { DefWindowProcW(window, m, w, l) },
    }
    0
}

fn menu(window: HWND) {
    let muted = MUTED.load(Relaxed);
    // Read each time, because Task Manager may have changed it.
    let sign_in = SIGN_IN.get().map(|s| (s, s.on()));
    let updates =
        std::env::current_exe().is_ok_and(|p| p.with_file_name("un-packagemanager.exe").is_file());
    let chosen = unsafe {
        let menu = CreatePopupMenu();
        AppendMenuW(menu, MF_STRING, 1, wide(tr("開く", "Open")).as_ptr());
        let check = if muted { MF_CHECKED } else { MF_UNCHECKED };
        AppendMenuW(
            menu,
            MF_STRING | check,
            2,
            wide(tr("ミュート", "Mute")).as_ptr(),
        );
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        if let Some((_, on)) = sign_in {
            let check = if on { MF_CHECKED } else { MF_UNCHECKED };
            AppendMenuW(
                menu,
                MF_STRING | check,
                4,
                wide(tr("サインインした時に始める", "Start at sign-in")).as_ptr(),
            );
        }
        let languages = CreatePopupMenu();
        // Each language in its own words, for those who cannot read the current one.
        let names = [
            tr("Windows に合わせる", "Same as Windows"),
            "日本語",
            "English",
        ];
        for (i, name) in names.into_iter().enumerate() {
            let check = if LANGUAGE.load(Relaxed) as usize == i {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
            AppendMenuW(languages, MF_STRING | check, 10 + i, wide(name).as_ptr());
        }
        AppendMenuW(menu, MF_POPUP, languages as usize, w!("言語 / Language"));
        if updates {
            AppendMenuW(
                menu,
                MF_STRING,
                5,
                wide(tr("更新を確かめる", "Check for updates")).as_ptr(),
            );
        }
        AppendMenuW(
            menu,
            MF_STRING,
            3,
            wide(tr("終了（音も止まる）", "Quit (stops the sound too)")).as_ptr(),
        );
        SetMenuDefaultItem(menu, 1, 0);
        let mut p = POINT::default();
        GetCursorPos(&mut p);
        // Without this the menu stays open after a click elsewhere.
        SetForegroundWindow(window);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
        let chosen = TrackPopupMenu(menu, flags, p.x, p.y, 0, window, null());
        DestroyMenu(menu);
        chosen
    };
    match chosen {
        1 => act(Event::Open),
        2 => act(Event::Mute(!muted)),
        3 => act(Event::Quit),
        4 => {
            if let Some((s, on)) = sign_in
                && let Err(e) = s.set(!on)
            {
                // A message box here would stop the icon while it is open.
                let text = say!(
                    "Windows への登録を変えられない。{e}",
                    "Windows did not accept the change. {e}"
                );
                thread::spawn(move || alert(&text));
            }
        }
        5 => act(Event::Update),
        10..=12 => act(Event::Language(LANGUAGES[chosen as usize - 10])),
        _ => {}
    }
}

/// Same executable resource as the caption, with a status badge when needed.
fn icon(mark: Mark, size: i32) -> HICON {
    unsafe {
        let n = size.max(16);
        let pixels = picture(mark, n as usize);
        let mask = vec![0u8; (n as usize).div_ceil(16) * 2 * n as usize];
        let bits = CreateBitmap(n, n, 1, 32, pixels.as_ptr().cast());
        let mask = CreateBitmap(n, n, 1, 1, mask.as_ptr().cast());
        let icon = CreateIconIndirect(&ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: bits,
        });
        DeleteObject(bits);
        DeleteObject(mask);
        icon
    }
}
fn picture(mark: Mark, n: usize) -> Vec<u32> {
    let mut pixels = vec![0u32; n * n];
    // Use the same Windows size selection and alpha blending as the title bar.
    unsafe {
        let size = n as i32;
        let app = LoadImageW(
            GetModuleHandleW(null()),
            1 as _,
            IMAGE_ICON,
            size,
            size,
            LR_SHARED,
        );
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as _,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut data = null_mut();
        let dc = CreateCompatibleDC(null_mut());
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut data, null_mut(), 0);
        if !bitmap.is_null() && !dc.is_null() && !app.is_null() {
            let old = SelectObject(dc, bitmap);
            std::ptr::write_bytes(data.cast::<u32>(), 0, pixels.len());
            DrawIconEx(dc, 0, 0, app, size, size, 0, null_mut(), DI_NORMAL);
            GdiFlush();
            std::ptr::copy_nonoverlapping(data.cast::<u32>(), pixels.as_mut_ptr(), pixels.len());
            SelectObject(dc, old);
        }
        DeleteObject(bitmap);
        DeleteDC(dc);
    }
    if mark == Mark::Live {
        return pixels;
    }
    for (i, pixel) in pixels.iter_mut().enumerate() {
        let coord = |v: usize| ((v as f32 + 0.5) / n as f32 - 0.75) * 4.0;
        let (x, y) = (coord(i % n), coord(i / n));
        if x * x + y * y > 1.0 {
            continue;
        }
        *pixel = match mark {
            Mark::Stopped if x.abs() < 0.5 && y.abs() < 0.5 => 0xffdce6ff,
            Mark::Muted if (x + y).abs() < 0.32 && (x - y).abs() < 1.1 => 0xffffcf39,
            Mark::Alert
                if x.abs() < 0.22 && ((-0.8..0.25).contains(&y) || (0.38..0.82).contains(&y)) =>
            {
                0xffff8fa8
            }
            _ => 0xff080e20,
        };
    }
    pixels
}

/// A title bar in the colors of the window, and the icon of the program.
/// Call on the thread that owns the window, before it is first shown.
pub fn dress(window: isize, back: u32, text: u32) {
    let bgr = |c: u32| (c & 0xff) << 16 | c & 0xff00 | c >> 16;
    let dark = 1u32;
    unsafe {
        let window = window as HWND;
        // Colors are unsupported before Windows 11, which leaves a plain dark bar.
        for (what, value) in [
            (DWMWA_USE_IMMERSIVE_DARK_MODE, dark),
            (DWMWA_CAPTION_COLOR, bgr(back)),
            (DWMWA_TEXT_COLOR, bgr(text)),
        ] {
            DwmSetWindowAttribute(window, what as u32, (&raw const value).cast(), 4);
        }
        for (kind, size) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
            // The program's own icon, drawn for this size. Windows frees shared ones.
            let size = GetSystemMetrics(size);
            let program = GetModuleHandleW(null());
            let icon = LoadImageW(program, 1 as _, IMAGE_ICON, size, size, LR_SHARED);
            SendMessageW(window, WM_SETICON, kind as WPARAM, icon as LPARAM);
        }
    }
}

/// How many of five points of the window can be seen, 0 to 5.
pub fn seen(window: isize) -> usize {
    unsafe {
        let window = window as HWND;
        let mut r = RECT::default();
        if IsWindowVisible(window) == 0 || GetWindowRect(window, &mut r) == 0 {
            return 0;
        }
        let at = |x: i32, y: i32| POINT {
            x: r.left + (r.right - r.left) * x / 8,
            y: r.top + (r.bottom - r.top) * y / 8,
        };
        [at(4, 4), at(1, 1), at(7, 1), at(1, 7), at(7, 7)]
            .into_iter()
            .filter(|&p| GetAncestor(WindowFromPoint(p), GA_ROOT) == window)
            .count()
    }
}

/// Where the person left the window, unless that screen is gone.
pub fn home(window: isize) -> (i32, i32) {
    static PLACED: AtomicBool = AtomicBool::new(false);
    fit::check(window);
    let mut r = RECT::default();
    let known = unsafe {
        GetWindowRect(window as HWND, &mut r) != 0
            && !MonitorFromRect(&r, MONITOR_DEFAULTTONULL).is_null()
    };
    if PLACED.swap(true, Relaxed) && known {
        (r.left, r.top)
    } else {
        place(window)
    }
}

/// Top-left corner beside the notification area.
fn place(window: isize) -> (i32, i32) {
    const GAP: i32 = 8;
    unsafe {
        let mut size = RECT::default();
        GetWindowRect(window as HWND, &mut size);
        let (w, h) = (size.right - size.left, size.bottom - size.top);
        let id = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: OWNER.load(Relaxed) as HWND,
            uID: 1,
            ..Default::default()
        };
        let mut icon = RECT::default();
        let known = Shell_NotifyIconGetRect(&id, &mut icon) >= 0;
        let monitor = MonitorFromRect(&icon, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &mut info);
        let (work, all) = (info.rcWork, info.rcMonitor);
        let center = if known {
            (icon.left + icon.right) / 2
        } else {
            work.right
        };
        let right = (work.right - w - GAP).max(work.left);
        let x = (center - w / 2).clamp(work.left, right);
        let low = !known || (icon.top + icon.bottom) > all.top + all.bottom;
        let y = if low {
            work.bottom - h - GAP
        } else {
            work.top + GAP
        };
        (x, y.max(work.top))
    }
}

/// The Windows setting that turns animations off.
pub fn motion_allowed() -> bool {
    let mut on: i32 = 1;
    unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut on).cast(), 0);
    }
    on != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Threading::CreateEventW;

    #[test]
    fn a_waiting_update_is_told_from_a_person() {
        assert!(!update_waits());
        let name = wide(&format!(
            r"Local\UNPM.CancelClose.v1.{}",
            std::process::id()
        ));
        let event = unsafe { CreateEventW(null(), 1, 0, name.as_ptr()) };
        assert!(update_waits());
        unsafe { CloseHandle(event) };
        assert!(!update_waits());
    }

    #[test]
    fn marks_differ_in_shape_and_have_clear_corners() {
        let marks = [Mark::Stopped, Mark::Live, Mark::Muted, Mark::Alert];
        for n in [16, 20, 24, 32, 40, 48] {
            let live = picture(Mark::Live, n);
            // The voice trace must survive even at small caption sizes.
            assert!(
                live.iter()
                    .any(|p| (p & 255) > 190 && (p >> 8 & 255) > 160 && (p >> 16 & 255) < 155)
            );
            for m in marks {
                let icon = picture(m, n);
                assert_eq!(&icon[..n * n / 2], &live[..n * n / 2]);
            }
            // Compare brightness only, as without color vision.
            let gray = |m| -> Vec<bool> {
                picture(m, n)
                    .iter()
                    .map(|p| (p >> 16 & 255) + (p >> 8 & 255) + (p & 255) > 300)
                    .collect()
            };
            for (i, a) in marks.iter().enumerate() {
                assert_eq!(picture(*a, n)[0] >> 24, 0);
                for b in &marks[..i] {
                    let (p, q) = (gray(*a), gray(*b));
                    let differ = p.iter().zip(&q).filter(|(x, y)| x != y).count();
                    assert!(differ > n * n / 40, "{a:?} {b:?}");
                }
            }
        }
    }
}
