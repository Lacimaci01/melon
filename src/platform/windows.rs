//! Win32 helpers used outside the window procedures: strings, handles,
//! randomness, the clipboard, single-instance locking and process memory.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, GlobalFree, HANDLE, HWND, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::performance::MemoryUsage;

/* ---------------- strings ---------------- */

/// NUL-terminated UTF-16 for Win32 `W` functions.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn wide_os(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

/// UTF-16 up to the first NUL (or the whole slice), lossily decoded.
pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/* ---------------- handles ---------------- */

/// Closes a kernel handle on drop.
#[derive(Debug)]
pub struct OwnedHandle(HANDLE);

impl OwnedHandle {
    /// Takes ownership; returns None for null or INVALID_HANDLE_VALUE.
    pub fn new(h: HANDLE) -> Option<Self> {
        (!h.is_null() && h != INVALID_HANDLE_VALUE).then_some(Self(h))
    }

    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and valid by construction.
        unsafe { CloseHandle(self.0) };
    }
}

// SAFETY: kernel handles are process-wide and usable from any thread.
unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

/* ---------------- randomness ---------------- */

/// Fills `buf` from the system CSPRNG. Returns false on failure.
pub fn random_bytes(buf: &mut [u8]) -> bool {
    let Ok(len) = u32::try_from(buf.len()) else { return false };
    // SAFETY: valid buffer of `len` bytes; null algorithm with the
    // system-preferred-RNG flag is the documented usage.
    let status = unsafe { BCryptGenRandom(null_mut(), buf.as_mut_ptr(), len, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    status >= 0
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(DIGITS[(b >> 4) as usize] as char);
        s.push(DIGITS[(b & 15) as usize] as char);
    }
    s
}

/* ---------------- single instance ---------------- */

/// A named mutex held for the life of the process.
pub struct SingleInstance(#[allow(dead_code)] OwnedHandle);

impl SingleInstance {
    /// Ok(Some) when this is the first instance, Ok(None) when another
    /// instance already holds the name.
    pub fn acquire(name: &str) -> std::io::Result<Option<Self>> {
        let w = wide(name);
        // SAFETY: valid NUL-terminated name, default security.
        let h = unsafe { CreateMutexW(null(), 0, w.as_ptr()) };
        // GetLastError must be read before any other call.
        let err = unsafe { GetLastError() };
        let Some(handle) = OwnedHandle::new(h) else {
            return Err(std::io::Error::last_os_error());
        };
        if err == ERROR_ALREADY_EXISTS {
            return Ok(None);
        }
        Ok(Some(Self(handle)))
    }
}

/* ---------------- clipboard ---------------- */

pub fn set_clipboard_text(owner: HWND, text: &str) -> bool {
    let w = wide(text);
    let bytes = w.len() * 2;
    // SAFETY: standard clipboard protocol. The global memory block is handed
    // to the clipboard on success and freed by us on failure.
    unsafe {
        if OpenClipboard(owner) == 0 {
            return false;
        }
        let mut ok = false;
        if EmptyClipboard() != 0 {
            let mem = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if !mem.is_null() {
                let dst = GlobalLock(mem) as *mut u16;
                if dst.is_null() {
                    GlobalFree(mem);
                } else {
                    std::ptr::copy_nonoverlapping(w.as_ptr(), dst, w.len());
                    GlobalUnlock(mem);
                    if SetClipboardData(CF_UNICODETEXT as u32, mem).is_null() {
                        GlobalFree(mem);
                    } else {
                        ok = true;
                    }
                }
            }
        }
        CloseClipboard();
        ok
    }
}

/* ---------------- memory ---------------- */

fn process_memory(handle: HANDLE) -> Option<(u64, u64)> {
    // SAFETY: the counters struct is plain data sized as passed.
    unsafe {
        let mut c: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = K32GetProcessMemoryInfo(
            handle,
            &mut c as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            c.cb,
        );
        (ok != 0).then_some((c.WorkingSetSize as u64, c.PrivateUsage as u64))
    }
}

/// Working set and private bytes of this process.
pub fn current_process_memory() -> MemoryUsage {
    // SAFETY: the pseudo handle needs no closing.
    let (ws, private) = process_memory(unsafe { GetCurrentProcess() }).unwrap_or((0, 0));
    MemoryUsage { working_set: ws, private_bytes: private, processes: 1 }
}

/// Process ids of `root` and all of its descendants.
pub fn process_tree(root: u32) -> Vec<u32> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    // SAFETY: Toolhelp snapshot enumeration with a correctly sized entry.
    unsafe {
        let Some(snap) = OwnedHandle::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)) else {
            return vec![root];
        };
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap.raw(), &mut e) != 0 {
            loop {
                if e.th32ProcessID != e.th32ParentProcessID {
                    children.entry(e.th32ParentProcessID).or_default().push(e.th32ProcessID);
                }
                if Process32NextW(snap.raw(), &mut e) == 0 {
                    break;
                }
            }
        }
    }
    let mut out = vec![root];
    let mut queue = VecDeque::from([root]);
    while let Some(pid) = queue.pop_front() {
        if let Some(kids) = children.get(&pid) {
            for &k in kids {
                if !out.contains(&k) {
                    out.push(k);
                    queue.push_back(k);
                }
            }
        }
    }
    out
}

/// Summed memory of `root` and its descendants. Working sets of separate
/// processes share pages (system DLLs), so the working-set sum overstates
/// physical use; private bytes do not overlap.
pub fn process_tree_memory(root: u32) -> MemoryUsage {
    let mut total = MemoryUsage::default();
    for pid in process_tree(root) {
        // SAFETY: OpenProcess with query rights; handle owned and closed.
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        let Some(h) = OwnedHandle::new(h) else { continue };
        if let Some((ws, private)) = process_memory(h.raw()) {
            total.working_set += ws;
            total.private_bytes += private;
            total.processes += 1;
        }
    }
    total
}

/* ---------------- time ---------------- */

/// Local calendar time for a Unix timestamp in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
}

pub fn local_time(unix_ms: i64) -> Option<LocalTime> {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    const EPOCH_DIFF_MS: i64 = 11_644_473_600_000;
    let ticks = (unix_ms.checked_add(EPOCH_DIFF_MS)?).checked_mul(10_000)?;
    if ticks < 0 {
        return None;
    }
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    // SAFETY: plain conversions between correctly typed structs; a null
    // time zone means the current one.
    unsafe {
        let mut utc: SYSTEMTIME = std::mem::zeroed();
        let mut local: SYSTEMTIME = std::mem::zeroed();
        if FileTimeToSystemTime(&ft, &mut utc) == 0 || SystemTimeToTzSpecificLocalTime(null(), &utc, &mut local) == 0 {
            return None;
        }
        Some(LocalTime { year: local.wYear, month: local.wMonth, day: local.wDay, hour: local.wHour, minute: local.wMinute })
    }
}

/// Minutes after local midnight, now.
pub fn local_minutes_now() -> u16 {
    // SAFETY: fills a plain struct.
    let t = unsafe {
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        t
    };
    t.wHour * 60 + t.wMinute
}

/* ---------------- theme ---------------- */

/// Whether Windows apps use the dark theme (Settings > Personalization >
/// Colors > "Choose your default app mode"). Windows keeps the choice in
/// `AppsUseLightTheme` under the Personalize key and announces changes with
/// WM_SETTINGCHANGE "ImmersiveColorSet". None if it cannot be read.
pub fn system_prefers_dark() -> Option<bool> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let name = wide("AppsUseLightTheme");
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: NUL-terminated names and a DWORD-sized output buffer.
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            &mut value as *mut u32 as *mut _,
            &mut size,
        )
    };
    (r == 0).then_some(value == 0)
}

/// A REG_SZ value under HKEY_LOCAL_MACHINE, or None.
fn hklm_string(key: &str, name: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let key = wide(key);
    let name = wide(name);
    let mut buf = [0u16; 256];
    let mut size = std::mem::size_of_val(&buf) as u32;
    // SAFETY: NUL-terminated names; the buffer size is passed in bytes.
    let r = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr() as *mut _, &mut size)
    };
    (r == 0).then(|| from_wide(&buf))
}

fn hklm_dword(key: &str, name: &str) -> Option<u32> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
    let key = wide(key);
    let name = wide(name);
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: NUL-terminated names and a DWORD-sized output buffer.
    let r = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, null_mut(), &mut value as *mut u32 as *mut _, &mut size)
    };
    (r == 0).then_some(value)
}

/// "Windows 11 24H2 (build 26100.2605)", from the registry values Windows'
/// own "About" page shows. ProductName still says "Windows 10" on Windows
/// 11, so the name comes from the build number (22000 and later is 11).
pub fn windows_version() -> String {
    const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let build: u32 = hklm_string(KEY, "CurrentBuildNumber").and_then(|b| b.parse().ok()).unwrap_or(0);
    let name = if build >= 22000 { "Windows 11" } else { "Windows 10" };
    let display = hklm_string(KEY, "DisplayVersion").unwrap_or_default();
    let ubr = hklm_dword(KEY, "UBR").map(|u| format!(".{u}")).unwrap_or_default();
    if build == 0 {
        return "Windows (version unknown)".to_owned();
    }
    let display = if display.is_empty() { String::new() } else { format!(" {display}") };
    format!("{name}{display} (build {build}{ubr})")
}

/// CPU time this process has used (user + kernel), in nanoseconds.
pub fn current_process_cpu_ns() -> u64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetProcessTimes;
    // SAFETY: four FILETIME outputs; the pseudo handle needs no closing.
    unsafe {
        let mut c: FILETIME = std::mem::zeroed();
        let mut e: FILETIME = std::mem::zeroed();
        let mut k: FILETIME = std::mem::zeroed();
        let mut u: FILETIME = std::mem::zeroed();
        if GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) == 0 {
            return 0;
        }
        let ticks = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
        (ticks(k) + ticks(u)) * 100
    }
}

/* ---------------- shell ---------------- */

/// Opens a file with its associated program.
pub fn shell_open(path: &std::path::Path) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let verb = wide("open");
    let file = wide_os(path.as_os_str());
    // SAFETY: valid NUL-terminated strings; ShellExecute returns > 32 on success.
    let r = unsafe { ShellExecuteW(null_mut(), verb.as_ptr(), file.as_ptr(), null(), null(), SW_SHOWNORMAL) };
    r as usize > 32
}

/// Opens Explorer with the file selected.
pub fn show_in_folder(path: &std::path::Path) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let verb = wide("open");
    let exe = wide("explorer.exe");
    let mut args = String::from("/select,");
    quote_arg(&path.to_string_lossy(), &mut args);
    let args = wide(&args);
    // SAFETY: valid NUL-terminated strings.
    let r = unsafe { ShellExecuteW(null_mut(), verb.as_ptr(), exe.as_ptr(), args.as_ptr(), null(), SW_SHOWNORMAL) };
    r as usize > 32
}

/* ---------------- command lines ---------------- */

/// Quotes one argument by the MSVC runtime rules used by CommandLineToArgvW.
pub fn quote_arg(arg: &str, out: &mut String) {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"', '\n']) {
        out.push_str(arg);
        return;
    }
    out.push('"');
    let mut backslashes = 0usize;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(s: &str) -> String {
        let mut o = String::new();
        quote_arg(s, &mut o);
        o
    }

    #[test]
    fn quoting() {
        assert_eq!(q("plain"), "plain");
        assert_eq!(q(r"C:\Program Files\x"), r#""C:\Program Files\x""#);
        assert_eq!(q(r"C:\dir with space\"), r#""C:\dir with space\\""#);
        assert_eq!(q(r#"a"b"#), r#""a\"b""#);
        assert_eq!(q(""), r#""""#);
    }

    #[test]
    fn hex_and_random() {
        assert_eq!(hex(&[0, 15, 255]), "000fff");
        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        assert!(random_bytes(&mut a) && random_bytes(&mut b));
        assert_ne!(a, b);
    }

    #[test]
    fn wide_round_trip() {
        let w = wide("Melon ✓");
        assert_eq!(*w.last().unwrap(), 0);
        assert_eq!(from_wide(&w), "Melon ✓");
    }

    #[test]
    fn local_time_converts() {
        let t = local_time(1_700_000_000_000).unwrap();
        assert_eq!(t.year, 2023);
        assert_eq!(t.month, 11);
        assert!((14..=15).contains(&t.day));
        assert!(local_time(-20_000_000_000_000).is_none());
    }

    #[test]
    fn own_memory_is_measurable() {
        let m = current_process_memory();
        assert!(m.working_set > 0 && m.private_bytes > 0);
        let tree = process_tree(std::process::id());
        assert_eq!(tree[0], std::process::id());
    }
}
