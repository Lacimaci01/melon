//! The application: startup, the message loop, window classes and the state
//! shared by all browser windows.
//!
//! Threading: everything here runs on the UI thread. The engine connection's
//! reader thread only queues messages and posts `WM_APP_ENGINE` to the
//! message-only window. Application state lives in a thread-local `RefCell`;
//! window procedures borrow it for the duration of one message. A message
//! that arrives while the state is already borrowed (a Win32 call made from a
//! handler sent it synchronously) gets default handling or is re-posted, so
//! the state is never aliased.

mod actions;
mod appearance;
pub mod bench;
mod events;
mod input;
mod internal_pages;
mod window;

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::time::Instant;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, GetSystemMetricsForDpi, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::browser::downloads;
use crate::browser::engine_process::{EngineConfig, EngineProcess};
use crate::browser::session::{self, Session};
use crate::browser::tabs::TabId;
use crate::config::{self, Paths, Settings};
use crate::performance::Timeline;
use crate::platform::windows::{SingleInstance, from_wide, wide};
use crate::search::SearchEngines;
use crate::storage::Database;
use crate::ui::gdi::{Fonts, Logo};
use crate::ui::pages::DownloadItem;
use crate::ui::popup::Popup;
use crate::ui::theme::{Metrics, pal};

pub(crate) use window::Win;

pub(crate) const WM_APP_ENGINE: u32 = WM_APP + 1;
pub(crate) const WM_APP_EDIT: u32 = WM_APP + 2;
pub(crate) const WM_APP_DEFER: u32 = WM_APP + 3;

pub(crate) const DEFER_LAYOUT: usize = 1;
pub(crate) const DEFER_PAINT: usize = 2;
pub(crate) const DEFER_FOCUS: usize = 3;

const TIMER_SAVE: usize = 1;
pub(crate) const TIMER_BENCH: usize = 2;
pub(crate) const TIMER_THEME: usize = 3;
pub(crate) const TIMER_PROCS: usize = 4;
const SAVE_DELAY_MS: u32 = 1000;

const CLASS_MAIN: &str = "MelonWindow";
const CLASS_PAGE: &str = "MelonPage";
const CLASS_POPUP: &str = "MelonPopup";
const CLASS_MSG: &str = "MelonMessage";
const COPYDATA_OPEN: usize = 0x4d4c_4e31; // "MLN1"

/// Command line options.
#[derive(Clone, Debug, Default)]
pub struct Options {
    pub urls: Vec<String>,
    pub private: bool,
    pub bench: Option<bench::BenchConfig>,
}

impl Options {
    /// Parses the command line (without the program name).
    ///
    /// `melon [--private] [url...]`
    /// `melon --bench [--bench-out FILE] [--bench-tabs N] [--bench-rounds N] page...`
    pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Self, String> {
        let mut opts = Options::default();
        let mut bench: Option<bench::BenchConfig> = None;
        let mut urls = Vec::new();
        let mut it = args.into_iter();
        let number = |v: Option<String>, flag: &str| -> Result<usize, String> {
            v.and_then(|v| v.parse::<usize>().ok())
                .filter(|n| (1..=1000).contains(n))
                .ok_or_else(|| format!("{flag} needs a number from 1 to 1000"))
        };
        while let Some(a) = it.next() {
            match a.as_str() {
                "--private" | "-private" => opts.private = true,
                "--bench" => {
                    bench.get_or_insert_with(Default::default);
                }
                "--bench-out" => {
                    let v = it.next().ok_or("--bench-out needs a file name")?;
                    bench.get_or_insert_with(Default::default).out = Some(v.into());
                }
                "--bench-tabs" => bench.get_or_insert_with(Default::default).tabs = number(it.next(), "--bench-tabs")?,
                "--bench-rounds" => bench.get_or_insert_with(Default::default).rounds = number(it.next(), "--bench-rounds")?,
                "--" => urls.extend(it.by_ref()),
                // Windows passes "-url <x>" or "<x>" for a default browser.
                "-url" | "--url" => urls.extend(it.next()),
                _ if a.starts_with("--") => return Err(format!("unknown option {a}")),
                _ => urls.push(a),
            }
        }
        urls.retain(|u| !u.trim().is_empty());
        if let Some(mut b) = bench {
            if urls.is_empty() {
                return Err("--bench needs at least one page to load".into());
            }
            opts.urls = vec![urls[0].clone()];
            b.pages = urls;
            opts.bench = Some(b);
        } else {
            opts.urls = urls;
        }
        Ok(opts)
    }
}

/// Fonts and metrics for one DPI, shared by windows on that DPI.
pub(crate) struct Res {
    pub m: Metrics,
    pub fonts: Fonts,
    /// Height of a single-line EDIT control in the UI font.
    pub edit_h: i32,
    /// The application logo at the start page's size for this DPI.
    pub logo: Option<Logo>,
}

impl Res {
    fn new(dpi: u32) -> Self {
        let m = Metrics::new(dpi);
        let fonts = Fonts::new(&m);
        // SAFETY: screen DC borrowed and released; font restored.
        let edit_h = unsafe {
            let dc = GetDC(null_mut());
            let old = SelectObject(dc, fonts.ui as HGDIOBJ);
            let mut tm: TEXTMETRICW = std::mem::zeroed();
            GetTextMetricsW(dc, &mut tm);
            SelectObject(dc, old);
            ReleaseDC(null_mut(), dc);
            tm.tmHeight + 2
        };
        let logo = Logo::load(m.scale(crate::ui::pages::LOGO_SIZE));
        Self { m, fonts, edit_h, logo }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Link {
    Starting,
    Connected,
    Failed(String),
}

pub(crate) struct App {
    pub paths: Paths,
    pub db: Database,
    pub settings: Settings,
    pub engines: SearchEngines,
    pub engine: Option<EngineProcess>,
    pub link: Link,
    pub gecko_version: String,
    /// The firefox.exe Melon started (Gecko's launcher process).
    pub engine_pid: u32,
    /// Gecko's main (browser) process, as the engine reports it.
    pub gecko_pid: u32,
    pub windows: Vec<Win>,
    pub msg_hwnd: HWND,
    pub hinstance: HINSTANCE,
    res: HashMap<u32, Rc<Res>>,
    pub popup: Option<Popup>,
    pub context_tab: Option<TabId>,
    pub previous_session: Option<Session>,
    pub downloads: Vec<DownloadItem>,
    pub next_download_key: u64,
    save_armed: bool,
    pub quitting: bool,
    pub timeline: Timeline,
    pub bench: Option<bench::Bench>,
    pub settings_status: String,
    /// What the pending clear_data request clears, for the status line.
    pub clear_label: String,
    pub add_engine_error: String,
    next_private_id: u32,
    pub db_notice: Option<String>,
    /// Engine window 1's HWND while no normal window is open to hold it.
    pub main_gecko_hwnd: Option<usize>,
    /// Engine preference values last reported (melon://flags).
    pub flag_values: HashMap<String, Option<crate::browser::engine::PrefValue>>,
    /// Gecko process samples (melon://processes).
    pub procs: internal_pages::ProcState,
    /// Status line of melon://diagnostics.
    pub diag_status: String,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    /// Background brush of the EDIT controls, in the current palette's
    /// field color; created on first use after each theme change.
    static FIELD_BRUSH: std::cell::Cell<HBRUSH> = const { std::cell::Cell::new(std::ptr::null_mut()) };
}

pub(crate) fn field_brush() -> HBRUSH {
    FIELD_BRUSH.with(|b| {
        if b.get().is_null() {
            // SAFETY: plain GDI object creation.
            b.set(unsafe { CreateSolidBrush(pal().field) });
        }
        b.get()
    })
}

/// Drops the EDIT background brush after the palette changed.
pub(crate) fn reset_field_brush() {
    FIELD_BRUSH.with(|b| {
        let old = b.replace(std::ptr::null_mut());
        if !old.is_null() {
            // SAFETY: our own brush; no control keeps it past WM_CTLCOLOREDIT.
            unsafe { windows_sys::Win32::Graphics::Gdi::DeleteObject(old) };
        }
    });
}

thread_local! {
    /// Command lines from second instances, waiting to be handled.
    static REMOTE: std::cell::RefCell<std::collections::VecDeque<String>> = const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

/// Runs `f` with the application state, unless it is already borrowed
/// further up the stack (re-entrant message) or not yet created.
pub(crate) fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut guard) => guard.as_mut().map(f),
        Err(_) => None,
    })
}

pub fn message_box(text: &str) {
    let t = wide(text);
    let c = wide("Melon");
    // SAFETY: valid strings, no owner.
    unsafe { MessageBoxW(null_mut(), t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONERROR) };
}

/// Entry point used by main.rs. Returns the process exit code.
pub fn run(opts: Options) -> i32 {
    let start = Instant::now();
    // SAFETY: process-wide DPI awareness; fails harmlessly when the manifest
    // already set it.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };

    let paths = match Paths::discover() {
        Ok(p) => p,
        Err(e) => {
            message_box(&e.to_string());
            return 1;
        }
    };

    let mutex_name = format!("Local\\Melon-{:016x}", fnv1a(paths.data_dir.to_string_lossy().to_lowercase().as_bytes()));
    let _instance = if opts.bench.is_some() {
        None
    } else {
        match SingleInstance::acquire(&mutex_name) {
            Ok(Some(lock)) => Some(lock),
            Ok(None) => {
                return if forward_to_running_instance(&opts) {
                    0
                } else {
                    message_box("Melon is already running but did not respond.");
                    1
                };
            }
            Err(e) => {
                message_box(&format!("Could not check for a running Melon: {e}"));
                return 1;
            }
        }
    };

    let mut db = match Database::open(&paths.database) {
        Ok(db) => db,
        Err(e) => {
            message_box(&format!("Could not open Melon's database at {}:\n{e}", paths.database.display()));
            return 1;
        }
    };
    let db_notice = db.recovered_from.as_ref().map(|p| {
        format!("Melon's database was damaged and has been reset. The damaged copy was kept as {}.", p.display())
    });
    let settings = Settings::load(&db).unwrap_or_default();
    let engines = config::load_search_engines(&db).unwrap_or_else(|_| SearchEngines::default());

    let previous_session = if opts.bench.is_some() {
        None
    } else {
        let _ = session::rotate_at_startup(&mut db);
        session::load_previous(&db).ok().flatten().filter(|s| !s.tabs.is_empty())
    };

    let mut downloads_list = Vec::new();
    let mut next_download_key = 1;
    if let Ok(list) = downloads::list(&db, 200) {
        for record in list {
            downloads_list.push(DownloadItem { key: next_download_key, record });
            next_download_key += 1;
        }
    }

    // SAFETY: module handle of this executable.
    let hinstance = unsafe { GetModuleHandleW(null()) } as HINSTANCE;
    if !register_classes(hinstance) {
        message_box("Could not register Melon's window classes.");
        return 1;
    }
    let msg_hwnd = create_message_window(hinstance);
    if msg_hwnd.is_null() {
        message_box("Could not create Melon's message window.");
        return 1;
    }

    let app = App {
        paths,
        db,
        settings,
        engines,
        engine: None,
        link: Link::Starting,
        gecko_version: String::new(),
        engine_pid: 0,
        gecko_pid: 0,
        windows: Vec::new(),
        msg_hwnd,
        hinstance,
        res: HashMap::new(),
        popup: None,
        context_tab: None,
        previous_session,
        downloads: downloads_list,
        next_download_key,
        save_armed: false,
        quitting: false,
        timeline: Timeline::new(start),
        bench: opts.bench.clone().map(bench::Bench::new),
        settings_status: String::new(),
        clear_label: String::new(),
        add_engine_error: String::new(),
        next_private_id: 2,
        db_notice,
        main_gecko_hwnd: None,
        flag_values: HashMap::new(),
        procs: Default::default(),
        diag_status: String::new(),
    };
    APP.with(|cell| *cell.borrow_mut() = Some(app));

    let opened = with_app(|app| {
        // The palette is set before the first window paints.
        app.apply_theme(false);
        // The engine starts first so commands from the first window are
        // queued for it; it connects while the window paints.
        app.start_engine();
        let wid = if opts.private { app.open_private_window(&opts.urls) } else { app.open_window(false, &opts.urls) };
        app.bench_started();
        wid.is_some()
    })
    .unwrap_or(false);
    if !opened {
        message_box("Could not create the Melon window.");
        return 1;
    }

    let code = message_loop();
    APP.with(|cell| {
        if let Some(app) = cell.borrow_mut().take() {
            app.finish();
        }
    });
    code
}

type TraceFile = Option<std::sync::Mutex<std::fs::File>>;
static TRACE: std::sync::OnceLock<TraceFile> = std::sync::OnceLock::new();

fn trace_file() -> &'static TraceFile {
    TRACE.get_or_init(|| {
        let path = std::env::var_os("MELON_UI_LOG")?;
        std::fs::OpenOptions::new().create(true).append(true).open(path).ok().map(std::sync::Mutex::new)
    })
}

pub(crate) fn trace_enabled() -> bool {
    trace_file().is_some()
}

/// Development trace: lines go to the file named by MELON_UI_LOG, if set.
pub(crate) fn ui_log(text: std::fmt::Arguments<'_>) {
    use std::io::Write;
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    if let Some(f) = trace_file() {
        let t = START.get_or_init(Instant::now).elapsed().as_millis();
        if let Ok(mut f) = f.lock() {
            let _ = writeln!(f, "{t:>8} {text}");
        }
    }
}

macro_rules! trace {
    ($($arg:tt)*) => { $crate::app::ui_log(format_args!($($arg)*)) };
}
pub(crate) use trace;

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Sends our command line to the running instance's message window.
fn forward_to_running_instance(opts: &Options) -> bool {
    let class = wide(CLASS_MSG);
    // SAFETY: plain window lookup and WM_COPYDATA with a buffer that outlives
    // the synchronous send.
    unsafe {
        let target = FindWindowExW(HWND_MESSAGE, null_mut(), class.as_ptr(), null());
        if target.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(target, &mut pid);
        if pid != 0 {
            AllowSetForegroundWindow(pid);
        }
        let mut payload = String::from(if opts.private { "private\n" } else { "normal\n" });
        for u in &opts.urls {
            payload.push_str(&u.replace(['\r', '\n'], ""));
            payload.push('\n');
        }
        let data: Vec<u16> = payload.encode_utf16().collect();
        let cds = COPYDATASTRUCT { dwData: COPYDATA_OPEN, cbData: (data.len() * 2) as u32, lpData: data.as_ptr() as *mut _ };
        let mut result = 0usize;
        SendMessageTimeoutW(target, WM_COPYDATA, 0, &cds as *const _ as LPARAM, SMTO_ABORTIFHUNG, 5000, &mut result) != 0
    }
}

fn message_loop() -> i32 {
    // SAFETY: standard Win32 message loop.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        loop {
            let r = GetMessageW(&mut msg, null_mut(), 0, 0);
            if r == 0 {
                return msg.wParam as i32;
            }
            if r == -1 {
                return 1;
            }
            if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP | WM_SYSCHAR | WM_CHAR)
                && with_app(|app| app.pre_translate(&msg)).unwrap_or(false)
            {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn register_classes(hinstance: HINSTANCE) -> bool {
    // SAFETY: class registration with static procedures and names that live
    // for the duration of the call (the system copies them).
    unsafe {
        let cursor = LoadCursorW(null_mut(), IDC_ARROW);
        let mut ok = true;
        for (name, proc_, style) in [
            (CLASS_MAIN, Some(main_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT), CS_HREDRAW | CS_VREDRAW),
            (CLASS_PAGE, Some(page_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT), 0),
            (CLASS_POPUP, Some(popup_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT), 0),
            (CLASS_MSG, Some(msg_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT), 0),
        ] {
            let n = wide(name);
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style,
                lpfnWndProc: proc_,
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: LoadIconW(hinstance, 1 as _),
                hCursor: cursor,
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: n.as_ptr(),
                hIconSm: null_mut(),
            };
            ok &= RegisterClassExW(&wc) != 0;
        }
        ok
    }
}

fn create_message_window(hinstance: HINSTANCE) -> HWND {
    let class = wide(CLASS_MSG);
    // SAFETY: message-only window creation.
    unsafe {
        CreateWindowExW(0, class.as_ptr(), null(), 0, 0, 0, 0, 0, HWND_MESSAGE, null_mut(), hinstance, null())
    }
}

/* ---------------- window procedures ---------------- */

fn window_id(hwnd: HWND) -> u32 {
    // SAFETY: reading our own window's user data.
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as u32 }
}

unsafe fn store_create_param(hwnd: HWND, lparam: LPARAM) {
    // SAFETY: lparam is the CREATESTRUCTW of WM_NCCREATE.
    unsafe {
        let cs = &*(lparam as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
    }
}

/// Frame thickness of a resizable window at `dpi`.
pub(crate) fn frame_thickness(dpi: u32) -> i32 {
    // SAFETY: plain metric queries.
    unsafe { GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) }
}

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: called by the system with valid arguments.
    unsafe {
        match msg {
            WM_NCCREATE => {
                store_create_param(hwnd, lparam);
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            WM_NCCALCSIZE if wparam == 1 => {
                // Remove the caption; keep the side and bottom resize frame.
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
                if style & WS_THICKFRAME == 0 {
                    return 0;
                }
                let params = &mut *(lparam as *mut NCCALCSIZE_PARAMS);
                let r = &mut params.rgrc[0];
                let f = frame_thickness(GetDpiForWindow(hwnd));
                if IsZoomed(hwnd) != 0 {
                    r.left += f;
                    r.right -= f;
                    r.top += f;
                    r.bottom -= f;
                } else {
                    r.left += f;
                    r.right -= f;
                    r.bottom -= f;
                }
                return 0;
            }
            WM_ERASEBKGND => return 1,
            WM_CTLCOLOREDIT => {
                let dc = wparam as HDC;
                SetTextColor(dc, pal().text);
                SetBkColor(dc, pal().field);
                return field_brush() as LRESULT;
            }
            WM_GETMINMAXINFO => {
                let mmi = &mut *(lparam as *mut MINMAXINFO);
                let m = Metrics::new(GetDpiForWindow(hwnd).max(96));
                mmi.ptMinTrackSize = POINT { x: m.scale(520), y: m.scale(320) };
                return 0;
            }
            _ => {}
        }
        let id = window_id(hwnd);
        match with_app(|app| app.main_message(id, hwnd, msg, wparam, lparam)) {
            Some(Some(r)) => r,
            Some(None) => DefWindowProcW(hwnd, msg, wparam, lparam),
            None => reentrant(hwnd, msg, wparam, lparam),
        }
    }
}

unsafe extern "system" fn page_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: called by the system with valid arguments.
    unsafe {
        match msg {
            WM_NCCREATE => {
                store_create_param(hwnd, lparam);
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            WM_ERASEBKGND => return 1,
            WM_CTLCOLOREDIT => {
                let dc = wparam as HDC;
                SetTextColor(dc, pal().text);
                SetBkColor(dc, pal().field);
                return field_brush() as LRESULT;
            }
            _ => {}
        }
        let id = window_id(hwnd);
        match with_app(|app| app.page_message(id, hwnd, msg, wparam, lparam)) {
            Some(Some(r)) => r,
            Some(None) => DefWindowProcW(hwnd, msg, wparam, lparam),
            None => reentrant(hwnd, msg, wparam, lparam),
        }
    }
}

unsafe extern "system" fn popup_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: called by the system with valid arguments.
    unsafe {
        match msg {
            WM_ERASEBKGND => return 1,
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            _ => {}
        }
        match with_app(|app| app.popup_message(hwnd, msg, wparam, lparam)) {
            Some(Some(r)) => r,
            Some(None) => DefWindowProcW(hwnd, msg, wparam, lparam),
            None => reentrant(hwnd, msg, wparam, lparam),
        }
    }
}

unsafe extern "system" fn msg_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: called by the system with valid arguments.
    unsafe {
        let r = match msg {
            // Posted messages: if they arrive while the state is borrowed
            // (a handler further up this thread's stack), try again once that
            // handler has returned. No modal loop runs inside a handler, so
            // this cannot spin.
            WM_APP_ENGINE => with_app(|app| {
                app.pump_engine();
                0
            })
            .or_else(|| {
                PostMessageW(hwnd, WM_APP_ENGINE, 0, 0);
                Some(0)
            }),
            WM_TIMER => with_app(|app| {
                app.on_timer(wparam);
                0
            }),
            WM_COPYDATA => {
                let cds = &*(lparam as *const COPYDATASTRUCT);
                if cds.dwData != COPYDATA_OPEN || cds.lpData.is_null() || cds.cbData > 1 << 20 {
                    return 0;
                }
                let words = std::slice::from_raw_parts(cds.lpData as *const u16, cds.cbData as usize / 2);
                let text = from_wide(words);
                // A sent message: it can arrive while a handler waits inside
                // SendMessage (state borrowed), so it is queued outside the
                // state, and handled after returning so the sender is not
                // kept waiting.
                REMOTE.with(|q| q.borrow_mut().push_back(text));
                PostMessageW(hwnd, WM_APP_DEFER, 0, 0);
                Some(1)
            }
            WM_APP_DEFER => with_app(|app| {
                while let Some(text) = REMOTE.with(|q| q.borrow_mut().pop_front()) {
                    app.open_remote(&text);
                }
                0
            })
            .or_else(|| {
                PostMessageW(hwnd, WM_APP_DEFER, 0, 0);
                Some(0)
            }),
            _ => None,
        };
        r.unwrap_or_else(|| DefWindowProcW(hwnd, msg, wparam, lparam))
    }
}

/// Default handling for messages that arrive while the state is borrowed.
unsafe fn reentrant(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: plain Win32 calls on a valid window.
    unsafe {
        match msg {
            WM_PAINT => {
                // Validate now and repaint once the handler has returned.
                ValidateRect(hwnd, null());
                PostMessageW(hwnd, WM_APP_DEFER, DEFER_PAINT, 0);
                0
            }
            WM_SIZE | WM_DPICHANGED_AFTERPARENT => {
                PostMessageW(hwnd, WM_APP_DEFER, DEFER_LAYOUT, 0);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_ACTIVATE => {
                PostMessageW(hwnd, WM_APP_DEFER, DEFER_FOCUS, 0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/* ---------------- shared state helpers ---------------- */

impl App {
    pub(crate) fn res_for(&mut self, dpi: u32) -> Rc<Res> {
        let dpi = dpi.max(48);
        self.res.entry(dpi).or_insert_with(|| Rc::new(Res::new(dpi))).clone()
    }

    pub(crate) fn win_index(&self, id: u32) -> Option<usize> {
        self.windows.iter().position(|w| w.id == id)
    }

    pub(crate) fn win(&self, id: u32) -> Option<&Win> {
        self.windows.iter().find(|w| w.id == id)
    }

    pub(crate) fn win_mut(&mut self, id: u32) -> Option<&mut Win> {
        self.windows.iter_mut().find(|w| w.id == id)
    }

    /// The window holding tab `id`.
    pub(crate) fn win_of_tab(&self, id: TabId) -> Option<u32> {
        self.windows.iter().find(|w| w.tabs.get(id).is_some()).map(|w| w.id)
    }

    /// The normal (non-private) window, if one is open.
    pub(crate) fn main_window(&self) -> Option<u32> {
        self.windows.iter().find(|w| !w.private).map(|w| w.id)
    }

    pub(crate) fn send(&self, cmd: crate::browser::engine::Command) {
        if let Some(e) = &self.engine {
            e.send(&cmd);
        }
    }

    pub(crate) fn start_engine(&mut self) {
        let mut cfg = EngineConfig::new(&self.paths.gecko_dir, &self.paths.engine_dir, &self.paths.engine_profile);
        cfg.prefs = self.startup_prefs();
        let target = self.msg_hwnd as usize;
        let notify = Box::new(move || {
            // SAFETY: posting to a window handle is safe even if it is gone.
            unsafe { PostMessageW(target as HWND, WM_APP_ENGINE, 0, 0) };
        });
        self.link = Link::Starting;
        match EngineProcess::spawn(&cfg, notify) {
            Ok(p) => {
                self.engine_pid = p.pid();
                self.engine = Some(p);
            }
            Err(e) => self.engine_failed(e.to_string()),
        }
    }

    pub(crate) fn pump_engine(&mut self) {
        let Some(engine) = &self.engine else { return };
        let messages = engine.drain();
        for m in messages {
            match m {
                crate::browser::engine_process::EngineMessage::Event(ev) => self.on_event(ev),
                crate::browser::engine_process::EngineMessage::Disconnected(reason) => {
                    if !self.quitting {
                        self.engine_failed(reason);
                    }
                }
            }
        }
    }

    /// Arms the debounced session/placement save.
    pub(crate) fn schedule_save(&mut self) {
        if self.save_armed || self.bench.is_some() {
            return;
        }
        self.save_armed = true;
        // SAFETY: timer on our message window.
        unsafe { SetTimer(self.msg_hwnd, TIMER_SAVE, SAVE_DELAY_MS, None) };
    }

    fn on_timer(&mut self, id: usize) {
        match id {
            TIMER_SAVE => {
                // SAFETY: killing our own one-shot timer.
                unsafe { KillTimer(self.msg_hwnd, TIMER_SAVE) };
                self.save_armed = false;
                self.save_now();
            }
            TIMER_BENCH => self.bench_tick(),
            TIMER_THEME => self.apply_theme(false),
            TIMER_PROCS => self.procs_tick(),
            _ => {}
        }
    }

    /// Writes the session of the normal window and the window placement.
    pub(crate) fn save_now(&mut self) {
        if self.bench.is_some() {
            return;
        }
        let Some(wid) = self.main_window() else { return };
        let Some(win) = self.win(wid) else { return };
        let placement = win.placement();
        let s = win.session(placement);
        let _ = session::save_current(&self.db, &s);
        if placement.is_some() && self.settings.window != placement {
            self.settings.window = placement;
            let _ = self.settings.save(&self.db);
        }
    }

    pub(crate) fn open_private_window(&mut self, urls: &[String]) -> Option<u32> {
        if self.next_private_id > 250 {
            return None;
        }
        let id = self.next_private_id;
        self.next_private_id += 1;
        let wid = self.create_window(id, true, urls)?;
        if self.engine.is_some() {
            self.send(crate::browser::engine::Command::OpenWindow { window: id, private: true });
            if let Some(w) = self.win_mut(id) {
                w.engine_window_requested = true;
            }
        }
        Some(wid)
    }

    /// The normal window (engine window 1). Only one exists at a time.
    pub(crate) fn open_window(&mut self, private: bool, urls: &[String]) -> Option<u32> {
        if private {
            return self.open_private_window(urls);
        }
        if let Some(existing) = self.main_window() {
            for u in urls {
                self.open_url_in_new_tab(existing, u, true);
            }
            self.bring_to_front(existing);
            return Some(existing);
        }
        let wid = self.create_window(1, false, urls)?;
        // Re-adopt the engine window if the engine already runs (a normal
        // window was closed while private windows stayed open).
        if self.link == Link::Connected {
            if let Some(h) = self.main_gecko_hwnd.take() {
                self.attach_gecko(wid, h);
            }
        }
        Some(wid)
    }

    pub(crate) fn bring_to_front(&self, wid: u32) {
        if let Some(w) = self.win(wid) {
            // SAFETY: plain window calls.
            unsafe {
                if IsIconic(w.hwnd) != 0 {
                    ShowWindow(w.hwnd, SW_RESTORE);
                }
                SetForegroundWindow(w.hwnd);
            }
        }
    }

    /// Handles a command line forwarded by a second instance.
    fn open_remote(&mut self, text: &str) {
        let mut lines = text.lines();
        let private = lines.next() == Some("private");
        let urls: Vec<String> = lines.filter(|l| !l.trim().is_empty()).map(str::to_owned).collect();
        if private {
            self.open_private_window(&urls);
        } else if let Some(wid) = self.main_window() {
            if urls.is_empty() {
                self.new_tab(wid);
            }
            for u in &urls {
                self.open_url_in_new_tab(wid, u, true);
            }
            self.bring_to_front(wid);
        } else {
            self.open_window(false, &urls);
        }
    }

    /// Called when the last window has closed.
    pub(crate) fn quit(&mut self) {
        if self.quitting {
            return;
        }
        self.quitting = true;
        if let Some(p) = self.popup.take() {
            // SAFETY: destroying our popup.
            unsafe { DestroyWindow(p.hwnd) };
        }
        // SAFETY: ends the message loop.
        unsafe { PostQuitMessage(0) };
    }

    /// Runs after the message loop: engine shutdown and database flush.
    fn finish(mut self) {
        self.quitting = true;
        let t = Instant::now();
        if let Some(engine) = self.engine.take() {
            engine.shutdown(std::time::Duration::from_secs(3));
        }
        let shutdown = t.elapsed();
        let _ = self.settings.save(&self.db);
        // Bounded history, trimmed here rather than on the startup path.
        let _ = crate::browser::history::prune(&self.db, crate::browser::history::HISTORY_LIMIT);
        self.db.checkpoint();
        if let Some(mut b) = self.bench.take() {
            b.shutdown_ms = Some((shutdown.as_secs_f64() * 1e6).round() / 1e3);
            b.write_report();
        }
    }
}

/// Converts a client rect of `hwnd` to screen coordinates.
pub(crate) fn client_to_screen(hwnd: HWND, r: crate::ui::Rect) -> crate::ui::Rect {
    let mut a = POINT { x: r.l, y: r.t };
    let mut b = POINT { x: r.r, y: r.b };
    // SAFETY: valid window and points.
    unsafe {
        ClientToScreen(hwnd, &mut a);
        ClientToScreen(hwnd, &mut b);
    }
    crate::ui::Rect::new(a.x, a.y, b.x, b.y)
}

pub(crate) fn client_rect(hwnd: HWND) -> crate::ui::Rect {
    let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: valid window.
    unsafe { GetClientRect(hwnd, &mut rc) };
    crate::ui::Rect::from_win(&rc)
}

#[cfg(test)]
mod tests {
    use super::Options;

    fn parse(a: &[&str]) -> Result<Options, String> {
        Options::parse(a.iter().map(|s| s.to_string()))
    }

    #[test]
    fn command_line() {
        let o = parse(&["https://a.example", "--private", "b.example"]).unwrap();
        assert!(o.private && o.bench.is_none());
        assert_eq!(o.urls, ["https://a.example", "b.example"]);
        assert_eq!(parse(&["-url", "x.example"]).unwrap().urls, ["x.example"]);
        assert_eq!(parse(&["--", "--weird"]).unwrap().urls, ["--weird"]);
        assert!(parse(&["--nope"]).is_err());

        let o = parse(&["--bench", "--bench-tabs", "4", "--bench-rounds", "2", "file:///a", "file:///b"]).unwrap();
        let b = o.bench.unwrap();
        assert_eq!((b.tabs, b.rounds), (4, 2));
        assert_eq!(b.pages, ["file:///a", "file:///b"]);
        assert_eq!(o.urls, ["file:///a"]);
        assert!(parse(&["--bench"]).is_err());
        assert!(parse(&["--bench", "--bench-tabs", "0", "x"]).is_err());
        assert!(parse(&["--bench-out"]).is_err());
    }

    #[test]
    fn instance_hash_is_stable() {
        assert_eq!(super::fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_ne!(super::fnv1a(b"a"), super::fnv1a(b"b"));
    }
}
