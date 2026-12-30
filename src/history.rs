//! What was dictated, newest last, kept in one small file on this PC so no text is ever lost.
use std::path::PathBuf;

/// (month, day, hour, minute) now, local time.
#[cfg(windows)]
fn local_time() -> (u16, u16, u16, u16) {
    let t = unsafe {
        let mut t = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        t
    };
    (t.wMonth, t.wDay, t.wHour, t.wMinute)
}

#[cfg(not(windows))]
fn local_time() -> (u16, u16, u16, u16) {
    #[repr(C)]
    struct Tm {
        sec: i32,
        min: i32,
        hour: i32,
        day: i32,
        month: i32,
        rest: [i64; 6],
    }
    unsafe extern "C" {
        fn time(to: *mut i64) -> i64;
        fn localtime_r(at: *const i64, out: *mut Tm) -> *mut Tm;
    }
    unsafe {
        let now = time(std::ptr::null_mut());
        let mut tm: Tm = std::mem::zeroed();
        localtime_r(&now, &mut tm);
        ((tm.month + 1) as u16, tm.day as u16, tm.hour as u16, tm.min as u16)
    }
}

use crate::sys::data_dir;

const KEEP: usize = 300;

#[derive(Clone)]
pub struct Entry {
    /// "12-27 14:05", local time.
    pub when: String,
    pub text: String,
}

fn file() -> PathBuf {
    data_dir().join("history.tsv")
}

pub fn load() -> Vec<Entry> {
    std::fs::read_to_string(file())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(when, text)| Entry { when: when.into(), text: unescape(text) })
        .collect()
}

pub fn save(list: &[Entry]) {
    let text: String = list.iter().map(|e| format!("{}\t{}\n", e.when, escape(&e.text))).collect();
    let _ = std::fs::write(file(), text);
}

pub fn add(list: &mut Vec<Entry>, text: &str) {
    let (month, day, hour, minute) = local_time();
    list.push(Entry { when: format!("{month:02}-{day:02} {hour:02}:{minute:02}"), text: text.into() });
    let extra = list.len().saturating_sub(KEEP);
    list.drain(..extra);
    save(list);
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\n', "\\n").replace('\r', "").replace('\t', " ")
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some(other) => out.push(other),
                None => {}
            },
            c => out.push(c),
        }
    }
    out
}
