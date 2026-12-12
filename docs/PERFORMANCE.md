# Performance

Melon's performance goals: fast startup, little memory and no idle CPU on the Rust side, and
no more Gecko than a page needs. This page lists what is measured, how, and the latest
results. All numbers come from the scripts in this repository; re-run them on your machine
before relying on them.

## Design choices that matter

* **Engine first.** The Gecko engine process is started before the window is created, so the
  ~0.8 s Gecko startup overlaps window creation.
* **Native UI.** The window, toolbar, tab strip and pages are drawn with GDI. No GPU or web
  stack starts for the UI. `melon.exe` itself uses about 2.5 MB of private memory and 16 MB
  of working set.
* **No polling.** The IPC reader thread blocks on the socket; the UI thread sleeps in
  `GetMessage`. The only timers are one-shot debounces armed while there is unsaved state.
* **Lazy tabs.** Restored and background-opened tabs have no Gecko `<browser>` until shown.
  Hidden tabs get `docShellIsActive = false`, which throttles their timers and, for remote
  browsers in this Gecko (`browser-custom-element.mjs`), also sets `renderLayers = false`, so
  they stop painting.
* **A toolkit-only engine.** The engine host is a minimal Gecko application (`-app`), so none
  of Firefox's front-end services start: no telemetry, Normandy, Pocket, new-tab feeds,
  update checks, Places history or session store.
* **Bounded history.** Address-bar suggestions query SQLite on every keystroke, so history is
  capped at 20,000 entries (trimmed at shutdown).

## Microbenchmarks (`cargo bench --bench core`)

Work done on the UI thread, measured in-process (median of 25 batches after warm-up). `--save
FILE` stores results and `--baseline FILE` fails when anything is more than 25% slower.

Results on the development machine (i5-11400F, Windows 11, release profile):

| Benchmark | Median |
|---|---|
| `resolve/url` (address bar input to URL) | 235 ns |
| `resolve/host` (`example.co.uk`) | 419 ns |
| `resolve/search` (plain words) | 54 ns |
| `resolve/idn` (`bücher.de`) | 389 ns |
| `target_for_input/search` (to a search URL) | 255 ns |
| `ipc/decode+parse location` (one event frame) | 887 ns |
| `ipc/decode 100 progress frames` | 41.6 µs |
| `ipc/encode navigate` | 508 ns |
| `ipc/base64 favicon 5.5KB` | 6.95 µs |
| `session/to_json 50 tabs` | 36.0 µs |
| `session/from_json 50 tabs` | 32.6 µs |
| `db/open existing` (with integrity check and migrations) | 1.47 ms |
| `db/open in memory` | 237 µs |
| `history/suggest 10k rows` | 1.52 ms |
| `history/suggest 10k no match` | 1.29 ms |
| `history/record_visit` | 26.5 µs |
| `history/list page 100` | 53.3 µs |

Suggestions scan the history table (about 0.15 µs per row), which is why history is capped at
20,000 entries: about 3 ms per keystroke at the cap, well inside one frame.

## Melon vs. Firefox ESR (`scripts\bench.ps1`)

Baseline: stock Firefox ESR on **the same Gecko runtime** (`runtime\gecko\firefox.exe`, run
as Firefox rather than with `-app`), with a fresh profile whose `user.js` turns off first-run
pages, the default-browser check and update checks. Both browsers load the same 8 local pages
from `benches\pages` (article, table, CSS grid layout, SVG, canvas, DOM building, form,
images), so no network is involved.

Measured from outside, identically for both:

* **startup to window**: process start until a visible top-level window exists;
* **startup to first page**: until the window title shows the first page's title;
* **1 tab memory**: 3 s after the first page;
* **open tab**: 3 s after startup, each of the other 7 pages is opened through a second
  instance of the browser (both hand the URL to the running instance, which opens it in a new
  foreground tab), timed until the window shows that page's title;
* **8 tab memory**: 3 s after the 8th page.

Memory is summed over the browser's whole process tree with `GetProcessMemoryInfo`:
**private** is private bytes (memory committed for that process alone, no double counting);
**working set** sums working sets, which counts shared DLL pages once per process and so
overstates physical use. The first launch of each browser creates its profile and is not
counted.

Results, 2026-12-12, development machine (i5-11400F, 16 GB, Windows 11), median of 5 runs
(`target\bench\20261212-203746\summary.json`):

| Metric | Melon | Firefox ESR | Melon / Firefox |
|---|---|---|---|
| Startup to window | 48 ms | 565 ms | 0.08 |
| Startup to first page | 808 ms | 1,151 ms | 0.70 |
| 1 tab, private memory | 282 MB | 691 MB | 0.41 |
| 1 tab, working set | 321 MB | 828 MB | 0.39 |
| 1 tab, processes | 7 | 13 | 0.54 |
| Open tab to page shown | 122 ms | 171 ms | 0.71 |
| 8 tabs, private memory | 807 MB | 1,093 MB | 0.74 |
| 8 tabs, working set | 588 MB | 944 MB | 0.62 |
| 8 tabs, processes | 7 | 13 | 0.54 |

Notes on this run:

* One of Firefox's five 1-tab launches never showed the page title within 60 s and is left
  out of its medians (4 runs counted). The cause was not investigated.
* One of Melon's 35 tab opens was lost. The cause was a Melon bug: a second instance's
  URL hand-off arriving while Melon was busy in another handler was dropped. It is fixed in
  the current code (the hand-off is queued outside the application state). Checked after the
  fix: 7 second instances started at once all handed over their pages, which opened in
  order. The fixed build has not been through `bench.ps1` yet.
* Melon's engine discarded its startup cache at every launch during this run: Gecko took
  each start for a startup crash because the engine host never reported a successful start
  (Firefox's front end does). Fixed afterwards (see [Architecture](ARCHITECTURE.md), 4.4). A
  short check after the fix, outside `bench.ps1` (4 launches each, same machine, startup to
  first page measured the same way): median 769 ms with the cache discarded, 753 ms with it
  kept, about 2% faster. The full comparison has not been rerun.
* Melon's window appears before Gecko has started (the window is native); the page needs
  Gecko, so "startup to first page" is mostly Gecko's own startup in both browsers.
* The process count is the whole tree: for Melon, `melon.exe` plus Gecko's launcher, parent
  and child processes; for Firefox, the same Gecko process types plus the ones its front end
  starts. Which child process types each run was not broken down.
* Of Melon's memory, `melon.exe` itself is about 2.5 MB private and 16 MB working set; the
  rest is Gecko.

## Melon-only timings (`melon --bench`)

Melon's built-in benchmark mode drives the real browser through a fixed script with the same
pages and writes a JSON report: navigation (navigate to load stop), opening tabs, tab
switching (Melon's own work, and the round trip until Gecko has refreshed with the new tab),
session restore (8 tabs, only the active one loads) and shutdown. Firefox has no external
equivalent for these, so they are not compared.

Median of 3 runs (same summary file):

| Measurement | Result |
|---|---|
| Navigation in one tab (navigate to load stop, local pages) | 39.7 ms |
| Open a tab and load a page | 71.4 ms |
| Tab switch, Melon's own work | 1.6 ms |
| Tab switch, until Gecko has refreshed with the new tab | 5.6 ms |
| Session restore of 8 tabs (UI) | 6.8 ms |
| Session restore, active tab loaded | 194 ms |
| Shutdown (engine exit) | 192 ms |
| Memory, 1 tab (sampled inside) | 281 MB private |
| Memory, 8 tabs loaded | 1,177 MB private |
| Memory, 8 tabs restored, 1 loaded | 605 MB private |

The 8-tab figure here is higher than in the comparison above because this script first
navigates one tab through all 8 pages, and Gecko keeps recent pages of that tab in its
back-forward cache. Restoring a session loads only the active tab, which is why restored tabs
cost about half.

## Reproducing

```powershell
cargo build --release
cargo bench --bench core
.\scripts\bench.ps1 -Runs 5 -DetailRuns 3
```

`bench.ps1` opens and closes browser windows for a few minutes; leave the machine idle while
it runs. Results go to `target\bench\<timestamp>\summary.json`.
