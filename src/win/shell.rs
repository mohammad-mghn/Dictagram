//! The Windows side of the program: message windows, the tray icon, timers, hot keys, dialogs.
//! Everything the app does to a window goes through here, so another system can offer the same.
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::sys::{self, wide};
use crate::{Menu, NEWS, TOGGLE, UPDATE_NOTICE, canvas, mark, update, with, APP, after};

/// A window of ours.
pub type Win = HWND;

const WM_ENGINE: u32 = WM_APP + 1;
const WM_TRAY: u32 = WM_APP + 2;
const WM_SHOW: u32 = WM_APP + 3;
/// The talk key was pressed or let go (see sys::post).
pub const CTRL: u32 = WM_APP + 4;
/// The words went to a text box, or none was found.
pub const FIELD: u32 = WM_APP + 5;
const WM_CTRL: u32 = CTRL;
const WM_FIELD: u32 = FIELD;
/// The timer that brings back news that found the window busy.
const RETRY: usize = 90;
/// Explorer sends this when it restarts, and the tray icon has to come back.
static TASKBAR: AtomicU32 = AtomicU32::new(0);

/// The screen a window or a point is on: its scale (1.0 at 96 dpi) and its work area (left, top,
/// right, bottom).
pub struct Screen {
    pub scale: f32,
    pub work: (i32, i32, i32, i32),
}

fn scale_of(monitor: HMONITOR) -> f32 {
    let (mut x, mut y) = (96u32, 96u32);
    unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
    x as f32 / 96.0
}

fn screen(monitor: HMONITOR) -> Screen {
    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<MONITORINFO>() as u32;
    unsafe { GetMonitorInfoW(monitor, &mut info) };
    let r = info.rcWork;
    Screen { scale: scale_of(monitor), work: (r.left, r.top, r.right, r.bottom) }
}

/// The screen that holds most of the window.
pub fn screen_of(window: Win) -> Screen {
    screen(unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) })
}

/// The screen nearest the point.
pub fn screen_at(x: i32, y: i32) -> Screen {
    screen(unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) })
}

pub fn timer(window: Win, id: usize, ms: u32) {
    unsafe { SetTimer(window, id, ms, None) };
}

pub fn kill_timer(window: Win, id: usize) {
    unsafe { KillTimer(window, id) };
}

/// Shows a floating window without taking the keyboard.
pub fn show(window: Win) {
    unsafe { ShowWindow(window, SW_SHOWNOACTIVATE) };
}

pub fn hide(window: Win) {
    unsafe { ShowWindow(window, SW_HIDE) };
}

/// Brings the settings window forward, with the keyboard.
pub fn show_normal(window: Win) {
    unsafe {
        ShowWindow(window, SW_SHOWNORMAL);
        SetForegroundWindow(window);
    }
}

pub fn visible(window: Win) -> bool {
    unsafe { IsWindowVisible(window) != 0 }
}

/// Shown, and not minimised.
pub fn on_screen(window: Win) -> bool {
    unsafe { IsIconic(window) == 0 && IsWindowVisible(window) != 0 }
}

pub fn is_window(window: Win) -> bool {
    unsafe { IsWindow(window) != 0 }
}

/// The window that has the keyboard; null when none has.
pub fn front() -> Win {
    unsafe { GetForegroundWindow() }
}

pub fn focus(window: Win) {
    unsafe { SetForegroundWindow(window) };
}

/// A system-wide key. `mods` are MOD_ bits of config.rs; a held key does not repeat it.
pub fn hotkey(window: Win, id: i32, mods: u32, vk: u32) -> bool {
    unsafe { RegisterHotKey(window, id, mods | MOD_NOREPEAT, vk) != 0 }
}

pub fn unhotkey(window: Win, id: i32) {
    unsafe { UnregisterHotKey(window, id) };
}

/// Waits until what was drawn has reached the screen.
pub fn flush() {
    unsafe { DwmFlush() };
}

/// Leaves the window out of screen captures, so the picture behind it can be taken. False when
/// that cannot be done.
pub fn exclude_from_capture(window: Win, on: bool) -> bool {
    unsafe { SetWindowDisplayAffinity(window, if on { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE }) != 0 }
}

/// Where the pointer is, on the screen.
pub fn cursor() -> (i32, i32) {
    let mut at = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut at) };
    (at.x, at.y)
}

/// The window's place on the screen: left, top, right, bottom.
pub fn bounds(window: Win) -> (i32, i32, i32, i32) {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { GetWindowRect(window, &mut r) };
    (r.left, r.top, r.right, r.bottom)
}

/// The size of the part of the window that holds the drawing.
pub fn client(window: Win) -> (i32, i32) {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { GetClientRect(window, &mut r) };
    (r.right, r.bottom)
}

/// A mouse button is down (left or right).
pub fn mouse_down() -> bool {
    [VK_LBUTTON, VK_RBUTTON].iter().any(|&k| unsafe { GetAsyncKeyState(k as i32) } < 0)
}

/// A key, by virtual key code, is down.
pub fn key_down(vk: u16) -> bool {
    unsafe { GetKeyState(vk as i32) < 0 }
}

/// Milliseconds since the system started, the same clock the talk key's presses carry.
pub fn ticks() -> u32 {
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount() }
}

/// The settings window's own buttons: 0 minimise, 1 maximise or restore, 2 close.
pub fn window_button(window: Win, n: u8) {
    unsafe {
        if n == 2 {
            PostMessageW(window, WM_CLOSE, 0, 0);
        } else {
            ShowWindow(window, if n == 0 { 6 } else if IsZoomed(window) != 0 { 9 } else { 3 });
        }
    }
}

/// Opens a file, a folder or an address the way the system would.
pub fn open(path: &std::path::Path) {
    #[cfg(feature = "uitest")]
    return sys::probe("opened.txt", &path.to_string_lossy());
    let p = wide(&path.to_string_lossy());
    unsafe { ShellExecuteW(null_mut(), wide("open").as_ptr(), p.as_ptr(), null(), null(), SW_SHOWNORMAL) };
}

/// Tells the main window that the engine or a download has news. False when it could not be posted.
pub fn wake(window: Win) -> bool {
    unsafe { PostMessageW(window, WM_ENGINE, 0, 0) != 0 }
}

/// The tray icon is taken away and the program ends.
pub fn quit(window: Win) {
    unsafe {
        Shell_NotifyIconW(NIM_DELETE, &tray_data(window));
        PostQuitMessage(0);
    }
}

/// The tray icon again, for a new state of the update.
pub fn tray_refresh(window: Win) {
    set_tray(window, NIM_MODIFY);
}

/// A note beside the tray icon.
pub fn balloon(window: Win, text: &str) {
    let mut n = tray_data(window);
    n.uFlags = NIF_INFO;
    for (to, from) in n.szInfo.iter_mut().zip(text.encode_utf16().take(255)) {
        *to = from;
    }
    for (to, from) in n.szInfoTitle.iter_mut().zip("Dictagram".encode_utf16()) {
        *to = from;
    }
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &n) };
}

fn tray_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut n: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    n.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = hwnd;
    n.uID = 1;
    n
}

fn add_tray(hwnd: HWND) {
    set_tray(hwnd, NIM_ADD);
}

/// The tray icon, with a red dot and a telling tooltip while a new version waits.
fn set_tray(hwnd: HWND, action: u32) {
    let news = update::waiting();
    let mut tray = tray_data(hwnd);
    tray.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    tray.uCallbackMessage = WM_TRAY;
    // the small size, drawn for it, not the big one scaled down
    unsafe {
        let side = GetSystemMetrics(SM_CXSMICON);
        tray.hIcon = if news.is_some() {
            let mut pix = mark::draw(side as u32);
            let n = side as f32;
            canvas::disc(&mut pix, n * 0.72, n * 0.28, n * 0.28, [255, 255, 255, 255]);
            canvas::disc(&mut pix, n * 0.72, n * 0.28, n * 0.21, [255, 69, 58, 255]);
            sys::icon_from(&pix)
        } else {
            LoadImageW(GetModuleHandleW(null()), 1 as *const u16, IMAGE_ICON, side, side, 0) as HICON
        };
    }
    let tip = match &news {
        Some((version, true)) => format!("Dictagram: version {version} is ready to install"),
        Some((version, false)) => format!("Dictagram: version {version} is available"),
        None => "Dictagram".into(),
    };
    for (to, from) in tray.szTip.iter_mut().zip(tip.encode_utf16().take(127)) {
        *to = from;
    }
    unsafe {
        Shell_NotifyIconW(action, &tray);
        // the taskbar keeps its own copy
        DestroyIcon(tray.hIcon);
    }
}

/// What a file dialog offers.
#[derive(Clone, Copy)]
pub enum Filter {
    Media,
    Models,
}

const MEDIA_TYPES: &str = "Video and audio\0*.mp4;*.mkv;*.mov;*.webm;*.avi;*.m4v;*.wmv;*.flv;*.ts;*.mpg;*.mpeg;*.3gp;*.wav;*.mp3;*.m4a;*.aac;*.flac;*.ogg;*.oga;*.opus\0All files\0*.*\0";
const MODEL_TYPES: &str = "Model files\0*.gz;*.tzf\0All files\0*.*\0";

/// Asks where to write a text file.
pub fn save_as(owner: HWND, name: &str) -> Option<PathBuf> {
    #[cfg(feature = "uitest")]
    return sys::picked().into_iter().next();
    let (filter, extension) = (wide("Text file\0*.txt\0"), wide("txt"));
    let mut buf = vec![0u16; 1024];
    for (to, from) in buf.iter_mut().zip(name.encode_utf16()) {
        *to = from;
    }
    let mut o: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    o.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    o.hwndOwner = owner;
    o.lpstrFilter = filter.as_ptr();
    o.lpstrDefExt = extension.as_ptr();
    o.lpstrFile = buf.as_mut_ptr();
    o.nMaxFile = buf.len() as u32;
    o.Flags = OFN_OVERWRITEPROMPT | OFN_NOCHANGEDIR;
    if unsafe { GetSaveFileNameW(&mut o) } == 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(0);
    Some(String::from_utf16_lossy(&buf[..end]).into())
}

pub fn pick_file(owner: HWND, filter: Filter) -> Option<PathBuf> {
    pick_files(owner, filter, false).into_iter().next()
}

pub fn pick_files(owner: HWND, filter: Filter, many: bool) -> Vec<PathBuf> {
    #[cfg(feature = "uitest")]
    return sys::picked();
    let filter = wide(match filter {
        Filter::Media => MEDIA_TYPES,
        Filter::Models => MODEL_TYPES,
    });
    let mut buf = vec![0u16; 32 * 1024];
    let mut o: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    o.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    o.hwndOwner = owner;
    o.lpstrFilter = filter.as_ptr();
    o.lpstrFile = buf.as_mut_ptr();
    o.nMaxFile = buf.len() as u32;
    o.Flags = OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR;
    if many {
        o.Flags |= OFN_ALLOWMULTISELECT | OFN_EXPLORER;
    }
    if unsafe { GetOpenFileNameW(&mut o) } == 0 {
        return Vec::new();
    }
    // one file: its path. Several: the folder, then each name, then an empty one.
    let parts: Vec<String> = buf.split(|&c| c == 0).take_while(|p| !p.is_empty()).map(String::from_utf16_lossy).collect();
    match parts.split_first() {
        Some((dir, names)) if !names.is_empty() => names.iter().map(|n| PathBuf::from(dir).join(n)).collect(),
        Some((one, _)) => vec![one.into()],
        None => Vec::new(),
    }
}


pub(crate) fn point(lp: LPARAM) -> (f32, f32) {
    ((lp & 0xffff) as i16 as f32, ((lp >> 16) & 0xffff) as i16 as f32)
}

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let next = match msg {
        WM_HOTKEY => with(|a| {
            match wp as i32 {
                TOGGLE if a.visible && !a.finishing => a.finish(),
                TOGGLE => a.start(),
                _ if a.menu_open => a.close_menu(),
                _ => a.cancel(),
            }
            None
        }),
        WM_CTRL => with(|a| {
            if wp == 6 {
                a.talk_captured(lp as u32);
            } else {
                a.ctrl(wp, lp as u32);
            }
            None
        }),
        WM_FIELD | WM_ENGINE => {
            if msg == WM_ENGINE {
                NEWS.store(false, Ordering::SeqCst);
            }
            if APP.with(|a| a.try_borrow_mut().is_err()) {
                unsafe { SetTimer(hwnd, RETRY, 100, None) };
            }
            with(|a| {
                if msg == WM_ENGINE { a.update() } else { a.place() }
                None
            })
        }
        WM_TIMER => with(|a| {
            match wp {
                RETRY => {
                    unsafe { KillTimer(a.main, RETRY) };
                    a.update();
                    a.place();
                }
                1 if a.visible => {
                    a.follow();
                    a.auto_stop();
                    a.check_mic();
                    a.paint();
                }
                2 => a.hide(),
                3 => {
                    unsafe { KillTimer(a.main, 3) };
                    if a.tap {
                        a.cancel(); // a single short tap: nothing was meant
                    }
                }
                4 => {
                    unsafe { KillTimer(a.main, 4) };
                    if !a.visible {
                        unsafe { ShowWindow(a.main, SW_HIDE) };
                    }
                }
                5 => a.watch_menu(),
                _ => {}
            }
            None
        }),
        WM_LBUTTONUP => with(|a| a.click(point(lp).0, point(lp).1)),
        WM_TRAY if lp as u32 == WM_RBUTTONUP => with(|a| {
            let mut at = POINT { x: 0, y: 0 };
            unsafe { GetCursorPos(&mut at) };
            a.open_menu(Menu::Tray, at.x, at.y + (14.0 * a.s) as i32);
            None
        }),
        WM_TRAY if lp as u32 == NIN_BALLOONUSERCLICK && UPDATE_NOTICE.load(Ordering::SeqCst) => with(|a| {
            a.open_about();
            None
        }),
        WM_TRAY if lp as u32 == WM_LBUTTONUP => with(|a| {
            a.show_page();
            None
        }),
        WM_SHOW => with(|a| {
            a.show_page();
            None
        }),
        // another program asks us to quit: the installer, before it replaces the file
        WM_CLOSE => {
            with(|a| {
                a.keep_edits();
                None
            });
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT, // never steal the focus from where you type
        // Windows is shutting down or signing out
        WM_ENDSESSION if wp != 0 => with(|a| {
            a.keep_edits();
            None
        }),
        _ if msg != 0 && msg == TASKBAR.load(Ordering::Relaxed) => {
            add_tray(hwnd);
            None
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    };
    if let Some(n) = next {
        after(n);
    }
    0
}

unsafe extern "system" fn popup_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let next = match msg {
        WM_LBUTTONUP => with(|a| a.click_menu(point(lp).0, point(lp).1)),
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    };
    if let Some(n) = next {
        after(n);
    }
    0
}


/// Opens the windows, starts the program and runs it until it is told to end.
pub fn run() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let (class, page_class, popup_class) = (wide("DictagramMain"), wide("DictagramSettings"), wide("DictagramMenu"));
        CreateMutexW(null(), 0, wide(&format!("Local\\{}", sys::APP)).as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let running = FindWindowW(class.as_ptr(), null());
            if !running.is_null() {
                PostMessageW(running, WM_SHOW, 0, 0);
            }
            return;
        }
        sys::heal_autostart(sys::Config::load().autostart);
        let instance = GetModuleHandleW(null());
        let icon = LoadIconW(instance, 1 as *const u16);
        for (name, proc) in [(&class, main_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT), (&page_class, crate::page::win::page_proc), (&popup_class, popup_proc)] {
            let mut w: WNDCLASSW = std::mem::zeroed();
            w.lpfnWndProc = Some(proc);
            w.hInstance = instance;
            w.hIcon = icon;
            w.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
            w.lpszClassName = name.as_ptr();
            RegisterClassW(&w);
        }
        let floating = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let main = CreateWindowExW(floating, class.as_ptr(), wide("Dictagram").as_ptr(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), instance, null());
        let popup = CreateWindowExW(floating, popup_class.as_ptr(), wide("Dictagram menu").as_ptr(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), instance, null());
        let (page, glass, s) = crate::page::win::create(&page_class, instance);

        TASKBAR.store(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()), Ordering::Relaxed);
        add_tray(main);

        crate::launch(main, page, popup, glass, s);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Shell_NotifyIconW(NIM_DELETE, &tray_data(main));
    }
}