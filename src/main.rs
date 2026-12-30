#![cfg_attr(windows, windows_subsystem = "windows")]
#![allow(non_snake_case)] // the program is called Dictagram
//! Dictagram: hold the key, speak, and the text lands where you were typing.
//! The app itself is in windows_main.rs for now; other systems build only the command line tool.

#[cfg(windows)]
include!("windows_main.rs");

#[cfg(not(windows))]
fn main() {
    eprintln!("The Dictagram app is not available on this system yet. Use dictagram-cli.");
    std::process::exit(1);
}
