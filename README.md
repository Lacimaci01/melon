# Melon

A fast, minimal web browser for Windows 10 and 11 (x64). The user interface, browser logic and
storage are native Rust and Win32. Pages are rendered by **Gecko**, Mozilla's engine, running
as a separate process tree. No Chromium, Blink, CEF, Electron or WebKit.

* Dark and light themes (or follow Windows, or switch by time of day), an accent color, no
  animations, native controls.
* `melon.exe` is about 2.5 MB and uses about 2.5 MB of private memory itself; the rest is
  Gecko's (see [Performance](docs/PERFORMANCE.md)).
* Gecko's security stays intact: TLS validation, certificate error pages, HSTS, HTTPS-First,
  Fission site isolation and the content sandbox all run at Gecko's defaults. Nothing is
  bypassed, and a certificate error cannot be clicked through: Gecko's error page offers
  **Go Back** and **View Certificate**, never "Accept the Risk and Continue".

## Status

Version 0.1.0, a working browser built and tested on Windows 11. What was tested by hand in the
running browser: page loading and rendering, tabs and their shortcuts, the address bar with
suggestions, search engine switching (persisted), HTTPS upgrade of typed addresses, session
save and **Restore Previous Session**, history, bookmarks, downloads, the settings page with
custom search engines, private windows (not recorded in history), find in page, zoom,
the context menu, engine crash recovery ("Restart engine"), and clean shutdown. Also:
certificate error pages (expired and self-signed certificates: blocked, Go Back and View
Certificate work), the "Server Not Found" page, a PDF in pdf.js, F11 full screen and
maximize, several addresses handed over at once by second `melon.exe` instances, and the
packaged build started from its own folder.

Unit tests (`cargo test`) cover the non-UI code. Development uses Mozilla's official ESR
runtime; distributing Melon needs an unbranded Gecko build (see [Building](docs/BUILDING.md)).

## Features

* **Toolbar**: back, forward, reload/stop, address bar, search engine selector next to it,
  bookmark star, menu. The new tab button (**+**) sits in the tab strip, right after the last
  tab.
* **Start page**: every new tab shows the Melon logo and a search field in the middle of the
  page. The cursor starts there: type a search (with the selected engine) or an address, with
  the same suggestions as the address bar. Ctrl+L still goes to the address bar.
* **Search engines**: Google, Bing, DuckDuckGo, Brave, Ecosia, Startpage, plus custom engines
  (`{searchTerms}` URL template). The choice persists. Type `? query` to force a search.
* **Address bar**: URL vs. search detection with the full IANA TLD list, IDN, Windows paths
  (`C:\file.html`), `localhost` and IP addresses; Ctrl+Enter completes `.com`, Alt+Enter opens
  in a new tab. Suggestions from bookmarks and history.
* **Tabs**: drag to reorder, middle click closes, background tabs load only when shown,
  Ctrl+Shift+T reopens closed tabs.
* **Session restore**: the session is saved continuously but restored only when you click
  **Restore Previous Session** on the start page. A damaged session is discarded, never a
  crash.
* **Appearance** (Settings): Light (white page, light grey surfaces, dark text), Dark, System
  (follows the Windows app mode and switches when it changes) or Automatic (light and dark
  times, in 30-minute steps). Eight accent colors for focus rings, checked boxes, primary
  buttons, the load bar and the check boxes, radio buttons and sliders inside web pages. Pages
  get the theme through `prefers-color-scheme`.
* **`melon://` pages**, drawn natively:

  | Address | Page |
  |---|---|
  | `melon://home` | Start page |
  | `melon://settings` | Settings |
  | `melon://history` | Browsing history |
  | `melon://downloads` | Downloads |
  | `melon://bookmarks` | Bookmarks |
  | `melon://diagnostics` | Version, memory, startup times, engine, system and settings, with **Copy report** |
  | `melon://about` | Version information and links to the [GitHub repository](https://github.com/Lacimaci01/melon) |
  | `melon://flags` | Experimental features: Gecko preferences with Default / On / Off |
  | `melon://processes` | Process manager (Shift+Esc): every process with memory and CPU, and **End process** for web content |

  The older `melon:history` form still works. Clear browsing data from settings.
* **Private browsing**: Ctrl+Shift+P opens a private window (separate cookies and storage;
  nothing written to history or the session).
* **PDF** through Gecko's built-in pdf.js.
* Storage is one SQLite database in `%LOCALAPPDATA%\Melon` (WAL mode, migrations, integrity
  check at startup; a corrupt database is set aside and replaced, never a crash).

## Keyboard shortcuts

| Keys | Action |
|---|---|
| Ctrl+T / Ctrl+W (Ctrl+F4) | New tab / close tab |
| Ctrl+Tab, Ctrl+PgDn / Ctrl+Shift+Tab, Ctrl+PgUp | Next / previous tab |
| Ctrl+1 ... Ctrl+8 / Ctrl+9 | Tab 1-8 / last tab |
| Ctrl+Shift+T | Reopen closed tab |
| Ctrl+L, Alt+D, F6 | Address bar |
| Ctrl+K, Ctrl+E | Search in the address bar |
| F5, Ctrl+R / Ctrl+F5, Shift+F5, Ctrl+Shift+R | Reload / reload bypassing the cache |
| Alt+Left / Alt+Right | Back / forward |
| Esc | Stop loading |
| Ctrl+D | Bookmark the page |
| Ctrl+H / Ctrl+Shift+O / Ctrl+J | History / bookmarks / downloads |
| Shift+Esc | Processes (melon://processes) |
| Ctrl+Shift+P | Private window |
| Ctrl+F, F3 | Find in page, next match |
| Ctrl+Plus / Ctrl+Minus / Ctrl+0 | Zoom in / out / reset |
| Ctrl+U | View source |
| F11 | Full screen |
| Alt, F10, Alt+F | Menu |

## Known gaps

* **Safe Browsing is off.** Google Safe Browsing needs an API key issued to the product;
  Mozilla's key belongs to Firefox.
* **Permission prompts**: there is no permission UI yet. Camera and microphone requests are
  denied. Other permission requests (location, notifications) were not tested and are not
  granted by Melon.
* **Printing** is not available yet (Ctrl+P shows a notice).
* **One normal window**: Ctrl+N opens a tab in the existing window. Private windows can be
  several.
* **No add-ons, password manager or form autofill** (these live in Firefox's front end,
  which the engine host does not load).
* `:visited` link styling is off: history is stored by Melon, not by Gecko's Places.
* The DOM full-screen API (for example a video player's full-screen button) is not handled
  by the engine host yet. F11 full screen works.
* Gecko's error pages are Firefox's own: their "Learn more" links open Mozilla's Firefox
  support site.
* A script on the page being left can still replace an address you typed before the new page
  arrives (seen once, with neverssl.com redirecting itself). Gecko lets the current page's
  navigation win here; Melon only guards against Gecko's own HTTPS-First fallback doing the
  same (see [Architecture](docs/ARCHITECTURE.md)).

## Documentation

* [Building, testing, packaging](docs/BUILDING.md)
* [Architecture and Gecko integration](docs/ARCHITECTURE.md)
* [Engine protocol (IPC)](docs/IPC.md)
* [Performance and benchmarks](docs/PERFORMANCE.md)

## Repository layout

```
src/        Rust: app (window, input, events, appearance, melon:// page data), browser (tabs,
            history, session, engine IPC), search, storage (SQLite), ui (GDI drawing, pages,
            theme palettes), platform (Win32)
engine/     the Gecko engine host: application.ini, chrome, modules, default preferences
benches/    microbenchmarks (core.rs) and local test pages for scripts/bench.ps1
scripts/    setup-runtime.ps1, bench.ps1, package.ps1, gen_tlds.py, make_icon.py
docs/       documentation
res/        application manifest, logo.png (the logo) and melon.ico (made from it)
```
