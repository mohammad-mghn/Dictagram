#[cfg(windows)]
#[path = "win/shell.rs"]
mod shell;
#[cfg(target_os = "macos")]
#[path = "mac/shell.rs"]
mod shell;
#[cfg(windows)]
mod audio;
#[cfg(target_os = "macos")]
#[path = "mac/audio.rs"]
mod audio;
#[cfg(target_os = "macos")]
#[path = "mac/cf.rs"]
mod cf;
mod canvas;
mod config;
mod download;
#[cfg(windows)]
mod edit;
#[cfg(target_os = "macos")]
#[path = "mac/edit.rs"]
mod edit;
mod downloads;
#[cfg(windows)]
mod field;
#[cfg(target_os = "macos")]
#[path = "mac/field.rs"]
mod field;
mod folders;
mod history;
mod jobs;
mod mark;
mod glow;
#[cfg(target_os = "macos")]
#[path = "mac/net.rs"]
mod net;
mod overlay;
mod page;
mod popup;
mod render;
mod settings;
#[cfg(windows)]
mod sys;
#[cfg(target_os = "macos")]
#[path = "mac/sys.rs"]
mod sys;
mod update;
mod worker;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
static TAIL: std::sync::Mutex<()> = std::sync::Mutex::new(());
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::shell::Win;

use dictagram::asr::language_name;

use crate::canvas::{Area, Backdrop, Painter, inside};
use crate::overlay::Hit;
use crate::settings::{Item, Tab};
use crate::sys::Config;
use crate::worker::{Cmd, Shared};

/// Tells the windows that something about an update changed.
pub(crate) fn update_news(hwnd: isize) -> impl Fn() + Clone + Send + 'static {
    move || {
        PAGE_NEWS.store(true, Ordering::SeqCst);
        news(hwnd);
    }
}

/// What the tray icon is showing about updates, and whether the last notice was about one.
static TRAY_NEWS: Mutex<Option<(String, bool)>> = Mutex::new(None);
pub(crate) static UPDATE_NOTICE: AtomicBool = AtomicBool::new(false);

/// A press shorter than this is a tap, not a hold.
const TAP_MS: u32 = 350;
pub(crate) const TOGGLE: i32 = 1;
const ESCAPE: i32 = 2;

/// Windows hands out posted messages before mouse clicks, so a backlog of them leaves every
/// button dead. Only one "there is news" message is ever waiting.
pub(crate) static NEWS: AtomicBool = AtomicBool::new(false);
/// A download, a file or a folder move changed what the settings window shows.
pub(crate) static PAGE_NEWS: AtomicBool = AtomicBool::new(false);
/// A repaint of the settings window is already on its way.
pub(crate) static PAGE_DUE: AtomicBool = AtomicBool::new(false);

pub(crate) fn news(hwnd: isize) {
    if !NEWS.swap(true, Ordering::SeqCst) && !shell::wake(hwnd as Win) {
        NEWS.store(false, Ordering::SeqCst);
    }
}

/// Closing a microphone can take a while on some devices, so the window never waits for it.
fn release(mic: Option<audio::Mic>) {
    if let Some(m) = mic {
        m.paused.store(true, Ordering::Relaxed); // nothing more of it is sent
        std::thread::spawn(move || drop(m));
    }
}

/// Work that runs a message loop of its own, so it happens outside the borrow of the app.
pub(crate) enum After {
    OpenFile,
    Import,
    ChooseFolder,
    ChooseOut,
    ExportHistory,
}

/// Which list the floating menu shows.
#[derive(Clone, Copy)]
pub(crate) enum Menu { Tray, Language, Mic, Silence, Files }

/// Choices for "stop after silence", in seconds; 0 never stops.
const SILENCE: [u32; 5] = [0, 3, 5, 10, 20];

fn silence_name(seconds: u32) -> String {
    if seconds == 0 { "Off".into() } else { format!("After {seconds} seconds") }
}

pub(crate) struct App {
    main: Win,
    page: Win,
    popup: Win,
    painter: Painter,
    cfg: Config,
    shared: Arc<Mutex<Shared>>,
    tx: Sender<Cmd>,
    files: Sender<jobs::Request>,
    /// Files picked or dropped that wait for Start.
    staged: Vec<PathBuf>,
    status: String,

    // the panel
    mic: Option<audio::Mic>,
    visible: bool,
    finishing: bool,
    /// Counts dictations: a new one may start while the last is still being written.
    utterance: u64,
    /// Where each dictation that is being written has to go.
    pending: HashMap<u64, Win>,
    target: Win,
    since: Instant,
    spoken: Duration,
    message: String,
    centre: i32,
    bottom: i32,
    /// Scale of the monitor the panel is on.
    ps: f32,
    hits: Vec<(Area, Hit)>,
    born: Instant,
    /// The picture behind the panel, the window that was in front then, and when to take it again.
    back: Option<Backdrop>,
    back_of: Win,
    regrab: Option<Instant>,
    /// The language recognised last (automatic mode).
    heard: String,
    /// The language in the pill: (the one before, the one now).
    pill: (String, String),
    swapped: Instant,
    copied: Option<Instant>,

    // the talk key
    /// The talk key is down since (Windows' milliseconds): its release says what was meant.
    down: Option<u32>,
    /// Pressed while hands-free: its release finishes, unless it turns out to be a shortcut.
    stopping: bool,
    /// The mouse was used with the key down.
    spoiled: bool,
    /// One short tap happened, waiting for the second.
    tap: bool,
    /// Hands-free: stays open until the next press.
    latched: bool,

    // the menu
    menu: Vec<popup::Entry>,
    menu_kind: Menu,
    menu_hits: Vec<(Area, usize)>,
    menu_back: Option<Backdrop>,
    menu_at: (i32, i32),
    menu_born: Instant,
    menu_closed: Option<Instant>,
    menu_open: bool,
    menu_s: f32,
    /// The settings row that opened it.
    menu_from: Option<Item>,
    hover: usize,

    // the settings window
    s: f32,
    glass: bool,
    tab: Tab,
    scroll: f32,
    full: f32,
    /// The Languages page's last reading of the disk.
    listed: std::cell::RefCell<Option<(Instant, page::Listing)>>,
    capturing: bool,
    /// "Other key" is waiting for one.
    capturing_talk: bool,
    page_hits: Vec<(Area, Item)>,
    page_hover: Option<Item>,
    /// A switch on its way to the other side.
    flip: Option<(Item, Instant)>,
    entered: Instant,
    onboard: Option<settings::onboard::Onboard>,
    query: String,
    board: downloads::Board,
    history: Vec<history::Entry>,
    /// When something was last heard, and how long the text was then (for stop after silence).
    heard_at: (Instant, usize),
    /// When the panel was last put back in front.
    raised: Instant,
}

thread_local!(pub(crate) static APP: RefCell<Option<App>> = const { RefCell::new(None) });

pub(crate) fn with(f: impl FnOnce(&mut App) -> Option<After>) -> Option<After> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.as_mut().and_then(f)))
}

fn paused(mic: &Option<audio::Mic>) -> bool {
    mic.as_ref().is_some_and(|m| m.paused.load(Ordering::Relaxed))
}

/// The short name of the model that writes a language, such as "en-fa".
fn model_name(code: &str) -> String {
    let pack = dictagram::asr::pack_for(&dictagram::models_dir(), code);
    pack.and_then(|p| p.file_stem().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default()
}

/// Under a language that has several models: each one, to choose right there.
fn model_entries(list: &mut Vec<popup::Entry>, i: usize, code: &str, parked: bool) {
    let dir = dictagram::models_dir();
    let own: Vec<(usize, &str)> = download::PACKS.iter().enumerate()
        .filter(|(_, p)| dir.join(p.0).exists() && p.0.trim_end_matches(".tzf").split('-').any(|c| c == code))
        .map(|(n, p)| (n, p.0))
        .collect();
    if own.len() < 2 {
        return;
    }
    let used = model_name(code);
    for (n, file) in own {
        let stem = file.trim_end_matches(".tzf");
        let names: Vec<&str> = stem.split('-').map(language_name).collect();
        let label = if names.len() == 1 { format!("{} only", names[0]) } else { names.join(" + ") };
        let mut e = popup::entry(1000 + i as u32 * 100 + n as u32, &label, stem == used);
        (e.indent, e.dim, e.tag) = (true, parked, stem.into());
        list.push(e);
    }
}

impl App {
    fn forced(&self) -> Option<String> {
        (!self.cfg.lang.is_empty()).then(|| self.cfg.lang.clone())
    }

    fn register(&mut self) {
        sys::set_talk_key(&self.cfg.talk_key);
        sys::hook_right_ctrl(self.main, shell::CTRL as i32);
        worker::KEEP_READY.store(self.cfg.keep_ready, Ordering::SeqCst);
        shell::unhotkey(self.main, TOGGLE);
        if self.cfg.combo && !shell::hotkey(self.main, TOGGLE, self.cfg.mods, self.cfg.vk) {
            self.status = format!("{} is used by another app. Pick another shortcut.", self.cfg.shortcut_name());
        }
    }

    /// One repaint of the settings window, after any mouse or key that is waiting.
    fn refresh(&self) {
        self.listed.borrow_mut().take();
        if !PAGE_DUE.swap(true, Ordering::SeqCst) {
            shell::timer(self.page, 7, 1);
        }
    }

    /// Starts listening, also while the previous dictation is still being written.
    fn start(&mut self) {
        drop(TAIL.lock()); // the previous sentence is queued first
        if self.visible && !self.finishing {
            return;
        }
        let open = self.visible;
        self.close_menu();
        // a chosen language whose model has gone falls back to Auto-Detect, rather than failing every time
        if !self.cfg.lang.is_empty() && !sys::installed().contains(&self.cfg.lang) {
            self.cfg.lang.clear();
        }
        self.utterance += 1;
        {
            let mut s = self.shared.lock().unwrap();
            s.words.clear();
            s.lang.clear();
            (s.sure, s.polishing, s.words_of) = (false, false, self.utterance);
        }
        let _ = self.tx.send(Cmd::Start { id: self.utterance, forced: self.forced(), mixed: self.cfg.mixed, paragraphs: self.cfg.paragraphs, words: sys::phrases(), langs: self.cfg.usable() });
        self.message.clear();
        self.heard_at = (Instant::now(), 0);
        match audio::start(self.tx.clone(), &self.cfg.mic) {
            Ok(m) => {
                self.mic = Some(m);
                if self.cfg.sounds {
                    sys::tick(true);
                }
            }
            Err(e) => self.message = e,
        }
        (self.visible, self.finishing, self.since, self.spoken) = (true, false, Instant::now(), Duration::ZERO);
        (self.latched, self.tap, self.down, self.stopping, self.spoiled) = (true, false, None, false, false);
        (self.pill, self.copied) = (Default::default(), None);
        self.heard.clear();
        jobs::DICTATING.store(true, Ordering::SeqCst);
        field::warm_up(if self.cfg.paste { self.seek() } else { field::Seek::Off });
        self.target = shell::front();
        for timer in [2, 3, 4] {
            shell::kill_timer(self.main, timer);
        }
        if !open {
            let screen = shell::screen_of(self.target);
            self.ps = screen.scale * self.cfg.panel_scale();
            self.centre = (screen.work.0 + screen.work.2) / 2;
            self.bottom = screen.work.3 - (24.0 * self.ps) as i32;
            // take the picture of what is behind before the panel covers it
            if shell::visible(self.main) {
                shell::hide(self.main);
                shell::flush();
            }
            self.grab();
            self.born = Instant::now();
        }
        shell::hotkey(self.main, ESCAPE, 0, 0x1B);
        shell::timer(self.main, 1, 16);
        self.paint();
        shell::show(self.main);
        sys::raise(self.main);
        self.raised = Instant::now();
    }

    /// The picture behind the panel, for the glass.
    fn grab(&mut self) {
        let k = |v: f32| (v * self.ps).ceil() as i32;
        let (w, h) = (k(overlay::WIDTH), k(overlay::TALLEST));
        self.back = Backdrop::grab(self.centre - w / 2, self.bottom - h, w, h + k(24.0));
        self.back_of = shell::front();
        self.regrab = None;
    }

    /// Another window came forward while the panel is open: the glass has to show that one.
    fn follow(&mut self) {
        let front = shell::front();
        // it stays in front of everything, also of windows that put themselves there after it
        if !self.menu_open && (front != self.back_of || self.raised.elapsed() >= Duration::from_millis(400)) {
            self.raised = Instant::now();
            sys::raise(self.main);
        }
        if front != self.back_of {
            self.back_of = front;
            self.regrab = Some(Instant::now() + Duration::from_millis(350));
        }
        if self.regrab.is_some_and(|t| Instant::now() >= t) {
            self.regrab = None;
            // left out of captures for one frame, so it can see what is under itself
            if shell::exclude_from_capture(self.main, true) {
                shell::flush();
                self.grab();
                shell::exclude_from_capture(self.main, false);
            }
        }
    }

    /// The talk key. What a tap and a hold do is the person's choice (`cfg.talk_mode`); `at` is
    /// when it happened, so that a slow start never turns a hold into a tap.
    fn ctrl(&mut self, what: usize, at: u32) {
        let at = if at == 0 { shell::ticks() } else { at };
        match what {
            0 => {
                if std::mem::take(&mut self.stopping) {
                    return self.finish();
                }
                let Some(since) = self.down.take() else { return };
                let brief = at.wrapping_sub(since) < TAP_MS;
                let mode = self.cfg.talk_mode.clone();
                // Ctrl + click or Ctrl + wheel: nothing was meant to be said
                if std::mem::take(&mut self.spoiled) && (brief || mode == "tap") && self.shared.lock().unwrap().words.is_empty() {
                    return self.cancel();
                }
                match mode.as_str() {
                    "tap" => self.latched = true,
                    "hold" if brief => self.cancel(),
                    "double" if brief => {
                        self.tap = true;
                        shell::timer(self.main, 3, 400);
                    }
                    "tap-hold" if brief => self.latched = true,
                    _ => self.finish(),
                }
            }
            2 => {
                self.stopping = false;
                if self.down.take().is_some() {
                    self.cancel();
                }
            }
            // while holding: Shift or Print Screen; repeats find nothing left to do
            4 => {
                self.stopping = false;
                if self.down.take().is_some() {
                    self.latched = true;
                }
            }
            5 => (self.stopping, self.spoiled) = (false, true),
            _ if !self.visible || self.finishing => {
                self.start();
                if what == 1 {
                    (self.latched, self.down) = (false, Some(at));
                }
            }
            _ if self.tap => {
                (self.tap, self.latched) = (false, true);
                shell::kill_timer(self.main, 3);
            }
            _ if self.latched => self.stopping = true,
            _ => {}
        }
    }

    fn finish(&mut self) {
        if !self.visible || self.finishing {
            return;
        }
        if !paused(&self.mic) {
            self.spoken += self.since.elapsed();
        }
        self.since = Instant::now();
                self.finishing = true;
        self.pending.insert(self.utterance, self.target);
        let sounds = self.cfg.sounds && self.mic.is_some();
        let (mic, tx, id) = (self.mic.take(), self.tx.clone(), self.utterance);
        // off the UI thread: the microphone hears the last syllable before it closes
        std::thread::spawn(move || { let tail = TAIL.lock(); drop(mic); let _ = tx.send(Cmd::Stop(id)); drop(tail); if sounds { sys::tick(false); } });
        self.paint();
    }

    /// Hands-free ends by itself once nothing new has been heard for the chosen time.
    fn auto_stop(&mut self) {
        if self.cfg.auto_stop == 0 || !self.latched || self.finishing || self.mic.is_none() || paused(&self.mic) {
            self.heard_at.0 = Instant::now();
            return;
        }
        let length: usize = self.shared.lock().unwrap().words.iter().map(|w| w.0.len()).sum();
        if length != self.heard_at.1 || f32::from_bits(audio::LEVEL.load(Ordering::Relaxed)) > 0.25 {
            self.heard_at = (Instant::now(), length);
        } else if self.heard_at.0.elapsed() >= Duration::from_secs(self.cfg.auto_stop as u64) {
            self.finish();
        }
    }

    /// Says so in the panel when nothing can be coming from the microphone.
    fn check_mic(&mut self) {
        let Some(mic) = self.mic.as_ref().filter(|_| !self.finishing) else { return };
        match mic.trouble() {
            Some(trouble) => self.message = trouble.into(),
            None if self.message.starts_with("The microphone") => self.message.clear(),
            None => {}
        }
    }

    fn cancel(&mut self) {
        worker::CANCELLED.store(self.utterance, Ordering::SeqCst); // the engine drops what is left of it
        release(self.mic.take());
        self.pending.remove(&self.utterance);
        let _ = self.tx.send(Cmd::Cancel);
        self.hide();
    }

    fn hide(&mut self) {
        release(self.mic.take());
        (self.visible, self.finishing) = (false, false);
        (self.down, self.tap, self.stopping, self.back) = (None, false, false, None);
        self.close_menu();
        jobs::DICTATING.store(false, Ordering::SeqCst);
        for timer in [1, 2, 3] {
            shell::kill_timer(self.main, timer);
        }
        shell::unhotkey(self.main, ESCAPE);
        shell::hide(self.main);
    }

    fn paint(&mut self) {
        let (words, lang, sure, polishing) = {
            let s = self.shared.lock().unwrap();
            if s.words_of == self.utterance { (s.words.clone(), s.lang.clone(), s.sure, s.polishing) } else { Default::default() }
        };
        if !lang.is_empty() && (sure || !words.is_empty()) {
            self.heard = lang;
        }
        let name = match (self.cfg.lang.as_str(), self.heard.as_str()) {
            ("", "") => "Detecting\u{2026}",
            ("", heard) => language_name(heard),
            (chosen, _) => language_name(chosen),
        };
        if name != self.pill.1 {
            let name = name.to_string();
            self.pill = (std::mem::take(&mut self.pill.1), name);
            self.swapped = Instant::now();
        }
        let is_paused = paused(&self.mic);
        let view = overlay::View {
            language: self.pill.1.clone(),
            was: self.pill.0.clone(),
            swap: (self.swapped.elapsed().as_secs_f32() / 0.35).min(1.0),
            age: self.born.elapsed().as_secs_f32(),
            copied: self.copied.is_some_and(|t| t.elapsed() < Duration::from_millis(1400)),
            words,
            ms: if self.finishing || is_paused { self.spoken.as_millis() } else { (self.spoken + self.since.elapsed()).as_millis() },
            level: f32::from_bits(audio::LEVEL.load(Ordering::Relaxed)),
            paused: is_paused,
            finishing: self.finishing,
            polishing,
            clock: self.since.elapsed().as_secs_f32(),
            message: self.message.clone(),
            update: update::waiting().is_some(),
        };
        // slides up into place when it opens
        let left = 1.0 - (self.born.elapsed().as_secs_f32() / 0.22).min(1.0);
        let drop = (left * left * left * 28.0 * self.ps) as i32;
        let behind = self.back.as_ref().map(|b| (b, self.centre, self.bottom + drop));
        let (pix, hits) = overlay::draw(&mut self.painter, &view, self.ps, behind);
        self.hits = hits;
        #[cfg(feature = "uitest")]
        sys::probe("panel.txt", &self.hits.iter().map(|(a, h)| format!("{h:?}\t{}\t{}\n", a[0] + a[2] / 2.0, a[1] + a[3] / 2.0)).collect::<String>());
        canvas::present(self.main, &pix, self.centre - pix.width() as i32 / 2, self.bottom - pix.height() as i32 + drop, (255.0 * (1.0 - left * left)) as u8);
    }

    /// Puts a language away, or brings it back.
    pub(crate) fn archive(&mut self, code: &'static str) {
        let mut list: Vec<String> = self.cfg.archived.split(',').filter(|c| !c.is_empty()).map(String::from).collect();
        if let Some(i) = list.iter().position(|c| c == code) {
            list.remove(i);
        } else if self.cfg.active().len() <= 1 {
            self.status = "Keep at least one language active".into();
            return;
        } else {
            list.push(code.into());
            self.cfg.file_langs = self.cfg.file_langs.split(',').filter(|c| *c != code).collect::<Vec<_>>().join(",");
            if self.cfg.lang == code {
                self.cfg.lang.clear();
            }
        }
        self.cfg.archived = list.join(",");
        self.set_language(self.cfg.lang.clone());
    }

    fn set_language(&mut self, code: String) {
        self.cfg.lang = code;
        self.cfg.save();
        if self.visible {
            let _ = self.tx.send(Cmd::Language(self.forced()));
            self.paint();
        }
        self.refresh();
    }

    /// The small note that says where the text went; gone after a moment.
    fn toast(&mut self, message: &str) {
    #[cfg(feature = "uitest")]
    sys::note("toast.txt", &format!("{message}\n"));
        self.hits.clear();
        shell::hide(self.main);
        shell::flush();
        let size = overlay::toast(&mut self.painter, message, self.ps, None);
        let (w, h) = (size.width() as i32, size.height() as i32);
        let back = Backdrop::grab(self.centre - w / 2, self.bottom - h, w, h);
        let behind = back.as_ref().map(|b| (b, self.centre, self.bottom));
        let pix = overlay::toast(&mut self.painter, message, self.ps, behind);
        canvas::present(self.main, &pix, self.centre - w / 2, self.bottom - h, 255);
        shell::show(self.main);
        sys::raise(self.main);
        shell::timer(self.main, 4, 2600);
    }

    fn seek(&self) -> field::Seek {
        match (self.cfg.find_box, self.cfg.largest_box) {
            (false, _) => field::Seek::Off,
            (true, false) => field::Seek::Lowest,
            (true, true) => field::Seek::Largest,
        }
    }

    /// Puts a finished dictation where it belongs: typed if something takes text, else copied.
    fn deliver(&mut self, id: u64, target: Win, text: &str) -> bool {
        let tidied = dictagram::asr::tidy(text, self.cfg.no_period, self.cfg.latin_digits);
        let text = tidied.as_str();
        if text.is_empty() {
            return false;
        }
        if self.cfg.history {
            history::add(&mut self.history, text);
        }
        if !target.is_null() && shell::is_window(target) && shell::front() != target {
            shell::focus(target);
        }
        // for a moment after one window hands over to another, none is in front
        let mut window = shell::front();
        for _ in 0..20 {
            if !window.is_null() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            window = shell::front();
        }
        let paste = self.cfg.paste && window != self.page && !sys::out_of_reach(window);
        let way = if paste { field::Way::Typed } else { field::Way::Copied };
        field::send(field::Job { id, window: window as isize, text: text.to_owned(), way, seek: self.seek(), before: None }, self.main, shell::FIELD);
        true
    }

    /// Closes the popup if it is still the one that was waiting for these words.
    fn put_away(&mut self, id: u64) {
        if id == self.utterance && self.finishing {
            self.hide();
        }
    }

    /// The text box has the keyboard, or there is none: the words are typed or copied.
    fn place(&mut self) {
        for field::Job { id, window, text, way, before, .. } in field::done() {
            // closed with Escape while the box was being looked for
            if worker::CANCELLED.load(Ordering::SeqCst) != id {
                self.put_away(id);
                self.type_out(window as Win, &text, way, before);
            }
        }
        if field::lost() && self.cfg.paste_note {
            let note = "Not there? Press Ctrl + V.";
            if self.visible { self.balloon(note) } else { self.toast(note) }
        }
    }

    fn type_out(&mut self, window: Win, text: &str, way: field::Way, before: Option<String>) {
        // the keyboard may have moved on while the box was being looked for
        let way = if shell::front() == window { way } else { field::Way::Copied };
        let paste = way != field::Way::Copied;
        // Return is pressed only when the words are known to be in a box
        let enter = self.cfg.enter && way == field::Way::Typed;
        // a sentence that follows the last one gets a space, so the two don't stick together
        let spaced;
        let text = if paste && sys::follows_on(window) && text.starts_with(char::is_alphanumeric) {
            spaced = format!(" {text}");
            spaced.as_str()
        } else {
            text
        };
        if !sys::deliver(self.main, text, paste, enter) {
            self.balloon("The clipboard is busy, the text was not copied.");
            return;
        }
        if paste && !enter {
            sys::pasted(window);
            // with Return pressed the box empties itself, so there is nothing to compare
            if self.cfg.paste_note && way == field::Way::Typed {
                if let Some(before) = before {
                    field::check(before, self.main, shell::FIELD);
                }
            }
        }
        if !self.cfg.paste_note {
            return;
        }
        let note = match way {
            field::Way::Typed => return,
            field::Way::Blind => "Not there? Press Ctrl + V.",
            field::Way::Copied => "Copied. Press Ctrl + V to paste it.",
        };
        if self.visible { self.balloon(note) } else { self.toast(note) }
    }

    fn balloon(&self, text: &str) {
        UPDATE_NOTICE.store(false, Ordering::SeqCst);
    #[cfg(feature = "uitest")]
    sys::note("balloon.txt", &format!("{text}\n"));
        shell::balloon(self.main, text);
    }

    /// The engine or a download has news.
    fn update(&mut self) {
        let (results, error, notice) = {
            let mut s = self.shared.lock().unwrap();
            (std::mem::take(&mut s.results), std::mem::take(&mut s.error), s.notice.take())
        };
        let page_news = PAGE_NEWS.swap(false, Ordering::SeqCst) || !results.is_empty() || !error.is_empty() || notice.is_some();
        if !error.is_empty() {
            #[cfg(feature = "uitest")]
            sys::note("errors.txt", &format!("{error}\n"));
            if self.visible {
                self.message = error.clone();
                release(self.mic.take());
                self.finishing = true;
                shell::timer(self.main, 2, 4000);
            } else {
                self.balloon(&error);
            }
            self.status = error;
        }
        if let Some(n) = notice {
            self.balloon(&n);
            self.status = n;
        }
        self.mark_update();
        for (id, text) in results {
            let Some(target) = self.pending.remove(&id) else { continue };
            // the popup stays until the words are placed, so a slow program never looks like a hang
            if !self.deliver(id, target, &text) {
                self.put_away(id);
            }
        }
        // the popup repaints from its own timer; painting here as well only held back clicks
        if page_news {
            self.check_edit();
            self.refresh();
        }
    }

    /// Shows a waiting update: the dot on the tray icon, and once a notice that leads to About.
    fn mark_update(&mut self) {
        let news = update::waiting();
        let mut shown = TRAY_NEWS.lock().unwrap();
        if *shown != news {
            shell::tray_refresh(self.main);
            *shown = news;
        }
        drop(shown);
        if let Some(n) = update::announce() {
            self.balloon(&n);
            UPDATE_NOTICE.store(true, Ordering::SeqCst);
        }
    }

    fn open_about(&mut self) {
        (self.tab, self.scroll) = (Tab::About, 0.0);
        self.show_page();
    }

    fn entries(&self, kind: Menu) -> Vec<popup::Entry> {
        let mut list = Vec::new();
        match kind {
            Menu::Mic => {
                list.push(popup::entry(200, "Windows default", self.cfg.mic.is_empty()));
                for (i, name) in audio::devices().iter().enumerate() {
                    list.push(popup::entry(201 + i as u32, name, *name == self.cfg.mic));
                }
                return list;
            }
            Menu::Silence => return SILENCE.iter().enumerate().map(|(i, &s)| popup::entry(300 + i as u32, &silence_name(s), s == self.cfg.auto_stop)).collect(),
            Menu::Files => return self.file_entries(),
            _ => {}
        }
        let tray = matches!(kind, Menu::Tray);
        if tray {
            if let Some((version, ready)) = update::waiting() {
                let label = if ready { format!("Update to {version} and restart") } else { format!("Download version {version}") };
                list.extend([popup::entry(7, &label, false), popup::separator()]);
            }
            list.extend([popup::entry(1, "Start dictation", false), popup::entry(2, "Transcribe audio file\u{2026}", false)]);
            if !self.history.is_empty() {
                list.push(popup::entry(6, "Copy last dictation", false));
            }
            list.push(popup::separator());
        }
        list.push(popup::entry(100, "Auto-Detect", self.cfg.lang.is_empty()));
        let all = sys::languages();
        for parked in [false, true] {
            if parked && all.iter().any(|c| self.cfg.parked(c)) {
                list.push(popup::header("Archived"));
            }
            for (i, code) in all.iter().enumerate().filter(|(_, c)| self.cfg.parked(c) == parked) {
                let mut e = popup::entry(101 + i as u32, language_name(code), *code == self.cfg.lang);
                e.dim = parked;
                e.tag = model_name(code);
                list.push(e);
                if !tray {
                    model_entries(&mut list, i, code, parked);
                }
            }
        }
        list.push(popup::separator());
        if tray {
            list.extend([popup::entry(3, "Settings", false), popup::entry(4, "Quit Dictagram", false)]);
        } else {
            list.push(popup::entry(5, "Add languages\u{2026}", false));
        }
        list
    }

    fn draw_menu(&mut self) -> popup::Drawn {
        let (at, work) = (self.menu_at, shell::screen_at(self.menu_at.0, self.menu_at.1).work);
        // towards whichever side has more room
        let down = work.3 - at.1 > at.1 - work.1;
        let tallest = if down { work.3 - at.1 } else { at.1 - work.1 };
        popup::draw(&mut self.painter, &self.menu, self.hover, self.menu_s, tallest as f32, self.menu_back.as_ref(), |w, h| {
            let y = if down { at.1.min(work.3 - h) } else { at.1 - h };
            (at.0.min(work.2 - w).max(work.0), y.max(work.1))
        })
    }

    /// Opens the menu at (x, bottom) in screen pixels: above that point, or below it if there is more room.
    fn open_menu(&mut self, kind: Menu, x: i32, bottom: i32) {
        self.close_menu();
        self.menu_from = None;
        (self.menu, self.menu_kind) = (self.entries(kind), kind);
        (self.menu_at, self.hover) = ((x, bottom), usize::MAX);
        self.menu_s = shell::screen_at(x, bottom).scale;
        // a first pass finds where it will be, so the picture behind it can be taken
        let first = self.draw_menu();
        self.menu_back = Backdrop::grab(first.at.0, first.at.1, first.pix.width() as i32, first.pix.height() as i32);
        (self.menu_born, self.menu_open) = (Instant::now(), true);
        self.paint_menu();
        shell::hotkey(self.main, ESCAPE, 0, 0x1B);
        sys::raise(self.popup);
        shell::timer(self.main, 5, 16);
    }

    fn paint_menu(&mut self) {
        let drawn = self.draw_menu();
        self.menu_hits = drawn.hits;
        #[cfg(feature = "uitest")]
        sys::probe("menu.txt", &self.menu_hits.iter().map(|(a, i)| format!("{}\t{}\t{}\n", self.menu[*i].id, a[0] + a[2] / 2.0, a[1] + a[3] / 2.0)).collect::<String>());
        let t = 1.0 - (self.menu_born.elapsed().as_secs_f32() / 0.18).min(1.0);
        let ease = 1.0 - t * t * t;
        let slide = ((1.0 - ease) * 12.0 * self.menu_s) as i32;
        let slide = if drawn.at.1 >= self.menu_at.1 { -slide } else { slide };
        canvas::present(self.popup, &drawn.pix, drawn.at.0, drawn.at.1 + slide, (255.0 * ease) as u8);
    }

    fn close_menu(&mut self) {
        if !std::mem::take(&mut self.menu_open) {
            return;
        }
        (self.menu_closed, self.menu_back) = (Some(Instant::now()), None);
        shell::kill_timer(self.main, 5);
        shell::hide(self.popup);
        if !self.visible {
            shell::unhotkey(self.main, ESCAPE);
        }
    }

    /// While the menu is up: hover light, the opening motion, and a click outside closes it.
    fn watch_menu(&mut self) {
        let at = shell::cursor();
        let r = shell::bounds(self.popup);
        let (x, y) = ((at.0 - r.0) as f32, (at.1 - r.1) as f32);
        let over = self.menu_hits.iter().find(|h| inside(h.0, x, y)).map_or(usize::MAX, |h| h.1);
        let pressed = shell::mouse_down();
        let outside = at.0 < r.0 || at.0 >= r.2 || at.1 < r.1 || at.1 >= r.3;
        let opening = self.menu_born.elapsed() < Duration::from_millis(220);
        if pressed && outside && !opening {
            self.close_menu();
        } else if opening || over != self.hover {
            self.hover = over;
            self.paint_menu();
        }
    }

    fn click_menu(&mut self, x: f32, y: f32) -> Option<After> {
        let i = self.menu_hits.iter().find(|h| inside(h.0, x, y))?.1;
        let id = self.menu.get(i)?.id;
        // the list stays open while you tick languages for a file, or choose a model
        if id >= 500 {
            self.pick_for_files(id);
            return None;
        }
        self.close_menu();
        match id {
            1 => {
                self.start();
                self.target = std::ptr::null_mut(); // wherever the focus is when you finish
            }
            2 => {
                (self.tab, self.scroll) = (Tab::Files, 0.0);
                self.show_page();
                return Some(After::OpenFile);
            }
            3 => self.show_page(),
            7 => match update::waiting() {
                Some((_, true)) => update::install(update_news(self.main as isize)),
                _ => update::check(true, update_news(self.main as isize)),
            },
            4 => {
                self.keep_edits();
                shell::quit(self.main);
            }
            5 => {
                (self.tab, self.scroll) = (Tab::Languages, 0.0);
                self.leave();
                self.show_page();
            }
            6 => {
                if let Some(e) = self.history.last() {
                    sys::deliver(self.main, &e.text, false, false);
                }
            }
            100 => self.set_language(String::new()),
            200..300 => {
                self.cfg.mic = if id == 200 { String::new() } else { audio::devices().get(id as usize - 201).cloned().unwrap_or_default() };
                self.cfg.save();
                self.refresh();
            }
            300..400 => {
                self.cfg.auto_stop = SILENCE.get(id as usize - 300).copied().unwrap_or(0);
                self.cfg.save();
                self.refresh();
            }
            n => {
                if let Some(code) = sys::languages().get((n - 101) as usize) {
                    self.set_language(code.clone());
                }
            }
        }
        None
    }

    /// Leaves the panel for the settings window without throwing away what was said.
    fn leave(&mut self) {
        if !self.visible || self.finishing {
            return;
        }
        if self.shared.lock().unwrap().words.is_empty() {
            self.cancel();
        } else {
            self.target = self.page; // never typed into our own window: copied, and kept in history
            self.finish();
        }
    }

    /// The Transcribe page's list: which languages a file is written in, and by which model.
    fn file_entries(&self) -> Vec<popup::Entry> {
        let all = sys::languages();
        let chosen: Vec<&str> = self.cfg.file_langs.split(',').filter(|c| all.iter().any(|h| h == c)).collect();
        let mut list = vec![popup::entry(500, "Auto-Detect", chosen.is_empty())];
        for parked in [false, true] {
            if parked && all.iter().any(|c| self.cfg.parked(c)) {
                list.push(popup::header("Archived"));
            }
            for (i, code) in all.iter().enumerate().filter(|(_, c)| self.cfg.parked(c) == parked) {
                let used = model_name(code);
                let mut e = popup::entry(501 + i as u32, language_name(code), chosen.contains(&code.as_str()));
                (e.dim, e.tag) = (parked, used.clone());
                list.push(e);
                model_entries(&mut list, i, code, parked);
            }
        }
        list.push(popup::separator());
        list.push(popup::entry(5, "Manage languages and models\u{2026}", false));
        list
    }

    fn pick_for_files(&mut self, id: u32) {
        let all = sys::languages();
        match id {
            500 => self.cfg.file_langs.clear(),
            501..1000 => {
                if let Some(code) = all.get(id as usize - 501) {
                    let mut on: Vec<&str> = self.cfg.file_langs.split(',').filter(|c| all.iter().any(|h| h == c)).collect();
                    match on.iter().position(|c| c == code) {
                        Some(i) => drop(on.remove(i)),
                        None => on.push(code),
                    }
                    self.cfg.file_langs = on.join(",");
                }
            }
            _ => {
                let (lang, pack) = ((id - 1000) / 100, (id - 1000) % 100);
                if let (Some(code), Some(p)) = (all.get(lang as usize), download::PACKS.get(pack as usize)) {
                    let _ = std::fs::write(dictagram::models_dir().join(format!("{code}.use")), p.0.trim_end_matches(".tzf"));
                }
            }
        }
        self.cfg.save();
        if id == 500 {
            self.close_menu();
        } else {
            self.menu = self.entries(self.menu_kind);
            self.paint_menu();
        }
        self.refresh();
    }

    fn click(&mut self, x: f32, y: f32) -> Option<After> {
        let hit = self.hits.iter().find(|h| inside(h.0, x, y))?.1;
        match hit {
            Hit::Cancel => self.cancel(),
            Hit::Send => self.finish(),
            Hit::Gear => {
                self.leave();
                if update::waiting().is_some() {
                    self.open_about();
                } else {
                    self.show_page();
                }
            }
            Hit::Language => {
                // a click on the pill while the menu is up has just closed it
                if self.menu_closed.is_none_or(|t| t.elapsed() > Duration::from_millis(250)) {
                    let pill = self.hits.iter().find(|h| h.1 == Hit::Language)?.0;
                    let r = shell::bounds(self.main);
                    let edge = |v: f32| (v * self.ps) as i32;
                    self.open_menu(Menu::Language, r.0 + pill[0] as i32 - edge(16.0), r.1 + pill[1] as i32 + edge(10.0));
                }
            }
            Hit::Copy => {
                let heard = jobs::plain(&self.shared.lock().unwrap().words);
                let text = dictagram::asr::tidy(&heard, self.cfg.no_period, self.cfg.latin_digits);
                if sys::deliver(self.main, &text, false, false) {
                    self.copied = Some(Instant::now());
                }
                self.paint();
            }
            Hit::Pause => {
                if let Some(m) = &self.mic {
                    let was = m.paused.fetch_xor(true, Ordering::Relaxed);
                    if !was {
                        self.spoken += self.since.elapsed();
                        // paused: give everything heard so far the accurate pass
                        self.shared.lock().unwrap().polishing = true;
                        let _ = self.tx.send(Cmd::Flush);
                    }
                    self.since = Instant::now();
                }
                self.paint();
            }
        }
        None
    }

    fn show_page(&mut self) {
        self.entered = Instant::now();
        if !shell::visible(self.page) {
            self.render_page(); // the first frame is ready before the window appears
        }
        shell::show_normal(self.page);
        shell::timer(self.page, 6, 15);
        self.refresh();
    }

    /// Puts files on the Transcribe page's list; nothing runs until Start.
    fn stage(&mut self, paths: Vec<PathBuf>) {
        for path in paths {
            if path.is_file() && !self.staged.contains(&path) {
                self.staged.push(path);
            }
        }
        (self.tab, self.scroll) = (Tab::Files, 0.0);
        self.show_page();
    }

    /// Queues the whole list, with the options as they are now.
    fn start_files(&mut self) {
        for path in std::mem::take(&mut self.staged) {
            self.shared.lock().unwrap().queue.push(path.clone());
            let style = dictagram::subs::Style::from_name(&self.cfg.subtitles);
            let have = crate::sys::languages();
            let only: Vec<String> = self.cfg.file_langs.split(',').filter(|c| have.iter().any(|h| h == c)).map(String::from).collect();
            // one chosen language is a lock: nothing else is written
            let forced = (only.len() == 1).then(|| only[0].clone());
            let only = if only.is_empty() { self.cfg.active() } else { only };
            let _ = self.files.send(jobs::Request { path, mixed: self.cfg.mixed && forced.is_none(), forced, style, only, formats: self.cfg.formats.clone(), out: (!self.cfg.out_dir.is_empty()).then(|| PathBuf::from(&self.cfg.out_dir)) });
        }
        self.scroll = 0.0;
    }
}

/// Dialogs run their own message loop, so the app is not borrowed while one is open.
fn after(what: After) {
    let mut owner = std::ptr::null_mut();
    with(|a| {
        owner = a.page;
        None
    });
    match what {
        After::ChooseOut => {
            let Some(dir) = folders::choose(owner, "Where should subtitles be saved?") else { return };
            with(|a| {
                a.cfg.out_dir = dir.display().to_string();
                a.cfg.save();
                a.refresh();
                None
            });
        }
        After::ExportHistory => {
            let Some(path) = shell::save_as(owner, "Dictagram history.txt") else { return };
            with(|a| {
                let text: String = a.history.iter().map(|e| format!("[{}] {}\r\n\r\n", e.when, e.text.replace('\n', "\r\n"))).collect();
                a.status = match std::fs::write(&path, text) {
                    Ok(()) => format!("Saved to {}", path.display()),
                    Err(e) => format!("Could not save: {e}"),
                };
                a.refresh();
                None
            });
        }
        After::OpenFile => {
            let chosen = shell::pick_files(owner, shell::Filter::Media, true);
            if !chosen.is_empty() {
                with(|a| {
                    a.stage(chosen);
                    None
                });
            }
        }
        After::Import => {
            if let Some(p) = shell::pick_file(owner, shell::Filter::Models) {
                let result = download::import(&dictagram::models_dir(), &p);
                with(|a| {
                    a.status = match result {
                        Ok(name) => format!("{name} imported."),
                        Err(e) => e,
                    };
                    a.refresh();
                    None
                });
            }
        }
        After::ChooseFolder => {
            let mut busy = false;
            with(|a| {
                busy = a.board.lock().unwrap().values().any(|t| !matches!(t.phase, downloads::Phase::Failed(_)));
                if busy {
                    a.status = "Pause or finish the downloads first.".into();
                    a.refresh();
                }
                None
            });
            if busy {
                return;
            }
            let Some(to) = folders::choose(owner, "Where should Dictagram keep its models?") else { return };
            with(|a| {
                a.status = "Moving the models\u{2026}".into();
                a.refresh();
                let (shared, hwnd, to) = (a.shared.clone(), a.main as isize, to.clone());
                std::thread::spawn(move || {
                    let message = match folders::relocate(&to) {
                        Ok(dir) => format!("Models are now in {}", dir.display()),
                        Err(e) => format!("Could not move the models: {e}"),
                    };
                    shared.lock().unwrap().notice = Some(message);
                    news(hwnd);
                });
                None
            });
        }
    }
}

/// The windows exist: starts the workers and the state of the program.
pub(crate) fn launch(main: Win, page: Win, popup: Win, glass: bool, s: f32) {
    let shared = Arc::new(Mutex::new(Shared::default()));
    let target = main as isize;
    let tx = worker::spawn(shared.clone(), move || news(target));
    let files = jobs::spawn(shared.clone(), move || {
        PAGE_NEWS.store(true, Ordering::SeqCst);
        news(target);
    });
    let now = Instant::now();
    let mut app = App {
        main, page, popup, painter: Painter::new(), cfg: Config::load(), shared, tx, files, staged: Vec::new(), status: String::new(),
        mic: None, visible: false, finishing: false, utterance: 0, pending: HashMap::new(), target: std::ptr::null_mut(), since: now, spoken: Duration::ZERO,
        message: String::new(), centre: 0, bottom: 0, ps: s, hits: Vec::new(), born: now, back: None, back_of: std::ptr::null_mut(), regrab: None,
        heard: String::new(), pill: Default::default(), swapped: now, copied: None, down: None, tap: false, latched: false, stopping: false, spoiled: false,
        menu: Vec::new(), menu_kind: Menu::Tray, menu_hits: Vec::new(), menu_back: None, menu_at: (0, 0), menu_born: now, menu_closed: None, menu_open: false, menu_s: s, menu_from: None, hover: 0,
        s, glass, tab: Tab::Dictation, scroll: 0.0, full: 0.0, capturing: false, capturing_talk: false, page_hits: Vec::new(), page_hover: None, flip: None, entered: now,
        onboard: None, listed: Default::default(), query: String::new(), board: Default::default(), history: history::load(), heard_at: (now, 0), raised: now,
    };
    app.register();
    // the installer works silently, so say that it did
    if sys::updated_from(env!("CARGO_PKG_VERSION")) {
        app.balloon(concat!("Dictagram was updated to version ", env!("CARGO_PKG_VERSION"), "."));
    }
    update::AUTO.store(app.cfg.auto_update, Ordering::SeqCst);
    update::watch(update_news(main as isize));
    // a first run gets its own window: welcome, languages, how to speak
    if sys::installed().is_empty() {
        app.tab = Tab::Languages;
        let files: Vec<&'static str> = download::PACKS.iter().map(|p| p.0).collect();
        app.onboard = Some(settings::onboard::Onboard::new(&sys::keyboard_languages(), &files));
    }
    let ask = app.tab == Tab::Languages;
    APP.with(|a| *a.borrow_mut() = Some(app));
    if ask {
        with(|a| {
            a.show_page();
            None
        });
    }
}

/// `--download fa` fetches a language without opening a window.
fn fetch_pack(name: &str) -> Result<(), String> {
    let file = format!("{name}.tzf");
    let pack = *download::PACKS.iter().find(|p| p.0 == file).ok_or("unknown language pack")?;
    let dir = dictagram::models_dir();
    let stop = std::sync::atomic::AtomicBool::new(false);
    download::BASE.iter().chain([&pack]).try_for_each(|&f| download::fetch(&dir, f, &stop, &|_| {}))
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    match args.next().as_ref().and_then(|a| a.to_str()) {
        Some("--render") => return render::render(args.next().unwrap_or_else(|| ".".into()).as_ref()),
        Some("--promo") => return render::promo(args.next().unwrap_or_else(|| ".".into()).as_ref()),
        Some("--selftest") => return jobs::selftest(args.next().unwrap_or_default().into(), args.next().unwrap_or_default().into()),
        Some("--download") => {
            let name = args.next().and_then(|a| a.into_string().ok()).unwrap_or_default();
            if let Err(e) = fetch_pack(&name) {
                eprintln!("{e}");
                std::process::exit(1);
            }
            return;
        }
        _ => {}
    }
    shell::run();
}
