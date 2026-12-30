#![cfg_attr(windows, windows_subsystem = "windows")]
#![allow(non_snake_case)] // the program is called Dictagram
//! Dictagram: hold the key, speak, and the text lands where you were typing.
//!
//! The app is in app.rs. Each system supplies the same few modules (shell, sys, audio, field,
//! edit): src/win/ and the Windows-only files in src/ for Windows, src/mac/ for macOS.

#[cfg(any(windows, target_os = "macos"))]
include!("app.rs");

#[cfg(not(any(windows, target_os = "macos")))]
fn main() {
    eprintln!("The Dictagram app is not available on this system yet. Use dictagram-cli.");
    std::process::exit(1);
}
