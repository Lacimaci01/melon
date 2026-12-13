# Building Melon

Melon runs on Windows 10 and 11, x64 only.

## Prerequisites

* **Rust**, stable 1.85 or newer, with the MSVC toolchain (`x86_64-pc-windows-msvc`), from
  [rustup.rs](https://rustup.rs).
* **Visual Studio Build Tools** with the "Desktop development with C++" workload (MSVC
  linker, Windows SDK). The bundled SQLite in `rusqlite` is compiled with it.
* **Windows PowerShell 5.1** (part of Windows) for the scripts in `scripts\`.
* About 400 MB of disk for the Gecko runtime and 1 GB for `target\`.

If `cargo` is not found after installing rustup, add it to the current shell:

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
```

## 1. Gecko runtime (development)

```powershell
.\scripts\setup-runtime.ps1
```

This script:

1. Downloads the official Mozilla Firefox ESR installer (default `153.9.0esr`, change it with
   `-Version`) from `archive.mozilla.org`.
2. Checks it against Mozilla's published `SHA256SUMS` and stops on a mismatch.
3. Extracts it into `runtime\gecko` (no installation, nothing in the registry).
4. Copies the engine host's AutoConfig bootstrap (`engine\bootstrap\autoconfig`) into the
   runtime. It does nothing unless the running Gecko application is the Melon engine host, so
   the runtime still starts as plain Firefox.

`runtime\` is in `.gitignore`. Official Mozilla builds carry Firefox branding: use them for
local development only, and do not redistribute them (see "Release builds" below).

## 2. Build and run

```powershell
cargo build --release
.\target\release\melon.exe
```

`melon.exe` finds `runtime\gecko` and `engine\` by walking up from its own folder, so the
development tree works without configuration. Command line:

```
melon [--private] [url ...]
```

A second `melon` started while one is running hands its URLs to the running instance (new
tabs in its window) and exits.

### Icon

`build.rs` embeds `res/melon.ico` as icon resource 1 of `melon.exe` (Explorer, the taskbar
and the start page logo all use it). The icon is made from `res/logo.png`; after changing the
logo, regenerate it (Python 3, standard library only):

```powershell
python scripts\make_icon.py
```

### Environment variables

| Variable | Effect |
|---|---|
| `MELON_DATA_DIR` | Data folder (default `%LOCALAPPDATA%\Melon`): `melon.sqlite` and `engine-profile\`. Use a scratch folder for testing. |
| `MELON_GECKO_DIR` | Folder containing `firefox.exe` (overrides the search). |
| `MELON_ENGINE_DIR` | Folder containing `application.ini` of the engine host (overrides the search). |
| `MELON_ENGINE_LOG=1` | Engine host log: `melon-engine.log` in the engine profile. |
| `MELON_UI_LOG=<file>` | Trace of UI decisions and engine events, for debugging. |

During engine development, Gecko caches compiled chrome modules. After changing
`engine\modules\*.mjs`, delete `<data dir>\engine-profile\startupCache` before the next run.

## 3. Tests

```powershell
cargo test
```

Unit tests cover the address bar resolver, search engines, storage and migrations, session
parsing (including corrupt input), tabs, history, bookmarks, downloads, the IPC framing and
parsing, the engine handshake against a fake engine, and command-line parsing. They need no
Gecko runtime. The UI and the engine integration were tested by hand in the running browser
(see the README's status section).

## 4. Benchmarks

```powershell
cargo bench --bench core                         # microbenchmarks
cargo bench --bench core -- --save base.json     # save a baseline
cargo bench --bench core -- --baseline base.json # compare; exit 1 if >25% slower
.\scripts\bench.ps1 -Runs 5                      # Melon vs. stock Firefox ESR
```

See [PERFORMANCE.md](PERFORMANCE.md) for what is measured and the latest results.

## 5. Release builds

```powershell
.\scripts\package.ps1 -GeckoDir <path to an unbranded Gecko runtime>
```

builds `melon.exe` in release mode (`lto = "fat"`, `codegen-units = 1`, `panic = "abort"`,
stripped) and assembles `dist\melon-<version>-win64\`:

```
melon.exe
engine\            engine host (application.ini, chrome, modules, defaults)
runtime\gecko\     the Gecko runtime given with -GeckoDir, plus the AutoConfig bootstrap
README.md, docs\
```

and a zip of that folder. `melon.exe` finds `engine\` and `runtime\gecko\` next to itself, so
the folder runs from wherever it is unpacked (tested: a package made from the official runtime
with `-AllowOfficialBranding`, 343 MB unpacked and 131 MB zipped, started from its own folder
with a fresh data folder, loaded pages and certificate error pages, and exited cleanly). When
the engine files of a newer version replace older ones, Melon clears the engine's compiled
module cache at the next start.

### The Gecko runtime for distribution

Mozilla's official builds may not be redistributed under their branding (Mozilla trademark
policy). A distributed Melon must ship a Gecko runtime built from source with unofficial
branding:

1. Set up a Mozilla build environment (MozillaBuild, about 40 GB of disk; see Firefox's
   "Building Firefox on Windows" documentation).
2. Check out the ESR branch matching `engine\application.ini` (`MinVersion`/`MaxVersion`).
3. Build with a `mozconfig` containing at least:
   ```
   ac_add_options --enable-release
   ac_add_options --with-branding=browser/branding/unofficial
   ac_add_options --disable-crashreporter
   ac_add_options --disable-updater
   ac_add_options --disable-maintenance-service
   ac_add_options --disable-default-browser-agent
   ```
4. `./mach build && ./mach package`, then unpack the produced zip and pass its `firefox`
   folder as `-GeckoDir`.

`package.ps1` checks that the runtime's Gecko major version matches the range in
`engine\application.ini`. It refuses an official Mozilla runtime (a `firefox.exe` with a
valid Authenticode signature from Mozilla Corporation) unless you pass
`-AllowOfficialBranding` for a package you will only use yourself.

This build was not run as part of this project: the time and disk it needs were out of scope.
The development route (official runtime + `-app`) is what was tested.
