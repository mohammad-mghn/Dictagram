//! What the person has chosen, and where it is kept. Nothing here talks to the operating system,
//! so it is the same on every system. Keys are written as Windows virtual key codes everywhere;
//! a backend for another system translates its own.
use std::path::PathBuf;

use crate::sys::keyboard_languages;

/// The modifier bits of a shortcut, as RegisterHotKey knows them.
pub const MOD_ALT: u32 = 1;
pub const MOD_CONTROL: u32 = 2;
pub const MOD_SHIFT: u32 = 4;
pub const MOD_WIN: u32 = 8;
pub const VK_SPACE: u16 = 0x20;
pub const VK_SHIFT: u16 = 0x10;
pub const VK_CONTROL: u16 = 0x11;
pub const VK_MENU: u16 = 0x12;
pub const VK_LWIN: u16 = 0x5B;
pub const VK_RWIN: u16 = 0x5C;
pub const VK_ESCAPE: u16 = 0x1B;
pub const VK_F1: u16 = 0x70;
pub const VK_F24: u16 = 0x87;

#[derive(Clone)]
pub struct Config {
    pub mods: u32,
    pub vk: u32,
    /// Empty: detect automatically.
    pub lang: String,
    pub mixed: bool,
    pub paragraphs: bool,
    pub paste: bool,
    pub enter: bool,
    /// Put the cursor in a text box when it is not in one, and which box to take.
    pub find_box: bool,
    pub largest_box: bool,
    /// Say how to get the words back when they may not have landed.
    pub paste_note: bool,
    pub autostart: bool,
    /// Look for new versions and download them; installing is still asked.
    pub auto_update: bool,
    /// Seconds of silence that end hands-free dictation; 0 keeps listening.
    pub auto_stop: u32,
    /// Microphone by name; empty: the Windows default.
    pub mic: String,
    /// Keep dictated text on this PC, so none is lost.
    pub history: bool,
    /// Subtitle style for files: standard, short or words.
    pub subtitles: String,
    pub file_langs: String,
    /// Languages put away: never picked unless chosen by hand.
    pub archived: String,
    pub formats: String,
    /// The key combination above also starts and finishes.
    pub combo: bool,
    /// The key to talk with: rctrl, ralt, caps, off, or "vk:" and a virtual key number.
    pub talk_key: String,
    /// What that key does: one of `TALK_MODES`.
    pub talk_mode: String,
    /// Size of the dictation panel: small, normal or large.
    pub panel: String,
    /// A soft tick when listening starts and ends.
    pub sounds: bool,
    /// Leave out the full stop at the end of what is pasted.
    pub no_period: bool,
    /// Write numbers as 0-9 whatever the language.
    pub latin_digits: bool,
    /// Seconds the models stay in memory when unused; 0 keeps them.
    pub keep_ready: u32,
    /// Folder for subtitles; empty: next to each file.
    pub out_dir: String,
}

pub fn updated_from(now: &str) -> bool {
    let file = data_dir().join("version.txt");
    let before = std::fs::read_to_string(&file).unwrap_or_default();
    if before.trim() != now {
        let _ = std::fs::write(&file, now);
    }
    crate::update::newer(now, before.trim())
}

pub fn data_dir() -> PathBuf {
    let d = dictagram::settings_root().join("Dictagram");
    let _ = std::fs::create_dir_all(&d);
    d
}

impl Config {
    /// As installed: Right Ctrl and Ctrl+Shift+Space.
    pub fn new() -> Config {
        Config { mods: MOD_CONTROL | MOD_SHIFT, vk: VK_SPACE as u32, combo: true, lang: String::new(), mixed: true, paragraphs: true, paste: true, enter: false, find_box: true, largest_box: false, paste_note: true, autostart: false, auto_update: true, auto_stop: 0, mic: String::new(), history: true, subtitles: String::new(), file_langs: String::new(), archived: String::new(), formats: "srt".into(), talk_key: "rctrl".into(), talk_mode: "tap-hold".into(), panel: "normal".into(), sounds: false, no_period: false, latin_digits: false, keep_ready: 30, out_dir: String::new() }
    }

    pub fn load() -> Config {
        let mut c = Config::new();
        for line in std::fs::read_to_string(data_dir().join("settings.txt")).unwrap_or_default().lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            match k {
                "mods" => c.mods = v.parse().unwrap_or(c.mods),
                "vk" => c.vk = v.parse().unwrap_or(c.vk),
                "lang" => c.lang = v.to_string(),
                "mixed" => c.mixed = v == "true",
                "paragraphs" => c.paragraphs = v == "true",
                "paste" => c.paste = v == "true",
                "enter" => c.enter = v == "true",
                "find_box" => c.find_box = v == "true",
                "largest_box" => c.largest_box = v == "true",
                "paste_note" => c.paste_note = v == "true",
                "autostart" => c.autostart = v == "true",
                "auto_update" => c.auto_update = v == "true",
                "auto_stop" => c.auto_stop = v.parse().unwrap_or(0),
                "mic" => c.mic = v.to_string(),
                "history" => c.history = v == "true",
                "subtitles" => c.subtitles = v.to_string(),
            "file_langs" => c.file_langs = v.to_string(),
            "archived" => c.archived = v.to_string(),
            "formats" => c.formats = v.to_string(),
                "talk_key" => c.talk_key = v.to_string(),
                "combo" => c.combo = v == "true",
                "talk_mode" if TALK_MODES.contains(&v) => c.talk_mode = v.to_string(),
                "panel" => c.panel = v.to_string(),
                "sounds" => c.sounds = v == "true",
                "no_period" => c.no_period = v == "true",
                "latin_digits" => c.latin_digits = v == "true",
                "keep_ready" => c.keep_ready = v.parse().unwrap_or(c.keep_ready),
                "out_dir" => c.out_dir = v.to_string(),
                _ => {}
            }
        }
        // with no talk key the combination is the only way in
        c.combo |= c.talk_key == "off";
        c
    }

    pub fn save(&self) {
        let c = self;
        let text = format!(
            "mods={}\nvk={}\nlang={}\nmixed={}\nparagraphs={}\npaste={}\nenter={}\nautostart={}\nauto_update={}\nauto_stop={}\nmic={}\nhistory={}\nsubtitles={}\narchived={}\nfile_langs={}\nformats={}\ntalk_key={}\ntalk_mode={}\npanel={}\nsounds={}\nno_period={}\nlatin_digits={}\nkeep_ready={}\nfind_box={}\nlargest_box={}\npaste_note={}\nout_dir={}\ncombo={}\n",
            c.mods, c.vk, c.lang, c.mixed, c.paragraphs, c.paste, c.enter, c.autostart, c.auto_update, c.auto_stop, c.mic, c.history, c.subtitles, c.archived, c.file_langs, c.formats, c.talk_key, c.talk_mode, c.panel, c.sounds, c.no_period, c.latin_digits, c.keep_ready, c.find_box, c.largest_box, c.paste_note, c.out_dir, c.combo
        );
        let _ = std::fs::write(data_dir().join("settings.txt"), text);
    }

    pub fn panel_scale(&self) -> f32 {
        match self.panel.as_str() {
            "small" => 0.85,
            "large" => 1.2,
            _ => 1.0,
        }
    }

    pub fn shortcut_name(&self) -> String {
        let mut s = String::new();
        for (bit, name) in [(MOD_CONTROL, "Ctrl"), (MOD_ALT, "Alt"), (MOD_SHIFT, "Shift"), (MOD_WIN, "Win")] {
            if self.mods & bit != 0 {
                s.push_str(name);
                s.push_str(" + ");
            }
        }
        match self.vk as u16 {
            VK_SPACE => s.push_str("Space"),
            v @ VK_F1..=VK_F24 => s.push_str(&format!("F{}", v - VK_F1 + 1)),
            v @ (0x30..=0x39 | 0x41..=0x5A) => s.push(v as u8 as char),
            v => s.push_str(&format!("key {v}")),
        }
        s
    }
}

const WORDS_HELP: &str = "# Dictagram: my words
# One name or term per line: recognition leans toward it (Evilenor, Dictagram, ...).
# Or  heard = written  : whenever the left side comes out, the right side is written instead.
# Lines starting with # are ignored. Saved changes apply to the next dictation.
#
# Examples (remove the # to use them):
# پرزنتیشن = presentation
# آپدیت = update
# گیت هاب = GitHub
";

pub fn words_file() -> PathBuf {
    let f = data_dir().join("words.txt");
    if !f.exists() {
        let _ = std::fs::write(&f, WORDS_HELP.replace('\n', "\r\n"));
    }
    f
}

/// Custom names and jargon, and "heard = written" pairs, from words.txt.
pub fn phrases() -> (Vec<String>, dictagram::asr::Rules) {
    let text = std::fs::read_to_string(data_dir().join("words.txt")).unwrap_or_default();
    let (mut words, mut rules) = (Vec::new(), Vec::new());
    for line in text.trim_start_matches('\u{feff}').lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        match line.split_once('=') {
            Some((heard, written)) => rules.extend(dictagram::asr::rule(heard, written)),
            None => words.push(line.to_string()),
        }
    }
    (words, rules)
}

/// The name this copy goes by. A test build keeps to its own, so it never touches yours.
pub const APP: &str = if cfg!(feature = "uitest") { "Dictagram-uitest" } else { "Dictagram" };

#[cfg(feature = "uitest")]
pub fn probe(file: &str, text: &str) {
    if let Some(d) = std::env::var_os("DG_HITS") {
        let _ = std::fs::write(PathBuf::from(d).join(file), text);
    }
}

/// Like probe, but adds to the file: for things that happen more than once.
#[cfg(feature = "uitest")]
pub fn note(file: &str, text: &str) {
    use std::io::Write;
    if let Some(d) = std::env::var_os("DG_HITS") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(PathBuf::from(d).join(file)) {
            let _ = f.write_all(text.as_bytes());
        }
    }
}

#[cfg(feature = "uitest")]
pub fn picked() -> Vec<PathBuf> {
    let file = PathBuf::from(std::env::var_os("DG_HITS").unwrap_or_default()).join("pick.txt");
    std::fs::read_to_string(file).unwrap_or_default().lines().map(PathBuf::from).collect()
}

/// What went wrong, in a short file with no dictated words in it.
pub fn trouble(line: &str) {
    use std::io::Write;
    let path = data_dir().join("run.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 64 * 1024) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let _ = writeln!(file, "{now} {line}");
    }
}

/// Tap or hold; hold only; each press starts or finishes; hold or tap twice.
pub const TALK_MODES: [&str; 4] = ["tap-hold", "hold", "tap", "double"];

/// Keys that can be the talk key, none of which types text.
const TALK_KEYS: [(u32, &str); 32] = [
    (0xA3, "Right Ctrl"), (0xA5, "Right Alt"), (0x14, "Caps Lock"), (0x05, "Mouse Back"), (0x06, "Mouse Forward"),
    (0x2D, "Insert"), (0x91, "Scroll Lock"), (0x5D, "Menu key"),
    (0x70, "F1"), (0x71, "F2"), (0x72, "F3"), (0x73, "F4"), (0x74, "F5"), (0x75, "F6"), (0x76, "F7"), (0x77, "F8"),
    (0x78, "F9"), (0x79, "F10"), (0x7A, "F11"), (0x7B, "F12"), (0x7C, "F13"), (0x7D, "F14"), (0x7E, "F15"), (0x7F, "F16"),
    (0x80, "F17"), (0x81, "F18"), (0x82, "F19"), (0x83, "F20"), (0x84, "F21"), (0x85, "F22"), (0x86, "F23"), (0x87, "F24"),
];

/// The virtual key a saved talk key stands for; 0 for none. An unknown one is Right Ctrl.
pub fn talk_vk(name: &str) -> u32 {
    match name {
        "rctrl" => 0xA3,
        "ralt" => 0xA5,
        "caps" => 0x14,
        "off" => 0,
        other => other.strip_prefix("vk:").and_then(|n| n.parse().ok()).filter(|v| TALK_KEYS.iter().any(|k| k.0 == *v)).unwrap_or(0xA3),
    }
}

/// How a key is written in the settings file; None for a key that cannot be used.
pub fn talk_name(vk: u32) -> Option<String> {
    TALK_KEYS.iter().any(|k| k.0 == vk).then(|| match vk {
        0xA3 => "rctrl".into(),
        0xA5 => "ralt".into(),
        0x14 => "caps".into(),
        v => format!("vk:{v}"),
    })
}

/// What the chosen talk key is called; None when it is switched off.
pub fn talk_label(name: &str) -> Option<&'static str> {
    let vk = talk_vk(name);
    TALK_KEYS.iter().find(|k| k.0 == vk).map(|k| k.1)
}

/// What to do to start talking, the way it is set up.
pub fn how_to(key: &str, mode: &str, shortcut: &str) -> String {
    match talk_label(key) {
        None => format!("Press {shortcut} and speak"),
        Some(key) => match mode {
            "tap-hold" => format!("Tap or hold {key} and speak"),
            "tap" => format!("Tap {key} and speak"),
            _ => format!("Hold {key} and speak"),
        },
    }
}

/// Every language of the installed packs: the ones you have a keyboard for first.
pub fn installed() -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir(dictagram::models_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some(e.file_name().to_str()?.strip_suffix(".tzf")?.to_string()))
        .flat_map(|n| n.split('-').map(String::from).collect::<Vec<_>>())
        .collect();
    all.sort();
    all.dedup();
    let keys = keyboard_languages();
    // the English layout is usually only the default one, so your other keyboards lead
    all.sort_by_key(|c| if c == "en" { 50 } else { keys.iter().position(|k| *k == c.as_str()).unwrap_or(99) });
    all
}

/// Installed languages, without the Russian and Ukrainian that ride along in the English pack
/// unless this PC has a keyboard for them.
impl Config {
    pub fn parked(&self, code: &str) -> bool {
        self.archived.split(',').any(|c| c == code)
    }

    /// Installed languages that may be picked without being asked for.
    pub fn active(&self) -> Vec<String> {
        let all = languages();
        let on: Vec<String> = all.iter().filter(|c| !self.parked(c)).cloned().collect();
        if on.is_empty() { all } else { on }
    }

    /// The active ones, and the one chosen by hand even if it is archived.
    pub fn usable(&self) -> Vec<String> {
        let mut list = self.active();
        if !self.lang.is_empty() && !list.contains(&self.lang) {
            list.push(self.lang.clone());
        }
        list
    }
}

pub fn languages() -> Vec<String> {
    let keys = keyboard_languages();
    installed().into_iter().filter(|c| !matches!(c.as_str(), "ru" | "uk") || keys.contains(&c.as_str())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn talk_key_names() {
        assert_eq!(talk_label("rctrl"), Some("Right Ctrl"));
        assert_eq!(talk_label("off"), None);
        assert_eq!(talk_name(0x77).as_deref(), Some("vk:119"));
        assert_eq!(talk_label("vk:119"), Some("F8"));
        assert_eq!(talk_vk("vk:65"), 0xA3); // a letter can never be it
        assert_eq!(talk_name(0x41), None);
        assert_eq!(how_to("rctrl", "tap-hold", "X"), "Tap or hold Right Ctrl and speak");
        assert_eq!(how_to("off", "tap", "X"), "Press X and speak");
    }
}
