<#
.SYNOPSIS
  Benchmarks Melon against a baseline: stock Firefox ESR on the same Gecko
  runtime (runtime\gecko), with a fresh profile.

.DESCRIPTION
  Uses the local pages in benches\pages (no network), so runs are repeatable.

  Measured the same way for both browsers, from outside the process:
    * startup to window      process start until a visible top-level window
    * startup to first page  process start until the window title shows the
                             first page's title (page loaded and committed)
    * memory, 1 tab          process tree memory 3 s after the first page
    * open tab               3 s after the first page, the other 7 pages
                             opened one by one through a
                             second instance of the browser, which hands the
                             URL to the running one (new foreground tab);
                             timed until the window shows that page's title
    * memory, 8 tabs         process tree memory 3 s after the 8th page

  Process tree memory sums every process the browser started (Melon: melon.exe
  + the Gecko processes; Firefox: launcher + browser + content processes).
  private_mb is private bytes (no double counting between processes);
  working_set_mb sums working sets, which counts shared DLL pages once per
  process and so overstates physical use. Both browsers are measured with the
  same Win32 counters (GetProcessMemoryInfo).

  Melon's built-in benchmark (melon --bench) then adds what has no external
  equivalent: navigation, tab switching, session restore and shutdown times,
  and memory sampled from inside.

  The first launch of each browser creates its profile and is not counted.

.EXAMPLE
  cargo build --release
  .\scripts\bench.ps1 -Runs 5
#>
param(
    [int]$Runs = 5,
    [int]$DetailRuns = 3,
    [string]$Melon = "",
    [string]$Firefox = "",
    [string]$OutDir = ""
)

$ErrorActionPreference = "Stop"
# Windows PowerShell 5.1 may leave $PSScriptRoot empty in parameter defaults.
$repo = [System.IO.Path]::GetFullPath((Join-Path (Split-Path -Parent $MyInvocation.MyCommand.Path) ".."))
if (-not $Melon) { $Melon = Join-Path $repo "target\release\melon.exe" }
if (-not $Firefox) { $Firefox = Join-Path $repo "runtime\gecko\firefox.exe" }
if (-not $OutDir) { $OutDir = Join-Path $repo "target\bench" }
$Melon = [System.IO.Path]::GetFullPath($Melon)
$Firefox = [System.IO.Path]::GetFullPath($Firefox)
if (-not (Test-Path $Melon)) { throw "Melon not found at $Melon. Run: cargo build --release" }
if (-not (Test-Path $Firefox)) { throw "Gecko runtime not found at $Firefox. Run: scripts\setup-runtime.ps1" }

$order = "article", "table", "layout", "svg", "canvas", "dom", "form", "images"
$titles = "Bench article", "Bench table", "Bench layout", "Bench SVG", "Bench canvas", "Bench DOM", "Bench form", "Bench images"
$pages = $order | ForEach-Object { "file:///" + ((Join-Path $repo "benches\pages\$_.html") -replace '\\', '/') }
$firstTitle = $titles[0]

$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$work = Join-Path ([System.IO.Path]::GetFullPath($OutDir)) $stamp
New-Item -ItemType Directory -Force $work | Out-Null

Add-Type -TypeDefinition @"
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public static class BenchProbe {
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct PROCESSENTRY32W {
        public uint dwSize, cntUsage, th32ProcessID; public IntPtr th32DefaultHeapID;
        public uint th32ModuleID, cntThreads, th32ParentProcessID; public int pcPriClassBase; public uint dwFlags;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string szExeFile;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct PROCESS_MEMORY_COUNTERS_EX {
        public uint cb, PageFaultCount; public UIntPtr PeakWorkingSetSize, WorkingSetSize, QuotaPeakPagedPoolUsage,
        QuotaPagedPoolUsage, QuotaPeakNonPagedPoolUsage, QuotaNonPagedPoolUsage, PagefileUsage, PeakPagefileUsage, PrivateUsage;
    }
    delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("kernel32.dll", SetLastError = true)] static extern IntPtr CreateToolhelp32Snapshot(uint flags, uint pid);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern bool Process32FirstW(IntPtr s, ref PROCESSENTRY32W e);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern bool Process32NextW(IntPtr s, ref PROCESSENTRY32W e);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
    [DllImport("kernel32.dll")] static extern IntPtr OpenProcess(uint access, bool inherit, uint pid);
    [DllImport("psapi.dll")] static extern bool GetProcessMemoryInfo(IntPtr p, out PROCESS_MEMORY_COUNTERS_EX c, uint cb);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] static extern IntPtr GetWindow(IntPtr h, uint cmd);
    [DllImport("user32.dll")] static extern bool PostMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);

    public static HashSet<uint> Tree(uint root) {
        var parent = new Dictionary<uint, uint>();
        IntPtr snap = CreateToolhelp32Snapshot(2, 0);
        var e = new PROCESSENTRY32W(); e.dwSize = (uint)Marshal.SizeOf(typeof(PROCESSENTRY32W));
        if (Process32FirstW(snap, ref e)) { do { parent[e.th32ProcessID] = e.th32ParentProcessID; } while (Process32NextW(snap, ref e)); }
        CloseHandle(snap);
        var set = new HashSet<uint> { root };
        bool grew = true;
        while (grew) {
            grew = false;
            foreach (var kv in parent) if (!set.Contains(kv.Key) && set.Contains(kv.Value) && kv.Key != kv.Value) { set.Add(kv.Key); grew = true; }
        }
        return set;
    }

    // [working set bytes, private bytes, processes]
    public static long[] Memory(uint root) {
        long ws = 0, priv = 0, n = 0;
        foreach (uint pid in Tree(root)) {
            IntPtr h = OpenProcess(0x1000, false, pid);
            if (h == IntPtr.Zero) continue;
            PROCESS_MEMORY_COUNTERS_EX c;
            if (GetProcessMemoryInfo(h, out c, (uint)Marshal.SizeOf(typeof(PROCESS_MEMORY_COUNTERS_EX)))) {
                ws += (long)c.WorkingSetSize.ToUInt64(); priv += (long)c.PrivateUsage.ToUInt64(); n++;
            }
            CloseHandle(h);
        }
        return new long[] { ws, priv, n };
    }

    static List<IntPtr> Windows(HashSet<uint> pids, string needle) {
        var found = new List<IntPtr>();
        EnumWindows((h, l) => {
            uint pid; GetWindowThreadProcessId(h, out pid);
            if (pids.Contains(pid) && IsWindowVisible(h) && GetWindow(h, 4) == IntPtr.Zero) {
                var sb = new StringBuilder(512); GetWindowTextW(h, sb, 512);
                string t = sb.ToString();
                if (t.Length > 0 && (needle == null || t.Contains(needle))) found.Add(h);
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    // Starts the process and returns [pid, ms to visible window, ms to title containing needle]; -1 on timeout.
    public static long[] Launch(string exe, string args, string needle, int timeoutMs) {
        var psi = new ProcessStartInfo(exe, args) { UseShellExecute = false };
        var sw = Stopwatch.StartNew();
        var p = Process.Start(psi);
        long win = -1, page = -1;
        var pids = new HashSet<uint> { (uint)p.Id };
        int tick = 0;
        while (sw.ElapsedMilliseconds < timeoutMs && page < 0) {
            if (tick++ % 25 == 0) pids = Tree((uint)p.Id);
            if (win < 0 && Windows(pids, null).Count > 0) win = sw.ElapsedMilliseconds;
            if (win >= 0 && Windows(pids, needle).Count > 0) page = sw.ElapsedMilliseconds;
            if (page < 0) Thread.Sleep(2);
            if (p.HasExited) break;
        }
        return new long[] { p.Id, win, page };
    }

    // Runs a second instance (which hands its URL to the running browser) and
    // returns the ms until a window of root's tree shows needle; -1 on timeout.
    public static long OpenAndWait(uint root, string exe, string args, string needle, int timeoutMs) {
        var sw = Stopwatch.StartNew();
        using (Process.Start(new ProcessStartInfo(exe, args) { UseShellExecute = false })) { }
        var pids = Tree(root);
        int tick = 0;
        while (sw.ElapsedMilliseconds < timeoutMs) {
            if (tick++ % 25 == 0) pids = Tree(root);
            if (Windows(pids, needle).Count > 0) return sw.ElapsedMilliseconds;
            Thread.Sleep(2);
        }
        return -1;
    }

    // Asks every visible top-level window of the tree to close until the root
    // exits (a browser still starting up may drop the first request); kills
    // the tree on timeout.
    public static bool Close(uint root, int timeoutMs) {
        Process p;
        try { p = Process.GetProcessById((int)root); } catch { return true; }
        var sw = Stopwatch.StartNew();
        while (sw.ElapsedMilliseconds < timeoutMs) {
            foreach (var h in Windows(Tree(root), null)) PostMessageW(h, 0x0010, IntPtr.Zero, IntPtr.Zero);
            if (p.WaitForExit(1000)) return true;
        }
        foreach (uint pid in Tree(root)) { try { Process.GetProcessById((int)pid).Kill(); } catch { } }
        return false;
    }
}
"@

function Get-Median([double[]]$xs) {
    $v = @($xs | Where-Object { $_ -ge 0 } | Sort-Object)
    if ($v.Count -eq 0) { return $null }
    if ($v.Count % 2) { return $v[[int][math]::Floor($v.Count / 2)] }
    return ($v[$v.Count / 2 - 1] + $v[$v.Count / 2]) / 2
}

function Quote([string]$s) { '"' + $s + '"' }

function Write-Step([string]$text) { Write-Host ("[{0:HH:mm:ss}] {1}" -f (Get-Date), $text) }

function Measure-Launch([string]$exe, [string]$launchArgs, [int]$settleMs) {
    $r = [BenchProbe]::Launch($exe, $launchArgs, $firstTitle, 60000)
    if ($r[2] -lt 0) { Write-Warning "$([System.IO.Path]::GetFileName($exe)): first page not seen within 60 s (window: $($r[1]) ms)" }
    $procId = [uint32]$r[0]
    $mem = $null
    if ($r[2] -ge 0) {
        Start-Sleep -Milliseconds $settleMs
        $m = [BenchProbe]::Memory($procId)
        $mem = [ordered]@{ working_set_mb = [math]::Round($m[0] / 1MB, 1); private_mb = [math]::Round($m[1] / 1MB, 1); processes = $m[2] }
    }
    $clean = [BenchProbe]::Close($procId, 20000)
    if (-not $clean) { Write-Warning "$([System.IO.Path]::GetFileName($exe)) did not exit within 20 s and was killed" }
    [ordered]@{ window_ms = $r[1]; page_ms = $r[2]; memory = $mem; clean_exit = $clean }
}

# Starts the browser with the first page, then opens the other pages one by
# one through a second instance (both browsers hand the URL to the running
# instance, which opens it in a new foreground tab). Records each open until
# the window shows the page's title, then memory with every tab loaded.
function Measure-Tabs([string]$exe, [string]$firstArgs, [string]$openArgs, [int]$settleMs) {
    $r = [BenchProbe]::Launch($exe, "$firstArgs $(Quote $pages[0])", $firstTitle, 60000)
    $procId = [uint32]$r[0]
    $opens = @(); $mem = $null
    if ($r[2] -ge 0) {
        # Firefox accepts URLs from a second instance only once its startup
        # has finished; both browsers get the same pause.
        Start-Sleep -Milliseconds $settleMs
        for ($k = 1; $k -lt $pages.Count; $k++) {
            $ms = [BenchProbe]::OpenAndWait($procId, $exe, "$openArgs $(Quote $pages[$k])", $titles[$k], 10000)
            if ($ms -lt 0) {
                # One retry so the 8-tab memory sample has every tab; the
                # retried open is not timed.
                $retry = [BenchProbe]::OpenAndWait($procId, $exe, "$openArgs $(Quote $pages[$k])", $titles[$k], 20000)
                Write-Warning "$([System.IO.Path]::GetFileName($exe)): '$($titles[$k])' not seen within 10 s; retry: $retry ms"
            }
            $opens += $ms
        }
        Start-Sleep -Milliseconds $settleMs
        $m = [BenchProbe]::Memory($procId)
        $mem = [ordered]@{ working_set_mb = [math]::Round($m[0] / 1MB, 1); private_mb = [math]::Round($m[1] / 1MB, 1); processes = $m[2] }
    } else {
        Write-Warning "$([System.IO.Path]::GetFileName($exe)): first page not seen within 60 s"
    }
    $clean = [BenchProbe]::Close($procId, 20000)
    [ordered]@{ open_tab_ms = $opens; memory = $mem; clean_exit = $clean }
}

# ---------------- Firefox baseline profile ----------------
$ffProfile = Join-Path $work "firefox-profile"
New-Item -ItemType Directory -Force $ffProfile | Out-Null
@'
// Baseline profile for scripts\bench.ps1: no first-run pages, prompts or
// update checks, so only browser startup and page loading are measured.
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("browser.startup.homepage_override.mstone", "ignore");
user_pref("startup.homepage_welcome_url", "");
user_pref("startup.homepage_welcome_url.additional", "");
user_pref("browser.aboutwelcome.enabled", false);
// Skips showing the first-run terms dialog in this throwaway profile (it
// covers the page and keeps tabs opened from outside in the background). This
// pref only hides the notification; it does not record any acceptance.
user_pref("termsofuse.bypassNotification", true);
user_pref("datareporting.policy.dataSubmissionEnabled", false);
user_pref("datareporting.healthreport.uploadEnabled", false);
user_pref("toolkit.telemetry.reportingpolicy.firstRun", false);
user_pref("app.update.disabledForTesting", true);
user_pref("browser.tabs.warnOnClose", false);
user_pref("browser.warnOnQuit", false);
user_pref("browser.sessionstore.resume_from_crash", false);
'@ | Set-Content -Encoding ascii (Join-Path $ffProfile "user.js")
$ffBase = "-profile $(Quote $ffProfile) -no-remote -wait-for-browser"
# Remoting stays on for the tab runs, so a second firefox.exe on the same
# profile hands its URL to the running one (as Melon's second instance does).
$ffTabFirst = "-profile $(Quote $ffProfile) -wait-for-browser"
$ffTabOpen = "-profile $(Quote $ffProfile)"

$melonData = Join-Path $work "melon-data"
$env:MELON_DATA_DIR = $melonData

Write-Step "Results go to $work"
Write-Step "Warm-up launches (profile creation, not counted) ..."
Measure-Launch $Melon (Quote $pages[0]) 500 | Out-Null
Measure-Launch $Firefox "$ffBase $(Quote $pages[0])" 500 | Out-Null

$melonRuns = @(); $ffRuns = @(); $melonTabs = @(); $ffTabs = @()
for ($i = 1; $i -le $Runs; $i++) {
    Write-Step "Run $i of $Runs ..."
    $melonRuns += , (Measure-Launch $Melon (Quote $pages[0]) 3000)
    $ffRuns += , (Measure-Launch $Firefox "$ffBase $(Quote $pages[0])" 3000)
    $melonTabs += , (Measure-Tabs $Melon "" "" 3000)
    $ffTabs += , (Measure-Tabs $Firefox $ffTabFirst $ffTabOpen 3000)
}

Write-Step "Melon detailed benchmark (melon --bench), $DetailRuns run(s) ..."
$details = @()
for ($i = 1; $i -le $DetailRuns; $i++) {
    $out = Join-Path $work "melon-bench-$i.json"
    $p = Start-Process -FilePath $Melon -PassThru -ArgumentList (@("--bench", "--bench-tabs", "8", "--bench-rounds", "1", "--bench-out", (Quote $out)) + ($pages | ForEach-Object { Quote $_ }))
    if (-not $p.WaitForExit(180000)) { $p.Kill(); Write-Warning "melon --bench run $i timed out" }
    if (Test-Path $out) { $details += , (Get-Content $out -Raw | ConvertFrom-Json) }
}

# melon --bench reports bytes; the comparison table is in MB.
function Get-DetailMemory($label, $field) {
    $scale = if ($field -eq "processes") { 1 } else { 1MB }
    $v = Get-Median @($details | ForEach-Object { ($_.memory | Where-Object { $_.label -eq $label }).total.$field } | Where-Object { $null -ne $_ })
    if ($null -eq $v) { return $null }
    [math]::Round($v / $scale, 1)
}
function Get-RunMemory($runs, $field) { Get-Median @($runs | Where-Object { $_.memory } | ForEach-Object { $_.memory.$field }) }

$rows = @(
    @("startup to window (ms)", (Get-Median @($melonRuns | ForEach-Object { $_.window_ms })), (Get-Median @($ffRuns | ForEach-Object { $_.window_ms }))),
    @("startup to first page (ms)", (Get-Median @($melonRuns | ForEach-Object { $_.page_ms })), (Get-Median @($ffRuns | ForEach-Object { $_.page_ms }))),
    @("1 tab, private (MB)", (Get-RunMemory $melonRuns "private_mb"), (Get-RunMemory $ffRuns "private_mb")),
    @("1 tab, working set (MB)", (Get-RunMemory $melonRuns "working_set_mb"), (Get-RunMemory $ffRuns "working_set_mb")),
    @("1 tab, processes", (Get-RunMemory $melonRuns "processes"), (Get-RunMemory $ffRuns "processes")),
    @("open tab to page shown (ms)", (Get-Median @($melonTabs | ForEach-Object { $_.open_tab_ms })), (Get-Median @($ffTabs | ForEach-Object { $_.open_tab_ms }))),
    @("8 tabs, private (MB)", (Get-RunMemory $melonTabs "private_mb"), (Get-RunMemory $ffTabs "private_mb")),
    @("8 tabs, working set (MB)", (Get-RunMemory $melonTabs "working_set_mb"), (Get-RunMemory $ffTabs "working_set_mb")),
    @("8 tabs, processes", (Get-RunMemory $melonTabs "processes"), (Get-RunMemory $ffTabs "processes"))
)

$summary = [ordered]@{
    date = (Get-Date).ToString("s")
    runs = $Runs
    melon = $Melon
    baseline = "$Firefox (stock Firefox ESR, fresh profile)"
    comparison = @($rows | ForEach-Object { [ordered]@{ metric = $_[0]; melon = $_[1]; firefox = $_[2] } })
    melon_detail = [ordered]@{
        navigation_ms_median = Get-Median @($details | ForEach-Object { $_.navigation_ms.median })
        tab_open_ms_median = Get-Median @($details | ForEach-Object { $_.tab_open_ms.median })
        tab_switch_ui_us_median = Get-Median @($details | ForEach-Object { $_.tab_switch_ui_us.median })
        tab_switch_engine_ms_median = Get-Median @($details | ForEach-Object { $_.tab_switch_engine_ms.median })
        session_restore_ui_ms = Get-Median @($details | ForEach-Object { $_.session_restore.ui_ms })
        session_restore_tab_loaded_ms = Get-Median @($details | ForEach-Object { $_.session_restore.active_tab_loaded_ms })
        shutdown_ms = Get-Median @($details | ForEach-Object { $_.shutdown_ms })
        errors = @($details | ForEach-Object { $_.errors } | Where-Object { $_ })
    }
    melon_bench_memory_mb = [ordered]@{
        startup_1_tab_private = Get-DetailMemory "startup, 1 tab" "private_bytes"
        tabs_8_loaded_private = Get-DetailMemory "8 tabs loaded" "private_bytes"
        tabs_8_restored_private = Get-DetailMemory "8 tabs restored, 1 loaded" "private_bytes"
    }
    raw = [ordered]@{ melon = $melonRuns; firefox = $ffRuns; melon_8_tabs = $melonTabs; firefox_8_tabs = $ffTabs }
}
$summary | ConvertTo-Json -Depth 8 | Set-Content -Encoding utf8 (Join-Path $work "summary.json")

"{0,-30} {1,10} {2,10} {3,8}" -f "metric (median)", "Melon", "Firefox", "ratio"
foreach ($r in $rows) {
    $ratio = if ($r[1] -and $r[2]) { "{0:N2}x" -f ($r[1] / $r[2]) } else { "" }
    "{0,-30} {1,10} {2,10} {3,8}" -f $r[0], $r[1], $r[2], $ratio
}
""
"Melon only (melon --bench):"
$summary.melon_detail.GetEnumerator() | ForEach-Object { "  {0,-32} {1}" -f $_.Key, ($_.Value -join "; ") }
"Summary: $(Join-Path $work 'summary.json')"
