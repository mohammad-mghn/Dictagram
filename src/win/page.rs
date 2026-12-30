//! The settings window on Windows: its class, its message handler, its buttons.
use std::ptr::{null, null_mut};
use std::time::Duration;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::inside;
use crate::settings;
use crate::shell::point;
use crate::sys::{self, wide};
use crate::{after, edit, with};

/// The window, hidden until asked for; also whether it got a glass backdrop, and its scale.
pub(crate) fn create(class: &[u16], instance: HINSTANCE) -> (HWND, bool, f32) {
    unsafe {
        let dpi = GetDpiForSystem();
        let s = dpi as f32 / 96.0;
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | 0x0005_0000;
        let tall = (GetSystemMetrics(SM_CYSCREEN) - (120.0 * s) as i32).min((560.0 * s) as i32);
        let mut r = RECT { left: 0, top: 0, right: (590.0 * s) as i32, bottom: tall };
        AdjustWindowRectExForDpi(&mut r, style, 0, 0, dpi);
        let page = CreateWindowExW(WS_EX_LAYERED, class.as_ptr(), wide("Dictagram Settings").as_ptr(), style, CW_USEDEFAULT, CW_USEDEFAULT, r.right - r.left, r.bottom - r.top, null_mut(), null_mut(), instance, null());
        let dark = 1i32;
        DwmSetWindowAttribute(page, 20 as _, (&dark as *const i32).cast(), 4);
        for (attribute, colour) in [(35, 0x0012_1212u32), (36, 0x0012_1212), (34, 0x0026_2626)] {
            DwmSetWindowAttribute(page, attribute as _, (&colour as *const u32).cast(), 4);
        }
        let glass = false;
        SetWindowPos(page, null_mut(), 0, 0, 0, 0, 0x0037);
        DragAcceptFiles(page, 1);
        (page, glass, s)
    }
}

pub(crate) unsafe extern "system" fn page_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let next = match msg {
        WM_PAINT => unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            BeginPaint(hwnd, &mut ps);
            with(|a| {
                a.paint_page();
                None
            });
            EndPaint(hwnd, &ps);
            None
        },
        WM_TIMER if wp == 7 => with(|a| {
            unsafe { KillTimer(a.page, 7) };
            crate::PAGE_DUE.store(false, std::sync::atomic::Ordering::SeqCst);
            a.paint_page();
            None
        }),
        WM_ERASEBKGND => return 1,
        WM_NCCALCSIZE if wp != 0 => unsafe {
            if IsZoomed(hwnd) != 0 {
                let r = &mut *(lp as *mut RECT);
                let b = GetSystemMetrics(SM_CXSIZEFRAME) + GetSystemMetrics(92);
                (r.left, r.top, r.right, r.bottom) = (r.left + b, r.top + b, r.right - b, r.bottom - b);
            }
            return 0;
        },
        WM_NCHITTEST => unsafe {
            let mut p = POINT { x: lp as i16 as i32, y: (lp >> 16) as i16 as i32 };
            ScreenToClient(hwnd, &mut p);
            let mut c: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut c);
            let (l, r, t, b) = (p.x < 6, p.x >= c.right - 6, p.y < 6, p.y >= c.bottom - 6);
            let edge = match (t, b, l, r) {
                (true, _, true, _) => 13, (true, _, _, true) => 14, (_, true, true, _) => 16, (_, true, _, true) => 17,
                (true, ..) => 12, (_, true, ..) => 15, (_, _, true, _) => 10, (_, _, _, true) => 11,
                _ => 0,
            };
            if edge != 0 && IsZoomed(hwnd) == 0 { return edge; }
            let mut free = false;
            with(|a| {
                free = !a.page_hits.iter().any(|h| inside(h.0, p.x as f32, p.y as f32));
                None
            });
            return if free { 2 } else { 1 };
        },
        WM_DPICHANGED => {
            let r = unsafe { &*(lp as *const RECT) };
            with(|a| {
                a.s = (wp & 0xffff) as f32 / 96.0;
                None
            });
            unsafe { SetWindowPos(hwnd, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE) };
            None
        }
        0x0006 if wp & 0xffff != 0 => with(|a| {
            a.animate();
            None
        }),
        0x0006 => with(|a| {
            if std::mem::take(&mut a.capturing_talk) {
                sys::capture_talk_key(null_mut());
                a.refresh();
            }
            // left for another app while waiting for a shortcut: keep the old one working
            if a.capturing {
                a.capturing = false;
                a.register();
                a.refresh();
            }
            None
        }),
        // the edit box floats over its row, so it cannot stay when the window moves or changes size
        0x0003 => with(|a| {
            a.end_edit(edit::KEEP);
            None
        }),
        0x0005 => with(|a| {
            a.end_edit(edit::KEEP);
            a.refresh();
            None
        }),
        0x0024 => {
            let s = unsafe { GetDpiForSystem() } as f32 / 96.0;
            let info = unsafe { &mut *(lp as *mut windows_sys::Win32::UI::WindowsAndMessaging::MINMAXINFO) };
            (info.ptMinTrackSize.x, info.ptMinTrackSize.y) = ((500.0 * s) as i32, (420.0 * s) as i32);
            return 0;
        }
        WM_MOUSEWHEEL => with(|a| {
            a.wheel((wp >> 16) as u16 as i16);
            None
        }),
        WM_MOUSEMOVE => {
            let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            // a test posts its moves; the real pointer is elsewhere and must not cancel them
            if !cfg!(feature = "uitest") {
                unsafe { TrackMouseEvent(&mut track) };
            }
            with(|a| {
                a.hover_at(Some(point(lp)));
                None
            })
        }
        WM_MOUSELEAVE => with(|a| {
            a.hover_at(None);
            None
        }),
        WM_SETCURSOR if (lp & 0xffff) as u32 == HTCLIENT => {
            let mut hand = false;
            with(|a| {
                hand = a.page_hover.is_some();
                None
            });
            if !hand {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            }
            unsafe { SetCursor(LoadCursorW(null_mut(), IDC_HAND)) };
            return 1;
        }
        edit::DONE => with(|a| {
            // a box already closed may still have something on the way
            if edit::is(lp) {
                a.end_edit(wp);
            }
            None
        }),
        0x0133 /* WM_CTLCOLOREDIT */ => return edit::colors(wp as _),
        WM_LBUTTONUP => with(|a| a.click_page(point(lp).0, point(lp).1)),
        WM_KEYDOWN | WM_SYSKEYDOWN => with(|a| {
            // Escape: give up a new shortcut, else clear the search, else close the window
            if wp as u16 != VK_ESCAPE || a.capturing {
                a.capture(wp as u16);
            } else if a.query.is_empty() {
                unsafe { PostMessageW(a.page, WM_CLOSE, 0, 0) };
            } else {
                a.query.clear();
                a.refresh();
            }
            None
        }),
        WM_CHAR => with(|a| {
            a.type_char(wp as u32);
            None
        }),
        WM_TIMER if wp == 6 => with(|a| {
            a.first_run_advance();
            a.paint_page();
            // long enough for the first run to melt away
            let done = Duration::from_millis(700);
            let hidden = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(a.page) } == 0;
            let fetching = matches!(*crate::update::STATE.lock().unwrap(), crate::update::State::Downloading(_));
            if hidden || (!fetching && a.onboard.is_none() && !settings::moving() && a.entered.elapsed() > done && a.flip.is_none_or(|(_, t)| t.elapsed() > done)) {
                unsafe { KillTimer(a.page, 6) };
            }
            None
        }),
        WM_DROPFILES => {
            let drop = wp as HDROP;
            let count = unsafe { DragQueryFileW(drop, u32::MAX, null_mut(), 0) };
            let paths: Vec<std::path::PathBuf> = (0..count)
                .map(|i| {
                    let mut buf = [0u16; 1024];
                    let len = unsafe { DragQueryFileW(drop, i, buf.as_mut_ptr(), buf.len() as u32) } as usize;
                    String::from_utf16_lossy(&buf[..len]).into()
                })
                .collect();
            unsafe { DragFinish(drop) };
            with(|a| {
                a.stage(paths);
                None
            })
        }
        WM_CLOSE => {
            unsafe { ShowWindow(hwnd, SW_HIDE) };
            with(|a| {
                a.end_edit(edit::KEEP);
                if a.capturing {
                    a.capturing = false;
                    a.register();
                }
                a.capturing_talk = false;
                sys::capture_talk_key(null_mut());
                a.query.clear();
                None
            })
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    };
    if let Some(n) = next {
        after(n);
    }
    0
}
