//! The macOS side of the system: clipboard and paste, the talk key and the shortcuts (an event
//! tap), sounds, keeping the Mac awake, starting at login.
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, AtomicUsize, Ordering::Relaxed};

use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::NSString;

use crate::cf;
use crate::shell::Win;

pub use crate::config::{APP, Config, data_dir, how_to, installed, languages, phrases, talk_label, talk_name, talk_vk, trouble, updated_from, words_file};
#[cfg(feature = "uitest")]
pub use crate::config::{note, picked, probe};

/// Modifier bits of a key event.
const SHIFT: u64 = 0x0002_0000;
const CONTROL: u64 = 0x0004_0000;
const OPTION: u64 = 0x0008_0000;
const COMMAND: u64 = 0x0010_0000;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventTapCreate(tap: u32, place: u32, options: u32, mask: u64, callback: extern "C" fn(*mut c_void, u32, *mut c_void, *mut c_void) -> *mut c_void, user: *mut c_void) -> *mut c_void;
    fn CGEventTapEnable(tap: *mut c_void, enable: bool);
    fn CGEventTapIsEnabled(tap: *mut c_void) -> bool;
    fn CGEventGetIntegerValueField(event: *mut c_void, field: u32) -> i64;
    fn CGEventGetFlags(event: *mut c_void) -> u64;
    fn CGEventCreateKeyboardEvent(source: *mut c_void, key: u16, down: bool) -> *mut c_void;
    fn CGEventSetFlags(event: *mut c_void, flags: u64);
    fn CGEventSetIntegerValueField(event: *mut c_void, field: u32, value: i64);
    fn CGEventPost(tap: u32, event: *mut c_void);
    fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFMachPortCreateRunLoopSource(alloc: *const c_void, port: *mut c_void, order: isize) -> *mut c_void;
    fn CFRunLoopAddSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRunLoopGetCurrent() -> *mut c_void;
    fn CFRunLoopRun();
    static kCFRunLoopCommonModes: *const c_void;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(kind: *const c_void, level: u32, name: *const c_void, id: *mut u32) -> i32;
    fn IOPMAssertionRelease(id: u32) -> i32;
}

unsafe extern "C" {
    fn malloc_zone_pressure_relief(zone: *mut c_void, goal: usize) -> usize;
}

/// Whether the permissions the program needs are given: (microphone is asked for when it is
/// first used) the one for watching the keyboard.
pub fn accessibility_given() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// What is still missing, for the first-run page.
pub fn permissions() -> Vec<&'static str> {
    if accessibility_given() { Vec::new() } else { vec!["Accessibility"] }
}

// ---- the keys: Windows virtual key codes are the program's own names for them ----

/// The macOS key code of a virtual key, for the keys that matter here.
fn key_code(vk: u32) -> Option<u16> {
    const FKEYS: [u16; 20] = [0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F, 0x69, 0x6B, 0x71, 0x6A, 0x40, 0x4F, 0x50, 0x5A];
    const LETTERS: [u16; 26] = [0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16, 6];
    const DIGITS: [u16; 10] = [29, 18, 19, 20, 21, 23, 22, 26, 28, 25];
    Some(match vk {
        0x1B => 0x35,
        0x20 => 0x31,
        0x0D => 0x24,
        0x70..=0x83 => FKEYS[(vk - 0x70) as usize],
        0x41..=0x5A => LETTERS[(vk - 0x41) as usize],
        0x30..=0x39 => DIGITS[(vk - 0x30) as usize],
        0xA3 => 0x3E,
        0xA5 => 0x3D,
        _ => return None,
    })
}

/// The virtual key of a macOS key code; 0 when it has none.
pub fn virtual_key(code: u16) -> u32 {
    (0..=0xFFu32).find(|&vk| key_code(vk) == Some(code)).unwrap_or(0)
}

/// Whether a key is down right now (by virtual key).
pub fn is_down(vk: u32) -> bool {
    match vk {
        0x10 => [0x38u16, 0x3C].iter().any(|&k| unsafe { CGEventSourceKeyState(1, k) }),
        0x11 => [0x3Bu16, 0x3E].iter().any(|&k| unsafe { CGEventSourceKeyState(1, k) }),
        0x12 => [0x3Au16, 0x3D].iter().any(|&k| unsafe { CGEventSourceKeyState(1, k) }),
        0x5B | 0x5C => [0x37u16, 0x36].iter().any(|&k| unsafe { CGEventSourceKeyState(1, k) }),
        _ => key_code(vk).is_some_and(|k| unsafe { CGEventSourceKeyState(1, k) }),
    }
}

/// The modifiers (config.rs MOD_ bits) in a macOS flag word.
fn mods_of(flags: u64) -> u32 {
    let mut m = 0;
    if flags & CONTROL != 0 {
        m |= crate::config::MOD_CONTROL;
    }
    if flags & OPTION != 0 {
        m |= crate::config::MOD_ALT;
    }
    if flags & SHIFT != 0 {
        m |= crate::config::MOD_SHIFT;
    }
    if flags & COMMAND != 0 {
        m |= crate::config::MOD_WIN;
    }
    m
}

// ---- the clipboard and the paste ----

fn set_clipboard(text: &str) -> bool {
    #[cfg(feature = "uitest")]
    return { probe("clipboard.txt", text); note("delivered.txt", &format!("[{}]\n", text.replace('\n', "|"))); true };
    #[cfg(not(feature = "uitest"))]
    unsafe {
        let board = NSPasteboard::generalPasteboard();
        board.clearContents();
        board.setString_forType(&NSString::from_str(text), NSPasteboardTypeString)
    }
}

/// A key press the program makes itself; the tap lets it pass untouched.
fn press(code: u16, down: bool, flags: u64) {
    #[cfg(feature = "uitest")]
    if true {
        return note("keys.txt", &format!("{code}{} ", if down { '+' } else { '-' }));
    }
    unsafe {
        let event = CGEventCreateKeyboardEvent(std::ptr::null_mut(), code, down);
        if event.is_null() {
            return;
        }
        CGEventSetFlags(event, flags);
        CGEventSetIntegerValueField(event, 42 /* user data */, OWN as i64);
        CGEventPost(0 /* HID */, event);
        cf::CFRelease(event);
    }
}

const OWN: usize = 0x44_47;

/// Command + Down: after a click put the keyboard in a box, new words go after the old ones.
pub fn caret_to_end() {
    press(0x7D, true, COMMAND);
    press(0x7D, false, COMMAND);
}

/// Macs have no programs that out-rank the keyboard of another.
pub fn out_of_reach(_window: Win) -> bool {
    false
}

/// Puts the text on the clipboard and, if asked, types Command + V into the program in front.
pub fn deliver(_owner: Win, text: &str, paste: bool, enter: bool) -> bool {
    if !set_clipboard(text) {
        return false;
    }
    if paste {
        press(0x09, true, COMMAND);
        std::thread::sleep(std::time::Duration::from_millis(12));
        press(0x09, false, COMMAND);
        if enter {
            std::thread::sleep(std::time::Duration::from_millis(120));
            press(0x24, true, 0);
            press(0x24, false, 0);
        }
    }
    true
}

static TOUCHED: AtomicBool = AtomicBool::new(true);
static PASTED: AtomicIsize = AtomicIsize::new(0);

/// True when the last paste went into `window` and nothing was typed or clicked since.
pub fn follows_on(window: Win) -> bool {
    !TOUCHED.load(Relaxed) && PASTED.load(Relaxed) == window as isize
}

pub fn pasted(window: Win) {
    PASTED.store(window as isize, Relaxed);
    TOUCHED.store(false, Relaxed);
}

/// Puts a floating window in front of every other one, without taking the keyboard.
pub fn raise(window: Win) {
    crate::shell::raise(window);
}

// ---- keeping the Mac awake ----

static BUSY: AtomicUsize = AtomicUsize::new(0);
static ASSERTION: AtomicU32 = AtomicU32::new(0);

/// While one of these lives, the Mac does not go to sleep.
pub struct Awake;

impl Default for Awake {
    fn default() -> Awake {
        if BUSY.fetch_add(1, Relaxed) == 0 {
            let (kind, name) = (cf::Owned(cf::string("PreventUserIdleSystemSleep")), cf::Owned(cf::string("Dictagram is listening")));
            let mut id = 0u32;
            if unsafe { IOPMAssertionCreateWithName(kind.0, 255, name.0, &mut id) } == 0 {
                ASSERTION.store(id, Relaxed);
            }
        }
        Awake
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        if BUSY.fetch_sub(1, Relaxed) == 1 {
            let id = ASSERTION.swap(0, Relaxed);
            if id != 0 {
                unsafe { IOPMAssertionRelease(id) };
            }
        }
    }
}

// ---- starting at login (a launch agent: it needs no installer and no signature) ----

fn agent() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Library/LaunchAgents/com.evilenor.dictagram.plist")
}

/// A login item that the user switched off in System Settings.
pub fn autostart_blocked() -> bool {
    false
}

/// Makes the launch agent agree with the setting.
pub fn heal_autostart(wanted: bool) {
    if wanted != agent().exists() {
        set_autostart(wanted);
    }
}

pub fn set_autostart(on: bool) {
    let file = agent();
    if !on {
        let _ = std::fs::remove_file(file);
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\n<key>Label</key><string>com.evilenor.dictagram</string>\n<key>ProgramArguments</key><array><string>{}</string></array>\n<key>RunAtLoad</key><true/>\n</dict></plist>\n",
        exe.display()
    );
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(file, plist);
}

// ---- sounds ----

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
    for v in [16u32, 0x0001_0001, RATE, RATE * 2, 0x0010_0002] {
        wav.extend_from_slice(&v.to_le_bytes());
    }
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    wav
}

/// A soft two-note tick: rising when listening starts, falling when it ends.
pub fn tick(start: bool) {
    #[cfg(feature = "uitest")]
    if true {
        return note("ticks.txt", if start { "start " } else { "end " });
    }
    static SOUNDS: std::sync::OnceLock<[PathBuf; 2]> = std::sync::OnceLock::new();
    let files = SOUNDS.get_or_init(|| {
        let dir = std::env::temp_dir();
        let files = [dir.join("dictagram-start.wav"), dir.join("dictagram-end.wav")];
        let _ = std::fs::write(&files[0], chime(587.0, 880.0));
        let _ = std::fs::write(&files[1], chime(880.0, 587.0));
        files
    });
    let _ = std::process::Command::new("/usr/bin/afplay").arg(&files[usize::from(!start)]).spawn().map(|mut c| std::thread::spawn(move || c.wait()));
}

// ---- memory ----

/// Private memory of this process, in MB.
pub fn private_mb() -> usize {
    let out = std::process::Command::new("/bin/ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().ok();
    out.and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<usize>().ok()).map_or(0, |kb| kb >> 10)
}

/// Hands pages that are no longer in use back to the system.
pub fn trim_memory() {
    unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
}

/// The languages of the keyboards and of the system, in their order.
pub fn keyboard_languages() -> Vec<&'static str> {
    const CODES: [&str; 68] = [
        "af", "am", "ar", "as", "az", "ba", "be", "bg", "bn", "hr", "cs", "da", "de", "el", "en", "es", "et", "fa", "fi", "fr", "gu", "he", "hi", "hu", "hy", "id", "is", "it", "ja", "ka", "kk", "km", "kn", "ko", "ku", "ky", "lo", "lt", "lv", "mk",
        "ml", "mn", "mr", "ms", "my", "no", "nl", "or", "pa", "pl", "pt", "ro", "ru", "si", "sk", "sl", "sq", "sv", "ta", "te", "tg", "th", "tk", "tr", "tt", "uk", "ur", "zh",
    ];
    let mut out = Vec::new();
    let mut add = |tag: &str| {
        let lang = tag.split(['-', '_']).next().unwrap_or("");
        let lang = if lang == "nb" || lang == "nn" { "no" } else { lang };
        if let Some(&code) = CODES.iter().find(|c| **c == lang) {
            if !out.contains(&code) {
                out.push(code);
            }
        }
    };
    // the input sources that are switched on, then the preferred languages
    let sources = std::process::Command::new("/usr/bin/defaults").args(["read", "com.apple.HIToolbox", "AppleEnabledInputSources"]).output().ok();
    for line in sources.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default().lines() {
        if let Some(name) = line.split("\"KeyboardLayout Name\" = ").nth(1) {
            let name = name.trim().trim_end_matches(';').trim_matches('"');
            match name {
                "Persian" | "Persian-ISIRI 2901" | "Persian-Standard" => add("fa"),
                "Arabic" | "Arabic-AZERTY" | "Arabic-QWERTY" | "ABC - Arabic" => add("ar"),
                "Russian" | "RussianWin" | "Russian - PC" => add("ru"),
                "Ukrainian" | "Ukrainian-PC" => add("uk"),
                "Turkish" | "Turkish-QWERTY" | "Turkish-QWERTY-PC" => add("tr"),
                "German" => add("de"),
                "French" => add("fr"),
                "Spanish" | "Spanish - ISO" => add("es"),
                "Italian" => add("it"),
                "Hebrew" | "Hebrew-QWERTY" => add("he"),
                _ => {}
            }
        }
    }
    let langs = std::process::Command::new("/usr/bin/defaults").args(["read", "-g", "AppleLanguages"]).output().ok();
    for line in langs.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default().lines() {
        let tag = line.trim().trim_matches(|c| c == ',' || c == '"' || c == '(' || c == ')');
        if !tag.is_empty() {
            add(tag);
        }
    }
    out
}

// ---- the talk key, the shortcuts and the mouse: one event tap on a thread of its own ----

static TARGET: AtomicIsize = AtomicIsize::new(0);
static ID: AtomicI32 = AtomicI32::new(0);
static HELD: AtomicBool = AtomicBool::new(false);
/// The key to talk with (a virtual key code); 0 for none.
static TALK: AtomicU32 = AtomicU32::new(0xA3);
/// When the talk key last went down, to tell a repeat from a new press.
static LAST: AtomicU32 = AtomicU32::new(0);
/// The settings window while it waits for a new talk key; 0 otherwise.
static CAPTURE: AtomicIsize = AtomicIsize::new(0);
/// A key taken for that: its release is kept too.
static TAKEN: AtomicU32 = AtomicU32::new(0);
static TAP: AtomicIsize = AtomicIsize::new(0);
/// System-wide shortcuts: (id, modifiers, virtual key).
static SHORTCUTS: Mutex<Vec<(i32, u32, u32)>> = Mutex::new(Vec::new());

pub fn register_shortcut(id: i32, mods: u32, vk: u32) -> bool {
    if key_code(vk).is_none() {
        return false;
    }
    let mut list = SHORTCUTS.lock().unwrap();
    list.retain(|s| s.0 != id);
    list.push((id, mods, vk));
    true
}

pub fn unregister_shortcut(id: i32) {
    SHORTCUTS.lock().unwrap().retain(|s| s.0 != id);
}

/// The next key or side button goes to the settings, and to no one else; null to stop waiting.
pub fn capture_talk_key(window: Win) {
    CAPTURE.store(window as isize, Relaxed);
}

/// Sends the talk key to the window: 1 press, 0 release, 2 used in a shortcut, 3 pressed with
/// Shift down, 4 keep it open (hands-free), 5 used with the mouse; each with when it happened.
/// 6 is a key taken for the settings, with which one.
fn post(what: usize, with: u32) {
    crate::shell::post(TARGET.load(Relaxed) as Win, ID.load(Relaxed) as u32, what, with as isize);
}

pub fn set_talk_key(name: &str) {
    let key = talk_vk(name);
    if TALK.swap(key, Relaxed) != key {
        HELD.store(false, Relaxed);
    }
}

/// True: this key was taken for the settings.
fn captured(vk: u32, down: bool) -> bool {
    if !down {
        return TAKEN.compare_exchange(vk, 0, Relaxed, Relaxed).is_ok();
    }
    if CAPTURE.load(Relaxed) == 0 {
        return false;
    }
    CAPTURE.store(0, Relaxed);
    TAKEN.store(vk, Relaxed);
    post(6, vk);
    true
}

/// Ctrl, Alt and Caps Lock held with something else is a shortcut, not talking.
fn in_shortcuts(vk: u32) -> bool {
    matches!(vk, 0xA3 | 0xA5 | 0x14)
}

/// A key went down or up. True: nobody else is to see it.
fn on_key(vk: u32, down: bool, repeat: bool, flags: u64) -> bool {
    let time = crate::shell::ticks();
    if captured(vk, down) {
        return true;
    }
    // a real key (not a modifier, not the Ctrl+Shift+Space shortcut) ends the run of pastes
    let modifier = matches!(vk, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5 | 0x14);
    let shortcut = vk == 0x20 && flags & CONTROL != 0 && flags & SHIFT != 0;
    let talk = TALK.load(Relaxed);
    if down && !modifier && !shortcut && vk != talk {
        TOUCHED.store(true, Relaxed);
    }
    // the system-wide shortcuts
    if down && !repeat && vk != 0 {
        let have = mods_of(flags);
        let hit = SHORTCUTS.lock().unwrap().iter().find(|s| s.2 == vk && s.1 == have).map(|s| s.0);
        if let Some(id) = hit {
            crate::shell::post(TARGET.load(Relaxed) as Win, crate::shell::HOTKEY, id as usize, 0);
            return true;
        }
    }
    let send = |what: usize| post(what, time);
    if talk != 0 && vk == talk {
        if down {
            // a modifier does not repeat; one already down means its release was lost
            let was = HELD.swap(true, Relaxed);
            let gap = time.wrapping_sub(LAST.swap(time, Relaxed));
            if repeat && was {
                return !matches!(talk, 0xA3 | 0xA5);
            }
            let lost = was && (modifier || gap > 2500);
            if lost {
                send(0);
            }
            if !was || lost {
                send(if flags & SHIFT != 0 { 3 } else { 1 });
            }
        } else if HELD.swap(false, Relaxed) {
            send(0);
        }
        // modifier keys go on to other programs (taking them away would leave them stuck down)
        return !matches!(talk, 0xA3 | 0xA5 | 0x14);
    }
    if HELD.load(Relaxed) {
        match vk {
            // Shift: hands-free, also the middle of a screenshot shortcut
            0xA0 | 0xA1 if down => send(4),
            0x5B | 0x5C => {}
            _ if down && !repeat && in_shortcuts(talk) && vk != 0 => send(2),
            _ => {}
        }
    }
    false
}

fn on_mouse(kind: u32, event: *mut c_void) -> bool {
    let time = crate::shell::ticks();
    let button = unsafe { CGEventGetIntegerValueField(event, 3) };
    let side = matches!(kind, 25 | 26) && matches!(button, 3 | 4);
    if side {
        let vk = if button == 3 { 0x05 } else { 0x06 };
        let down = kind == 25;
        if captured(vk, down) {
            return true;
        }
        if TALK.load(Relaxed) == vk {
            if down {
                if HELD.swap(true, Relaxed) {
                    post(0, time);
                }
                post(if is_down(0x10) { 3 } else { 1 }, time);
            } else if HELD.swap(false, Relaxed) {
                post(0, time);
            }
            return true;
        }
    }
    if matches!(kind, 1 | 3 | 25 | 22) && HELD.load(Relaxed) && in_shortcuts(TALK.load(Relaxed)) {
        post(5, time);
    }
    if matches!(kind, 1 | 3 | 25) {
        TOUCHED.store(true, Relaxed);
    }
    false
}

extern "C" fn tapped(_proxy: *mut c_void, kind: u32, event: *mut c_void, _user: *mut c_void) -> *mut c_void {
    // the system switches a tap off when it answers too slowly: it is switched on again
    if kind == 0xFFFF_FFFE || kind == 0xFFFF_FFFF {
        let tap = TAP.load(Relaxed) as *mut c_void;
        if !tap.is_null() {
            unsafe { CGEventTapEnable(tap, true) };
        }
        return event;
    }
    if unsafe { CGEventGetIntegerValueField(event, 42) } == OWN as i64 {
        return event;
    }
    let swallow = std::panic::catch_unwind(|| match kind {
        10 | 11 => {
            let code = unsafe { CGEventGetIntegerValueField(event, 9) } as u16;
            let repeat = unsafe { CGEventGetIntegerValueField(event, 8) } != 0;
            on_key(virtual_key(code), kind == 10, repeat, unsafe { CGEventGetFlags(event) })
        }
        12 => {
            let code = unsafe { CGEventGetIntegerValueField(event, 9) } as u16;
            let flags = unsafe { CGEventGetFlags(event) };
            // which side's key, and whether it is down: the device-dependent bits tell
            let (vk, down) = match code {
                0x3E => (0xA3, flags & 0x2000 != 0),
                0x3B => (0xA2, flags & 0x1 != 0),
                0x3D => (0xA5, flags & 0x40 != 0),
                0x3A => (0xA4, flags & 0x20 != 0),
                0x38 => (0xA0, flags & 0x2 != 0),
                0x3C => (0xA1, flags & 0x4 != 0),
                0x37 => (0x5B, flags & 0x8 != 0),
                0x36 => (0x5C, flags & 0x10 != 0),
                0x39 => (0x14, true),
                _ => (0, false),
            };
            vk != 0 && on_key(vk, down, false, flags)
        }
        1 | 3 | 22 | 25 | 26 => on_mouse(kind, event),
        _ => false,
    })
    .unwrap_or(false);
    if swallow { std::ptr::null_mut() } else { event }
}

/// The tap lives on a thread of its own, so no key or click ever waits for drawing. It needs the
/// Accessibility permission, which it waits for.
fn watch_input() {
    std::thread::spawn(|| {
        let mut told = false;
        loop {
            if accessibility_given() {
                // keys, modifier changes, mouse buttons and wheel
                let mask: u64 = (1 << 10) | (1 << 11) | (1 << 12) | (1 << 1) | (1 << 3) | (1 << 22) | (1 << 25) | (1 << 26);
                let tap = unsafe { CGEventTapCreate(1 /* session */, 0 /* head */, 0 /* may change */, mask, tapped, std::ptr::null_mut()) };
                if !tap.is_null() {
                    TAP.store(tap as isize, Relaxed);
                    let watched = tap as usize;
                    unsafe {
                        let source = CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0);
                        CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopCommonModes);
                        CGEventTapEnable(tap, true);
                    }
                    // some systems drop the tap without saying so: look now and then
                    std::thread::spawn(move || {
                        let tap = watched as *mut c_void;
                        loop {
                            std::thread::sleep(std::time::Duration::from_secs(5));
                            if !unsafe { CGEventTapIsEnabled(tap) } {
                                unsafe { CGEventTapEnable(tap, true) };
                                trouble("the keyboard tap was switched back on");
                            }
                        }
                    });
                    unsafe { CFRunLoopRun() };
                    return;
                }
            }
            if !std::mem::replace(&mut told, true) {
                trouble("the keyboard cannot be watched yet: Accessibility is not allowed");
            }
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    });
}

/// Presses and releases of the talk key are posted to `window` as message `id`.
pub fn hook_right_ctrl(window: Win, id: i32) {
    ID.store(id, Relaxed);
    if TARGET.swap(window as isize, Relaxed) == 0 {
        watch_input();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_go_both_ways() {
        for vk in [0x1B, 0x20, 0x41, 0x5A, 0x30, 0x39, 0x70, 0x7B, 0xA3, 0xA5] {
            assert_eq!(virtual_key(key_code(vk).unwrap()), vk);
        }
        assert_eq!(virtual_key(0x7F), 0);
    }
}
