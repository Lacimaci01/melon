# Melon: Gecko integration feasibility and architecture

Status: Phase 1 report, written 2026-12-12, and implemented as described. Implementation
notes are marked "Implemented:". The protocol is specified in [IPC.md](IPC.md). The claims
about Gecko in sections 1 to 4.3 were checked against current `mozilla-firefox/firefox` `main`
sources (the official Firefox repository); the file paths are listed so anyone can re-check
them. Section 4.4 records behaviour observed in the ESR 153 runtime while implementing.

## 1. Summary

* **Mozilla offers no supported way to embed Gecko in a desktop app on Windows.** Its only
  supported embedding API is GeckoView, and GeckoView is Android-only (Java/Kotlin).
* **Gecko cannot live inside a process whose event loop Rust owns.** The old in-process
  embedding entry points are gone. The process must enter `XRE_main`, and from then on Gecko
  runs the main thread.
* **The supported way to build your own product on Gecko is a Gecko application**, the
  XUL-application model that Firefox and Thunderbird use. The application's code runs inside
  Gecko as privileged ("chrome") JavaScript or as compiled-in XPCOM components.
* **Melon therefore runs as two processes.**
  * `melon.exe` is written in Rust. It owns the window, the UI, all storage, all logic and
    all policy.
  * The **Gecko engine host** is a minimal Gecko application that does only web rendering.
  * Rust controls the engine host over a small authenticated IPC channel.
  * The engine host's rendering window becomes a **child window** of the Rust window.
    WebView2 hosts its out-of-process browser on Windows the same way.
* **No Gecko compile is needed for development.** The engine host runs on Mozilla's official
  Gecko runtime binaries through the `-app` launcher switch, which the source still supports.
  Its single startup hook is AutoConfig, a supported enterprise feature.
* **Release builds must use an unbranded Gecko runtime built from source** (see 6.1). The
  engine host is written so that switching to that build changes only a ~30-line bootstrap
  shim.

## 2. What Gecko actually offers (verified)

| Question | Finding | Source |
|---|---|---|
| Desktop embedding API? | None. Firefox source docs list GeckoView under `mobile/android` only. | source.firefox.dev/docs, mozilla.github.io/geckoview |
| Can Rust keep its own message loop and call into libxul? | No. `XRE_InitEmbedding2` is gone; only comments mention it. `Bootstrap` exposes `XRE_main`, `XRE_InitChildProcess`, `XRE_XPCShellMain` and similar, and nothing that leaves the caller in charge of the event loop. | `toolkit/xre/Bootstrap.h`, `xpcom/build/nsXULAppAPI.h` |
| Can `firefox.exe` run a different Gecko application? | Yes. `do_main()` handles `-app <application.ini>` as the first argument and sets `XUL_APP_FILE`. There is no build-flag or release-channel guard. | `browser/app/nsBrowserApp.cpp` (lines ~204-222) |
| Can a `chrome.manifest` register JS XPCOM components (e.g. a command-line handler)? | **No.** The parser accepts only `manifest`, `category`, `content`, `locale`, `skin`, `override` and `resource`. The `component` and `contract` directives are gone. | `xpcom/components/ManifestParser.cpp` (`kParsingTable`) |
| Does toolkit open a default chrome window by itself? | No. `nsCommandLine::Run()` only enumerates `command-line-handler` category entries. A `-app` application needs its own startup hook. | `toolkit/components/commandlines/nsCommandLine.cpp` |
| Is there a supported privileged startup hook in prebuilt binaries? | Yes: **AutoConfig**. `general.config.filename` names a `.cfg` file read from the **GRE (installation) directory**. The sandbox is on by default on release/beta, but `general.config.sandbox_enabled` in the installation's default prefs can turn it off. Users cannot change either from their profile. | `extensions/pref/autoconfig/src/nsReadConfig.cpp` |
| Can chrome be registered at runtime? | Yes. `amIAddonManagerStartup.registerChrome(manifestURI, entries)` and `nsIComponentRegistrar.autoRegister(nsIFile)` (manifest files). | `toolkit/mozapps/extensions/amIAddonManagerStartup.idl`, `xpcom/components/nsIComponentRegistrar.idl` |
| Can the engine find its native HWND? | Yes. `nsIBaseWindow.nativeHandle` returns the window handle as a `0x…` hex string. | `widget/nsIBaseWindow.idl` |
| Does focus still work after reparenting the Gecko window into a foreign window? | Yes, if activation is forwarded. `nsWindow::GetTopLevelForFocus` stops at the nearest Gecko `TopLevel` window, so focus is dispatched to the reparented Gecko window. `WM_ACTIVATE` sets `sJustGotActivate`, and `WM_SETFOCUS` then calls `WindowActivated()`. A `WS_CHILD` window never receives `WM_ACTIVATE`, so the Rust host forwards it. | `widget/windows/nsWindow.cpp` |
| Which browser pieces live in toolkit, available without Firefox's `browser/` front end? | `<browser>` custom element, `E10SUtils`, `ActorManagerParent` (registers toolkit actors when imported), `Downloads.sys.mjs`, `NetErrorChild/Parent` (certificate error pages), pdf.js. | `toolkit/content/widgets/browser-custom-element.mjs`, `toolkit/modules/*`, `toolkit/components/downloads`, `toolkit/actors`, `toolkit/components/pdfjs` |

## 3. Options considered

1. **In-process embedding through internal C++ classes** (`nsWebBrowser`, `nsIWidget::Create`
   with a native parent). Rejected.
   * These are internal APIs with no stability guarantee.
   * It needs a full libxul build, and Gecko must still own the main thread.
   * It would amount to inventing an embedding API.
2. **Remote-controlling Firefox through WebDriver BiDi or Marionette.** Rejected.
   * The W3C WebDriver spec sets the *webdriver-active* flag under remote control, which
     makes `navigator.webdriver === true`.
   * Sites use that flag for bot detection, and some sign-in flows refuse such browsers.
   * Remote control also applies its own "recommended preferences" to the browser.
3. **A Firefox fork** (rebranded `browser/` front end). Rejected.
   * The UI would be HTML and JavaScript, not Rust.
4. **A custom Gecko application running out of process, driven by Rust.** Chosen.
   * Rust owns the UI and logic.
   * Gecko renders pages in its own process tree.
   * Fission, the content sandbox and NSS keep working exactly as in Firefox.

The chosen option has two ways to start the engine host:

* **(a) Official Gecko runtime + `-app` + AutoConfig hook.** No compile, minutes to set up.
  Used for development now.
* **(b) Compile mozilla-central with `--enable-project=melon`**, a `components.conf`
  command-line handler and unbranded branding. This is the proper route for distributed
  release builds. It needs about 40 GB of disk, MozillaBuild and a multi-hour first build.

Both run the same engine host code. Only `engine/bootstrap/` differs.

## 4. Architecture

```
┌──────────────────────────── melon.exe (Rust) ────────────────────────────┐
│ UI thread (Win32 message loop, no polling)                               │
│   ui/      toolbar · address bar (native EDIT) · search selector popup   │
│            tab strip · menu · start page (logo, search, Restore)         │
│            library pages: history · bookmarks · downloads · settings     │
│   browser/ tabs · navigation · session · history · bookmarks · downloads │
│   search/  engines · resolver (URL vs. query, HTTPS preference, encoding)│
│   storage/ SQLite (WAL, migrations, transactions)                        │
│   platform/windows.rs  window, DPI, child-window host, focus forwarding  │
│ IPC reader thread → PostMessage(WM_APP) → UI thread                      │
└───────────────▲──────────────────────────────────────────────────────────┘
                │ 127.0.0.1 TCP, length-prefixed JSON frames,
                │ one-time 256-bit token, listener closed after handshake
┌───────────────┴──────── Gecko engine host (firefox.exe -app engine) ─────┐
│ engine/bootstrap  AutoConfig shim (dev) │ components.conf CLH (release)  │
│ engine/chrome     engine.xhtml: one remote <browser> per live tab,       │
│                   no visible chrome; native HWND reparented into Melon   │
│ engine.mjs        IPC client, tab/browser lifecycle, progress listeners, │
│                   favicons, downloads, popups → "open tab" requests      │
│ Gecko: Fission content processes, GPU process, NSS/TLS, pdf.js           │
└──────────────────────────────────────────────────────────────────────────┘
```

### 4.1 Responsibilities

* **Rust decides; Gecko renders.**
  * Rust owns the tab list, order, active tab, session, history, bookmarks, settings and
    search resolution.
  * The engine host receives only concrete commands, such as
    `create {tab, url}`, `navigate {tab, url}`, `select {tab}` and `close {tab}`.
  * It reports events back: `location`, `title`, `state`, `favicon`, `download`,
    `open_tab`, `shortcut`.
  * The engine host never evaluates code it receives over IPC.
* **Window integration.**
  1. The engine creates one chrome window with no decorations.
  2. It reports that window's HWND (`nsIBaseWindow.nativeHandle`).
  3. Rust restyles it as `WS_CHILD`, calls `SetParent` to place it in the content host, and
     resizes it with `SWP_ASYNCWINDOWPOS` so a busy engine cannot block the UI thread.
* **Focus.**
  * Rust forwards `WM_ACTIVATE` to the Gecko window when its frame activates, and when the
    user clicks into page content.
  * Implemented: a click into the Gecko child reaches Melon as `WM_PARENTNOTIFY`; Melon
    checks with `ChildWindowFromPointEx` that the click hit the Gecko window (not one of its
    own page controls) before activating Gecko. Gecko activates a window it opens; when
    activation lands on that (now child) window, Melon takes it back with `SetActiveWindow`.
  * When focus moves to Rust controls, Rust forwards `WA_INACTIVE`.
* **Shortcuts while a page has focus.** The engine declares reserved `<key>` elements, which
  pages cannot override. Each one is forwarded to Rust as a `shortcut` event.
* **Lazy tabs.** A `<browser>` element (and its content process share) exists only for tabs
  that have been shown at least once. Restored and background-opened tabs cost a row in a Rust
  `Vec` until the user selects them. Inactive browsers set `docShellIsActive=false` and
  `renderLayers=false`, so Gecko throttles their timers and stops painting them.
* **Native pages.** These pages are drawn by Rust and need no engine:
  * the new-tab/start page: the logo, a search field (a native EDIT control on the page
    window, which takes the focus in a new tab) and the **Restore Previous Session** button,
  * `melon://history`, `melon://bookmarks`, `melon://downloads`, `melon://settings`,
    `melon://about`, `melon://diagnostics`, `melon://flags` and `melon://processes`
    (`melon://home` is the start page; the older `melon:name` form still parses).

  While one of them is active, the Gecko window is hidden.
* **Theme.** The UI colors are one `Palette` (`src/ui/theme.rs`): dark, light, and an accent
  that colors focus rings, checked boxes, primary buttons and the load bar. Graphite, the
  default accent, keeps the original neutral greys. `src/app/appearance.rs` resolves the mode
  (System reads `AppsUseLightTheme` and reacts to `WM_SETTINGCHANGE` "ImmersiveColorSet";
  Automatic arms a timer for the next switch, at most an hour ahead, and re-checks on
  `WM_TIMECHANGE`), swaps the palette, recreates the EDIT background brush, sets the DWM frame
  attributes and repaints. The engine gets the same choice as preferences (`set_prefs`, and in
  user.js at start): `layout.css.prefers-color-scheme.content-override` for pages,
  `ui.systemUsesDarkTheme` for its own widgets (the `<select>` dropdown) and, for a colored
  accent, `widget.non-native-theme.use-theme-accent` plus `ui.accentcolor`. Without the first
  of these two, page form controls keep Gecko's stand-in blue (#0060df) whatever
  `ui.accentcolor` says (tested).
* **melon://flags** sets Gecko preferences from a fixed list in `src/config.rs` (each exists in
  the shipped runtime). A choice is stored as `flag.<id>` in SQLite, written to user.js at
  every engine start and sent with `set_prefs`; "Default" clears the user value. The page
  shows the value the engine reports (`get_prefs`). The engine refuses names outside its own
  list (`MELON_PREFS` in `Engine.sys.mjs`).
* **melon://processes** asks the engine for `ChromeUtils.requestProcInfo()` every 2 seconds
  while the page is shown. Tabs are matched to processes the way Firefox's about:processes
  does it (a `<browser>`'s `outerWindowID`). CPU percent is the CPU time delta over the wall
  time delta, divided by the logical processor count (share of the whole machine, as in Task
  Manager). **End process** is offered only for web content processes, and the engine checks
  the type again before `nsIProcessToolsService.kill`. Their tabs then show Melon's crashed
  page.

### 4.2 Security

* TLS validation, certificate error pages, HSTS, mixed-content blocking, Fission site
  isolation and the content sandbox all stay Gecko's, at their defaults. Nothing is bypassed.
* Certificate errors cannot be overridden: `security.certerror.hideAddException` removes
  Gecko's "Accept the Risk and Continue" button and `security.certerrors.permanentOverride`
  is off. This is stricter than Firefox, on purpose.
* HTTPS-First (`dom.security.https_first`) is enabled. Typed scheme-less domains resolve to
  `https://`. Only loopback and private hosts default to `http://`.
* The IPC channel accepts exactly one connection. It requires the one-time token and closes
  the listener after the handshake. The token is removed from the engine's environment before
  any content process starts.
* Downloads go to the user's Downloads folder through Gecko's download manager, with Windows
  Mark-of-the-Web attribution, which Gecko applies. Nothing is opened automatically.
* SQLite data lives in `%LOCALAPPDATA%\Melon`, the per-user profile ACL. Private windows never
  write history or session data.

### 4.3 Performance strategy

* **Startup.**
  * The engine process is spawned first, before the window is created.
  * The Rust window paints immediately with native GDI and no GPU initialization.
  * SQLite opens in WAL mode.
  * The session is read only when the user asks to restore it.
* **Idle CPU.**
  * No timers run except one-shot debounce timers, armed only while there is unsaved state.
  * No polling. The IPC reader blocks on the socket.
* **Memory.**
  * Rust state is a few `Vec`s and strings.
  * Tabs that have never been shown have no `<browser>` element.
  * Closing a tab destroys its browser, which lets Gecko release its process when that is the
    last tab for the site.
  * The `-app` runtime loads toolkit only. None of Firefox's front-end services run:
    telemetry upload, Normandy, Pocket, new-tab feeds, updates.
* **Rendering.** WebRender and the GPU process stay at Gecko's defaults. The UI repaints
  dirty regions only.

### 4.4 Engine host details found during implementation

Gecko's toolkit pages and services assume parts of Firefox's front end. What the engine host
supplies, all verified in the running browser:

* **Localization.** In an `-app` application Gecko registers only toolkit's Fluent files, but
  its network and certificate error pages also list `branding/brand.ftl`; without it they
  show no text at all. The engine registers `engine/localization/{locale}/` as an extra
  `L10nFileSource` (as Gecko's language packs do) with `brand.ftl` naming Melon.
* **Content sandbox.** Content processes load the engine's page actor and its localization.
  Melon writes `security.sandbox.content.read_path_whitelist` into the engine profile at every
  start, granting read access to exactly the engine host's directory.
* **Error page hooks.** "Go Back" on an error page with no previous page imports Firefox's
  `resource:///modules/HomePage.sys.mjs`; the engine provides one that answers `about:blank`.
  "View Certificate" calls the chrome window's `switchToTabHavingURI`; the engine opens the
  certificate viewer in a new Melon tab. Error pages also read a few Firefox prefs
  (`security.certerrors.mitm.priming.enabled`, `app.support.baseURL`) and fail without them.
* **Startup crash tracking.** Gecko treats every start as a crash until the application calls
  `Services.startup.trackStartupCrashEnd()`, and a start after a "crash" discards the startup
  cache. The engine calls it 30 s after startup and at quit, as Firefox does. Automatic safe
  mode stays off (`toolkit.startup.max_resumed_crashes` = -1).
* **Startup cache and updates.** Gecko reuses its compiled copies of the engine modules for as
  long as `application.ini`'s Version and BuildID are unchanged, even when the files changed.
  Melon records the engine files (path, size, modification time) in the engine profile and
  removes `startupCache` when they differ, so an updated engine never runs stale code.
* **Page popups.** Gecko builds the popups a page opens in the engine's chrome document: the
  `<select>` dropdown (`#ContentSelectDropdown`) and the date/time picker panel. Their look
  comes from toolkit's theme, `chrome://global/skin/global.css`, which Firefox's
  `browser.xhtml` loads first. Without it the dropdown had no background, showed every option
  twice and ignored clicks. `engine.xhtml` loads it ahead of `engine.css` (tested with real
  mouse and keyboard input: the dropdown draws, follows the pointer and selects; the date
  picker draws and sets the value).
* **HTTPS-First fallback.** When a new navigation cancels a pending HTTPS-First attempt for an
  `http://` address, Gecko 153 still starts the `http://` fallback, which replaces the new
  navigation. The engine remembers which plain-http loads a navigation replaced. A top-level
  load whose original URL (before redirects) is one of them is that stale fallback, and the
  engine starts the user's navigation again (at most twice; tested over IPC with fresh
  profiles: 5 of 5 lost the navigation before, 5 of 5 kept it after).

## 5. Repository layout

The layout is adapted from the suggested structure. `engine-bridge/` became `engine/`
because route (a) needs no C++. Route (b) adds `engine/gecko-project/` with a `moz.build` and
`components.conf`, not CMake: Gecko builds only with `mach`.

```
Cargo.toml
src/            Rust application (modules as listed in 4)
engine/         Gecko engine host application (application.ini, chrome/, defaults/, bootstrap/)
scripts/        runtime setup, packaging
docs/           this file, BUILDING.md, PERFORMANCE.md
benches/        performance benchmarks
```

## 6. Constraints and risks

1. **Trademark and redistribution.** Mozilla's official binaries carry Firefox branding.
   * They are fine for local development; they are never committed or redistributed here.
   * A distributed release must ship a Gecko runtime built from source with unofficial
     branding, as in 3(b).
   * The packaging script documents that path.
2. **Version coupling.** The engine host uses chrome-privileged toolkit JavaScript APIs, which
   can change between Gecko versions.
   * The runtime is pinned to **ESR** (currently 153.x), which receives about a year of
     security fixes with stable internals.
   * `application.ini` declares the supported `MinVersion`/`MaxVersion`.
3. **Cross-process child window.** A child window from another process shares input state with
   its parent, so a hung engine can delay input to the frame.
   * Mitigations: asynchronous window positioning, `SendMessageTimeout` for any synchronous
     call, and engine-exit detection with an automatic restart prompt.
4. **AutoConfig.** It is a documented enterprise feature, used here only as the development
   bootstrap. Route (b) removes it.
5. **Safe Browsing.** Google Safe Browsing needs an API key issued to the product. Mozilla's key
   belongs to Firefox. Safe Browsing stays off until a Melon key is configured. This is listed
   as a known gap, not hidden.
6. **`:visited` link styling.** Gecko's Places history is disabled to avoid writing a second
   history database, since Rust's SQLite is the source of truth. As a result, `:visited` styling
   is not applied.

## 7. Development machine status (at the start)

Windows 11 x64, i5-11400F (6C/12T), 16 GB RAM, 1.1 TB free.

| Component | State |
|---|---|
| Visual Studio 2026 Community | installed, **without** the C++ workload |
| MSVC C++ tools, Windows SDK | missing (required by the Rust MSVC target and by bundled SQLite) |
| Rust (rustup, stable) | missing |
| Gecko runtime | missing (no Firefox on the machine) |
