# Melon engine protocol

`melon.exe` (Rust) controls the Gecko engine host (`firefox.exe -app engine\application.ini`)
over one loopback TCP connection. This page describes that connection as implemented in
`src/browser/engine.rs`, `src/browser/engine_process.rs` and `engine/modules/Engine.sys.mjs`.
Protocol version: **1** (`PROTOCOL_VERSION`).

## Connection and handshake

1. Melon binds a listener on `127.0.0.1`, port 0 (an ephemeral port), and makes a one-time
   256-bit token from the OS random generator.
2. Melon starts the engine suspended, assigns it to a job object with
   `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` (the whole engine tree dies with Melon), then resumes
   it. The port and token are passed in the engine's environment only:
   `MELON_IPC_PORT`, `MELON_IPC_TOKEN`.
3. The engine reads both variables, then **clears them** before any content process starts
   (content processes inherit the engine's environment).
4. The engine connects and sends `hello` as its first frame. Melon accepts exactly one
   connection and closes the listener after it, whether or not the hello is valid.
5. Melon checks the token in constant time and the protocol version. A wrong token, a wrong
   version, no connection within 45 s or no hello within 10 s closes the connection (the
   engine then quits, see below) and Melon reports that the engine could not start.

If the connection drops later, the engine quits (`eForceQuit`): an engine without its UI
process never lingers. Melon shows "The Gecko engine stopped unexpectedly" with a
**Restart engine** button; tabs keep their URLs and reload on restart.

## Framing

Every message in both directions is one frame:

```
[u32 little-endian payload length][payload: UTF-8 JSON object]
```

* Frames over 16 MiB (`MAX_FRAME`) end the connection.
* The payload must be a JSON object with a string field `t` (the message type).
* Melon parses every event defensively: unknown types are dropped; strings are length-bounded
  (URLs 2 MiB, most text 10 KiB, titles 1 KiB); ids must be positive integers below 2^53;
  favicons must be 1-64 px square with exactly `size*size*4` bytes.
* The engine ignores unknown commands and commands for tabs or windows it does not have. It
  never evaluates code received over IPC.

A reader thread in Melon decodes frames and queues events for the UI thread, posting one
window message when the queue goes from empty to non-empty. A writer thread sends commands,
so the UI thread never blocks on the socket.

## Ids

* **Window ids** (`window`) are chosen by Melon. Window 1 is the engine window created at
  engine startup; others are created with `open_window`. A missing `window` means 1.
* **Tab ids** (`id`) are chosen by Melon (`create`), or by the engine for tabs that pages
  open (`tab_opened`). Both sides keep them unique per engine run.
* **Download ids** (`did`) are chosen by the engine.

## Commands (Melon to engine)

| `t` | Fields | Effect |
|---|---|---|
| `create` | `id`, `window`, `url`?, `schemeless` | Creates the tab's `<browser>` in that window; loads `url` if given. |
| `navigate` | `id`, `url`, `schemeless` | Loads a URL. `schemeless`: the user typed no scheme (HTTPS-First may fall back to `http`). |
| `select` | `window`, `id`? | Shows that tab in the window (`null`: none, e.g. a native Melon page is showing). |
| `close` | `id`, `force` | Closes the tab. Without `force`, `beforeunload` may ask the user (`close_request`/`close_canceled`). |
| `back`, `forward`, `stop`, `focus` | `id` | History navigation, stop loading, focus page content. |
| `reload` | `id`, `bypass_cache` | Reload, optionally bypassing the cache. |
| `zoom` | `id`, `level` | Full zoom, clamped to 0.3-5. |
| `edit` | `id`, `cmd` | `cut`, `copy`, `paste`, `select_all`, `undo`, `redo`. |
| `find` | `id`, `text`, `action` | Find in page: `find`, `next`, `prev`, `close`. |
| `download_action` | `did`, `action` | `cancel`, `pause`, `resume`, `retry`, `open`, `show`, `remove`. |
| `open_window` | `window`, `private` | Opens another engine window (private windows use a private browsing context). |
| `close_window` | `window` | Destroys that window's tabs and closes it (never window 1). |
| `clear_data` | `cookies`, `cache` | Clears Gecko-side cookies and site storage and/or caches; answered by `data_cleared`. |
| `ping` | `window`, `seq` | Answered by `pong` after the window's next animation frame (benchmarks). |
| `set_prefs` | `prefs`, `clear` | Sets preferences (`prefs`: name to boolean, integer or short string) and resets the names in `clear` to their defaults. Only the names in the engine's `MELON_PREFS` list are accepted: the theme and accent prefs and those of melon://flags. Also updates the engine window's `melon-theme` attribute. |
| `get_prefs` | `names` | Answered by `prefs`. |
| `proc_info` | | Answered by `proc_info` with Gecko's processes (melon://processes). |
| `kill_process` | `pid` | Ends a web content process (types `web`, `webIsolated`, `webServiceWorker`, `withCoopCoep`, `file`; anything else is refused), then sends a fresh `proc_info`. |
| `shutdown` | | Quits the engine. |

## Events (engine to Melon)

| `t` | Fields | Meaning |
|---|---|---|
| `hello` | `token`, `protocol`, `gecko`, `pid`, `window`, `hwnd` | First frame. `hwnd` is the engine window's handle as a `0x…` hex string. |
| `window_ready` | `window`, `hwnd`, `private` | A window from `open_window` exists; Melon reparents `hwnd` into its frame. |
| `location` | `id`, `url`, `back`, `fwd`, `error`, `same_doc` | The tab committed a new location (`same_doc`: fragment or `pushState`). |
| `state` | `id`, `loading`, `back`?, `fwd`?, `url`? | Load started or stopped. On stop, `url` is the document now shown (it differs from the requested URL when a navigation became a download or was aborted). |
| `progress` | `id`, `value` | Load progress 0-1. |
| `security` | `id`, `state` | `secure`, `insecure` or `broken`. |
| `title` | `id`, `title` | Page title. |
| `favicon` | `id`, `size`, `rgba` | Icon rasterized by the engine to `size`x`size` RGBA, base64. |
| `tab_opened` | `id`, `window`, `opener`?, `url`?, `background` | A page opened a tab or window (`window.open`, target `_blank`, middle click). |
| `close_request` / `closed` / `close_canceled` | `id` | The page asked to close (`window.close()`), a close finished, or `beforeunload` kept the page. |
| `crashed` | `id` | The tab's content process crashed. |
| `nav_error` | `id`, `url`, `reason` | A load could not start: `invalid-uri`, `blocked-scheme` or `load-failed`. Network and certificate errors are not reported here: Gecko shows its own error page in the tab. |
| `shortcut` | `name`, `window` | A reserved key was pressed while page content had focus (Ctrl+T, Ctrl+L, ...). |
| `context_menu` | `id`, `link`, `link_text`, `media`, `media_kind`, `selection`, `editable`, `frame`, `page` | Right click in a page; Melon draws the menu. |
| `download` | `did`, `url`, `path`, `state`, `received`, `total`, `private`, `error` | Download state: `downloading`, `paused`, `done`, `failed`, `canceled`. |
| `download_removed` | `did` | Removed from Gecko's download list. |
| `find_result` / `find_count` | `id`, `found` / `current`, `total` | Find in page results. |
| `data_cleared` | `failed` | Reply to `clear_data`; `failed` holds the `nsIClearDataService` flags that failed (0: all cleared). |
| `pong` | `seq` | Reply to `ping`. |
| `prefs` | `values` | Reply to `get_prefs`: name to value, `null` for a pref without a value. |
| `proc_info` | `processes` | Reply to `proc_info`. One entry per process, the main process first: `pid`, `type` (Gecko's process type), `origin` (site of an isolated content process), `memory` (bytes), `cpu` (CPU time, ns), `tabs` (Melon tab ids whose top-level page runs there). |

## Diagnostics

* `MELON_ENGINE_LOG=1` makes Melon write `user_pref("melon.engine.log", true)` into the engine
  profile; the engine then logs to `melon-engine.log` in the engine profile. It never logs the
  token.
* `MELON_UI_LOG=<file>` makes Melon trace UI decisions and engine events (except progress
  and favicons) to that file. The `hello` trace omits the token.
