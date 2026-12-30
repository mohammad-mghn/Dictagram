//! The settings window: what it shows and what a click, a key or a dropped file does in it.
use crate::edit;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

#[cfg(windows)]
#[path = "win/page.rs"]
pub(crate) mod win;

use dictagram::asr::{language_name, native_name};
use dictagram::models_dir;

use crate::canvas::{self, inside};
use crate::settings::{self, Item, Lang, State, Tab};
use crate::shell;
use crate::sys;
use crate::config::{MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, VK_CONTROL, VK_ESCAPE, VK_F1, VK_F24, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT};
use crate::{After, App, Menu, TOGGLE, download, downloads, history, jobs};


pub(crate) type Listing = (Vec<Lang>, Vec<settings::Pack>, String);

impl App {
    /// Every language the recogniser has, as the Languages page lists them.
    fn languages(&self) -> Vec<Lang> {
        let dir = models_dir();
        let keys = sys::keyboard_languages();
        // one look at the disk for each pack, not one for each language against every pack
        let here: Vec<&str> = download::PACKS.iter().filter(|p| dir.join(p.0).exists()).map(|p| p.0.trim_end_matches(".tzf")).collect();
        let mut list = Vec::new();
        for (pack, &(file, size, _)) in download::PACKS.iter().enumerate() {
            let codes: Vec<&'static str> = file.trim_end_matches(".tzf").split('-').collect();
            for &code in &codes {
                // two languages come in two packs: list each once, from its own pack
                if (code == "en" && !file.starts_with("en-ru")) || (code == "bn" && file != "bn.tzf") || (code == "fa" && file != "fa.tzf") {
                    continue;
                }
                let others: Vec<&str> = codes.iter().filter(|c| **c != code).map(|c| language_name(c)).collect();
                list.push(Lang {
                    code,
                    pack,
                    name: language_name(code),
                    native: native_name(code),
                    mb: (size + 500_000) / 1_000_000,
                    with: match others.len() {
                        0 => String::new(),
                        1 | 2 => others.join(" and "),
                        n => format!("{n} others"),
                    },
                    state: if here.iter().any(|p| p.split('-').any(|c| c == code)) { State::Installed } else { self.state_of(&dir, file) },
                    suggested: code == "en" || keys.contains(&code),
                    selected: self.cfg.lang == code,
                    archived: self.cfg.parked(code),
                });
            }
        }
        let rank = |l: &Lang| if l.code == "en" { 50 } else { keys.iter().position(|k| *k == l.code).unwrap_or(99) };
        list.sort_by_key(|l| (rank(l), l.name));
        list
    }

    fn state_of(&self, dir: &std::path::Path, file: &str) -> State {
        if let Some(t) = self.board.lock().unwrap().get(file) {
            return match &t.phase {
                downloads::Phase::Failed(e) => State::Failed(e.clone()),
                phase => State::Loading {
                    done: t.done,
                    total: t.total,
                    speed: t.speed,
                    core: t.core,
                    waiting: match phase {
                        downloads::Phase::Waiting(s) => Some(*s),
                        _ => None,
                    },
                    queued: *phase == downloads::Phase::Queued,
                },
            };
        }
        if dir.join(file).exists() {
            return State::Installed;
        }
        match download::partial(dir, file) {
            0 => State::Missing,
            n => State::Partial(n),
        }
    }

    /// Every model file, for the Models page.
    fn packs(&self) -> Vec<settings::Pack> {
        let dir = models_dir();
        download::PACKS.iter().enumerate().map(|(pack, &(file, bytes, _))| {
            let names: Vec<&str> = file.trim_end_matches(".tzf").split('-').map(language_name).collect();
            let title = match names.len() {
                1..=4 => names.join(" + "),
                n => format!("{} + {} more", names[..3].join(", "), n - 3),
            };
            settings::Pack { pack, file, title, bytes, state: self.state_of(&dir, file) }
        }).collect()
    }

    fn space(&self) -> String {
        let dir = models_dir();
        let used: u64 = std::fs::read_dir(&dir).into_iter().flatten().flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum();
        let free = download::free_space(&dir).unwrap_or(0);
        format!("Models use {} MB  \u{b7}  {:.1} GB free on this drive", used / 1_000_000, free as f64 / 1e9)
    }

    /// The Languages page's lists. Reading them takes the disk, so the frames of an animation
    /// share one reading; `refresh` throws it away whenever something has changed.
    fn listing(&self) -> Listing {
        let mut kept = self.listed.borrow_mut();
        match kept.as_ref() {
            Some((read, listing)) if read.elapsed() < Duration::from_millis(400) => listing.clone(),
            _ => {
                let listing = (self.languages(), self.packs(), self.space());
                *kept = Some((Instant::now(), listing.clone()));
                listing
            }
        }
    }

    fn model(&self) -> settings::Model {
        let (languages, packs, space) = if matches!(self.tab, Tab::Languages | Tab::Models) || self.onboard.is_some() { self.listing() } else { Listing::default() };
        // one lock, released here: a second `lock()` inside the struct below would wait on the first forever
        let (job, queue) = {
            let s = self.shared.lock().unwrap();
            (s.job.clone(), s.queue.iter().map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect())
        };
        settings::Model {
            onboard: self.onboard.clone(),
            tab: self.tab,
            job,
            queue,
            staged: self.staged.iter().map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect(),
            subtitles: dictagram::subs::Style::from_name(&self.cfg.subtitles),
            file_langs: if self.tab != Tab::Files { Vec::new() } else {
                let have = sys::languages();
                let mut codes: Vec<&'static str> = download::PACKS.iter().flat_map(|p| p.0.trim_end_matches(".tzf").split('-')).filter(|c| have.iter().any(|h| h == c)).collect();
                codes.sort_unstable();
                codes.dedup();
                codes.into_iter().map(|c| (c, self.cfg.file_langs.split(',').any(|o| o == c))).collect()
            },
            formats: self.cfg.formats.clone(),
            shortcut: self.cfg.shortcut_name(),
            combo: self.cfg.combo,
            capturing_combo: self.capturing,
            talk: self.cfg.talk_key.clone(),
            talk_mode: self.cfg.talk_mode.clone(),
            capturing_talk: self.capturing_talk,
            panel: self.cfg.panel.clone(),
            sounds: self.cfg.sounds,
            no_period: self.cfg.no_period,
            latin_digits: self.cfg.latin_digits,
            keep_ready: self.cfg.keep_ready,
            out_dir: self.cfg.out_dir.clone(),
            language: if self.cfg.lang.is_empty() { "Auto-Detect".into() } else { language_name(&self.cfg.lang).to_string() },
            language_note: if self.tab != Tab::Dictation || self.cfg.lang.is_empty() { "Auto-Detect picks it sentence by sentence".into() } else { format!("Only this is written  \u{b7}  model {}", crate::model_name(&self.cfg.lang)) },
            mixed: self.cfg.mixed,
            paragraphs: self.cfg.paragraphs,
            paste: self.cfg.paste,
            enter: self.cfg.enter,
            find_box: self.cfg.find_box,
            largest_box: self.cfg.largest_box,
            paste_note: self.cfg.paste_note,
            autostart: self.cfg.autostart && !sys::autostart_blocked(),
            languages,
            mic: if self.cfg.mic.is_empty() { "Windows default".into() } else { self.cfg.mic.clone() },
            silence: crate::silence_name(self.cfg.auto_stop),
            packs,
            folder: models_dir().display().to_string(),
            space,
            keep_history: self.cfg.history,
            update: crate::update::STATE.lock().unwrap().clone(),
            auto_update: self.cfg.auto_update,
            history: if self.tab == Tab::History { self.history.iter().rev().map(|e| (e.when.clone(), e.text.clone())).collect() } else { Vec::new() },
            query: self.query.clone(),
            status: self.status.clone(),
            hover: self.page_hover,
            flip: self.flip.map(|(i, t)| (i, (t.elapsed().as_secs_f32() / 0.18).min(1.0))),
            // seconds since the tab opened: the cards rise and the header dots move by it, then rest
            entered: self.entered.elapsed().as_secs_f32().min(2.4),
        }
    }

    fn client(&self) -> (i32, i32) {
        shell::client(self.page)
    }

    /// Draws the settings window, but only while someone can see it.
    pub(crate) fn paint_page(&mut self) {
        if !shell::on_screen(self.page) { return; }
        self.render_page();
    }

    pub(crate) fn render_page(&mut self) {
        let (w, h) = self.client();
        if w <= 0 || h <= 0 { return; }
        let model = self.model();
        let (pix, hits, full) = settings::draw(&mut self.painter, &model, w as u32, h as u32, self.s, self.scroll, self.glass);
        (self.page_hits, self.full) = (hits, full);
        #[cfg(feature = "uitest")]
        crate::sys::probe("page.txt", &self.page_hits.iter().map(|(a, i)| format!("{i:?}\t{}\t{}\n", a[0] + a[2] / 2.0, a[1] + a[3] / 2.0)).collect::<String>());
        let r = shell::bounds(self.page);
        canvas::present(self.page, &pix, r.0, r.1, 255);
        // the spinner turns while a new version is on its way
        if matches!(model.update, crate::update::State::Downloading(_)) {
            self.animate();
        }
    }

    fn animate(&self) {
        shell::timer(self.page, 6, 15);
    }

    pub(crate) fn wheel(&mut self, delta: i16) {
        self.end_edit(edit::KEEP);
        let limit = (self.full - self.client().1 as f32).max(0.0);
        self.scroll = (self.scroll - delta as f32 / 120.0 * 70.0 * self.s).clamp(0.0, limit);
        self.animate();
        self.refresh();
    }

    pub(crate) fn hover_at(&mut self, at: Option<(f32, f32)>) {
        let item = at.and_then(|(x, y)| self.page_hits.iter().rev().find(|h| inside(h.0, x, y)).map(|h| h.1));
        if item != self.page_hover {
            self.page_hover = item;
            self.animate();
            self.refresh();
        }
    }

    /// Typing on the Languages page searches the list.
    pub(crate) fn type_char(&mut self, code: u32) {
        if code == 27 {
            return; // Escape is handled as a key press
        }
        if !matches!(self.tab, Tab::Languages | Tab::History) || self.capturing || self.onboard.is_some() {
            return;
        }
        match code {
            8 => {
                self.query.pop();
            }
            _ => match char::from_u32(code) {
                Some(c) if !c.is_control() && self.query.chars().count() < 24 => self.query.push(c),
                _ => return,
            },
        }
        self.scroll = 0.0;
        self.refresh();
    }

    fn toggle(&mut self, item: Item) {
        match item {
            Item::Mixed => self.cfg.mixed = !self.cfg.mixed,
            Item::Paragraphs => self.cfg.paragraphs = !self.cfg.paragraphs,
            Item::Paste => self.cfg.paste = !self.cfg.paste,
            Item::Enter => self.cfg.enter = !self.cfg.enter,
            Item::FindBox => self.cfg.find_box = !self.cfg.find_box,
            Item::PasteNote => self.cfg.paste_note = !self.cfg.paste_note,
            Item::KeepHistory => self.cfg.history = !self.cfg.history,
            Item::Sounds => {
                self.cfg.sounds = !self.cfg.sounds;
                if self.cfg.sounds {
                    sys::tick(true); // let it be heard
                }
            }
            Item::NoPeriod => self.cfg.no_period = !self.cfg.no_period,
            Item::Digits => self.cfg.latin_digits = !self.cfg.latin_digits,
            Item::Autostart => {
                self.cfg.autostart = !(self.cfg.autostart && !sys::autostart_blocked());
                sys::set_autostart(self.cfg.autostart);
            }
            _ => return,
        }
        self.flip = Some((item, Instant::now()));
        self.animate();
    }

    pub(crate) fn click_page(&mut self, x: f32, y: f32) -> Option<After> {
        // later entries lie on top of earlier ones
        let item = self.page_hits.iter().rev().find(|h| inside(h.0, x, y))?.1;
        self.status.clear();
        // whatever was clicked, the line being edited is kept first
        if !matches!(item, Item::Cue(_)) {
            self.end_edit(edit::KEEP);
        }
        // a click anywhere else gives up waiting for a new shortcut, and brings the old one back
        if self.capturing && item != Item::Shortcut {
            self.capturing = false;
            self.register();
        }
        if self.capturing_talk && item != Item::TalkCapture {
            self.capturing_talk = false;
            sys::capture_talk_key(std::ptr::null_mut());
        }
        match item {
            Item::Win(n) => shell::window_button(self.page, n),
            Item::ShortcutUse(on) => {
                self.cfg.combo = on;
                self.register();
            }
            Item::Shortcut => {
                self.capturing = true;
                shell::unhotkey(self.main, TOGGLE);
            }
            Item::Language | Item::Mic | Item::Silence | Item::FileLangs => {
                // a second click on the row that opened the list closes it
                let toggled = self.menu_from == Some(item) && self.menu_closed.is_some_and(|t| t.elapsed() < Duration::from_millis(250));
                if !toggled {
                    let at = shell::cursor();
                    let menu = match item {
                        Item::Mic => Menu::Mic,
                        Item::Silence => Menu::Silence,
                        Item::FileLangs => Menu::Files,
                        _ => Menu::Language,
                    };
                    self.open_menu(menu, at.0, at.1);
                    self.menu_from = Some(item);
                }
            }
            Item::Mixed | Item::Paragraphs | Item::Paste | Item::Enter | Item::Autostart | Item::KeepHistory | Item::Sounds | Item::NoPeriod | Item::Digits | Item::FindBox | Item::PasteNote => self.toggle(item),
            Item::PickBox(big) => self.cfg.largest_box = big,
            Item::TalkKey(name) => {
                self.cfg.talk_key = name.into();
                sys::set_talk_key(name);
                // something must still start a dictation
                if name == "off" && !self.cfg.combo {
                    self.cfg.combo = true;
                    self.register();
                }
            }
            Item::TalkCapture => {
                self.capturing_talk = true;
                sys::capture_talk_key(self.page);
                self.refresh();
            }
            Item::TalkMode(mode) => self.cfg.talk_mode = mode.into(),
            Item::PanelSize(name) => self.cfg.panel = name.into(),
            Item::KeepReady(seconds) => {
                self.cfg.keep_ready = seconds;
                crate::worker::KEEP_READY.store(seconds, Ordering::SeqCst);
                let _ = self.tx.send(crate::worker::Cmd::Wake);
            }
            Item::Reset => {
                if confirmed(settings::ARM_RESET) {
                    if self.cfg.autostart {
                        sys::set_autostart(false);
                    }
                    self.cfg = sys::Config::new();
                    crate::update::AUTO.store(self.cfg.auto_update, Ordering::SeqCst);
                    self.register();
                    let _ = self.tx.send(crate::worker::Cmd::Wake);
                    self.status = "All settings are back to how they were installed.".into();
                }
            }
            Item::Web(address) => shell::open(std::path::Path::new(address)),
            Item::AutoUpdate(on) => {
                self.cfg.auto_update = on;
                crate::update::AUTO.store(on, Ordering::SeqCst);
                if on {
                    crate::update::check(true, crate::update_news(self.main as isize));
                }
            }
            Item::UpdateCheck => crate::update::check(self.cfg.auto_update, crate::update_news(self.main as isize)),
            Item::UpdateGet => crate::update::check(true, crate::update_news(self.main as isize)),
            Item::UpdateInstall => crate::update::install(crate::update_news(self.main as isize)),
            Item::DataFolder => shell::open(&sys::data_dir()),
            Item::Forget(i) => {
                if i < self.history.len() {
                    self.history.remove(self.history.len() - 1 - i);
                    history::save(&self.history);
                }
            }
            Item::Export => return Some(After::ExportHistory),
            Item::Unqueue(i) => {
                let mut s = self.shared.lock().unwrap();
                if i < s.queue.len() {
                    s.queue.remove(i);
                }
            }
            Item::Start => self.start_files(),
            Item::Unstage(i) => {
                if i < self.staged.len() {
                    self.staged.remove(i);
                }
            }
            Item::ClearStaged => self.staged.clear(),
            Item::OutHere => self.cfg.out_dir.clear(),
            Item::OutPick => return Some(After::ChooseOut),
            Item::Cue(i) => self.edit_line(i),
            Item::SaveCues(copy) => {
                let said = self.shared.lock().unwrap().job.as_mut().map(|j| j.save(copy));
                if let Some(said) = said {
                    self.shared.lock().unwrap().notice = Some(said.unwrap_or_else(|e| format!("Not saved: {e}")));
                    crate::news(self.main as isize);
                }
            }
            Item::Tab(t) => {
                (self.tab, self.scroll, self.entered) = (t, 0.0, Instant::now());
                self.query.clear();
                self.animate();
            }
            Item::Onboard(n) => self.first_run(n),
            Item::Pick(i) => {
                if let Some(o) = &mut self.onboard {
                    match o.picked.iter().position(|p| *p == i) {
                        Some(at) => _ = o.picked.remove(at),
                        None => o.picked.push(i),
                    }
                    // fetched in the order they are listed, the recommended first
                    let offered = &o.offered;
                    o.picked.sort_by_key(|p| offered.iter().position(|x| x == p).unwrap_or(usize::MAX));
                }
                self.refresh();
            }
            Item::Setup => {
                let keys = sys::keyboard_languages();
                let mut codes = keys.clone();
                if !codes.contains(&"en") {
                    codes.push("en");
                }
                codes.sort_by_key(|c| *c == "en");
                let files: Vec<&'static str> = download::PACKS.iter().map(|p| p.0).collect();
                self.status.clear();
                for f in settings::starter(&codes, &files) {
                    if let Some(i) = download::PACKS.iter().position(|p| p.0 == f) {
                        self.download(i);
                    }
                }
                self.refresh();
            }
            Item::Auto => self.set_language(String::new()),
            Item::Archive(code) => self.archive(code),
            Item::Select(code) => self.set_language(code.to_string()),
            Item::Stop => jobs::STOP.store(true, Ordering::SeqCst),
            Item::Subs(style) => {
                self.cfg.subtitles = style.name().into();
                self.cfg.save();
                self.refresh();
            }
            Item::Format(kind) => {
                let mut on: Vec<&str> = self.cfg.formats.split(',').filter(|c| !c.is_empty()).collect();
                match on.iter().position(|c| *c == kind) {
                    Some(i) if on.len() > 1 => drop(on.remove(i)),
                    Some(_) => {}
                    None => on.push(kind),
                }
                self.cfg.formats = on.join(",");
                self.cfg.save();
                self.refresh();
            }
            Item::Close => {
                let mut s = self.shared.lock().unwrap();
                if let Some(old) = s.job.as_mut().filter(|j| j.dirty == 1) {
                    let _ = old.save(true);
                }
                s.job = None;
            }
            Item::Copy => {
                let text = self.shared.lock().unwrap().job.as_ref().map(|j| j.text.clone()).unwrap_or_default();
                if sys::deliver(self.main, &text, false, false) {
                    self.status = "Copied to the clipboard.".into();
                }
            }
            Item::Folder => {
                let dir = self.shared.lock().unwrap().job.as_ref().map(|j| j.folder.clone());
                if let Some(d) = dir {
                    shell::open(&d);
                }
            }
            Item::File => return Some(After::OpenFile),
            Item::Words => shell::open(&sys::words_file()),
            Item::Download(i) => self.download(i),
            Item::Pause(i) => downloads::pause(&self.board, download::PACKS[i].0),
            Item::Discard(i) => downloads::cancel(&self.board, download::PACKS[i].0),
            Item::CopyLink(i) => {
                let dir = models_dir();
                let mut links: Vec<String> = download::BASE.iter().filter(|f| !dir.join(f.0).exists()).map(|f| download::link(f.0)).collect();
                links.push(download::link(download::PACKS[i].0));
                if sys::deliver(self.main, &links.join("\r\n"), false, false) {
                    self.status = format!("Copied {} link(s). Download, then use Import a file.", links.len());
                }
            }
            Item::ModelsOpen => {
                let dir = models_dir();
                let _ = std::fs::create_dir_all(&dir);
                shell::open(&dir);
            }
            Item::ModelsMove => return Some(After::ChooseFolder),
            Item::Import => return Some(After::Import),
            Item::Row(_) => {}
            Item::Expand(code) => {
                let mut open = settings::OPEN.lock().unwrap();
                *open = if *open == code { "" } else { code };
            }
            Item::Use(code, i) => {
                let _ = std::fs::write(models_dir().join(format!("{code}.use")), download::PACKS[i].0.trim_end_matches(".tzf"));
            }
            Item::Entry(i) => {
                if let Some(e) = self.history.iter().rev().nth(i)
                    && sys::deliver(self.main, &e.text, false, false)
                {
                    self.status = "Copied to the clipboard.".into();
                }
            }
            Item::ClearHistory => {
                if confirmed(settings::ARM_CLEAR) {
                    self.history.clear();
                    history::save(&self.history);
                }
            }
            Item::Remove(i) if settings::ARMED.compare_exchange(i, usize::MAX, std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed).is_err() => settings::ARMED.store(i, std::sync::atomic::Ordering::Relaxed),
            Item::Remove(i) => {
                let file = download::PACKS[i].0;
                if let Err(e) = std::fs::remove_file(models_dir().join(file)) {
                    self.status = format!("Could not remove {file}: {e}");
                }
                // a removed language cannot stay chosen
                if file.trim_end_matches(".tzf").split('-').any(|c| c == self.cfg.lang) && !sys::installed().contains(&self.cfg.lang) {
                    self.set_language(String::new());
                }
            }
        }
        self.cfg.save();
        self.refresh();
        None
    }

    /// The buttons of the first run.
    fn first_run(&mut self, n: u8) {
        let Some(o) = &mut self.onboard else { return };
        let mut fetch = Vec::new();
        match n {
            0 => o.go(1),
            2 => {
                let dir = models_dir();
                fetch = o.picked.iter().copied().filter(|&i| !dir.join(download::PACKS[i].0).exists()).collect();
                o.go(if fetch.is_empty() { 3 } else { 2 });
            }
            4 => o.more = !o.more,
            6 => o.go(3),
            // done, or put off: the window becomes Settings
            _ => {
                self.onboard = None;
                (self.tab, self.entered) = (Tab::Languages, Instant::now());
                self.listed.replace(None);
            }
        }
        self.scroll = 0.0;
        for i in fetch {
            self.download(i);
        }
        self.animate();
        self.refresh();
    }

    /// Once everything chosen has arrived, the lesson starts by itself.
    pub(crate) fn first_run_advance(&mut self) {
        if let Some(o) = self.onboard.as_mut().filter(|o| o.step == 2) {
            let dir = models_dir();
            if o.picked.iter().all(|&i| dir.join(download::PACKS[i].0).exists()) {
                o.go(3);
                self.scroll = 0.0;
            }
        }
    }

    fn download(&mut self, i: usize) {
        let (shared, hwnd) = (self.shared.clone(), self.main as isize);
        let post = move || {
            crate::PAGE_NEWS.store(true, std::sync::atomic::Ordering::SeqCst);
            crate::news(hwnd);
        };
        let pack = download::PACKS[i];
        let how = format!("{}.", sys::how_to(&self.cfg.talk_key, &self.cfg.talk_mode, &self.cfg.shortcut_name()));
        downloads::start(&self.board, pack, post, move |result| {
            let what = pack.0.trim_end_matches(".tzf").split('-').map(language_name).collect::<Vec<_>>().join(" + ");
            match result {
                Ok(()) => shared.lock().unwrap().notice = Some(format!("{what} is ready. {how}")),
                Err(e) if e != download::STOPPED => shared.lock().unwrap().notice = Some(format!("Download stopped: {e}")),
                Err(_) => {}
            }
        });
    }

    /// A key pressed while the shortcut row is waiting.
    pub(crate) fn capture(&mut self, vk: u16) {
        if !self.capturing || matches!(vk, VK_SHIFT | VK_CONTROL | VK_MENU | VK_LWIN | VK_RWIN) {
            return;
        }
        let down = shell::key_down;
        let mut mods = 0;
        for (keys, bit) in [([VK_CONTROL, VK_CONTROL], MOD_CONTROL), ([VK_MENU, VK_MENU], MOD_ALT), ([VK_SHIFT, VK_SHIFT], MOD_SHIFT), ([VK_LWIN, VK_RWIN], MOD_WIN)] {
            if keys.into_iter().any(down) {
                mods |= bit;
            }
        }
        if vk != VK_ESCAPE {
            if mods == 0 && !(VK_F1..=VK_F24).contains(&vk) {
                return;
            }
            (self.cfg.mods, self.cfg.vk, self.cfg.combo) = (mods, vk as u32, true);
            self.cfg.save();
        }
        self.capturing = false;
        self.register();
        self.refresh();
    }

    /// The key pressed while "Other key" was waiting for one.
    pub fn talk_captured(&mut self, vk: u32) {
        if !std::mem::take(&mut self.capturing_talk) {
            return;
        }
        if vk != VK_ESCAPE as u32 {
            match sys::talk_name(vk) {
                Some(name) => {
                    self.cfg.talk_key = name;
                    self.cfg.save();
                    sys::set_talk_key(&self.cfg.talk_key);
                }
                None => self.status = "That key types text or belongs to Windows. Use an F key, Insert, Scroll Lock, Menu or a mouse side button.".into(),
            }
        }
        self.refresh();
    }
}

/// The first click on something that cannot be undone arms it; the second does it.
fn confirmed(code: usize) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    if settings::ARMED.compare_exchange(code, usize::MAX, Relaxed, Relaxed).is_ok() {
        return true;
    }
    settings::ARMED.store(code, Relaxed);
    false
}

impl App {
    fn cue_area(&self, i: usize) -> Option<[f32; 4]> {
        self.page_hits.iter().find(|h| h.1 == Item::Cue(i)).map(|h| h.0)
    }

    fn edit_line(&mut self, i: usize) {
        self.end_edit(edit::KEEP);
        let Some((of, text)) = self.shared.lock().unwrap().job.as_ref().and_then(|j| j.cues.get(i).map(|c| (j.path.clone(), c.1.clone()))) else { return };
        self.paint_page();
        let Some(mut r) = self.cue_area(i) else { return };
        let c = self.client();
        // keep a row of room above and below, so the arrows always find the next line
        let (top, bottom) = (110.0 * self.s, c.1 as f32 - 44.0 * self.s);
        let by = if r[1] + r[3] > bottom { r[1] + r[3] - bottom } else if r[1] < top { r[1] - top } else { 0.0 };
        if by != 0.0 {
            self.scroll = (self.scroll + by).max(0.0);
            self.paint_page();
            let Some(now) = self.cue_area(i) else { return };
            r = now;
        }
        let s = self.s;
        settings::EDITING.store(i, std::sync::atomic::Ordering::Relaxed);
        self.paint_page();
        let area = [r[0] + 84.0 * s, r[1] + 3.0 * s, r[2] - 94.0 * s, r[3] - 6.0 * s];
        let mut field = edit::open(self.page, i, &text, area, s, dictagram::subs::rtl(&text));
        field.of = of;
        edit::put(field);
    }

    /// Nothing typed is lost when the program goes: the open line is kept, and lines not yet
    /// saved are written beside the files as a new version.
    pub fn keep_edits(&mut self) {
        self.end_edit(edit::KEEP);
        if let Some(j) = self.shared.lock().unwrap().job.as_mut().filter(|j| j.dirty == 1) {
            let _ = j.save(true);
        }
    }

    /// The box goes with its line: another file has taken the page over.
    pub fn check_edit(&mut self) {
        let Some(of) = edit::file() else { return };
        let there = self.shared.lock().unwrap().job.as_ref().is_some_and(|j| j.path == of && !j.cues.is_empty());
        if !there {
            self.end_edit(edit::DROP);
        }
    }

    pub(crate) fn end_edit(&mut self, what: usize) {
        let Some(f) = edit::take() else { return };
        settings::EDITING.store(usize::MAX, std::sync::atomic::Ordering::Relaxed);
        let (line, text) = (f.line, f.text());
        if what != edit::DROP {
            if let Some(j) = self.shared.lock().unwrap().job.as_mut().filter(|j| j.path == f.of) {
                j.set(line, text);
            }
        }
        f.close();
        self.paint_page();
        match what {
            edit::NEXT => self.edit_line(line + 1),
            edit::BACK if line > 0 => self.edit_line(line - 1),
            _ => {}
        }
    }
}
