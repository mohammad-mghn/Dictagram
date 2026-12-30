//! One subtitle line, edited where it is. The macOS version does not float a text box over the
//! row yet: the line keeps its words, and editing is done in the saved file.
use crate::shell::Win;

pub const DONE: u32 = 0;
pub const KEEP: usize = 0;
pub const DROP: usize = 1;
pub const NEXT: usize = 2;
pub const BACK: usize = 3;
pub const CLOSE: usize = 4;

pub struct Field {
    pub hwnd: Win,
    pub line: usize,
    /// The file whose line this is.
    pub of: std::path::PathBuf,
    text: String,
}

/// `area` is in the owner's client pixels.
pub fn open(owner: Win, line: usize, text: &str, _area: [f32; 4], _s: f32, _rtl: bool) -> Field {
    Field { hwnd: owner, line, of: Default::default(), text: text.to_string() }
}

impl Field {
    pub fn text(&self) -> String {
        self.text.clone()
    }

    pub fn close(self) {}
}

thread_local!(static OPEN: std::cell::RefCell<Option<Field>> = const { std::cell::RefCell::new(None) });

pub fn put(f: Field) {
    OPEN.with(|o| *o.borrow_mut() = Some(f));
}

/// The file whose line is open.
pub fn file() -> Option<std::path::PathBuf> {
    OPEN.with(|o| o.borrow().as_ref().map(|f| f.of.clone()))
}

pub fn take() -> Option<Field> {
    OPEN.with(|o| o.borrow_mut().take())
}

pub fn is(hwnd: isize) -> bool {
    OPEN.with(|o| o.borrow().as_ref().is_some_and(|f| f.hwnd as isize == hwnd))
}
