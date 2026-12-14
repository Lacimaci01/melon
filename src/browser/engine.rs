//! Engine protocol: frames, commands sent to the Gecko engine host and the
//! events it reports. See docs/IPC.md.
//!
//! The engine is a separate, less trusted process tree (it runs web content),
//! so every event is validated here: unknown types are dropped, sizes are
//! bounded and fields are type-checked.

use serde_json::{Map, Value, json};

use super::tabs::TabId;

pub const PROTOCOL_VERSION: u64 = 1;
pub const MAX_FRAME: usize = 16 * 1024 * 1024;
const MAX_TEXT: usize = 10 * 1024;
const MAX_URL: usize = 2 * 1024 * 1024;

/// Window id of the engine window created at engine startup.
pub const MAIN_WINDOW: u32 = 1;

/* ---------------- framing ---------------- */

pub fn encode_frame(message: &Value) -> Vec<u8> {
    let payload = message.to_string().into_bytes();
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(&payload);
    frame
}

#[derive(Debug, PartialEq, Eq)]
pub enum FrameError {
    TooLarge(usize),
    NotJson,
    NotObject,
}

/// Incremental decoder for `[u32 LE length][JSON]` frames.
#[derive(Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
}

impl FrameDecoder {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Next complete message, `Ok(None)` if more bytes are needed.
    pub fn next_message(&mut self) -> Result<Option<Map<String, Value>>, FrameError> {
        if self.buf.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_le_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        if len > MAX_FRAME {
            return Err(FrameError::TooLarge(len));
        }
        if self.buf.len() < 4 + len {
            return Ok(None);
        }
        let value: Value = serde_json::from_slice(&self.buf[4..4 + len]).map_err(|_| FrameError::NotJson)?;
        self.buf.drain(..4 + len);
        match value {
            Value::Object(map) => Ok(Some(map)),
            _ => Err(FrameError::NotObject),
        }
    }
}

/* ---------------- commands ---------------- */

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditCommand {
    Cut,
    Copy,
    Paste,
    SelectAll,
    Undo,
    Redo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindAction {
    Find,
    Next,
    Prev,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadAction {
    Cancel,
    Pause,
    Resume,
    Retry,
    Open,
    Show,
    Remove,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Create { id: TabId, window: u32, url: Option<String>, schemeless: bool },
    Navigate { id: TabId, url: String, schemeless: bool },
    Select { window: u32, id: Option<TabId> },
    Close { id: TabId, force: bool },
    Back { id: TabId },
    Forward { id: TabId },
    Reload { id: TabId, bypass_cache: bool },
    Stop { id: TabId },
    Focus { id: TabId },
    Zoom { id: TabId, level: f32 },
    Edit { id: TabId, cmd: EditCommand },
    Find { id: TabId, text: String, action: FindAction },
    Download { did: u64, action: DownloadAction },
    OpenWindow { window: u32, private: bool },
    CloseWindow { window: u32 },
    /// Clears Gecko-side site data: cookies and site storage, and/or caches.
    ClearData { cookies: bool, cache: bool },
    /// Sets (or with `clear`, resets) engine preferences. The engine accepts
    /// only the names in its MELON_PREFS list.
    SetPrefs { prefs: Vec<(String, PrefValue)>, clear: Vec<String> },
    /// Asks for `prefs` with the current values of these preferences.
    GetPrefs { names: Vec<String> },
    /// Asks for `proc_info`: Gecko's processes with memory and CPU time.
    ProcInfo,
    /// Ends a web content process (melon://processes).
    KillProcess { pid: u32 },
    /// Answered with `pong` after the window's next refresh (benchmarks).
    Ping { window: u32, seq: u64 },
    Shutdown,
}

impl Command {
    pub fn to_json(&self) -> Value {
        match self {
            Self::Create { id, window, url, schemeless } => {
                json!({ "t": "create", "id": id, "window": window, "url": url, "schemeless": schemeless })
            }
            Self::Navigate { id, url, schemeless } => {
                json!({ "t": "navigate", "id": id, "url": url, "schemeless": schemeless })
            }
            Self::Select { window, id } => json!({ "t": "select", "window": window, "id": id }),
            Self::Close { id, force } => json!({ "t": "close", "id": id, "force": force }),
            Self::Back { id } => json!({ "t": "back", "id": id }),
            Self::Forward { id } => json!({ "t": "forward", "id": id }),
            Self::Reload { id, bypass_cache } => json!({ "t": "reload", "id": id, "bypass_cache": bypass_cache }),
            Self::Stop { id } => json!({ "t": "stop", "id": id }),
            Self::Focus { id } => json!({ "t": "focus", "id": id }),
            Self::Zoom { id, level } => json!({ "t": "zoom", "id": id, "level": level }),
            Self::Edit { id, cmd } => {
                let cmd = match cmd {
                    EditCommand::Cut => "cut",
                    EditCommand::Copy => "copy",
                    EditCommand::Paste => "paste",
                    EditCommand::SelectAll => "select_all",
                    EditCommand::Undo => "undo",
                    EditCommand::Redo => "redo",
                };
                json!({ "t": "edit", "id": id, "cmd": cmd })
            }
            Self::Find { id, text, action } => {
                let action = match action {
                    FindAction::Find => "find",
                    FindAction::Next => "next",
                    FindAction::Prev => "prev",
                    FindAction::Close => "close",
                };
                json!({ "t": "find", "id": id, "text": text, "action": action })
            }
            Self::Download { did, action } => {
                let action = match action {
                    DownloadAction::Cancel => "cancel",
                    DownloadAction::Pause => "pause",
                    DownloadAction::Resume => "resume",
                    DownloadAction::Retry => "retry",
                    DownloadAction::Open => "open",
                    DownloadAction::Show => "show",
                    DownloadAction::Remove => "remove",
                };
                json!({ "t": "download_action", "did": did, "action": action })
            }
            Self::OpenWindow { window, private } => json!({ "t": "open_window", "window": window, "private": private }),
            Self::CloseWindow { window } => json!({ "t": "close_window", "window": window }),
            Self::ClearData { cookies, cache } => json!({ "t": "clear_data", "cookies": cookies, "cache": cache }),
            Self::SetPrefs { prefs, clear } => {
                let mut map = Map::new();
                for (name, v) in prefs {
                    map.insert(name.clone(), v.to_json());
                }
                json!({ "t": "set_prefs", "prefs": map, "clear": clear })
            }
            Self::GetPrefs { names } => json!({ "t": "get_prefs", "names": names }),
            Self::ProcInfo => json!({ "t": "proc_info" }),
            Self::KillProcess { pid } => json!({ "t": "kill_process", "pid": pid }),
            Self::Ping { window, seq } => json!({ "t": "ping", "window": window, "seq": seq }),
            Self::Shutdown => json!({ "t": "shutdown" }),
        }
    }
}

/* ---------------- events ---------------- */

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextInfo {
    pub link: String,
    pub link_text: String,
    pub media: String,
    pub media_kind: String,
    pub selection: String,
    pub editable: bool,
    pub frame: bool,
    pub page: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Hello { token: String, protocol: u64, gecko: String, pid: u32, window: u32, hwnd: usize },
    WindowReady { window: u32, hwnd: usize, private: bool },
    Location { id: TabId, url: String, back: bool, forward: bool, error: bool, same_document: bool },
    /// `url` (on load stop) is the document the tab shows now.
    State { id: TabId, loading: bool, back: Option<bool>, forward: Option<bool>, url: Option<String> },
    Progress { id: TabId, value: f32 },
    Security { id: TabId, state: String },
    Title { id: TabId, title: String },
    Favicon { id: TabId, size: u32, rgba: Vec<u8> },
    TabOpened { id: TabId, window: u32, opener: Option<TabId>, url: Option<String>, background: bool },
    CloseRequest { id: TabId },
    Closed { id: TabId },
    CloseCanceled { id: TabId },
    Crashed { id: TabId },
    NavError { id: TabId, url: String, reason: String },
    Shortcut { name: String, window: u32 },
    ContextMenu { id: TabId, info: ContextInfo },
    Download {
        did: u64,
        url: String,
        path: String,
        state: String,
        received: i64,
        total: i64,
        private: bool,
        error: String,
    },
    DownloadRemoved { did: u64 },
    FindResult { id: TabId, found: bool },
    FindCount { id: TabId, current: u32, total: u32 },
    /// Reply to `clear_data`; `failed` holds nsIClearDataService flags that failed.
    DataCleared { failed: u32 },
    /// Reply to `ping`.
    Pong { seq: u64 },
    /// Reply to `get_prefs`: name -> value (None: no such pref).
    Prefs { values: Vec<(String, Option<PrefValue>)> },
    /// Reply to `proc_info`; the first entry is the engine's main process.
    ProcInfo { processes: Vec<ProcEntry> },
}

/// A Gecko preference value as it crosses IPC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrefValue {
    Bool(bool),
    Int(i32),
    Str(String),
}

impl PrefValue {
    fn to_json(&self) -> Value {
        match self {
            Self::Bool(b) => json!(b),
            Self::Int(i) => json!(i),
            Self::Str(s) => json!(s),
        }
    }
}

/// One Gecko process, from `ChromeUtils.requestProcInfo()`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcEntry {
    pub pid: u32,
    /// Gecko's process type: "browser" (main), "web", "webIsolated", "gpu",
    /// "socket", "rdd", "utility", ...
    pub kind: String,
    /// Site of an isolated web content process, else empty.
    pub origin: String,
    /// Resident unique memory, bytes.
    pub memory: u64,
    /// CPU time used so far, nanoseconds.
    pub cpu_ns: u64,
    /// Melon tabs whose top-level page runs in this process.
    pub tabs: Vec<TabId>,
}

const MAX_PROCESSES: usize = 512;
const MAX_PREFS: usize = 64;

fn text(m: &Map<String, Value>, k: &str, max: usize) -> Option<String> {
    let s = m.get(k)?.as_str()?;
    if s.len() > max {
        return None;
    }
    Some(s.to_owned())
}

fn text_or_empty(m: &Map<String, Value>, k: &str, max: usize) -> String {
    m.get(k).and_then(Value::as_str).map(|s| truncate(s, max).to_owned()).unwrap_or_default()
}

fn truncate(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn tab_id(m: &Map<String, Value>, k: &str) -> Option<TabId> {
    m.get(k)?.as_u64().filter(|&v| v > 0 && v < (1u64 << 53))
}

fn flag(m: &Map<String, Value>, k: &str) -> bool {
    m.get(k).and_then(Value::as_bool).unwrap_or(false)
}

fn window_id(m: &Map<String, Value>) -> u32 {
    m.get("window").and_then(Value::as_u64).and_then(|w| u32::try_from(w).ok()).unwrap_or(MAIN_WINDOW)
}

/// Parses a `0x…` hex window handle.
pub fn parse_hwnd(s: &str) -> Option<usize> {
    let hex = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))?;
    usize::from_str_radix(hex, 16).ok().filter(|&h| h != 0)
}

impl Event {
    pub fn parse(m: &Map<String, Value>) -> Option<Self> {
        let t = m.get("t")?.as_str()?;
        Some(match t {
            "hello" => Self::Hello {
                token: text(m, "token", 256)?,
                protocol: m.get("protocol")?.as_u64()?,
                gecko: text_or_empty(m, "gecko", 64),
                pid: m.get("pid").and_then(Value::as_u64).and_then(|p| u32::try_from(p).ok()).unwrap_or(0),
                window: window_id(m),
                hwnd: parse_hwnd(m.get("hwnd")?.as_str()?)?,
            },
            "window_ready" => Self::WindowReady {
                window: window_id(m),
                hwnd: parse_hwnd(m.get("hwnd")?.as_str()?)?,
                private: flag(m, "private"),
            },
            "location" => Self::Location {
                id: tab_id(m, "id")?,
                url: text(m, "url", MAX_URL)?,
                back: flag(m, "back"),
                forward: flag(m, "fwd"),
                error: flag(m, "error"),
                same_document: flag(m, "same_doc"),
            },
            "state" => Self::State {
                id: tab_id(m, "id")?,
                loading: m.get("loading")?.as_bool()?,
                back: m.get("back").and_then(Value::as_bool),
                forward: m.get("fwd").and_then(Value::as_bool),
                url: text(m, "url", MAX_URL).filter(|u| !u.is_empty()),
            },
            "progress" => Self::Progress {
                id: tab_id(m, "id")?,
                value: (m.get("value")?.as_f64()? as f32).clamp(0.0, 1.0),
            },
            "security" => {
                let state = m.get("state")?.as_str()?;
                if !matches!(state, "secure" | "insecure" | "broken") {
                    return None;
                }
                Self::Security { id: tab_id(m, "id")?, state: state.to_owned() }
            }
            "title" => Self::Title { id: tab_id(m, "id")?, title: text_or_empty(m, "title", 1024) },
            "favicon" => {
                let size = m.get("size")?.as_u64()?;
                if !(1..=64).contains(&size) {
                    return None;
                }
                let rgba = base64_decode(m.get("rgba")?.as_str()?)?;
                if rgba.len() != (size * size * 4) as usize {
                    return None;
                }
                Self::Favicon { id: tab_id(m, "id")?, size: size as u32, rgba }
            }
            "tab_opened" => Self::TabOpened {
                id: tab_id(m, "id")?,
                window: window_id(m),
                opener: tab_id(m, "opener"),
                url: m.get("url").and_then(Value::as_str).filter(|u| u.len() <= MAX_URL).map(str::to_owned),
                background: flag(m, "background"),
            },
            "close_request" => Self::CloseRequest { id: tab_id(m, "id")? },
            "closed" => Self::Closed { id: tab_id(m, "id")? },
            "close_canceled" => Self::CloseCanceled { id: tab_id(m, "id")? },
            "crashed" => Self::Crashed { id: tab_id(m, "id")? },
            "nav_error" => Self::NavError {
                id: tab_id(m, "id")?,
                url: text_or_empty(m, "url", MAX_TEXT),
                reason: text_or_empty(m, "reason", 64),
            },
            "shortcut" => Self::Shortcut { name: text(m, "name", 64)?, window: window_id(m) },
            "context_menu" => Self::ContextMenu {
                id: tab_id(m, "id")?,
                info: ContextInfo {
                    link: text_or_empty(m, "link", MAX_TEXT),
                    link_text: text_or_empty(m, "link_text", 500),
                    media: text_or_empty(m, "media", MAX_TEXT),
                    media_kind: text_or_empty(m, "media_kind", 16),
                    selection: text_or_empty(m, "selection", MAX_TEXT),
                    editable: flag(m, "editable"),
                    frame: flag(m, "frame"),
                    page: text_or_empty(m, "page", MAX_TEXT),
                },
            },
            "download" => {
                let state = m.get("state")?.as_str()?;
                if !matches!(state, "downloading" | "paused" | "done" | "failed" | "canceled") {
                    return None;
                }
                Self::Download {
                    did: m.get("did")?.as_u64()?,
                    url: text_or_empty(m, "url", MAX_TEXT),
                    path: text(m, "path", 4096)?,
                    state: state.to_owned(),
                    received: m.get("received").and_then(Value::as_i64).unwrap_or(0).max(0),
                    total: m.get("total").and_then(Value::as_i64).unwrap_or(-1),
                    private: flag(m, "private"),
                    error: text_or_empty(m, "error", 512),
                }
            }
            "download_removed" => Self::DownloadRemoved { did: m.get("did")?.as_u64()? },
            "find_result" => Self::FindResult { id: tab_id(m, "id")?, found: flag(m, "found") },
            "find_count" => Self::FindCount {
                id: tab_id(m, "id")?,
                current: m.get("current").and_then(Value::as_u64).unwrap_or(0) as u32,
                total: m.get("total").and_then(Value::as_u64).unwrap_or(0) as u32,
            },
            "data_cleared" => Self::DataCleared {
                failed: m.get("failed").and_then(Value::as_u64).and_then(|f| u32::try_from(f).ok()).unwrap_or(0),
            },
            "pong" => Self::Pong { seq: m.get("seq").and_then(Value::as_u64).unwrap_or(0) },
            "prefs" => {
                let values = m.get("values")?.as_object()?;
                if values.len() > MAX_PREFS {
                    return None;
                }
                let values = values
                    .iter()
                    .filter(|(k, _)| k.len() <= 128)
                    .map(|(k, v)| {
                        let v = match v {
                            Value::Bool(b) => Some(PrefValue::Bool(*b)),
                            Value::Number(n) => n.as_i64().and_then(|i| i32::try_from(i).ok()).map(PrefValue::Int),
                            Value::String(s) if s.len() <= 256 => Some(PrefValue::Str(s.clone())),
                            _ => None,
                        };
                        (k.clone(), v)
                    })
                    .collect();
                Self::Prefs { values }
            }
            "proc_info" => {
                let list = m.get("processes")?.as_array()?;
                if list.len() > MAX_PROCESSES {
                    return None;
                }
                let processes = list
                    .iter()
                    .filter_map(Value::as_object)
                    .filter_map(|p| {
                        Some(ProcEntry {
                            pid: u32::try_from(p.get("pid")?.as_u64()?).ok().filter(|&p| p > 0)?,
                            kind: text_or_empty(p, "type", 32),
                            origin: text_or_empty(p, "origin", 300),
                            memory: p.get("memory").and_then(Value::as_f64).unwrap_or(0.0).max(0.0) as u64,
                            cpu_ns: p.get("cpu").and_then(Value::as_f64).unwrap_or(0.0).max(0.0) as u64,
                            tabs: p
                                .get("tabs")
                                .and_then(Value::as_array)
                                .map(|t| {
                                    t.iter()
                                        .filter_map(Value::as_u64)
                                        .filter(|&v| v > 0 && v < (1u64 << 53))
                                        .take(1024)
                                        .collect()
                                })
                                .unwrap_or_default(),
                        })
                    })
                    .collect();
                Self::ProcInfo { processes }
            }
            _ => return None,
        })
    }
}

/// Standard base64 (RFC 4648, padding optional).
pub fn base64_decode(input: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    }
    let bytes = input.trim_end_matches('=').as_bytes();
    if bytes.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut acc = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            acc |= val(c)? << (18 - 6 * i);
        }
        out.push((acc >> 16) as u8);
        if chunk.len() > 2 {
            out.push((acc >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(acc as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(v: Value) -> Option<Event> {
        Event::parse(v.as_object().unwrap())
    }

    #[test]
    fn frames_roundtrip_in_pieces() {
        let a = encode_frame(&json!({"t": "a", "n": 1}));
        let b = encode_frame(&json!({"t": "b", "s": "ü"}));
        let mut all = a.clone();
        all.extend_from_slice(&b);
        let mut dec = FrameDecoder::default();
        for chunk in all.chunks(3) {
            dec.push(chunk);
        }
        assert_eq!(dec.next_message().unwrap().unwrap()["t"], "a");
        assert_eq!(dec.next_message().unwrap().unwrap()["s"], "ü");
        assert_eq!(dec.next_message().unwrap(), None);
    }

    #[test]
    fn rejects_bad_frames() {
        let mut dec = FrameDecoder::default();
        dec.push(&((MAX_FRAME as u32) + 1).to_le_bytes());
        assert_eq!(dec.next_message(), Err(FrameError::TooLarge(MAX_FRAME + 1)));
        let mut dec = FrameDecoder::default();
        dec.push(&3u32.to_le_bytes());
        dec.push(b"[1]");
        assert_eq!(dec.next_message(), Err(FrameError::NotObject));
        let mut dec = FrameDecoder::default();
        dec.push(&2u32.to_le_bytes());
        dec.push(b"{x");
        assert_eq!(dec.next_message(), Err(FrameError::NotJson));
    }

    #[test]
    fn command_json_shapes() {
        let c = Command::Navigate { id: 3, url: "http://example.com".into(), schemeless: true };
        assert_eq!(c.to_json(), json!({"t": "navigate", "id": 3, "url": "http://example.com", "schemeless": true}));
        let s = Command::Select { window: 1, id: None };
        assert_eq!(s.to_json()["id"], Value::Null);
        let e = Command::Edit { id: 1, cmd: EditCommand::SelectAll };
        assert_eq!(e.to_json()["cmd"], "select_all");
        let p = Command::SetPrefs {
            prefs: vec![("ui.systemUsesDarkTheme".into(), PrefValue::Int(1)), ("general.smoothScroll".into(), PrefValue::Bool(false))],
            clear: vec!["ui.accentcolor".into()],
        };
        assert_eq!(
            p.to_json(),
            json!({"t":"set_prefs","prefs":{"ui.systemUsesDarkTheme":1,"general.smoothScroll":false},"clear":["ui.accentcolor"]})
        );
        assert_eq!(Command::KillProcess { pid: 42 }.to_json(), json!({"t":"kill_process","pid":42}));
    }

    #[test]
    fn parses_prefs_and_processes() {
        assert_eq!(
            parse(json!({"t":"prefs","values":{"a":true,"b":3,"c":null,"d":"x"}})),
            Some(Event::Prefs {
                values: vec![
                    ("a".into(), Some(PrefValue::Bool(true))),
                    ("b".into(), Some(PrefValue::Int(3))),
                    ("c".into(), None),
                    ("d".into(), Some(PrefValue::Str("x".into()))),
                ]
            })
        );
        let ev = parse(json!({"t":"proc_info","processes":[
            {"pid":10,"type":"browser","origin":"","memory":1048576,"cpu":2.5e9,"tabs":[]},
            {"pid":11,"type":"webIsolated","origin":"https://example.com","memory":5,"cpu":7,"tabs":[3,0,-1]},
            {"pid":0,"type":"web"}
        ]}))
        .unwrap();
        let Event::ProcInfo { processes } = ev else { panic!() };
        assert_eq!(processes.len(), 2, "pid 0 dropped");
        assert_eq!(processes[0].cpu_ns, 2_500_000_000);
        assert_eq!(processes[1].tabs, vec![3]);
        assert_eq!(parse(json!({"t":"proc_info"})), None);
    }

    #[test]
    fn parses_core_events() {
        assert_eq!(
            parse(json!({"t":"hello","token":"abc","protocol":1,"gecko":"153.9.0","pid":7,"window":1,"hwnd":"0x1A2B"})),
            Some(Event::Hello { token: "abc".into(), protocol: 1, gecko: "153.9.0".into(), pid: 7, window: 1, hwnd: 0x1a2b })
        );
        assert_eq!(
            parse(json!({"t":"location","id":2,"url":"https://a/","back":true,"fwd":false,"error":false,"same_doc":true})),
            Some(Event::Location { id: 2, url: "https://a/".into(), back: true, forward: false, error: false, same_document: true })
        );
        assert_eq!(
            parse(json!({"t":"tab_opened","id":1099511627777u64,"window":1,"opener":3,"url":null,"background":true})),
            Some(Event::TabOpened { id: 1099511627777, window: 1, opener: Some(3), url: None, background: true })
        );
        assert_eq!(
            parse(json!({"t":"state","id":2,"loading":false,"back":true,"fwd":false,"url":"https://a.example/"})),
            Some(Event::State { id: 2, loading: false, back: Some(true), forward: Some(false), url: Some("https://a.example/".into()) })
        );
        assert_eq!(
            parse(json!({"t":"state","id":2,"loading":true,"url":""})),
            Some(Event::State { id: 2, loading: true, back: None, forward: None, url: None })
        );
    }

    #[test]
    fn rejects_invalid_events() {
        assert_eq!(parse(json!({"t":"unknown"})), None);
        assert_eq!(parse(json!({"t":"title","id":0,"title":"x"})), None, "id 0 is invalid");
        assert_eq!(parse(json!({"t":"title","id":-1,"title":"x"})), None);
        assert_eq!(parse(json!({"t":"security","id":1,"state":"hacked"})), None);
        assert_eq!(parse(json!({"t":"hello","token":"a","protocol":1,"hwnd":"0x0"})), None);
        assert_eq!(parse(json!({"t":"favicon","id":1,"size":2,"rgba":"AAAA"})), None, "wrong pixel count");
        assert_eq!(parse(json!({"t":"download","did":1,"path":"p","state":"exploded"})), None);
    }

    #[test]
    fn favicon_and_truncation() {
        let ev = parse(json!({"t":"favicon","id":1,"size":1,"rgba":"AQIDBA=="})).unwrap();
        assert_eq!(ev, Event::Favicon { id: 1, size: 1, rgba: vec![1, 2, 3, 4] });
        let long = "é".repeat(1000);
        if let Some(Event::Title { title, .. }) = parse(json!({"t":"title","id":1,"title":long})) {
            assert!(title.len() <= 1024 && title.chars().all(|c| c == 'é'));
        } else {
            panic!("title not parsed");
        }
    }

    #[test]
    fn base64() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("aGVsbG8").unwrap(), b"hello");
        assert_eq!(base64_decode("").unwrap(), b"");
        assert_eq!(base64_decode("a$=="), None);
        assert_eq!(base64_decode("a"), None);
        assert_eq!(parse_hwnd("0x00000000000A0B1C"), Some(0xA0B1C));
        assert_eq!(parse_hwnd("A0B1C"), None);
    }
}
