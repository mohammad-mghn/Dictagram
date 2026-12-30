//! The few Core Foundation calls the other macOS files share.
use std::ffi::{CString, c_void};

pub type Ref = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub fn CFRelease(r: Ref);
    fn CFStringCreateWithCString(alloc: Ref, text: *const std::ffi::c_char, encoding: u32) -> Ref;
    fn CFStringGetLength(s: Ref) -> isize;
    fn CFStringGetCString(s: Ref, buf: *mut std::ffi::c_char, size: isize, encoding: u32) -> u8;
    pub fn CFGetTypeID(r: Ref) -> usize;
    pub fn CFStringGetTypeID() -> usize;
}

const UTF8: u32 = 0x0800_0100;

/// A new CFString; the caller releases it.
pub fn string(text: &str) -> Ref {
    let c = CString::new(text.replace('\0', "")).unwrap_or_default();
    unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), UTF8) }
}

/// The text of a CFString.
pub fn text(s: Ref) -> Option<String> {
    if s.is_null() || unsafe { CFGetTypeID(s) != CFStringGetTypeID() } {
        return None;
    }
    let size = unsafe { CFStringGetLength(s) } * 4 + 1;
    let mut buf = vec![0 as std::ffi::c_char; size as usize];
    (unsafe { CFStringGetCString(s, buf.as_mut_ptr(), size, UTF8) } != 0).then(|| unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned())
}

/// Owns a Core Foundation object and releases it.
pub struct Owned(pub Ref);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}
