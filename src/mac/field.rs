//! Where the words go. The program in front is asked, through the Accessibility interface, what
//! has the keyboard: a text box takes the words (typed), a program that does not say gets them
//! with a note (blind), and a window with no text box only gets them copied.
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::mpsc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

use crate::cf;
use crate::shell::Win;

/// Marks the mouse clicks that the program makes itself.
pub const OWN_CLICK: usize = 0x44_47;

/// Whether to move the keyboard to a text box, and which one to take when there are several.
#[derive(Clone, Copy, PartialEq)]
pub enum Seek {
    Off,
    Lowest,
    Largest,
}

/// What becomes of the words; they are on the clipboard in every case.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Way {
    /// A text box has the keyboard: typed.
    Typed,
    /// The program does not say where the keyboard is: typed, with a note on how to get them back.
    Blind,
    /// Nothing can take them: copied, with a note.
    Copied,
}

/// A dictation on its way to its box.
pub struct Job {
    pub id: u64,
    pub window: isize,
    pub text: String,
    /// Going in: `Copied` when it must not be typed. Coming out: what to do.
    pub way: Way,
    pub seek: Seek,
    /// Coming out: what the box held just before the words go in, when it will say.
    pub before: Option<String>,
}

type Element = cf::Ref;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateSystemWide() -> Element;
    fn AXUIElementCopyAttributeValue(element: Element, attribute: cf::Ref, value: *mut cf::Ref) -> i32;
    fn AXUIElementSetMessagingTimeout(element: Element, seconds: f32) -> i32;
}

/// The text attribute `name` of an element, if it has one.
fn attribute(element: Element, name: &str) -> Option<cf::Ref> {
    let key = cf::Owned(cf::string(name));
    let mut value: cf::Ref = std::ptr::null();
    let code = unsafe { AXUIElementCopyAttributeValue(element, key.0, &mut value) };
    (code == 0 && !value.is_null()).then_some(value)
}

/// Roles whose boxes take typed words.
fn typing(role: &str) -> bool {
    matches!(role, "AXTextField" | "AXTextArea" | "AXComboBox" | "AXSearchField")
}

/// What the program in front says has the keyboard.
fn ask() -> (Way, Option<String>) {
    unsafe {
        let all = cf::Owned(AXUIElementCreateSystemWide());
        if all.0.is_null() {
            return (Way::Blind, None);
        }
        AXUIElementSetMessagingTimeout(all.0, 0.4);
        let Some(focused) = attribute(all.0, "AXFocusedUIElement").map(cf::Owned) else {
            // nothing answers: a program that keeps its boxes to itself (a browser before it
            // has been asked, a game), or no box at all
            return (Way::Blind, None);
        };
        let role = attribute(focused.0, "AXRole").map(cf::Owned).and_then(|r| cf::text(r.0)).unwrap_or_default();
        let text = attribute(focused.0, "AXValue").map(cf::Owned).and_then(|v| cf::text(v.0));
        if typing(&role) || role == "AXWebArea" {
            (Way::Typed, text)
        } else if role.is_empty() {
            (Way::Blind, None)
        } else {
            (Way::Copied, None)
        }
    }
}

static DONE: Mutex<Vec<Job>> = Mutex::new(Vec::new());
static LOST: AtomicBool = AtomicBool::new(false);

/// Gets the box ready away from the window's own thread, then posts `message` to `notify`.
/// Jobs come out in the order they went in.
pub fn send(job: Job, notify: Win, message: u32) {
    static QUEUE: OnceLock<mpsc::Sender<(Job, isize, u32)>> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<(Job, isize, u32)>();
        std::thread::spawn(move || {
            for (mut job, notify, message) in rx {
                if job.way != Way::Copied {
                    let started = Instant::now();
                    let (way, before) = if cfg!(feature = "uitest") {
                        let told = |name: &str| std::env::var_os("DG_HITS").is_some_and(|d| std::path::PathBuf::from(d).join(name).exists());
                        (if told("no_target") { Way::Copied } else if told("blind") { Way::Blind } else { Way::Typed }, None)
                    } else {
                        std::panic::catch_unwind(ask).unwrap_or((Way::Copied, None))
                    };
                    (job.way, job.before) = (way, before);
                    note(&format!("{:?} {} ms", job.way, started.elapsed().as_millis()));
                }
                DONE.lock().unwrap().push(job);
                crate::shell::post(notify as Win, message, 0, 0);
            }
        });
        tx
    });
    let _ = queue.send((job, notify as isize, message));
}

/// The jobs that are ready to be typed or copied.
pub fn done() -> Vec<Job> {
    std::mem::take(&mut DONE.lock().unwrap())
}

/// One line per event, with no words in it, so a paste that goes wrong can be explained.
fn note(line: &str) {
    use std::io::Write;
    if cfg!(any(test, feature = "uitest")) {
        return;
    }
    let path = crate::sys::data_dir().join("paste.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 64 * 1024) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let _ = writeln!(file, "{now} {line}");
    }
}

/// Run when dictation starts: lets the program in front get its accessibility tree ready.
pub fn warm_up(_seek: Seek) {
    if cfg!(feature = "uitest") {
        return;
    }
    std::thread::spawn(|| {
        let _ = std::panic::catch_unwind(ask);
    });
}

/// After the paste: looks at the box once more, and says (through `lost`) when the words
/// are not in it. `before` is what it held before.
pub fn check(before: String, notify: Win, message: u32) {
    if cfg!(feature = "uitest") {
        return;
    }
    let notify = notify as isize;
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(350));
        let (_, now) = std::panic::catch_unwind(ask).unwrap_or((Way::Copied, None));
        if now.as_deref() == Some(before.as_str()) {
            LOST.store(true, Relaxed);
            crate::shell::post(notify as Win, message, 0, 0);
        }
    });
}

/// True once when the last paste did not land.
pub fn lost() -> bool {
    LOST.swap(false, Relaxed)
}

#[allow(dead_code)]
type Unused = *mut c_void;
