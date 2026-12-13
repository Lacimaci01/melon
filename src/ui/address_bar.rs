//! Native single-line EDIT controls (address bar, page search fields, find
//! bar) with browser-style keyboard behavior. The subclass procedure never
//! touches application state: it posts `notify_msg` to the parent window
//! with `(control id << 8) | code` and the modifier keys, and the parent
//! handles it from the message loop.

use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::HFONT;
use windows_sys::Win32::UI::Controls::{EM_GETSEL, EM_LIMITTEXT, EM_REPLACESEL, EM_SETCUEBANNER, EM_SETMARGINS, EM_SETSEL};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_MENU, VK_RETURN, VK_SHIFT, VK_UP};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

use crate::platform::windows::{from_wide, wide};

pub const CODE_ENTER: usize = 1;
pub const CODE_ESCAPE: usize = 2;
pub const CODE_UP: usize = 3;
pub const CODE_DOWN: usize = 4;
pub const CODE_FOCUS: usize = 5;
pub const CODE_BLUR: usize = 6;
pub const CODE_TAB: usize = 7;

pub const MOD_SHIFT: isize = 1;
pub const MOD_CTRL: isize = 2;
pub const MOD_ALT: isize = 4;

struct EditState {
    parent: HWND,
    id: usize,
    notify: u32,
    /// Select everything on the click that gave the control focus.
    select_on_click: bool,
}

fn modifiers() -> isize {
    // SAFETY: GetKeyState has no preconditions.
    let down = |vk: u16| unsafe { GetKeyState(vk as i32) } < 0;
    let mut m = 0;
    if down(VK_SHIFT) {
        m |= MOD_SHIFT;
    }
    if down(VK_CONTROL) {
        m |= MOD_CTRL;
    }
    if down(VK_MENU) {
        m |= MOD_ALT;
    }
    m
}

/// Creates a subclassed EDIT child. `cue` is the placeholder text.
pub fn create(parent: HWND, id: usize, font: HFONT, cue: &str, notify: u32) -> HWND {
    let class = wide("EDIT");
    // SAFETY: standard child window creation; the state box is owned by the
    // subclass and freed on WM_NCDESTROY.
    unsafe {
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            null_mut(),
            WS_CHILD | WS_CLIPSIBLINGS | (ES_AUTOHSCROLL as u32) | (ES_LEFT as u32),
            0,
            0,
            0,
            0,
            parent,
            id as HMENU,
            GetModuleHandleW(null_mut()),
            null_mut(),
        );
        if hwnd.is_null() {
            return hwnd;
        }
        SendMessageW(hwnd, WM_SETFONT, font as WPARAM, 0);
        SendMessageW(hwnd, EM_SETMARGINS, (EC_LEFTMARGIN | EC_RIGHTMARGIN) as WPARAM, 0);
        SendMessageW(hwnd, EM_LIMITTEXT, 8192, 0);
        if !cue.is_empty() {
            let w = wide(cue);
            SendMessageW(hwnd, EM_SETCUEBANNER, 1, w.as_ptr() as LPARAM);
        }
        let state = Box::new(EditState { parent, id, notify, select_on_click: false });
        SetWindowSubclass(hwnd, Some(subclass_proc), id, Box::into_raw(state) as usize);
        hwnd
    }
}

/// Replaces the placeholder text shown while the control is empty.
pub fn set_cue(hwnd: HWND, cue: &str) {
    let w = wide(cue);
    // SAFETY: valid window and NUL-terminated text; wParam 1 keeps the cue
    // visible while the control has focus.
    unsafe { SendMessageW(hwnd, EM_SETCUEBANNER, 1, w.as_ptr() as LPARAM) };
}

pub fn set_font(hwnd: HWND, font: HFONT) {
    // SAFETY: valid window and font.
    unsafe { SendMessageW(hwnd, WM_SETFONT, font as WPARAM, 1) };
}

pub fn text(hwnd: HWND) -> String {
    // SAFETY: buffer sized from the text length.
    unsafe {
        let len = GetWindowTextLengthW(hwnd).max(0) as usize;
        let mut buf = vec![0u16; len + 1];
        GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        from_wide(&buf)
    }
}

/// Replaces the text without notifying the parent's EN_CHANGE handler logic
/// (callers ignore EN_CHANGE while they set text programmatically).
pub fn set_text(hwnd: HWND, s: &str) {
    if text(hwnd) == s {
        return;
    }
    let w = wide(s);
    // SAFETY: valid window and NUL-terminated text.
    unsafe {
        SetWindowTextW(hwnd, w.as_ptr());
        SendMessageW(hwnd, EM_SETSEL, 0, 0);
    }
}

pub fn select_all(hwnd: HWND) {
    // SAFETY: valid window.
    unsafe { SendMessageW(hwnd, EM_SETSEL, 0, -1) };
}

pub fn caret_to_end(hwnd: HWND) {
    // SAFETY: valid window.
    unsafe { SendMessageW(hwnd, EM_SETSEL, usize::MAX >> 1, (usize::MAX >> 1) as isize) };
}

fn selection(hwnd: HWND) -> (usize, usize) {
    let mut start = 0u32;
    let mut end = 0u32;
    // SAFETY: valid window and out pointers.
    unsafe {
        SendMessageW(hwnd, EM_GETSEL, &mut start as *mut u32 as WPARAM, &mut end as *mut u32 as LPARAM);
    }
    (start as usize, end as usize)
}

/// Ctrl+Backspace: delete the word before the caret (EDIT lacks this).
fn delete_word_back(hwnd: HWND) {
    let (start, end) = selection(hwnd);
    if start != end {
        replace_selection(hwnd, "");
        return;
    }
    let w: Vec<u16> = text(hwnd).encode_utf16().collect();
    let mut i = start.min(w.len());
    let is_space = |c: u16| c == b' ' as u16 || c == b'\t' as u16;
    let is_sep = |c: u16| b"/.:?&=#-_".contains(&(c as u8)) && c < 128;
    while i > 0 && is_space(w[i - 1]) {
        i -= 1;
    }
    if i > 0 && is_sep(w[i - 1]) {
        while i > 0 && is_sep(w[i - 1]) {
            i -= 1;
        }
    } else {
        while i > 0 && !is_space(w[i - 1]) && !is_sep(w[i - 1]) {
            i -= 1;
        }
    }
    // SAFETY: valid window.
    unsafe { SendMessageW(hwnd, EM_SETSEL, i, start as isize) };
    replace_selection(hwnd, "");
}

fn replace_selection(hwnd: HWND, s: &str) {
    let w = wide(s);
    // SAFETY: valid window; TRUE keeps the change undoable.
    unsafe { SendMessageW(hwnd, EM_REPLACESEL, 1, w.as_ptr() as LPARAM) };
}

unsafe extern "system" fn subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    // SAFETY: `data` is the EditState box installed in `create`, alive until
    // WM_NCDESTROY below.
    let state = unsafe { &mut *(data as *mut EditState) };
    let post = |code: usize, mods: isize| unsafe {
        PostMessageW(state.parent, state.notify, (state.id << 8) | code, mods);
    };
    match msg {
        WM_KEYDOWN => {
            let code = match wparam as u16 {
                VK_RETURN => Some(CODE_ENTER),
                VK_ESCAPE => Some(CODE_ESCAPE),
                VK_UP => Some(CODE_UP),
                VK_DOWN => Some(CODE_DOWN),
                _ => None,
            };
            if let Some(code) = code {
                post(code, modifiers());
                return 0;
            }
        }
        WM_CHAR => match wparam {
            // Enter, Escape and Tab are handled on key-down; eat their
            // characters so the control does not beep.
            0x0d | 0x1b | 0x0a => return 0,
            0x09 => {
                post(CODE_TAB, modifiers());
                return 0;
            }
            0x7f => {
                delete_word_back(hwnd);
                return 0;
            }
            _ => {}
        },
        WM_SETFOCUS => {
            // A click that focuses the field selects all of it (on button-up,
            // so a drag still makes a selection).
            // SAFETY: GetKeyState has no preconditions.
            state.select_on_click = unsafe { GetKeyState(0x01) } < 0;
            post(CODE_FOCUS, 0);
        }
        WM_KILLFOCUS => {
            state.select_on_click = false;
            post(CODE_BLUR, 0);
        }
        WM_LBUTTONUP => {
            let r = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            if state.select_on_click {
                state.select_on_click = false;
                let (s, e) = selection(hwnd);
                if s == e {
                    select_all(hwnd);
                }
            }
            return r;
        }
        WM_NCDESTROY => {
            // SAFETY: removing our own subclass and freeing its state once.
            unsafe {
                RemoveWindowSubclass(hwnd, Some(subclass_proc), state.id);
                drop(Box::from_raw(data as *mut EditState));
                return DefSubclassProc(hwnd, msg, wparam, lparam);
            }
        }
        _ => {}
    }
    // SAFETY: chaining to the original procedure.
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}
