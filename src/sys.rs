//! Settings, clipboard, auto-paste, start with Windows.

pub use crate::config::{APP, Config, data_dir, how_to, installed, languages, phrases, talk_label, talk_name, talk_vk, trouble, updated_from, words_file};
#[cfg(feature = "uitest")]
pub use crate::config::{note, picked, probe};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering::Relaxed};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}



/// A drawn picture as a Windows icon; the caller destroys it.
pub fn icon_from(pix: &tiny_skia::Pixmap) -> windows_sys::Win32::UI::WindowsAndMessaging::HICON {
    use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, ICONINFO};
    let (w, h) = (pix.width() as i32, pix.height() as i32);
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for p in pix.pixels() {
        let c = p.demultiply();
        bgra.extend([c.blue(), c.green(), c.red(), c.alpha()]);
    }
    let zeros = vec![0u8; ((w + 15) / 16 * 2 * h) as usize];
    unsafe {
        let color = CreateBitmap(w, h, 1, 32, bgra.as_ptr().cast());
        let mask = CreateBitmap(w, h, 1, 1, zeros.as_ptr().cast());
        let icon = CreateIconIndirect(&ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color });
        DeleteObject(color as _);
        DeleteObject(mask as _);
        icon
    }
}






fn set_clipboard_once(owner: HWND, text: &str) -> bool {
    let w = wide(text);
    unsafe {
        if OpenClipboard(owner) == 0 {
            return false;
        }
        EmptyClipboard();
        let mem = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
        let mut ok = false;
        if !mem.is_null() {
            let p = GlobalLock(mem) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                GlobalUnlock(mem);
                ok = !SetClipboardData(13, mem as _).is_null(); // CF_UNICODETEXT
            }
        }
        CloseClipboard();
        ok
    }
}

/// Another program may hold the clipboard for a moment, so try a few times.
fn set_clipboard(owner: HWND, text: &str) -> bool {
    #[cfg(feature = "uitest")]
    return { let _ = owner; probe("clipboard.txt", text); note("delivered.txt", &format!("[{}]\n", text.replace('\n', "|"))); true };
    (0..8).any(|attempt| {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        set_clipboard_once(owner, text)
    })
}

fn key(vk: u16, up: bool) {
    #[cfg(feature = "uitest")]
    if true {
        return note("keys.txt", &format!("{vk}{} ", if up { '-' } else { '+' }));
    }
    // the scan code a real keyboard would send: some web views drop keys that come without one
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
    // End, the arrows, the Windows keys and the right-hand Ctrl and Alt are "extended" keys
    let extended = matches!(vk, 0x21..=0x28 | 0x2D | 0x2E | 0x5B | 0x5C | 0xA3 | 0xA5);
    let flags = if up { KEYEVENTF_KEYUP } else { 0 } | if extended { KEYEVENTF_EXTENDEDKEY } else { 0 };
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    };
    unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) };
}

/// Ctrl + End: after a click put the keyboard in a box, new words go after the old ones.
pub fn caret_to_end() {
    const VK_END: u16 = 0x23;
    key(VK_CONTROL, false);
    key(VK_END, false);
    key(VK_END, true);
    key(VK_CONTROL, true);
}

/// Windows silently drops keys a normal program types into one that runs as administrator.
pub fn out_of_reach(window: HWND) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

    // None: Windows would not even let us look, which is how it treats an elevated program
    let elevated = |process: HANDLE| unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut info = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut size = 0;
        let ok = GetTokenInformation(token, TokenElevation, (&raw mut info).cast(), size_of::<TOKEN_ELEVATION>() as u32, &mut size);
        CloseHandle(token);
        (ok != 0).then_some(info.TokenIsElevated != 0)
    };
    unsafe {
        if elevated(GetCurrentProcess()) == Some(true) {
            return false;
        }
        let mut id = 0;
        GetWindowThreadProcessId(window, &mut id);
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
        if process.is_null() {
            return false;
        }
        let state = elevated(process);
        CloseHandle(process);
        state != Some(false)
    }
}

/// Puts the text on the clipboard and, if asked, types Ctrl+V into the window that has the focus.
pub fn deliver(owner: HWND, text: &str, paste: bool, enter: bool) -> bool {
    if !set_clipboard(owner, text) {
        return false;
    }
    if paste {
        // keys of the shortcut that are still held would turn Ctrl+V into something else
        for vk in [VK_LSHIFT, VK_RSHIFT, VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN, VK_LCONTROL, VK_RCONTROL] {
            if unsafe { GetAsyncKeyState(vk as i32) } < 0 {
                key(vk, true);
            }
        }
        key(VK_CONTROL, false);
        key(0x56, false);
        std::thread::sleep(std::time::Duration::from_millis(12));
        key(0x56, true);
        key(VK_CONTROL, true);
        if enter {
            std::thread::sleep(std::time::Duration::from_millis(120));
            key(VK_RETURN, false);
            key(VK_RETURN, true);
        }
    }
    true
}





static BUSY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// While one of these is alive the screen stays on, the PC stays awake and no screen saver starts.
pub struct Awake;

impl Default for Awake {
    fn default() -> Awake {
        BUSY.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        keeper().unpark();
        Awake
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        BUSY.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        keeper().unpark();
    }
}

/// The one thread that holds the request: Windows ties it to the thread that made it.
fn keeper() -> &'static std::thread::Thread {
    use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
    static KEEPER: std::sync::OnceLock<std::thread::JoinHandle<()>> = std::sync::OnceLock::new();
    KEEPER.get_or_init(|| std::thread::spawn(|| {
        let mut held = false;
        loop {
            let busy = BUSY.load(std::sync::atomic::Ordering::SeqCst) > 0;
            if busy != held {
                held = busy;
                unsafe { SetThreadExecutionState(if busy { ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED } else { ES_CONTINUOUS }) };
                #[cfg(feature = "uitest")]
                note("awake.txt", if busy { "on " } else { "off " });
            }
            if busy {
                nudge();
                std::thread::park_timeout(std::time::Duration::from_secs(30));
            } else {
                std::thread::park();
            }
        }
    })).thread()
}

/// A mouse move of no distance: the pointer stays put, and the screen saver's idle clock starts over.
fn nudge() {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT};
    if cfg!(feature = "uitest") {
        return;
    }
    let input = INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: 0, dwFlags: MOUSEEVENTF_MOVE, time: 0, dwExtraInfo: 0 } } };
    unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) };
}

const APPROVED: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";

/// True when Task Manager's Startup page has switched us off.
pub fn autostart_blocked() -> bool {
    use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_BINARY};
    let (mut data, mut len) = ([0u8; 12], 12u32);
    let read = unsafe { RegGetValueW(HKEY_CURRENT_USER, wide(APPROVED).as_ptr(), wide(APP).as_ptr(), RRF_RT_REG_BINARY, std::ptr::null_mut(), data.as_mut_ptr() as _, &mut len) };
    read == 0 && data[0] & 1 == 1
}

/// Writes the startup entry again when the switch is on: the program may have moved, or the entry been cleared.
pub fn heal_autostart(wanted: bool) {
    if wanted && !autostart_blocked() {
        set_autostart(true);
    }
}

pub fn set_autostart(on: bool) {
    let sub = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let name = wide(APP);
    unsafe {
        if on {
            // switching it on here also lifts a Task Manager block
            RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(APPROVED).as_ptr(), name.as_ptr());
            let exe = std::env::current_exe().unwrap_or_default();
            let cmd = wide(&format!("\"{}\"", exe.display()));
            RegSetKeyValueW(HKEY_CURRENT_USER, sub.as_ptr(), name.as_ptr(), REG_SZ, cmd.as_ptr() as _, (cmd.len() * 2) as u32);
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, sub.as_ptr(), name.as_ptr());
        }
    }
}

static TARGET: AtomicIsize = AtomicIsize::new(0);
static ID: AtomicI32 = AtomicI32::new(0);
static HELD: AtomicBool = AtomicBool::new(false);

static TOUCHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static PASTED: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// True when the last paste went into `window` and nothing was typed or clicked since.
pub fn follows_on(window: HWND) -> bool {
    !TOUCHED.load(Relaxed) && PASTED.load(Relaxed) == window as isize
}

pub fn pasted(window: HWND) {
    PASTED.store(window as isize, Relaxed);
    TOUCHED.store(false, Relaxed);
}

/// Puts a floating window in front of every other one, without taking the keyboard. Showing it
/// is not enough: it would come back behind any window that went on top since.
pub fn raise(hwnd: HWND) {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    unsafe { SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW) };
}


/// How often the hooks are put back.
const HOOK_EVERY: u32 = if cfg!(feature = "uitest") { 2_000 } else { 10_000 };

/// A new hook first, the old one off after: at no moment is the key unwatched.
unsafe fn renew(hook: &mut windows_sys::Win32::UI::WindowsAndMessaging::HHOOK, kind: i32, proc: unsafe extern "system" fn(i32, usize, isize) -> isize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let fresh = unsafe { SetWindowsHookExW(kind, Some(proc), null_mut(), 0) };
    if fresh.is_null() {
        return trouble("the keyboard or mouse hook could not be put back");
    }
    unsafe { UnhookWindowsHookEx(std::mem::replace(hook, fresh)) };
    #[cfg(feature = "uitest")]
    note("hooks.txt", "ok ");
}

/// Sends the talk key to the window: 1 press, 0 release, 2 used in a shortcut, 3 pressed with
/// Shift down, 4 keep it open (hands-free), 5 used with the mouse; each with when it happened
/// (milliseconds since Windows started). 6 is a key taken for the settings, with which one.
fn post(what: usize, with: u32) {
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(TARGET.load(Relaxed) as HWND, ID.load(Relaxed) as u32, what, with as isize) };
}

/// Right Ctrl let go where no hook hears it (the lock screen, a permission prompt, an
/// administrator's window): Windows knows the key is up, so the release is sent now.
fn lost_release() {
    if TALK.load(Relaxed) == 0xA3 && unsafe { GetAsyncKeyState(0xA3) } >= 0 && HELD.swap(false, Relaxed) {
        post(0, unsafe { GetTickCount() });
        trouble("a release of the talk key never arrived");
    }
}

/// Both hooks live on a thread of their own, so no key or click ever waits for drawing, and
/// Windows never drops the talk key for answering late. Clicks elsewhere may move the caret.
fn watch_input() {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
    std::thread::spawn(|| unsafe {
        // ahead of the recognizer, which fills every core: Windows drops a hook that answers late
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let mut keys = SetWindowsHookExW(WH_KEYBOARD_LL, Some(right_ctrl), null_mut(), 0);
        let mut mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(clicked), null_mut(), 0);
        // and it drops one without saying so (a busy or paged-out PC, after sleep), so both are
        // put back every few seconds
        SetTimer(null_mut(), 0, HOOK_EVERY, None);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_TIMER {
                renew(&mut keys, WH_KEYBOARD_LL, right_ctrl);
                renew(&mut mouse, WH_MOUSE_LL, clicked);
                lost_release();
            }
        }
    });
}

unsafe extern "system" fn clicked(code: i32, wp: usize, lp: isize) -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    if code < 0 {
        return unsafe { CallNextHookEx(null_mut(), code, wp, lp) };
    }
    let click = unsafe { &*(lp as *const MSLLHOOKSTRUCT) };
    let message = wp as u32;
    let button = matches!(message, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN);
    if click.dwExtraInfo != crate::field::OWN_CLICK {
        // the two side buttons can be the talk key
        if matches!(message, WM_XBUTTONDOWN | WM_XBUTTONUP) {
            let vk = if click.mouseData >> 16 == 1 { 0x05 } else { 0x06 };
            let down = message == WM_XBUTTONDOWN;
            if captured(vk, down) {
                return 1;
            }
            if TALK.load(Relaxed) == vk {
                if down {
                    // a button does not repeat: one already down means its release was lost
                    if HELD.swap(true, Relaxed) {
                        post(0, click.time);
                    }
                    post(if unsafe { GetAsyncKeyState(0x10) } < 0 { 3 } else { 1 }, click.time);
                } else if HELD.swap(false, Relaxed) {
                    post(0, click.time);
                }
                return 1;
            }
        }
        // Ctrl + click, Ctrl + wheel
        if (button || message == WM_MOUSEWHEEL) && HELD.load(Relaxed) && in_shortcuts(TALK.load(Relaxed)) {
            post(5, click.time);
        }
    }
    if button {
        let mut owner = 0u32;
        unsafe { GetWindowThreadProcessId(WindowFromPoint(click.pt), &mut owner) };
        if owner != std::process::id() && click.dwExtraInfo != crate::field::OWN_CLICK {
            TOUCHED.store(true, Relaxed);
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, wp, lp) }
}

/// The key to talk with (a virtual key code); 0 for none.
static TALK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0xA3);
/// When the talk key last went down, to tell a repeat from a new press.
static LAST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// The settings window while it waits for a new talk key; 0 otherwise.
static CAPTURE: AtomicIsize = AtomicIsize::new(0);
/// A key taken for that: its release is kept too.
static TAKEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);







pub fn set_talk_key(name: &str) {
    let key = talk_vk(name);
    if TALK.swap(key, Relaxed) != key {
        HELD.store(false, Relaxed);
    }
    // as the talk key Caps Lock can no longer be switched off by hand, so it must not stay on
    if key == 0x14 && unsafe { GetKeyState(0x14) } & 1 != 0 {
        self::key(VK_CAPITAL, false);
        self::key(VK_CAPITAL, true);
    }
}

/// The next key or side button goes to `window`, and to no one else; null to stop waiting.
pub fn capture_talk_key(window: HWND) {
    CAPTURE.store(window as isize, Relaxed);
}

/// True: this key was taken for the settings.
fn captured(vk: u32, down: bool) -> bool {
    if !down {
        return TAKEN.compare_exchange(vk, 0, Relaxed, Relaxed).is_ok();
    }
    let window = CAPTURE.load(Relaxed);
    if window == 0 || unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() } as isize != window {
        return false;
    }
    CAPTURE.store(0, Relaxed);
    TAKEN.store(vk, Relaxed);
    post(6, vk);
    true
}

/// Whether Windows has the key down. The tests press keys that no keyboard has.
fn windows_has_down(vk: u16) -> bool {
    cfg!(test) || unsafe { GetAsyncKeyState(vk as i32) } < 0
}

/// Ctrl, Alt and Caps Lock held with something else is a shortcut, not talking.
fn in_shortcuts(vk: u32) -> bool {
    matches!(vk, 0xA3 | 0xA5 | 0x14)
}

/// A soft two-note tick: rising when listening starts, falling when it ends.
pub fn tick(start: bool) {
    #[cfg(feature = "uitest")]
    if true {
        return note("ticks.txt", if start { "start " } else { "end " });
    }
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    static SOUNDS: std::sync::OnceLock<[Vec<u8>; 2]> = std::sync::OnceLock::new();
    let sounds = SOUNDS.get_or_init(|| [chime(587.0, 880.0), chime(880.0, 587.0)]);
    let wav = &sounds[usize::from(!start)];
    unsafe { PlaySoundW(wav.as_ptr().cast(), std::ptr::null_mut(), SND_MEMORY | SND_ASYNC | SND_NODEFAULT) };
}

fn chime(first: f32, second: f32) -> Vec<u8> {
    const RATE: u32 = 22_050;
    let half = RATE as usize * 45 / 1000;
    let data: Vec<u8> = (0..half * 2)
        .flat_map(|i| {
            let note = if i < half { first } else { second };
            let soft = ((i % half) as f32 / half as f32 * std::f32::consts::PI).sin().powi(2);
            let x = (i as f32 / RATE as f32 * note * std::f32::consts::TAU).sin() * soft * 0.16;
            ((x * i16::MAX as f32) as i16).to_le_bytes()
        })
        .collect();
    let mut wav = Vec::with_capacity(44 + data.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    // 16 bytes: PCM mono, the rate, bytes a second, 2-byte blocks of 16 bits
    for v in [16u32, 0x0001_0001, RATE, RATE * 2, 0x0010_0002] {
        wav.extend_from_slice(&v.to_le_bytes());
    }
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    wav
}

/// Presses and releases of the talk key are posted to `hwnd` as message `id`.
pub fn hook_right_ctrl(hwnd: HWND, id: i32) {
    
    ID.store(id, Relaxed);
    if TARGET.swap(hwnd as isize, Relaxed) == 0 {
        watch_input();
    }
}

unsafe extern "system" fn right_ctrl(code: i32, wp: usize, lp: isize) -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    if code >= 0 {
        let key = unsafe { &*(lp as *const KBDLLHOOKSTRUCT) };
        let down = wp as u32 == WM_KEYDOWN || wp as u32 == WM_SYSKEYDOWN;
        if key.flags & LLKHF_INJECTED == 0 {
            if captured(key.vkCode, down) {
                return 1;
            }
            let send = |what: usize| post(what, key.time);
            // a real key (not a modifier, not the Ctrl+Shift+Space shortcut) ends the run of pastes
            let modifier = matches!(key.vkCode, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5);
            let shortcut = key.vkCode == 0x20 && unsafe { GetAsyncKeyState(0x11) < 0 && GetAsyncKeyState(0x10) < 0 };
            let talk = TALK.load(Relaxed);
            if down && !modifier && !shortcut && key.vkCode != talk {
                TOUCHED.store(true, Relaxed);
            }
            if talk != 0 && key.vkCode == talk {
                if down {
                    // a held key repeats, and Windows already has it down; one that is still up in its
                    // eyes is a new press, so a release that never arrived is made good first
                    let was = HELD.swap(true, Relaxed);
                    // (a key kept from Windows shows no state there, but after a long silence a
                    // down of it is no repeat)
                    let gap = key.time.wrapping_sub(LAST.swap(key.time, Relaxed));
                    let lost = was && if talk == 0xA3 { !windows_has_down(0xA3) } else { gap > 2500 };
                    if lost {
                        send(0);
                    }
                    if !was || lost {
                        let shift = unsafe { GetAsyncKeyState(0x10) } < 0;
                        send(if shift { 3 } else { 1 });
                    }
                } else if HELD.swap(false, Relaxed) {
                    send(0);
                }
                // only Right Ctrl goes on to other programs: Alt would open a menu, Caps Lock
                // change case, and an F key or Insert do its own job there
                if talk != 0xA3 {
                    return 1;
                }
            } else if HELD.load(Relaxed) && !(talk == 0xA5 && key.vkCode == 0xA2) {
                // (AltGr keyboards send a Left Ctrl of their own with Right Alt: not a key of the user's)
                match key.vkCode {
                    // Print Screen keeps the panel up (hands-free) so it can be in the picture;
                    // some keyboards only report its release
                    0x2C => send(4),
                    // Shift: hands-free, also the middle of Win+Shift+S
                    0xA0 | 0xA1 if down => send(4),
                    // Win by itself is not a Ctrl shortcut
                    0x5B | 0x5C => {}
                    _ if down && in_shortcuts(talk) => send(2),
                    _ => {}
                }
            }
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, wp, lp) }
}

/// Private memory of this process, in MB.
pub fn private_mb() -> usize {
    use windows_sys::Win32::System::ProcessStatus::*;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let mut c: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut c).cast(), size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32);
        c.PrivateUsage >> 20
    }
}

/// Hands pages that are no longer in use back to Windows.
pub fn trim_memory() {
    use windows_sys::Win32::System::ProcessStatus::EmptyWorkingSet;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    unsafe { EmptyWorkingSet(GetCurrentProcess()) };
}

/// The languages of the keyboards on this PC, in their order.
pub fn keyboard_languages() -> Vec<&'static str> {
    // Windows primary language ids
    const IDS: [(usize, &str); 68] = [
        (0x36, "af"), (0x5e, "am"), (0x01, "ar"), (0x4d, "as"), (0x2c, "az"), (0x6d, "ba"), (0x23, "be"), (0x02, "bg"), (0x45, "bn"), (0x1a, "hr"),
        (0x05, "cs"), (0x06, "da"), (0x07, "de"), (0x08, "el"), (0x09, "en"), (0x0a, "es"), (0x25, "et"), (0x29, "fa"), (0x0b, "fi"), (0x0c, "fr"),
        (0x47, "gu"), (0x0d, "he"), (0x39, "hi"), (0x0e, "hu"), (0x2b, "hy"), (0x21, "id"), (0x0f, "is"), (0x10, "it"), (0x11, "ja"), (0x37, "ka"),
        (0x3f, "kk"), (0x53, "km"), (0x4b, "kn"), (0x12, "ko"), (0x92, "ku"), (0x40, "ky"), (0x54, "lo"), (0x27, "lt"), (0x26, "lv"), (0x2f, "mk"),
        (0x4c, "ml"), (0x50, "mn"), (0x4e, "mr"), (0x3e, "ms"), (0x55, "my"), (0x14, "no"), (0x13, "nl"), (0x48, "or"), (0x46, "pa"), (0x15, "pl"),
        (0x16, "pt"), (0x18, "ro"), (0x19, "ru"), (0x5b, "si"), (0x1b, "sk"), (0x24, "sl"), (0x1c, "sq"), (0x1d, "sv"), (0x49, "ta"), (0x4a, "te"),
        (0x28, "tg"), (0x1e, "th"), (0x42, "tk"), (0x1f, "tr"), (0x44, "tt"), (0x22, "uk"), (0x20, "ur"), (0x04, "zh"),
    ];
    let mut layouts = [null_mut(); 32];
    let n = unsafe { GetKeyboardLayoutList(32, layouts.as_mut_ptr()) }.max(0) as usize;
    let mut out = Vec::new();
    for &h in &layouts[..n] {
        if let Some(&(_, code)) = IDS.iter().find(|x| x.0 == h as usize & 0x3ff) {
            if !out.contains(&code) {
                out.push(code);
            }
        }
    }
    out
}




#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    /// Feeds one key to the hook: what it told the app, and whether the key was kept from other programs.
    fn press(vk: u32, down: bool) -> (Vec<usize>, bool) {
        press_at(vk, down, 0)
    }

    fn press_at(vk: u32, down: bool, time: u32) -> (Vec<usize>, bool) {
        let key = KBDLLHOOKSTRUCT { vkCode: vk, scanCode: 0, flags: 0, time, dwExtraInfo: 0 };
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE) };
        let what = if down { WM_KEYDOWN } else { WM_KEYUP };
        let kept = unsafe { right_ctrl(0, what as usize, (&raw const key) as isize) } == 1;
        let mut sent = Vec::new();
        while unsafe { PeekMessageW(&mut msg, null_mut(), WM_APP, WM_APP, PM_REMOVE) } != 0 {
            sent.push(msg.wParam);
        }
        (sent, kept)
    }

    #[test]
    fn talk_key_choices() {
        // no window: what the hook posts lands in this thread's own queue
        ID.store(WM_APP as i32, Relaxed);
        TARGET.store(0, Relaxed);
        for (vk, swallowed) in [(0xA3, false), (0xA5, true), (0x14, true), (0x77, true), (0x2D, true)] {
            TALK.store(vk, Relaxed);
            assert_eq!(press(vk, true), (vec![1], swallowed));
            assert_eq!(press(vk, true), (vec![], swallowed)); // the key repeating
            assert_eq!(press(vk, false), (vec![0], swallowed));
        }
        // AltGr keyboards add a Left Ctrl to Right Alt: it must not cancel the dictation
        TALK.store(0xA5, Relaxed);
        press(0xA5, true);
        assert_eq!(press(0xA2, true), (vec![], false));
        assert_eq!(press(0x41, true), (vec![2], false)); // a real key still does
        press(0xA5, false);
        // Shift while holding: hands-free
        TALK.store(0xA3, Relaxed);
        press(0xA3, true);
        assert_eq!(press(0xA0, true), (vec![4], false));
        press(0xA3, false);
        // taking a picture of the panel must not cancel it: Print Screen, and Win+Shift+S
        press(0xA3, true);
        assert_eq!(press(0x2C, true), (vec![4], false));
        assert_eq!(press(0x2C, false), (vec![4], false));
        assert_eq!(press(0x5B, true), (vec![], false));
        assert_eq!(press(0x5B, false), (vec![], false));
        press(0xA3, false);
        // an F key is part of no shortcut: typing while it is held changes nothing
        TALK.store(0x77, Relaxed);
        press(0x77, true);
        assert_eq!(press(0x41, true), (vec![], false));
        press(0x77, false);
        // a repeat is not a new press; after a release that never arrived, the next one still works
        assert_eq!(press_at(0x77, true, 10_000), (vec![1], true));
        assert_eq!(press_at(0x77, true, 10_030), (vec![], true));
        assert_eq!(press_at(0x77, true, 40_000), (vec![0, 1], true));
        press_at(0x77, false, 40_100);
        // switched off: the key is nobody's business
        TALK.store(0, Relaxed);
        assert_eq!(press(0xA3, true), (vec![], false));
    }
}
