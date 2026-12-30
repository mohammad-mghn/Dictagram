//! The macOS side of the program: windows, the menu bar icon, timers, shortcuts, dialogs.
//! It offers what src/win/shell.rs offers, so the app itself is the same on both systems.
//!
//! Positions and sizes are in "pixels" of the main screen, from its top left corner, like on
//! Windows; every window is placed after converting them to points.
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSBackingStoreType, NSColor, NSEvent, NSEventMask, NSImage, NSOpenPanel, NSPanel, NSRunningApplication, NSSavePanel, NSScreen, NSStatusBar, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSWindow, NSWindowButton, NSWindowCollectionBehavior, NSWindowDelegate, NSWindowStyleMask, NSWindowTitleVisibility, NSWorkspace,
};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL};
use tiny_skia::Pixmap;

use crate::sys;
use crate::{After, Menu, NEWS, TOGGLE, UPDATE_NOTICE, after, canvas, mark, update, with};

/// A window of ours; or, for the program that has the keyboard, its process number.
pub type Win = *mut c_void;

/// Messages for the main window, from any thread.
const ENGINE: u32 = 1;
const SHOW: u32 = 3;
/// The talk key was pressed or let go (see sys::post).
pub const CTRL: u32 = 4;
/// The words went to a text box, or none was found.
pub const FIELD: u32 = 5;
/// A shortcut was pressed; the number says which.
pub const HOTKEY: u32 = 6;
const TIMER: u32 = 7;
/// The timer that brings back news that found the window busy.
const RETRY: usize = 90;

/// How many pixels one point is on the main screen: the unit of everything the app measures.
fn unit() -> f32 {
    static UNIT: OnceLock<f32> = OnceLock::new();
    *UNIT.get_or_init(|| MainThreadMarker::new().and_then(NSScreen::mainScreen).map_or(2.0, |s| s.backingScaleFactor() as f32))
}

/// What the app does to a window comes down to these three kinds.
#[derive(Clone, Copy, PartialEq)]
enum Role {
    Panel,
    Menu,
    Page,
}

struct State {
    window: Retained<NSWindow>,
    view: Retained<Canvas>,
    role: Role,
}

thread_local! {
    static WINDOWS: RefCell<Vec<State>> = const { RefCell::new(Vec::new()) };
    static HUB: RefCell<Option<Retained<Hub>>> = const { RefCell::new(None) };
    static TRAY: RefCell<Option<Retained<objc2_app_kit::NSStatusItem>>> = const { RefCell::new(None) };
}

fn of(window: Win) -> Option<(Retained<NSWindow>, Retained<Canvas>, Role)> {
    WINDOWS.with(|w| w.borrow().iter().find(|s| Retained::as_ptr(&s.window) as Win == window).map(|s| (s.window.clone(), s.view.clone(), s.role)))
}

fn main_thread() -> MainThreadMarker {
    MainThreadMarker::new().expect("this is done on the main thread")
}

/// The height of the primary screen in points: Cocoa counts from its bottom.
fn desk() -> f64 {
    NSScreen::screens(main_thread()).iter().next().map_or(900.0, |s| s.frame().size.height)
}

// ---- messages and timers ----

#[link(name = "System")]
unsafe extern "C" {
    static _dispatch_main_q: [u8; 0];
    fn dispatch_async_f(queue: *const c_void, context: *mut c_void, work: extern "C" fn(*mut c_void));
    fn clock_gettime_nsec_np(clock: u32) -> u64;
}

static QUEUE: Mutex<Vec<(usize, u32, usize, isize)>> = Mutex::new(Vec::new());

/// Puts a message on the main window's queue, from any thread.
pub fn post(window: Win, message: u32, wp: usize, lp: isize) {
    QUEUE.lock().unwrap().push((window as usize, message, wp, lp));
    extern "C" fn drain(_: *mut c_void) {
        let all = std::mem::take(&mut *QUEUE.lock().unwrap());
        for (window, message, wp, lp) in all {
            handle(window as Win, message, wp, lp);
        }
    }
    unsafe { dispatch_async_f(&raw const _dispatch_main_q as *const c_void, std::ptr::null_mut(), drain) };
}

/// Milliseconds since the Mac started, the same clock the talk key's presses carry.
pub fn ticks() -> u32 {
    (unsafe { clock_gettime_nsec_np(8) } / 1_000_000) as u32
}

static TIMERS: Mutex<Vec<(usize, usize, std::sync::Arc<AtomicBool>, std::sync::Arc<AtomicBool>)>> = Mutex::new(Vec::new());

/// Runs every `ms` until it is killed: (window, id) names it, a new one with the same name replaces it.
pub fn timer(window: Win, id: usize, ms: u32) {
    kill_timer(window, id);
    let (stop, waiting) = (std::sync::Arc::new(AtomicBool::new(false)), std::sync::Arc::new(AtomicBool::new(false)));
    TIMERS.lock().unwrap().push((window as usize, id, stop.clone(), waiting.clone()));
    let at = window as usize;
    std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(ms as u64));
            // one tick at a time: a busy window does not get a queue of them
            if !stop.load(Ordering::Relaxed) && !waiting.swap(true, Ordering::SeqCst) {
                post(at as Win, TIMER, id, 0);
                // the handler clears the flag; if the window is slow, the next tick waits
                let _ = &waiting;
            }
        }
    });
}

pub fn kill_timer(window: Win, id: usize) {
    TIMERS.lock().unwrap().retain(|t| {
        let gone = t.0 == window as usize && t.1 == id;
        if gone {
            t.2.store(true, Ordering::Relaxed);
        }
        !gone
    });
}

fn tick_done(window: Win, id: usize) {
    if let Some(t) = TIMERS.lock().unwrap().iter().find(|t| t.0 == window as usize && t.1 == id) {
        t.3.store(false, Ordering::SeqCst);
    }
}

/// What a message to the main window, or one of its timers, makes the app do.
fn handle(window: Win, message: u32, wp: usize, lp: isize) {
    let next = match message {
        HOTKEY => with(|a| {
            match wp as i32 {
                TOGGLE if a.visible && !a.finishing => a.finish(),
                TOGGLE => a.start(),
                _ if a.menu_open => a.close_menu(),
                _ => a.cancel(),
            }
            None
        }),
        CTRL => with(|a| {
            if wp == 6 {
                a.talk_captured(lp as u32);
            } else {
                a.ctrl(wp, lp as u32);
            }
            None
        }),
        FIELD | ENGINE => {
            if message == ENGINE {
                NEWS.store(false, Ordering::SeqCst);
            }
            if crate::APP.with(|a| a.try_borrow_mut().is_err()) {
                timer(window, RETRY, 100);
            }
            with(|a| {
                if message == ENGINE { a.update() } else { a.place() }
                None
            })
        }
        SHOW => with(|a| {
            a.show_page();
            None
        }),
        TIMER => {
            tick_done(window, wp);
            with(|a| {
                match wp {
                    RETRY => {
                        kill_timer(a.main, RETRY);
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
                        kill_timer(a.main, 3);
                        if a.tap {
                            a.cancel(); // a single short tap: nothing was meant
                        }
                    }
                    4 => {
                        kill_timer(a.main, 4);
                        if !a.visible {
                            hide(a.main);
                        }
                    }
                    5 => a.watch_menu(),
                    6 => {
                        a.first_run_advance();
                        a.paint_page();
                        // long enough for the first run to melt away
                        let done = Duration::from_millis(700);
                        let fetching = matches!(*update::STATE.lock().unwrap(), update::State::Downloading(_));
                        if !visible(a.page) || (!fetching && a.onboard.is_none() && !crate::settings::moving() && a.entered.elapsed() > done && a.flip.is_none_or(|(_, t)| t.elapsed() > done)) {
                            kill_timer(a.page, 6);
                        }
                    }
                    7 => {
                        kill_timer(a.page, 7);
                        crate::PAGE_DUE.store(false, Ordering::SeqCst);
                        a.paint_page();
                    }
                    _ => {}
                }
                None
            })
        }
        _ => None,
    };
    if let Some(n) = next {
        after(n);
    }
}

// ---- screens ----

/// The screen a window or a point is on: its scale and its work area (left, top, right, bottom).
pub struct Screen {
    pub scale: f32,
    pub work: (i32, i32, i32, i32),
}

fn screen_for(at: NSPoint) -> Screen {
    let u = unit() as f64;
    let mtm = main_thread();
    let screens = NSScreen::screens(mtm);
    let found = screens.iter().find(|s| {
        let f = s.frame();
        at.x >= f.origin.x && at.x < f.origin.x + f.size.width && at.y >= f.origin.y && at.y < f.origin.y + f.size.height
    });
    let Some(screen) = found.or_else(|| NSScreen::mainScreen(mtm)) else { return Screen { scale: u as f32, work: (0, 0, 1440, 900) } };
    let (v, top) = (screen.visibleFrame(), desk());
    Screen { scale: u as f32, work: ((v.origin.x * u) as i32, ((top - v.origin.y - v.size.height) * u) as i32, ((v.origin.x + v.size.width) * u) as i32, ((top - v.origin.y) * u) as i32) }
}

/// The screen with the window, or the one with the pointer when it is another program's.
pub fn screen_of(window: Win) -> Screen {
    match of(window) {
        Some((w, ..)) => {
            let f = w.frame();
            screen_for(NSPoint::new(f.origin.x + f.size.width / 2.0, f.origin.y + f.size.height / 2.0))
        }
        None => screen_for(NSEvent::mouseLocation()),
    }
}

/// The screen nearest the point (in pixels from the top left of the main screen).
pub fn screen_at(x: i32, y: i32) -> Screen {
    let u = unit() as f64;
    screen_for(NSPoint::new(x as f64 / u, desk() - y as f64 / u))
}

// ---- windows ----

pub fn show(window: Win) {
    if let Some((w, ..)) = of(window) {
        w.orderFrontRegardless();
    }
}

pub fn hide(window: Win) {
    if let Some((w, ..)) = of(window) {
        w.orderOut(None);
    }
}

/// Puts a floating window in front of every other one, without taking the keyboard.
pub fn raise(window: Win) {
    if let Some((w, ..)) = of(window) {
        w.orderFrontRegardless();
    }
}

/// Brings the settings window forward, with the keyboard.
pub fn show_normal(window: Win) {
    let Some((w, ..)) = of(window) else { return };
    let app = NSApplication::sharedApplication(main_thread());
    if w.isMiniaturized() {
        w.deminiaturize(None);
    }
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    w.makeKeyAndOrderFront(None);
}

pub fn visible(window: Win) -> bool {
    of(window).is_some_and(|(w, ..)| w.isVisible())
}

/// Shown, and not minimised.
pub fn on_screen(window: Win) -> bool {
    of(window).is_some_and(|(w, ..)| w.isVisible() && !w.isMiniaturized())
}

/// Ours, or a program that is still running.
pub fn is_window(window: Win) -> bool {
    of(window).is_some() || NSRunningApplication::runningApplicationWithProcessIdentifier(window as usize as i32).is_some_and(|a| !a.isTerminated())
}

/// The program or window that has the keyboard; null when none has.
pub fn front() -> Win {
    let mtm = main_thread();
    if NSApplication::sharedApplication(mtm).isActive() {
        if let Some(w) = NSApplication::sharedApplication(mtm).keyWindow() {
            return Retained::as_ptr(&w) as Win;
        }
    }
    NSWorkspace::sharedWorkspace().frontmostApplication().map_or(std::ptr::null_mut(), |a| a.processIdentifier() as usize as Win)
}

/// Gives the keyboard to the program, or to the window of ours.
pub fn focus(window: Win) {
    if let Some((w, ..)) = of(window) {
        show_normal(window);
        let _ = w;
    } else if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(window as usize as i32) {
        #[allow(deprecated)]
        app.activateWithOptions(objc2_app_kit::NSApplicationActivationOptions::ActivateIgnoringOtherApps);
    }
}

/// A system-wide key. `mods` are MOD_ bits of config.rs.
pub fn hotkey(_window: Win, id: i32, mods: u32, vk: u32) -> bool {
    sys::register_shortcut(id, mods, vk)
}

pub fn unhotkey(_window: Win, id: i32) {
    sys::unregister_shortcut(id);
}

/// Nothing to wait for: the drawing is on its way when it is made.
pub fn flush() {}

/// The picture behind a window cannot be taken here (it needs a permission), so this says no.
pub fn exclude_from_capture(_window: Win, _on: bool) -> bool {
    false
}

/// Where the pointer is, in pixels from the top left of the main screen.
pub fn cursor() -> (i32, i32) {
    let (p, u) = (NSEvent::mouseLocation(), unit() as f64);
    ((p.x * u) as i32, ((desk() - p.y) * u) as i32)
}

/// The window's place on the screen: left, top, right, bottom.
pub fn bounds(window: Win) -> (i32, i32, i32, i32) {
    let Some((w, ..)) = of(window) else { return (0, 0, 0, 0) };
    let (f, u, top) = (w.frame(), unit() as f64, desk());
    ((f.origin.x * u) as i32, ((top - f.origin.y - f.size.height) * u) as i32, ((f.origin.x + f.size.width) * u) as i32, ((top - f.origin.y) * u) as i32)
}

/// The size of the part of the window that holds the drawing.
pub fn client(window: Win) -> (i32, i32) {
    let Some((w, ..)) = of(window) else { return (0, 0) };
    let (f, u) = (w.contentLayoutRect(), unit() as f64);
    ((f.size.width * u) as i32, (f.size.height * u) as i32)
}

/// A mouse button is down (left or right).
pub fn mouse_down() -> bool {
    NSEvent::pressedMouseButtons() & 3 != 0
}

/// A key, by virtual key code, is down.
pub fn key_down(vk: u16) -> bool {
    sys::is_down(vk as u32)
}

/// The settings window's own buttons: 0 minimise, 1 maximise or restore, 2 close.
pub fn window_button(window: Win, n: u8) {
    let Some((w, ..)) = of(window) else { return };
    match n {
        0 => w.miniaturize(None),
        1 => w.performZoom(None),
        _ => close_page(window),
    }
}

/// What closing the settings window does besides hiding it.
fn close_page(window: Win) {
    hide(window);
    with(|a| {
        a.end_edit(crate::edit::KEEP);
        if a.capturing {
            a.capturing = false;
            a.register();
        }
        a.capturing_talk = false;
        sys::capture_talk_key(std::ptr::null_mut());
        a.query.clear();
        None
    });
}

/// Opens a file, a folder or an address the way the system would.
pub fn open(path: &std::path::Path) {
    #[cfg(feature = "uitest")]
    return sys::probe("opened.txt", &path.to_string_lossy());
    let _ = std::process::Command::new("/usr/bin/open").arg(path).spawn();
}

/// Tells the main window that the engine or a download has news.
pub fn wake(window: Win) -> bool {
    post(window, ENGINE, 0, 0);
    true
}

/// The program ends.
pub fn quit(_window: Win) {
    NSApplication::sharedApplication(main_thread()).terminate(None);
}

/// The menu bar icon again, for a new state of the update.
pub fn tray_refresh(_window: Win) {
    set_tray();
}

/// A note, as the system shows them.
pub fn balloon(_window: Win, text: &str) {
    let quote = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!("display notification \"{}\" with title \"Dictagram\"", quote(text));
    let _ = std::process::Command::new("/usr/bin/osascript").args(["-e", &script]).spawn();
}

/// What a file dialog offers.
#[derive(Clone, Copy)]
pub enum Filter {
    Media,
    Models,
}

pub fn save_as(_owner: Win, name: &str) -> Option<PathBuf> {
    #[cfg(feature = "uitest")]
    return sys::picked().into_iter().next();
    let panel = NSSavePanel::savePanel(main_thread());
    panel.setNameFieldStringValue(&NSString::from_str(name));
    focus_app();
    if panel.runModal() != 1 {
        return None;
    }
    panel.URL().and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string()))
}

pub fn pick_file(owner: Win, filter: Filter) -> Option<PathBuf> {
    pick_files(owner, filter, false).into_iter().next()
}

pub fn pick_files(_owner: Win, _filter: Filter, many: bool) -> Vec<PathBuf> {
    #[cfg(feature = "uitest")]
    return sys::picked();
    let panel = NSOpenPanel::openPanel(main_thread());
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(many);
    focus_app();
    if panel.runModal() != 1 {
        return Vec::new();
    }
    panel.URLs().iter().filter_map(|u| u.path()).map(|p| PathBuf::from(p.to_string())).collect()
}

pub fn pick_folder(_owner: Win, title: &str) -> Option<PathBuf> {
    let panel = NSOpenPanel::openPanel(main_thread());
    panel.setCanChooseFiles(false);
    panel.setCanChooseDirectories(true);
    panel.setCanCreateDirectories(true);
    panel.setMessage(Some(&NSString::from_str(title)));
    focus_app();
    if panel.runModal() != 1 {
        return None;
    }
    panel.URLs().iter().next().and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string()))
}

/// A dialog needs the program to be the active one.
fn focus_app() {
    #[allow(deprecated)]
    NSApplication::sharedApplication(main_thread()).activateIgnoringOtherApps(true);
}

// ---- drawing ----

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    fn CGColorSpaceRelease(space: *mut c_void);
    fn CGBitmapContextCreate(data: *mut c_void, w: usize, h: usize, bits: usize, row: usize, space: *mut c_void, info: u32) -> *mut c_void;
    fn CGBitmapContextCreateImage(context: *mut c_void) -> *mut c_void;
    fn CGContextRelease(context: *mut c_void);
    fn CGContextDrawImage(context: *mut c_void, rect: NSRect, image: *mut c_void);
    fn CGContextSaveGState(context: *mut c_void);
    fn CGContextRestoreGState(context: *mut c_void);
    fn CGContextTranslateCTM(context: *mut c_void, x: f64, y: f64);
    fn CGContextScaleCTM(context: *mut c_void, x: f64, y: f64);
    fn CGImageRelease(image: *mut c_void);
    fn CGContextClearRect(context: *mut c_void, rect: NSRect);
}

/// A picture the system can draw, from what the program drew; the caller releases it.
fn image_of(pix: &Pixmap) -> *mut c_void {
    unsafe {
        let space = CGColorSpaceCreateDeviceRGB();
        // premultiplied red, green, blue, alpha: what tiny-skia keeps
        let mut data = pix.data().to_vec();
        let context = CGBitmapContextCreate(data.as_mut_ptr().cast(), pix.width() as usize, pix.height() as usize, 8, pix.width() as usize * 4, space, 1);
        CGColorSpaceRelease(space);
        if context.is_null() {
            return std::ptr::null_mut();
        }
        let image = CGBitmapContextCreateImage(context);
        CGContextRelease(context);
        image
    }
}

/// Shows the picture, with its transparency, as the whole of a window; (x, y) is where its top
/// left goes, except for the settings window, which keeps the place the person gave it.
pub fn present(window: Win, pix: &Pixmap, x: i32, y: i32, alpha: u8) {
    let Some((w, view, role)) = of(window) else { return };
    let image = image_of(pix);
    view.ivars().image.replace(image);
    if role != Role::Page {
        let u = unit() as f64;
        let (pw, ph) = (pix.width() as f64 / u, pix.height() as f64 / u);
        let frame = NSRect::new(NSPoint::new(x as f64 / u, desk() - y as f64 / u - ph), NSSize::new(pw, ph));
        w.setFrame_display(frame, false);
        w.setAlphaValue(alpha as f64 / 255.0);
    }
    view.setNeedsDisplay(true);
}

// ---- the view that shows a picture and hears the mouse ----

pub struct CanvasVars {
    role: Cell<u8>,
    /// The picture, a CGImage this view owns.
    image: Cell<*mut c_void>,
}

trait Replace {
    fn replace(&self, new: *mut c_void);
}

impl Replace for Cell<*mut c_void> {
    fn replace(&self, new: *mut c_void) {
        let old = Cell::replace(self, new);
        if !old.is_null() {
            unsafe { CGImageRelease(old) };
        }
    }
}

/// Where the mouse is in a view, in pixels from its top left.
fn spot(view: &NSView, event: &NSEvent) -> (f32, f32) {
    let p = view.convertPoint_fromView(event.locationInWindow(), None);
    (p.x as f32 * unit(), p.y as f32 * unit())
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "DictagramCanvas"]
    #[ivars = CanvasVars]
    pub struct Canvas;

    impl Canvas {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(isOpaque))]
        fn is_opaque(&self) -> bool {
            self.ivars().role.get() == 2
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let image = self.ivars().image.get();
            let Some(context) = objc2_app_kit::NSGraphicsContext::currentContext() else { return };
            let context: *mut c_void = unsafe { msg_send![&*context, CGContext] };
            if context.is_null() {
                return;
            }
            let bounds = self.bounds();
            unsafe {
                CGContextClearRect(context, bounds);
                if image.is_null() {
                    return;
                }
                // the view is flipped, the picture is not: it is turned back as it is drawn
                CGContextSaveGState(context);
                CGContextTranslateCTM(context, 0.0, bounds.size.height);
                CGContextScaleCTM(context, 1.0, -1.0);
                CGContextDrawImage(context, bounds, image);
                CGContextRestoreGState(context);
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let (x, y) = spot(self, event);
            let next = match self.ivars().role.get() {
                0 => with(|a| a.click(x, y)),
                1 => with(|a| a.click_menu(x, y)),
                _ => with(|a| a.click_page(x, y)),
            };
            if let Some(n) = next {
                after(n);
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if self.ivars().role.get() != 2 {
                return;
            }
            let (x, y) = spot(self, event);
            // what is not a button is a title bar: it moves the window
            let mut free = false;
            with(|a| {
                free = !a.page_hits.iter().any(|h| crate::canvas::inside(h.0, x, y));
                None
            });
            if free {
                if let Some(w) = self.window() {
                    w.performWindowDragWithEvent(event);
                }
            }
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            if self.ivars().role.get() == 2 {
                let at = spot(self, event);
                with(|a| {
                    a.hover_at(Some(at));
                    None
                });
            }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            if self.ivars().role.get() == 2 {
                with(|a| {
                    a.hover_at(None);
                    None
                });
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            if self.ivars().role.get() == 2 {
                let d = event.scrollingDeltaY();
                let delta = if event.hasPreciseScrollingDeltas() { d * 4.0 } else { d * 120.0 };
                with(|a| {
                    a.wheel(delta.clamp(-32000.0, 32000.0) as i16);
                    None
                });
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if self.ivars().role.get() != 2 {
                return;
            }
            let vk = sys::virtual_key(event.keyCode());
            let escape = vk == 0x1B;
            let mut close = false;
            with(|a| {
                if !escape || a.capturing {
                    a.capture(vk as u16);
                } else if a.query.is_empty() {
                    close = true;
                } else {
                    a.query.clear();
                    a.refresh();
                }
                None
            });
            if close {
                if let Some(w) = self.window() {
                    close_page(Retained::as_ptr(&w) as Win);
                }
                return;
            }
            // delete is Backspace; the rest is typed text
            if event.keyCode() == 0x33 {
                with(|a| {
                    a.type_char(8);
                    None
                });
            } else if let Some(text) = event.characters() {
                for c in text.to_string().chars() {
                    with(|a| {
                        a.type_char(c as u32);
                        None
                    });
                }
            }
        }
    }

    unsafe impl NSObjectProtocol for Canvas {}
);

impl Canvas {
    fn new(mtm: MainThreadMarker, role: Role, frame: NSRect) -> Retained<Canvas> {
        let this = mtm.alloc::<Canvas>().set_ivars(CanvasVars { role: Cell::new(role as u8), image: Cell::new(std::ptr::null_mut()) });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

// ---- the object that hears the system: the menu bar icon, the settings window's comings and goings ----

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "DictagramHub"]
    pub struct Hub;

    impl Hub {
        #[unsafe(method(trayClicked:))]
        fn tray_clicked(&self, _sender: Option<&AnyObject>) {
            let right = NSApplication::sharedApplication(main_thread()).currentEvent().is_some_and(|e| e.r#type() == objc2_app_kit::NSEventType::RightMouseUp);
            let next = with(|a| {
                if right {
                    let at = cursor();
                    a.open_menu(Menu::Tray, at.0, at.1 + (14.0 * a.s) as i32);
                } else {
                    a.show_page();
                }
                None
            });
            if let Some(n) = next {
                after(n);
            }
        }
    }

    unsafe impl NSObjectProtocol for Hub {}

    unsafe impl NSApplicationDelegate for Hub {
        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _n: &NSNotification) {
            with(|a| {
                a.keep_edits();
                None
            });
        }
    }

    unsafe impl NSWindowDelegate for Hub {
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, sender: &NSWindow) -> bool {
            close_page(sender as *const NSWindow as Win);
            false
        }

        #[unsafe(method(windowDidResignKey:))]
        fn resigned(&self, _n: &NSNotification) {
            // left for another app while waiting for a key: the old one keeps working
            with(|a| {
                if std::mem::take(&mut a.capturing_talk) {
                    sys::capture_talk_key(std::ptr::null_mut());
                    a.refresh();
                }
                if a.capturing {
                    a.capturing = false;
                    a.register();
                    a.refresh();
                }
                None
            });
        }

        #[unsafe(method(windowDidResize:))]
        fn resized(&self, _n: &NSNotification) {
            with(|a| {
                a.end_edit(crate::edit::KEEP);
                a.refresh();
                None
            });
        }
    }
);

fn make_window(mtm: MainThreadMarker, role: Role, size: NSSize, style: NSWindowStyleMask) -> (Retained<NSWindow>, Retained<Canvas>) {
    let frame = NSRect::new(NSPoint::new(200.0, 200.0), size);
    let window: Retained<NSWindow> = if role == Role::Page {
        unsafe { NSWindow::initWithContentRect_styleMask_backing_defer(mtm.alloc(), frame, style, NSBackingStoreType::Buffered, false) }
    } else {
        let panel = unsafe { NSPanel::initWithContentRect_styleMask_backing_defer(mtm.alloc(), frame, style, NSBackingStoreType::Buffered, false) };
        panel.setFloatingPanel(true);
        panel.setBecomesKeyOnlyIfNeeded(true);
        Retained::into_super(panel)
    };
    unsafe { window.setReleasedWhenClosed(false) };
    let view = Canvas::new(mtm, role, NSRect::new(NSPoint::new(0.0, 0.0), size));
    window.setContentView(Some(&view));
    (window, view)
}

fn register(window: Retained<NSWindow>, view: Retained<Canvas>, role: Role) -> Win {
    let ptr = Retained::as_ptr(&window) as Win;
    WINDOWS.with(|w| w.borrow_mut().push(State { window, view, role }));
    ptr
}

fn floating(mtm: MainThreadMarker, role: Role) -> Win {
    let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
    let (window, view) = make_window(mtm, role, NSSize::new(10.0, 10.0), style);
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window.setHasShadow(false);
    window.setLevel(25); // above the floating windows, as menus are
    window.setHidesOnDeactivate(false);
    window.setCollectionBehavior(NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary | NSWindowCollectionBehavior::Stationary);
    register(window, view, role)
}

/// The settings window: its size, its look, hidden until asked for. (Window, glass, scale.)
fn page(mtm: MainThreadMarker, hub: &Hub) -> (Win, bool, f32) {
    let u = unit() as f64;
    let size = NSSize::new(590.0 / u * u / u * u, 560.0);
    let _ = size;
    let (w, h) = (590.0, 560.0f64.min(desk() - 120.0));
    let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable | NSWindowStyleMask::Resizable | NSWindowStyleMask::FullSizeContentView;
    let (window, view) = make_window(mtm, Role::Page, NSSize::new(w, h), style);
    window.setTitle(&NSString::from_str("Dictagram Settings"));
    window.setTitlebarAppearsTransparent(true);
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    for button in [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton] {
        if let Some(b) = window.standardWindowButton(button) {
            b.setHidden(true);
        }
    }
    window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(0.07, 0.07, 0.07, 1.0)));
    window.setMinSize(NSSize::new(500.0, 420.0));
    window.setAcceptsMouseMovedEvents(true);
    window.setDelegate(Some(ProtocolObject::from_ref(hub)));
    window.center();
    let options = NSTrackingAreaOptions::MouseMoved | NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::InVisibleRect;
    let area = unsafe { NSTrackingArea::initWithRect_options_owner_userInfo(mtm.alloc(), NSRect::ZERO, options, Some(&view), None) };
    view.addTrackingArea(&area);
    (register(window, view, Role::Page), false, unit())
}

// ---- the menu bar icon ----

fn icon(update: bool) -> Option<Retained<NSImage>> {
    let side = (22.0 * unit()) as u32;
    let mut pix = mark::draw(side);
    if update {
        let n = side as f32;
        canvas::disc(&mut pix, n * 0.72, n * 0.28, n * 0.28, [255, 255, 255, 255]);
        canvas::disc(&mut pix, n * 0.72, n * 0.28, n * 0.21, [255, 69, 58, 255]);
    }
    let png = pix.encode_png().ok()?;
    let data = objc2_foundation::NSData::with_bytes(&png);
    let image = NSImage::initWithData(NSImage::alloc(), &data)?;
    image.setSize(NSSize::new(18.0, 18.0));
    Some(image)
}

fn set_tray() {
    let news = update::waiting();
    TRAY.with(|t| {
        let t = t.borrow();
        let Some(item) = t.as_ref() else { return };
        if let Some(button) = item.button(main_thread()) {
            button.setImage(icon(news.is_some()).as_deref());
            let tip = match &news {
                Some((version, true)) => format!("Dictagram: version {version} is ready to install"),
                Some((version, false)) => format!("Dictagram: version {version} is available"),
                None => "Dictagram".into(),
            };
            button.setToolTip(Some(&NSString::from_str(&tip)));
        }
    });
}

fn add_tray(mtm: MainThreadMarker, hub: &Hub) {
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(-1.0);
    if let Some(button) = item.button(mtm) {
        unsafe {
            button.setTarget(Some(hub));
            button.setAction(Some(sel!(trayClicked:)));
            let _ = button.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
        }
    }
    TRAY.with(|t| *t.borrow_mut() = Some(item));
    set_tray();
}

/// Opens the windows, starts the program and runs it until it is told to end.
pub fn run() {
    let mtm = main_thread();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory); // no icon in the Dock
    let hub: Retained<Hub> = unsafe { msg_send![mtm.alloc::<Hub>(), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*hub)));
    sys::heal_autostart(sys::Config::load().autostart);
    let main = floating(mtm, Role::Panel);
    let popup = floating(mtm, Role::Menu);
    let (page, glass, s) = page(mtm, &hub);
    add_tray(mtm, &hub);
    crate::launch(main, page, popup, glass, s);
    HUB.with(|h| *h.borrow_mut() = Some(hub));
    app.run();
}

#[allow(dead_code)]
fn unused() -> (HashMap<u8, u8>, AtomicU64, NSURL, Allocated<NSObject>) {
    unreachable!()
}
