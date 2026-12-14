//! Starts the Gecko engine host and runs the IPC connection to it.
//!
//! The engine is `firefox.exe -app engine\application.ini` (see
//! docs/ARCHITECTURE.md). It runs in a job object that kills the whole engine
//! tree when Melon exits for any reason. The connection is one loopback TCP
//! socket: Melon listens on an ephemeral 127.0.0.1 port, the engine connects
//! and must present the one-time token from its environment in its first
//! frame; the listener is closed after the first connection either way.
//!
//! A reader thread parses frames into [`Event`]s and queues them for the UI
//! thread, calling `notify` when the queue goes from empty to non-empty. A
//! writer thread sends queued commands so the UI never blocks on the socket.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, GetCurrentProcess, PROCESS_INFORMATION,
    ResumeThread, STARTUPINFOW, TerminateProcess, WaitForSingleObject,
};

use super::engine::{Command, Event, FrameDecoder, PROTOCOL_VERSION, encode_frame};
use crate::platform::windows::{OwnedHandle, hex, quote_arg, random_bytes, wide, wide_os};

/// How long the engine may take from launch to a valid hello.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(45);
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
pub struct EngineConfig {
    /// firefox.exe of the Gecko runtime.
    pub firefox: PathBuf,
    /// engine\application.ini
    pub application_ini: PathBuf,
    pub profile: PathBuf,
    /// Enables melon-engine.log in the profile.
    pub log: bool,
    /// Preferences set from Melon's settings (theme, melon://flags), written
    /// to user.js so the engine starts with them.
    pub prefs: Vec<(String, super::engine::PrefValue)>,
}

impl EngineConfig {
    pub fn new(gecko_dir: &Path, engine_dir: &Path, profile: &Path) -> Self {
        Self {
            firefox: gecko_dir.join("firefox.exe"),
            application_ini: engine_dir.join("application.ini"),
            profile: profile.to_owned(),
            log: std::env::var_os("MELON_ENGINE_LOG").is_some_and(|v| v == "1"),
            prefs: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub enum SpawnError {
    Io(std::io::Error),
    Random,
    CreateProcess(std::io::Error),
    Job(std::io::Error),
}

impl std::fmt::Display for SpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "could not prepare the engine connection: {e}"),
            Self::Random => write!(f, "the system random number generator failed"),
            Self::CreateProcess(e) => write!(f, "could not start the Gecko engine: {e}"),
            Self::Job(e) => write!(f, "could not set up the engine job object: {e}"),
        }
    }
}

impl From<std::io::Error> for SpawnError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Debug)]
pub enum EngineMessage {
    Event(Event),
    /// The connection ended (or never came up). No further messages follow.
    Disconnected(String),
}

struct Inbox {
    queue: Mutex<VecDeque<EngineMessage>>,
    notified: AtomicBool,
    notify: Box<dyn Fn() + Send + Sync>,
}

impl Inbox {
    fn push(&self, m: EngineMessage) {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).push_back(m);
        if !self.notified.swap(true, Ordering::AcqRel) {
            (self.notify)();
        }
    }
}

pub struct EngineProcess {
    job: OwnedHandle,
    process: OwnedHandle,
    pid: u32,
    commands: Option<mpsc::Sender<Vec<u8>>>,
    inbox: Arc<Inbox>,
}

impl EngineProcess {
    /// Launches the engine. `notify` runs on the reader thread whenever new
    /// messages are waiting; it should wake the UI thread (PostMessage).
    pub fn spawn(cfg: &EngineConfig, notify: Box<dyn Fn() + Send + Sync>) -> Result<Self, SpawnError> {
        std::fs::create_dir_all(&cfg.profile)?;
        write_user_prefs(&cfg.profile, cfg.log, cfg.application_ini.parent(), &cfg.prefs)?;
        if let Some(engine_dir) = cfg.application_ini.parent() {
            refresh_startup_cache(&cfg.profile, engine_dir);
        }

        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        let mut raw = [0u8; 32];
        if !random_bytes(&mut raw) {
            return Err(SpawnError::Random);
        }
        let token = hex(&raw);

        let mut cmdline = String::new();
        for (i, arg) in [
            cfg.firefox.to_string_lossy().as_ref(),
            "-app",
            cfg.application_ini.to_string_lossy().as_ref(),
            "-profile",
            cfg.profile.to_string_lossy().as_ref(),
            "-no-remote",
            // The launcher process otherwise exits right after starting the
            // real browser process; waiting keeps our handle meaningful.
            "-wait-for-browser",
        ]
        .iter()
        .enumerate()
        {
            if i > 0 {
                cmdline.push(' ');
            }
            quote_arg(arg, &mut cmdline);
        }

        let env = environment_block(&[("MELON_IPC_PORT", &port.to_string()), ("MELON_IPC_TOKEN", &token)]);
        let job = create_job()?;
        let (process, pid) = create_process(cfg, &cmdline, &env, &job)?;

        let inbox = Arc::new(Inbox { queue: Mutex::new(VecDeque::new()), notified: AtomicBool::new(false), notify });
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let watch = duplicate(&process);
        let reader_inbox = inbox.clone();
        thread::Builder::new()
            .name("engine-ipc-reader".into())
            .spawn(move || reader(listener, token, reader_inbox, rx, watch))?;

        Ok(Self { job, process, pid, commands: Some(tx), inbox })
    }

    /// The launcher process id (root of the engine process tree).
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Queues a command. Commands sent before the handshake completes are
    /// delivered once it does. Returns false after the writer has stopped.
    pub fn send(&self, cmd: &Command) -> bool {
        match &self.commands {
            Some(tx) => tx.send(encode_frame(&cmd.to_json())).is_ok(),
            None => false,
        }
    }

    /// Takes every queued message.
    pub fn drain(&self) -> Vec<EngineMessage> {
        self.inbox.notified.store(false, Ordering::Release);
        let mut q = self.inbox.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.drain(..).collect()
    }

    /// Asks the engine to quit and waits up to `timeout` for it to exit;
    /// whatever is left is killed when the job handle closes.
    pub fn shutdown(mut self, timeout: Duration) {
        self.send(&Command::Shutdown);
        self.commands = None; // the writer flushes, then closes the socket
        // SAFETY: valid process handle.
        unsafe { WaitForSingleObject(self.process.raw(), timeout.as_millis().min(u32::MAX as u128) as u32) };
        drop(self.job);
    }

    /// Kills the engine tree immediately (unrecoverable protocol state).
    pub fn kill(self) {
        // SAFETY: valid process handle; closing the job kills the rest.
        unsafe { TerminateProcess(self.process.raw(), 1) };
        drop(self.job);
    }
}

/// Gecko keeps compiled copies of the engine host's modules in the profile's
/// `startupCache` and reuses them for as long as application.ini's Version
/// and BuildID stay the same (Gecko compares them with compatibility.ini),
/// even when the module files changed. So whenever the engine host's files
/// differ from those recorded at the previous start (path, size, modification
/// time), the cache is removed: an updated engine host never runs from stale
/// cached code. Gecko rebuilds the cache during that start. A failed removal
/// leaves the record unchanged, so the next start tries again.
fn refresh_startup_cache(profile: &Path, engine_dir: &Path) {
    let fingerprint = engine_fingerprint(engine_dir);
    let record = profile.join("melon-engine-files.txt");
    if std::fs::read_to_string(&record).ok().as_deref() == Some(fingerprint.as_str()) {
        return;
    }
    match std::fs::remove_dir_all(profile.join("startupCache")) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(_) => return,
    }
    let _ = std::fs::write(record, fingerprint);
}

/// One line per file under `dir`: relative path, size and modification time.
fn engine_fingerprint(dir: &Path) -> String {
    fn walk(dir: &Path, base: &Path, depth: u32, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_dir() && depth < 8 {
                walk(&path, base, depth + 1, out);
            } else if kind.is_file() {
                let Ok(meta) = entry.metadata() else { continue };
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                let rel = path.strip_prefix(base).unwrap_or(&path).to_string_lossy().into_owned();
                out.push(format!("{rel}|{}|{modified}", meta.len()));
            }
        }
    }
    let mut lines = Vec::new();
    walk(dir, dir, 0, &mut lines);
    lines.sort();
    lines.join("\n")
}

/// Melon owns the engine profile; user.js carries the prefs it controls.
fn write_user_prefs(
    profile: &Path,
    log: bool,
    engine_dir: Option<&Path>,
    prefs: &[(String, super::engine::PrefValue)],
) -> std::io::Result<()> {
    let text = user_prefs_text(log, engine_dir, prefs);
    let path = profile.join("user.js");
    if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
        std::fs::write(path, text)?;
    }
    Ok(())
}

/// Sandboxed content processes may only read the Gecko directory, but they
/// load two things from the engine host's directory: its page actor
/// (`modules\actors`: favicons, context menus) and its localization
/// (`localization\`: brand names for Gecko's error pages). Gecko's
/// `security.sandbox.content.read_path_whitelist` (read in
/// GeckoChildProcessHost::PrepareLaunch for content processes) grants read
/// access to more paths: comma separated, a trailing backslash meaning a
/// whole directory. It is given exactly the engine host's directory, which
/// holds only Melon's own engine files.
fn user_prefs_text(log: bool, engine_dir: Option<&Path>, prefs: &[(String, super::engine::PrefValue)]) -> String {
    let mut text =
        format!("// Written by melon.exe at every engine start. Do not edit.\nuser_pref(\"melon.engine.log\", {log});\n");
    if let Some(dir) = engine_dir.and_then(Path::to_str).filter(|d| !d.contains(',')) {
        let dir = format!("{}\\", dir.trim_end_matches('\\'));
        let literal = serde_json::to_string(&dir).unwrap_or_default();
        text.push_str(&format!("user_pref(\"security.sandbox.content.read_path_whitelist\", {literal});\n"));
    }
    for (name, value) in prefs {
        // Names are Melon's own constants; anything unusual is skipped
        // rather than escaped.
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) {
            continue;
        }
        let value = match value {
            super::engine::PrefValue::Bool(b) => b.to_string(),
            super::engine::PrefValue::Int(i) => i.to_string(),
            super::engine::PrefValue::Str(s) => serde_json::to_string(s).unwrap_or_default(),
        };
        text.push_str(&format!("user_pref(\"{name}\", {value});\n"));
    }
    text
}

/// This process's environment plus `extra`, as a sorted UTF-16 block.
fn environment_block(extra: &[(&str, &str)]) -> Vec<u16> {
    let mut vars: Vec<(String, Vec<u16>)> = std::env::vars_os()
        .filter(|(k, _)| {
            let k = k.to_string_lossy();
            !k.starts_with('=') && !extra.iter().any(|(e, _)| k.eq_ignore_ascii_case(e))
        })
        .map(|(k, v)| {
            let mut entry: Vec<u16> = k.encode_wide_vec();
            entry.push(u16::from(b'='));
            entry.extend(v.encode_wide_vec());
            (k.to_string_lossy().to_uppercase(), entry)
        })
        .collect();
    for (k, v) in extra {
        let mut entry: Vec<u16> = k.encode_utf16().collect();
        entry.push(u16::from(b'='));
        entry.extend(v.encode_utf16());
        vars.push((k.to_uppercase(), entry));
    }
    vars.sort_by(|a, b| a.0.cmp(&b.0));
    let mut block = Vec::new();
    for (_, entry) in vars {
        block.extend(entry);
        block.push(0);
    }
    block.push(0);
    block
}

trait EncodeWideVec {
    fn encode_wide_vec(&self) -> Vec<u16>;
}

impl EncodeWideVec for std::ffi::OsString {
    fn encode_wide_vec(&self) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        self.encode_wide().collect()
    }
}

fn create_job() -> Result<OwnedHandle, SpawnError> {
    // SAFETY: plain Win32 calls with correctly sized structures.
    unsafe {
        let job = OwnedHandle::new(CreateJobObjectW(std::ptr::null(), std::ptr::null()))
            .ok_or_else(|| SpawnError::Job(std::io::Error::last_os_error()))?;
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        // Breakaway stays allowed: Gecko's sandbox broker may place content
        // processes in their own jobs. They exit with the main engine
        // process, which the kill-on-close limit covers.
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        if SetInformationJobObject(
            job.raw(),
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) == 0
        {
            return Err(SpawnError::Job(std::io::Error::last_os_error()));
        }
        Ok(job)
    }
}

fn create_process(
    cfg: &EngineConfig,
    cmdline: &str,
    env: &[u16],
    job: &OwnedHandle,
) -> Result<(OwnedHandle, u32), SpawnError> {
    let app = wide_os(cfg.firefox.as_os_str());
    let mut cmd = wide(cmdline);
    let cwd = cfg.firefox.parent().map(|p| wide_os(p.as_os_str()));
    // SAFETY: all buffers outlive the call; the process starts suspended so
    // it is inside the job before it can run or spawn anything.
    unsafe {
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let ok = CreateProcessW(
            app.as_ptr(),
            cmd.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
            env.as_ptr() as *const core::ffi::c_void,
            cwd.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            &si,
            &mut pi,
        );
        if ok == 0 {
            return Err(SpawnError::CreateProcess(std::io::Error::last_os_error()));
        }
        let process = OwnedHandle::new(pi.hProcess).expect("CreateProcessW returned a process handle");
        let thread = OwnedHandle::new(pi.hThread).expect("CreateProcessW returned a thread handle");
        if AssignProcessToJobObject(job.raw(), process.raw()) == 0 {
            let e = std::io::Error::last_os_error();
            TerminateProcess(process.raw(), 1);
            return Err(SpawnError::Job(e));
        }
        ResumeThread(thread.raw());
        Ok((process, pi.dwProcessId))
    }
}

fn duplicate(h: &OwnedHandle) -> Option<OwnedHandle> {
    let mut out: HANDLE = std::ptr::null_mut();
    // SAFETY: duplicating a valid handle within this process.
    let ok = unsafe {
        let me = GetCurrentProcess();
        DuplicateHandle(me, h.raw(), me, &mut out, 0, 0, DUPLICATE_SAME_ACCESS)
    };
    if ok == 0 { None } else { OwnedHandle::new(out) }
}

fn exited(process: &Option<OwnedHandle>) -> bool {
    match process {
        // SAFETY: valid handle, zero timeout.
        Some(p) => unsafe { WaitForSingleObject(p.raw(), 0) == WAIT_OBJECT_0 },
        None => false,
    }
}

/// Constant-time comparison so the token cannot be probed byte by byte.
fn token_matches(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn accept(listener: TcpListener, process: &Option<OwnedHandle>) -> Result<TcpStream, String> {
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    loop {
        match listener.accept() {
            Ok((stream, addr)) => {
                // Dropping the listener here closes it: one connection only.
                if !addr.ip().is_loopback() {
                    return Err("engine connection from a non-loopback address".into());
                }
                return Ok(stream);
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                if exited(process) {
                    return Err("the Gecko engine exited during startup".into());
                }
                if Instant::now() > deadline {
                    return Err("the Gecko engine did not connect in time".into());
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(format!("accept failed: {e}")),
        }
    }
}

fn handshake(stream: &mut TcpStream, decoder: &mut FrameDecoder, token: &str) -> Result<Event, String> {
    stream.set_nonblocking(false).map_err(|e| e.to_string())?;
    stream.set_nodelay(true).ok();
    stream.set_read_timeout(Some(HELLO_TIMEOUT)).map_err(|e| e.to_string())?;
    let mut buf = [0u8; 4096];
    loop {
        match decoder.next_message() {
            Ok(Some(m)) => {
                return match Event::parse(&m) {
                    Some(hello @ Event::Hello { .. }) => {
                        let Event::Hello { token: t, protocol, .. } = &hello else { unreachable!() };
                        if !token_matches(t, token) {
                            Err("engine handshake: wrong token".into())
                        } else if *protocol != PROTOCOL_VERSION {
                            Err(format!("engine protocol {protocol}, expected {PROTOCOL_VERSION}"))
                        } else {
                            Ok(hello)
                        }
                    }
                    _ => Err("engine handshake: first message was not hello".into()),
                };
            }
            Ok(None) => {}
            Err(e) => return Err(format!("engine handshake: {e:?}")),
        }
        let n = stream.read(&mut buf).map_err(|e| format!("engine handshake: {e}"))?;
        if n == 0 {
            return Err("engine closed the connection during the handshake".into());
        }
        decoder.push(&buf[..n]);
    }
}

fn reader(
    listener: TcpListener,
    token: String,
    inbox: Arc<Inbox>,
    commands: mpsc::Receiver<Vec<u8>>,
    process: Option<OwnedHandle>,
) {
    let mut stream = match accept(listener, &process) {
        Ok(s) => s,
        Err(e) => return inbox.push(EngineMessage::Disconnected(e)),
    };
    drop(process);
    let mut decoder = FrameDecoder::default();
    let hello = match handshake(&mut stream, &mut decoder, &token) {
        Ok(h) => h,
        Err(e) => {
            let _ = stream.shutdown(Shutdown::Both);
            return inbox.push(EngineMessage::Disconnected(e));
        }
    };
    drop(token);
    let _ = stream.set_read_timeout(None);

    match stream.try_clone() {
        Ok(mut out) => {
            let spawned = thread::Builder::new().name("engine-ipc-writer".into()).spawn(move || {
                for frame in commands {
                    if out.write_all(&frame).is_err() {
                        break;
                    }
                }
                let _ = out.shutdown(Shutdown::Both);
            });
            if spawned.is_err() {
                return inbox.push(EngineMessage::Disconnected("could not start the IPC writer".into()));
            }
        }
        Err(e) => return inbox.push(EngineMessage::Disconnected(format!("socket clone failed: {e}"))),
    }

    inbox.push(EngineMessage::Event(hello));
    let mut buf = vec![0u8; 64 * 1024];
    let reason = 'outer: loop {
        // Drain first: frames that arrived together with the hello are
        // already buffered in the decoder.
        loop {
            match decoder.next_message() {
                Ok(Some(m)) => {
                    if let Some(ev) = Event::parse(&m) {
                        inbox.push(EngineMessage::Event(ev));
                    }
                }
                Ok(None) => break,
                Err(e) => break 'outer format!("engine protocol error: {e:?}"),
            }
        }
        let n = match stream.read(&mut buf) {
            Ok(0) => break "the Gecko engine closed the connection".to_owned(),
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => break format!("engine connection error: {e}"),
        };
        decoder.push(&buf[..n]);
    };
    let _ = stream.shutdown(Shutdown::Both);
    inbox.push(EngineMessage::Disconnected(reason));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn token_comparison() {
        assert!(token_matches("abc", "abc"));
        assert!(!token_matches("abc", "abd"));
        assert!(!token_matches("abc", "abcd"));
    }

    #[test]
    fn startup_cache_cleared_only_when_engine_files_change() {
        let base = std::env::temp_dir().join(format!("melon-cache-test-{}", crate::storage::now_ms()));
        let engine = base.join("engine");
        let profile = base.join("profile");
        let cache = profile.join("startupCache");
        std::fs::create_dir_all(engine.join("modules")).unwrap();
        std::fs::write(engine.join("modules").join("Engine.sys.mjs"), "one").unwrap();
        std::fs::create_dir_all(&cache).unwrap();

        // First start: no record yet, so the cache goes.
        refresh_startup_cache(&profile, &engine);
        assert!(!cache.exists());
        // Unchanged files: the cache Gecko rebuilt is kept.
        std::fs::create_dir_all(&cache).unwrap();
        refresh_startup_cache(&profile, &engine);
        assert!(cache.exists());
        // A changed module (different size): cleared again.
        std::fs::write(engine.join("modules").join("Engine.sys.mjs"), "changed").unwrap();
        refresh_startup_cache(&profile, &engine);
        assert!(!cache.exists());
        // A new file: cleared again.
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(engine.join("chrome.manifest"), "x").unwrap();
        refresh_startup_cache(&profile, &engine);
        assert!(!cache.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn user_prefs() {
        use crate::browser::engine::PrefValue;
        let prefs = vec![
            ("ui.systemUsesDarkTheme".to_owned(), PrefValue::Int(0)),
            ("general.smoothScroll".to_owned(), PrefValue::Bool(false)),
            ("ui.accentcolor".to_owned(), PrefValue::Str("#1f938c".into())),
            ("bad\"name".to_owned(), PrefValue::Int(1)),
        ];
        let t = user_prefs_text(true, Some(Path::new(r"C:\Program Files\Melon\engine")), &prefs);
        assert!(t.contains("user_pref(\"ui.systemUsesDarkTheme\", 0);"));
        assert!(t.contains("user_pref(\"general.smoothScroll\", false);"));
        assert!(t.contains("user_pref(\"ui.accentcolor\", \"#1f938c\");"));
        assert!(!t.contains("bad"));
        assert!(t.contains("user_pref(\"melon.engine.log\", true);"));
        assert!(t.contains(
            r#"user_pref("security.sandbox.content.read_path_whitelist", "C:\\Program Files\\Melon\\engine\\");"#
        ));
        // A comma would split the list into other paths: no grant at all.
        let t = user_prefs_text(false, Some(Path::new(r"C:\a,C:\Users")), &[]);
        assert!(!t.contains("read_path_whitelist"));
        assert!(t.contains("false"));
    }

    #[test]
    fn environment_block_is_sorted_and_terminated() {
        let block = environment_block(&[("MELON_IPC_TOKEN", "t0k"), ("MELON_IPC_PORT", "1234")]);
        assert_eq!(&block[block.len() - 2..], &[0, 0]);
        let text = String::from_utf16_lossy(&block);
        let entries: Vec<&str> = text.split('\0').filter(|s| !s.is_empty()).collect();
        assert!(entries.contains(&"MELON_IPC_PORT=1234"));
        assert!(entries.contains(&"MELON_IPC_TOKEN=t0k"));
        let keys: Vec<String> = entries.iter().map(|e| e.split('=').next().unwrap().to_uppercase()).collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
    }

    /// Runs the reader against a fake engine on loopback: wrong-token
    /// connections are refused, a correct hello is delivered, later events
    /// flow and commands are written back.
    #[test]
    fn reader_handshake_and_events() {
        fn run(token_sent: &str) -> (Vec<EngineMessage>, Option<Vec<u8>>) {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let inbox = Arc::new(Inbox {
                queue: Mutex::new(VecDeque::new()),
                notified: AtomicBool::new(false),
                notify: Box::new(|| {}),
            });
            let (tx, rx) = mpsc::channel();
            let r_inbox = inbox.clone();
            let t = thread::spawn(move || reader(listener, "secret".into(), r_inbox, rx, None));
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.write_all(&encode_frame(&json!({
                "t": "hello", "token": token_sent, "protocol": PROTOCOL_VERSION,
                "gecko": "153.9.0", "pid": 42, "window": 1, "hwnd": "0x1234"
            })))
            .unwrap();
            s.write_all(&encode_frame(&json!({"t": "title", "id": 7, "title": "Example"}))).unwrap();
            tx.send(encode_frame(&Command::Stop { id: 7 }.to_json())).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut got = vec![0u8; 256];
            let reply = match s.read(&mut got) {
                Ok(n) if n > 0 => Some(got[..n].to_vec()),
                _ => None,
            };
            drop(s);
            drop(tx);
            t.join().unwrap();
            let msgs = inbox.queue.lock().unwrap().drain(..).collect();
            (msgs, reply)
        }

        let (msgs, reply) = run("secret");
        assert!(matches!(&msgs[0], EngineMessage::Event(Event::Hello { pid: 42, hwnd: 0x1234, .. })));
        assert!(matches!(&msgs[1], EngineMessage::Event(Event::Title { id: 7, .. })));
        assert!(matches!(msgs.last(), Some(EngineMessage::Disconnected(_))));
        let reply = reply.expect("command written to the engine");
        let mut d = FrameDecoder::default();
        d.push(&reply);
        assert_eq!(d.next_message().unwrap().unwrap()["t"], "stop");

        let (msgs, reply) = run("wrong");
        assert_eq!(msgs.len(), 1);
        assert!(matches!(&msgs[0], EngineMessage::Disconnected(r) if r.contains("token")));
        assert!(reply.is_none());
    }
}
