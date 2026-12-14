/* Melon engine host controller.
 *
 * melon.exe (Rust) owns every browser decision: tab list, order, selection,
 * navigation targets, history, session and settings. This module only turns
 * its commands into Gecko operations on remote <browser> elements and reports
 * what Gecko does back. It never evaluates code received over IPC: every
 * message type is a fixed operation with validated arguments.
 *
 * Message reference: docs/IPC.md. */

import { setTimeout } from "resource://gre/modules/Timer.sys.mjs";

const lazy = {};
ChromeUtils.defineESModuleGetters(lazy, {
  Downloads: "resource://gre/modules/Downloads.sys.mjs",
  E10SUtils: "resource://gre/modules/E10SUtils.sys.mjs",
  IpcChannel: "resource://melon-engine/IpcChannel.sys.mjs",
});

const PROTOCOL_VERSION = 1;
// Tabs created by Gecko itself (window.open, target=_blank) get ids from this
// range; melon.exe allocates its own ids below it.
const ENGINE_TAB_ID_BASE = 2 ** 40;
const MAX_URL_LENGTH = 2 * 1024 * 1024;
const FAVICON_SIZE = 32;
const FAVICON_MAX_BYTES = 512 * 1024;
const DOWNLOAD_PROGRESS_INTERVAL_MS = 250;

const WPL = Ci.nsIWebProgressListener;

class EngineTab {
  constructor(id, engineWindow) {
    this.id = id;
    this.engineWindow = engineWindow;
    this.browser = null;
    this.listener = null;
    this.crashed = false;
    this.loading = false;
    this.lastIconUrl = null;
    this.zoom = 1;
    // Original URL of the top-level load in progress (see TabProgressListener).
    this.loadingOrig = null;
    // The last navigation Melon asked for, until it commits (see navigate).
    this.typedNav = null;
  }
}

/** A request's URL before redirects and HTTPS-First upgrades, or null. */
function originalSpec(request) {
  try {
    return request?.QueryInterface(Ci.nsIChannel).originalURI?.spec ?? null;
  } catch (e) {
    return null;
  }
}

// Preferences melon.exe may read and change over IPC (Settings > Appearance
// and melon://flags). Anything else is refused.
const MELON_PREFS = new Set([
  "melon.theme.dark",
  "layout.css.prefers-color-scheme.content-override",
  "ui.systemUsesDarkTheme",
  "widget.non-native-theme.use-theme-accent",
  "ui.accentcolor",
  "ui.accentcolortext",
  "general.smoothScroll",
  "privacy.globalprivacycontrol.enabled",
  "media.autoplay.default",
  "privacy.resistFingerprinting",
  "gfx.webrender.software",
]);

// Process types whose process melon://processes may end: web content.
// Ending one crashes its tabs, which Melon shows as crashed pages.
const KILLABLE_PROCESS_TYPES = new Set([
  "web",
  "webIsolated",
  "webServiceWorker",
  "withCoopCoep",
  "file",
]);

// How long a navigation Melon asked for is protected from a stale
// HTTPS-First fallback (see TabProgressListener.guardTypedNav).
const TYPED_NAV_GUARD_MS = 30000;

class TabProgressListener {
  constructor(engine, tab) {
    this.engine = engine;
    this.tab = tab;
  }

  onStateChange(webProgress, request, flags) {
    if (!webProgress?.isTopLevel || !(flags & WPL.STATE_IS_NETWORK)) {
      return;
    }
    if (flags & WPL.STATE_START) {
      const orig = originalSpec(request);
      this.tab.loadingOrig = orig;
      this.guardTypedNav(orig);
      this.tab.loading = true;
      this.engine.send({ t: "state", id: this.tab.id, loading: true });
    } else if (flags & WPL.STATE_STOP) {
      this.tab.loading = false;
      const b = this.tab.browser;
      this.engine.send({
        t: "state",
        id: this.tab.id,
        loading: false,
        back: !!b?.canGoBack,
        fwd: !!b?.canGoForward,
        // The document actually shown: a load that became a download (or
        // was stopped) leaves the previous page in place.
        url: (b?.currentURI?.spec ?? "").slice(0, MAX_URL_LENGTH),
      });
    }
  }

  /**
   * HTTPS-First tries an http:// address over https first. When Melon starts
   * another navigation while that attempt is still pending, Gecko cancels the
   * attempt and then starts its http:// fallback anyway, replacing the newer
   * navigation (seen with Gecko 153: the fallback's load starts right after
   * the new one). A top-level load whose original URL is a plain-http load
   * that the navigation replaced is that stale fallback: the navigation is
   * started again (at most twice). Redirects keep the original URL of the
   * navigation they belong to, so they are never mistaken for it.
   */
  guardTypedNav(orig) {
    const nav = this.tab.typedNav;
    if (
      !nav ||
      !orig ||
      orig === nav.spec ||
      !nav.superseded.includes(orig) ||
      nav.retries >= 2 ||
      Date.now() - nav.at > TYPED_NAV_GUARD_MS
    ) {
      return false;
    }
    nav.retries++;
    this.engine.log(`tab ${this.tab.id}: stale HTTPS-First fallback replaced a newer navigation; starting it again`);
    Services.tm.dispatchToMainThread(() => this.engine.restartNavigation(this.tab, nav));
    return true;
  }

  onLocationChange(webProgress, request, location, flags) {
    if (!webProgress?.isTopLevel || !location) {
      return;
    }
    const b = this.tab.browser;
    // A new top-level document clears the previous page's icon.
    if (!(flags & Ci.nsIWebProgressListener.LOCATION_CHANGE_SAME_DOCUMENT)) {
      this.tab.lastIconUrl = null;
      // The navigation Melon asked for (or whatever replaced it) committed.
      // A stale fallback that committed before it could be stopped is
      // replaced here instead.
      if (!this.guardTypedNav(originalSpec(request))) {
        this.tab.typedNav = null;
      }
    }
    this.engine.send({
      t: "location",
      id: this.tab.id,
      url: location.spec.length <= MAX_URL_LENGTH ? location.spec : location.prePath,
      back: !!b?.canGoBack,
      fwd: !!b?.canGoForward,
      error: !!(flags & WPL.LOCATION_CHANGE_ERROR_PAGE),
      same_doc: !!(flags & WPL.LOCATION_CHANGE_SAME_DOCUMENT),
    });
  }

  onProgressChange(webProgress, request, curSelf, maxSelf, curTotal, maxTotal) {
    if (!webProgress?.isTopLevel || maxTotal <= 0) {
      return;
    }
    this.engine.send({
      t: "progress",
      id: this.tab.id,
      value: Math.max(0, Math.min(1, curTotal / maxTotal)),
    });
  }

  onSecurityChange(webProgress, request, state) {
    if (!webProgress?.isTopLevel) {
      return;
    }
    let security = "insecure";
    if (state & WPL.STATE_IS_BROKEN) {
      security = "broken";
    } else if (state & WPL.STATE_IS_SECURE) {
      security = "secure";
    }
    this.engine.send({ t: "security", id: this.tab.id, state: security });
  }

  onStatusChange() {}
  onContentBlockingEvent() {}
}
TabProgressListener.prototype.QueryInterface = ChromeUtils.generateQI([
  "nsIWebProgressListener",
  "nsISupportsWeakReference",
]);

/** nsIBrowserDOMWindow: where Gecko asks for new tabs (window.open, links). */
class MelonBrowserDOMWindow {
  constructor(engine, engineWindow) {
    this.engine = engine;
    this.engineWindow = engineWindow;
  }

  #background(where) {
    return where === Ci.nsIBrowserDOMWindow.OPEN_NEWTAB_BACKGROUND;
  }

  createContentWindow(uri, openWindowInfo, where, flags, triggeringPrincipal) {
    return this.#open(null, openWindowInfo, where, flags, triggeringPrincipal, true)
      ?.browsingContext;
  }

  openURI(uri, openWindowInfo, where, flags, triggeringPrincipal, policyContainer) {
    if (!uri) {
      return null;
    }
    if (where === Ci.nsIBrowserDOMWindow.OPEN_CURRENTWINDOW) {
      const tab = this.engine.selectedTab(this.engineWindow);
      if (tab?.browser) {
        tab.browser.fixupAndLoadURIString(uri.spec, {
          triggeringPrincipal,
          policyContainer,
        });
        return tab.browser.browsingContext;
      }
    }
    return this.#open(uri, openWindowInfo, where, flags, triggeringPrincipal, false, policyContainer)
      ?.browsingContext;
  }

  createContentWindowInFrame(uri, params, where, flags) {
    return this.#open(null, params.openWindowInfo, where, flags, params.triggeringPrincipal, true);
  }

  openURIInFrame(uri, params, where, flags) {
    return this.#open(
      uri,
      params.openWindowInfo,
      where,
      flags,
      params.triggeringPrincipal,
      false,
      params.policyContainer
    );
  }

  #open(uri, openWindowInfo, where, flags, triggeringPrincipal, skipLoad, policyContainer) {
    if (where === Ci.nsIBrowserDOMWindow.OPEN_PRINT_BROWSER) {
      return null;
    }
    const opener = this.engine.selectedTab(this.engineWindow);
    const tab = this.engine.createEngineTab(this.engineWindow, {
      openWindowInfo,
      url: uri?.spec ?? null,
      opener: opener?.id ?? null,
      background: this.#background(where),
    });
    if (uri && !skipLoad) {
      tab.browser.loadURI(uri, {
        triggeringPrincipal:
          triggeringPrincipal ?? Services.scriptSecurityManager.createNullPrincipal({}),
        policyContainer,
      });
    }
    return tab.browser;
  }

  canClose() {
    return true;
  }

  get tabCount() {
    return this.engine.tabsIn(this.engineWindow).length;
  }
}
MelonBrowserDOMWindow.prototype.QueryInterface = ChromeUtils.generateQI([
  "nsIBrowserDOMWindow",
]);

class EngineWindow {
  constructor(id, win, isPrivate) {
    this.id = id;
    this.win = win;
    this.isPrivate = isPrivate;
    this.stack = win.document.getElementById("browsers");
    this.selectedId = null;
  }

  get hwnd() {
    const treeOwner = this.win.docShell.treeOwner;
    const appWindow = treeOwner
      .QueryInterface(Ci.nsIInterfaceRequestor)
      .getInterface(Ci.nsIAppWindow);
    return appWindow.QueryInterface(Ci.nsIBaseWindow).nativeHandle;
  }
}

export const MelonEngine = {
  channel: null,
  devMode: false,
  windows: new Map(), // window id -> EngineWindow
  tabs: new Map(), // tab id -> EngineTab
  nextEngineTabId: ENGINE_TAB_ID_BASE,
  pendingWindows: new Map(), // window id -> requested by melon.exe
  downloadIds: new WeakMap(),
  downloadsById: new Map(),
  nextDownloadId: 1,
  downloadTimers: new Map(),
  logEnabled: false,
  logPath: null,
  logQueue: Promise.resolve(),
  started: false,

  /* ---------- startup ---------- */

  /**
   * Gecko registers only its toolkit localization in an -app application, so
   * Gecko's own pages that list branding/brand.ftl (network and certificate
   * error pages) would get no text. Registers the engine host's localization
   * folder (engine/localization/<locale>/) as an extra source, the way
   * Gecko's language packs do (Extension.sys.mjs).
   */
  registerLocalization(win) {
    try {
      const reg = win.L10nRegistry.getInstance();
      if (!reg.getSourceNames().includes("melon-engine")) {
        reg.registerSources([
          new win.L10nFileSource(
            "melon-engine",
            "app",
            ["en-US"],
            "resource://app/localization/{locale}/"
          ),
        ]);
      }
    } catch (e) {
      this.log(`localization source not registered: ${e}`);
    }
  },

  attachWindow(win) {
    if (!this.started) {
      this.start(win);
      return;
    }
    const requested = [...this.pendingWindows.entries()].find(
      ([, w]) => w.win === win
    );
    this.log(`attach_window found=${!!requested} pending=${this.pendingWindows.size}`);
    if (!requested) {
      return;
    }
    const [id, info] = requested;
    this.pendingWindows.delete(id);
    const ew = new EngineWindow(id, win, info.isPrivate);
    this.initWindow(ew);
    this.send({ t: "window_ready", window: id, hwnd: ew.hwnd, private: ew.isPrivate });
  },

  start(win) {
    this.started = true;
    this.logEnabled = Services.prefs.getBoolPref("melon.engine.log", false);
    this.logPath = PathUtils.join(PathUtils.profileDir, "melon-engine.log");
    this.registerLocalization(win);

    const port = parseInt(Services.env.get("MELON_IPC_PORT"), 10);
    const token = Services.env.get("MELON_IPC_TOKEN");
    // The token is single-use and must not leak into content processes,
    // which inherit this process's environment.
    Services.env.set("MELON_IPC_TOKEN", "");
    Services.env.set("MELON_IPC_PORT", "");

    // Toolkit's own window actors (select dropdowns, date pickers, net error
    // pages, find, printing, controllers...) register when this is imported.
    ChromeUtils.importESModule("resource://gre/modules/ActorManagerParent.sys.mjs");
    this.registerActors();
    this.observeTopics();
    this.trackStartupCompletion();

    const ew = new EngineWindow(1, win, false);
    this.initWindow(ew);

    if (!Number.isInteger(port) || port <= 0 || port > 65535 || !token) {
      this.startDevMode(ew);
      return;
    }

    this.channel = new lazy.IpcChannel(
      port,
      msg => this.onMessage(msg),
      reason => this.onChannelClosed(reason)
    );
    this.send({
      t: "hello",
      token,
      protocol: PROTOCOL_VERSION,
      gecko: Services.appinfo.platformVersion,
      pid: Services.appinfo.processID,
      window: ew.id,
      hwnd: ew.hwnd,
    });
    this.initDownloads();
  },

  /** Standalone run without melon.exe, for engine development only. */
  startDevMode(ew) {
    this.devMode = true;
    this.logEnabled = true;
    this.log("dev mode: no MELON_IPC_PORT/MELON_IPC_TOKEN, opening a visible window");
    ew.win.moveTo(80, 80);
    ew.win.resizeTo(1100, 760);
    const url = Services.env.get("MELON_DEV_URL") || "https://example.com/";
    const tab = this.createTab(ew, 1, { url: null });
    this.selectTab(ew, tab.id);
    this.navigate(tab, url, false);
    this.initDownloads();
  },

  initWindow(ew) {
    this.windows.set(ew.id, ew);
    const { win } = ew;
    this.applyThemeTo(ew);
    win.browserDOMWindow = new MelonBrowserDOMWindow(this, ew);
    // Gecko's certificate error page ("View Certificate", NetErrorParent)
    // calls this Firefox front-end function on the chrome window of a
    // "browser" build; the engine host opens the URL in a new Melon tab.
    win.switchToTabHavingURI = url => {
      const spec = String(url);
      const tab = this.createEngineTab(ew, { url: spec, opener: null, background: false });
      this.navigate(tab, spec, false);
      return true;
    };

    for (const key of win.document.querySelectorAll("key[melon-shortcut]")) {
      key.addEventListener("command", () => {
        this.send({
          t: "shortcut",
          name: key.getAttribute("melon-shortcut"),
          window: ew.id,
        });
      });
    }

    ew.stack.addEventListener("pagetitlechanged", e => {
      const tab = this.tabForBrowser(e.target);
      if (tab) {
        this.send({ t: "title", id: tab.id, title: tab.browser.contentTitle });
      }
    });
    ew.stack.addEventListener("DOMWindowClose", e => {
      const tab = this.tabForBrowser(e.target);
      if (tab) {
        e.preventDefault();
        this.send({ t: "close_request", id: tab.id });
      }
    });
    ew.stack.addEventListener("oop-browser-crashed", e => {
      const tab = this.tabForBrowser(e.target);
      if (tab) {
        tab.crashed = true;
        tab.loading = false;
        this.send({ t: "crashed", id: tab.id });
      }
    });
    // Window closing is decided by melon.exe; Gecko must not close it alone.
    win.addEventListener("close", e => e.preventDefault());
  },

  registerActors() {
    ChromeUtils.registerWindowActor("MelonPage", {
      parent: { esModuleURI: "resource://melon-engine/actors/MelonPageParent.sys.mjs" },
      child: {
        esModuleURI: "resource://melon-engine/actors/MelonPageChild.sys.mjs",
        events: {
          DOMLinkAdded: {},
          DOMLinkChanged: {},
          DOMContentLoaded: {},
          pageshow: {},
          contextmenu: { mozSystemGroup: true },
        },
      },
      allFrames: true,
      messageManagerGroups: ["browsers"],
    });
  },

  /**
   * Gecko marks each start as incomplete (.startup-incomplete in the profile)
   * until the application reports that it started successfully. A start that
   * follows an incomplete one counts as a startup crash: Gecko then discards
   * its startup cache (compiled modules) and counts the crash. Firefox's
   * front end reports success 30 s after startup, when idle, and again at
   * quit (BrowserGlue.sys.mjs); the engine host does the same.
   */
  trackStartupCompletion() {
    const end = () => {
      try {
        Services.startup.trackStartupCrashEnd();
      } catch (e) {
        this.log(`trackStartupCrashEnd failed: ${e}`);
      }
    };
    setTimeout(() => Services.tm.idleDispatchToMainThread(end), 30000);
    Services.obs.addObserver(end, "quit-application");
  },

  observeTopics() {
    // No permission UI exists in the engine host yet: camera and microphone
    // requests are denied explicitly so pages get NotAllowedError instead of
    // waiting forever.
    Services.obs.addObserver(subject => {
      const callID = subject?.callID;
      if (callID) {
        Services.obs.notifyObservers(null, "getUserMedia:response:deny", callID);
      }
    }, "getUserMedia:request");
  },

  /* ---------- IPC ---------- */

  send(message) {
    if (this.devMode) {
      this.log(`-> ${JSON.stringify(message).slice(0, 300)}`);
      return;
    }
    this.channel?.send(message);
  },

  onChannelClosed(reason) {
    this.log(`IPC closed: ${reason}`);
    // melon.exe went away: an engine without its UI process must not linger.
    Services.startup.quit(Ci.nsIAppStartup.eForceQuit);
  },

  onMessage(msg) {
    const tab = typeof msg.id === "number" ? this.tabs.get(msg.id) : null;
    switch (msg.t) {
      case "create": {
        const ew = this.windows.get(msg.window ?? 1);
        if (!ew || !isTabId(msg.id) || this.tabs.has(msg.id)) {
          return;
        }
        const created = this.createTab(ew, msg.id, {});
        if (typeof msg.url === "string") {
          this.navigate(created, msg.url, !!msg.schemeless);
        }
        return;
      }
      case "navigate":
        if (tab && typeof msg.url === "string") {
          this.navigate(tab, msg.url, !!msg.schemeless);
        }
        return;
      case "select": {
        const ew = this.windows.get(msg.window ?? 1);
        if (ew) {
          this.selectTab(ew, isTabId(msg.id) ? msg.id : null);
        }
        return;
      }
      case "close":
        if (tab) {
          this.closeTab(tab, !!msg.force);
        }
        return;
      case "back":
        if (tab) {
          tab.typedNav = null;
          tab.browser?.goBack();
        }
        return;
      case "forward":
        if (tab) {
          tab.typedNav = null;
          tab.browser?.goForward();
        }
        return;
      case "reload":
        if (tab) {
          tab.typedNav = null;
          this.reload(tab, !!msg.bypass_cache);
        }
        return;
      case "stop":
        if (tab) {
          tab.typedNav = null;
          tab.browser?.stop();
        }
        return;
      case "focus":
        tab?.browser?.focus();
        return;
      case "zoom":
        if (tab?.browser && typeof msg.level === "number") {
          tab.zoom = Math.min(5, Math.max(0.3, msg.level));
          tab.browser.fullZoom = tab.zoom;
        }
        return;
      case "edit":
        if (tab) {
          this.editCommand(tab, msg.cmd);
        }
        return;
      case "find":
        if (tab) {
          this.find(tab, msg);
        }
        return;
      case "download_action":
        this.downloadAction(msg.did, msg.action);
        return;
      case "open_window":
        if (isTabId(msg.window) && !this.windows.has(msg.window)) {
          this.openWindow(msg.window, !!msg.private);
        }
        return;
      case "close_window": {
        const ew = this.windows.get(msg.window);
        if (ew && ew.id !== 1) {
          for (const t of this.tabsIn(ew)) {
            this.destroyTab(t);
          }
          this.windows.delete(ew.id);
          ew.win.close();
        }
        return;
      }
      case "clear_data":
        this.clearData(!!msg.cookies, !!msg.cache);
        return;
      case "set_prefs":
        this.setPrefs(msg.prefs, msg.clear);
        return;
      case "get_prefs":
        this.sendPrefs(msg.names);
        return;
      case "proc_info":
        this.sendProcInfo();
        return;
      case "kill_process":
        this.killProcess(msg.pid);
        return;
      case "ping": {
        // Answered after the window's next refresh, so a preceding select
        // or navigate has been processed by the chrome document.
        const ew = this.windows.get(msg.window ?? 1);
        const seq = Number.isSafeInteger(msg.seq) ? msg.seq : 0;
        if (ew) {
          ew.win.requestAnimationFrame(() => this.send({ t: "pong", seq }));
        } else {
          this.send({ t: "pong", seq });
        }
        return;
      }
      case "shutdown":
        Services.startup.quit(Ci.nsIAppStartup.eForceQuit);
        return;
      default:
        this.log(`ignoring unknown message ${msg.t}`);
    }
  },

  /* ---------- preferences and theme ---------- */

  setPrefs(prefs, clear) {
    if (prefs && typeof prefs === "object") {
      for (const [name, value] of Object.entries(prefs)) {
        if (!MELON_PREFS.has(name)) {
          this.log(`refusing pref ${name}`);
          continue;
        }
        if (typeof value === "boolean") {
          Services.prefs.setBoolPref(name, value);
        } else if (Number.isSafeInteger(value)) {
          Services.prefs.setIntPref(name, value);
        } else if (typeof value === "string" && value.length <= 64) {
          Services.prefs.setStringPref(name, value);
        }
      }
    }
    if (Array.isArray(clear)) {
      for (const name of clear) {
        if (MELON_PREFS.has(name)) {
          Services.prefs.clearUserPref(name);
        }
      }
    }
    for (const ew of this.windows.values()) {
      this.applyThemeTo(ew);
    }
  },

  /** The engine window's own background follows Melon's theme, so a
   *  resize never flashes the other theme's color. */
  applyThemeTo(ew) {
    const dark = Services.prefs.getBoolPref("melon.theme.dark", true);
    ew.win.document.documentElement.setAttribute("melon-theme", dark ? "dark" : "light");
  },

  sendPrefs(names) {
    const values = {};
    for (const name of Array.isArray(names) ? names : []) {
      if (!MELON_PREFS.has(name)) {
        continue;
      }
      switch (Services.prefs.getPrefType(name)) {
        case Services.prefs.PREF_BOOL:
          values[name] = Services.prefs.getBoolPref(name);
          break;
        case Services.prefs.PREF_INT:
          values[name] = Services.prefs.getIntPref(name);
          break;
        default:
          values[name] = null;
      }
    }
    this.send({ t: "prefs", values });
  },

  /* ---------- processes (melon://processes) ---------- */

  async sendProcInfo() {
    let main;
    try {
      main = await ChromeUtils.requestProcInfo();
    } catch (e) {
      this.log(`requestProcInfo failed: ${e}`);
      this.send({ t: "proc_info", processes: [] });
      return;
    }
    // Same mapping as Firefox's about:processes: a tab's top-level content
    // window id is its browser's outerWindowID.
    const tabByWindow = new Map();
    for (const tab of this.tabs.values()) {
      const id = tab.browser?.outerWindowID;
      if (id != null) {
        tabByWindow.set(id, tab.id);
      }
    }
    const describe = p => ({
      pid: p.pid,
      type: String(p.type ?? ""),
      origin: String(p.origin ?? "").slice(0, 300),
      memory: Number(p.memory) || 0,
      cpu: Number(p.cpuTime) || 0,
      tabs: (p.windows ?? [])
        .map(w => tabByWindow.get(w.outerWindowId))
        .filter(id => id !== undefined),
    });
    const processes = [describe(main), ...(main.children ?? []).map(describe)];
    this.send({ t: "proc_info", processes });
  },

  async killProcess(pid) {
    if (!Number.isSafeInteger(pid) || pid <= 0) {
      return;
    }
    let main;
    try {
      main = await ChromeUtils.requestProcInfo();
    } catch (e) {
      return;
    }
    const child = (main.children ?? []).find(c => c.pid === pid);
    if (!child || !KILLABLE_PROCESS_TYPES.has(child.type)) {
      this.log(`refusing to end process ${pid} (${child?.type})`);
      return;
    }
    Cc["@mozilla.org/processtools-service;1"]
      .getService(Ci.nsIProcessToolsService)
      .kill(pid);
    this.sendProcInfo();
  },

  /* ---------- site data ---------- */

  clearData(cookies, cache) {
    const CDS = Ci.nsIClearDataService;
    let flags = 0;
    if (cookies) {
      flags |= CDS.CLEAR_COOKIES_AND_SITE_DATA;
    }
    if (cache) {
      flags |= CDS.CLEAR_ALL_CACHES;
    }
    if (!flags) {
      this.send({ t: "data_cleared", failed: 0 });
      return;
    }
    const service = Cc["@mozilla.org/clear-data-service;1"].getService(CDS);
    service.deleteData(flags, {
      onDataDeleted: failed => this.send({ t: "data_cleared", failed }),
    });
  },

  /* ---------- windows ---------- */

  openWindow(id, isPrivate) {
    const features =
      "chrome,dialog=no,titlebar=no,close=no,minimizable=no,resizable=no," +
      "screenX=-32000,screenY=-32000,width=800,height=600" +
      (isPrivate ? ",private" : ",non-private");
    const win = Services.ww.openWindow(
      null,
      "chrome://melon-engine/content/engine.xhtml",
      "_blank",
      features,
      null
    );
    this.pendingWindows.set(id, { win, isPrivate });
    this.log(`open_window ${id} private=${isPrivate}`);
  },

  /* ---------- tabs ---------- */

  tabsIn(ew) {
    return [...this.tabs.values()].filter(t => t.engineWindow === ew);
  },

  selectedTab(ew) {
    return ew.selectedId === null ? null : this.tabs.get(ew.selectedId) ?? null;
  },

  tabForBrowser(browser) {
    for (const tab of this.tabs.values()) {
      if (tab.browser === browser) {
        return tab;
      }
    }
    return null;
  },

  createTab(ew, id, { openWindowInfo = null }) {
    const tab = new EngineTab(id, ew);
    this.tabs.set(id, tab);
    this.buildBrowser(tab, openWindowInfo);
    return tab;
  },

  createEngineTab(ew, { openWindowInfo, url, opener, background }) {
    const id = this.nextEngineTabId++;
    const tab = this.createTab(ew, id, { openWindowInfo });
    this.send({
      t: "tab_opened",
      id,
      window: ew.id,
      opener,
      url: url && url.length <= MAX_URL_LENGTH ? url : null,
      background: !!background,
    });
    return tab;
  },

  buildBrowser(tab, openWindowInfo = null) {
    const { win, stack } = tab.engineWindow;
    const doc = win.document;
    const b = doc.createXULElement("browser");
    // Keep the key object owned by this module's global, not the window's.
    b.permanentKey = new (Cu.getGlobalForObject(Services).Object)();

    let remoteType;
    if (openWindowInfo) {
      remoteType = openWindowInfo.isRemote
        ? ChromeUtils.predictRemoteTypeForURI(null, { window: win, userContextId: 0 })
        : lazy.E10SUtils.NOT_REMOTE;
      b.openWindowInfo = openWindowInfo;
    } else {
      remoteType = ChromeUtils.predictRemoteTypeForURI("about:blank", {
        window: win,
        userContextId: 0,
      });
    }

    const attrs = {
      type: "content",
      message: "true",
      messagemanagergroup: "browsers",
      manualactiveness: "true",
      maychangeremoteness: "true",
      tooltip: "aHTMLTooltip",
      nodefaultsrc: "true",
    };
    for (const [k, v] of Object.entries(attrs)) {
      b.setAttribute(k, v);
    }
    if (remoteType) {
      b.setAttribute("remoteType", remoteType);
      b.setAttribute("remote", "true");
    }

    stack.appendChild(b);
    tab.browser = b;
    tab.crashed = false;
    b.docShellIsActive = tab.engineWindow.selectedId === tab.id;
    if (tab.engineWindow.selectedId === tab.id) {
      b.setAttribute("melon-selected", "");
    }
    if (tab.zoom !== 1) {
      b.fullZoom = tab.zoom;
    }

    tab.listener = new TabProgressListener(this, tab);
    b.addProgressListener(
      tab.listener,
      Ci.nsIWebProgress.NOTIFY_STATE_WINDOW |
        Ci.nsIWebProgress.NOTIFY_STATE_NETWORK |
        Ci.nsIWebProgress.NOTIFY_LOCATION |
        Ci.nsIWebProgress.NOTIFY_SECURITY |
        Ci.nsIWebProgress.NOTIFY_PROGRESS
    );
  },

  destroyTab(tab) {
    this.tabs.delete(tab.id);
    const ew = tab.engineWindow;
    if (ew.selectedId === tab.id) {
      ew.selectedId = null;
    }
    if (tab.browser) {
      try {
        tab.browser.removeProgressListener(tab.listener);
      } catch (e) {}
      tab.browser.remove();
      tab.browser = null;
    }
  },

  async closeTab(tab, force) {
    if (!force && tab.browser && !tab.crashed && tab.browser.hasBeforeUnload) {
      // Lets the page ask "Leave page?" (beforeunload). The prompt is Gecko's.
      const { permitUnload } = await tab.browser.asyncPermitUnload();
      if (!permitUnload) {
        this.send({ t: "close_canceled", id: tab.id });
        return;
      }
    }
    if (this.tabs.get(tab.id) === tab) {
      this.destroyTab(tab);
      this.send({ t: "closed", id: tab.id });
    }
  },

  selectTab(ew, id) {
    ew.selectedId = id !== null && this.tabs.has(id) ? id : null;
    for (const tab of this.tabsIn(ew)) {
      const selected = tab.id === ew.selectedId;
      if (!tab.browser) {
        continue;
      }
      if (selected) {
        tab.browser.setAttribute("melon-selected", "");
      } else {
        tab.browser.removeAttribute("melon-selected");
      }
      tab.browser.docShellIsActive = selected;
    }
  },

  navigate(tab, url, schemeless) {
    if (url.length > MAX_URL_LENGTH) {
      return;
    }
    let uri;
    try {
      uri = Services.io.newURI(url);
    } catch (e) {
      this.send({ t: "nav_error", id: tab.id, url, reason: "invalid-uri" });
      return;
    }
    // Defense in depth: melon.exe never sends these, and the engine refuses
    // them anyway. A typed load uses the system principal, so privileged
    // schemes must not be reachable through this path.
    if (["javascript", "chrome", "resource", "moz-extension", "jar"].includes(uri.scheme)) {
      this.send({ t: "nav_error", id: tab.id, url, reason: "blocked-scheme" });
      return;
    }
    if (tab.crashed || !tab.browser) {
      this.rebuildBrowser(tab);
    }
    const params = {
      triggeringPrincipal: Services.scriptSecurityManager.getSystemPrincipal(),
      loadFlags: Ci.nsIWebNavigation.LOAD_FLAGS_NONE,
    };
    if (schemeless) {
      params.schemelessInput = Ci.nsILoadInfo.SchemelessInputTypeSchemeless;
    }
    // Plain-http loads this navigation replaces before they committed: the
    // one in progress, and those the previous navigation had replaced.
    const prev = tab.typedNav;
    const superseded = prev && Date.now() - prev.at <= TYPED_NAV_GUARD_MS ? prev.superseded.slice(-3) : [];
    if (tab.loading && tab.loadingOrig?.startsWith("http:") && tab.loadingOrig !== uri.spec) {
      superseded.push(tab.loadingOrig);
    }
    tab.typedNav = { spec: uri.spec, params, at: Date.now(), superseded, retries: 0 };
    try {
      tab.browser.loadURI(uri, params);
    } catch (e) {
      this.send({ t: "nav_error", id: tab.id, url, reason: "load-failed" });
    }
  },

  restartNavigation(tab, nav) {
    if (tab.typedNav !== nav || !tab.browser || !this.tabs.has(tab.id)) {
      return;
    }
    try {
      tab.browser.loadURI(Services.io.newURI(nav.spec), nav.params);
    } catch (e) {
      this.log(`restarting a navigation failed: ${e}`);
    }
  },

  reload(tab, bypassCache) {
    if (tab.crashed || !tab.browser) {
      const url = tab.browser?.currentURI?.spec;
      this.rebuildBrowser(tab);
      if (url && url !== "about:blank") {
        this.navigate(tab, url, false);
      }
      return;
    }
    const flags = bypassCache
      ? Ci.nsIWebNavigation.LOAD_FLAGS_BYPASS_CACHE | Ci.nsIWebNavigation.LOAD_FLAGS_BYPASS_PROXY
      : Ci.nsIWebNavigation.LOAD_FLAGS_NONE;
    tab.browser.reloadWithFlags(flags);
  },

  rebuildBrowser(tab) {
    if (tab.browser) {
      try {
        tab.browser.removeProgressListener(tab.listener);
      } catch (e) {}
      tab.browser.remove();
      tab.browser = null;
    }
    this.buildBrowser(tab);
  },

  editCommand(tab, cmd) {
    const allowed = {
      cut: "cmd_cut",
      copy: "cmd_copy",
      paste: "cmd_paste",
      select_all: "cmd_selectAll",
      undo: "cmd_undo",
      redo: "cmd_redo",
    };
    const command = allowed[cmd];
    if (!command || !tab.browser) {
      return;
    }
    let bc = Services.focus.focusedContentBrowsingContext;
    if (!bc || bc.top !== tab.browser.browsingContext) {
      bc = tab.browser.browsingContext;
    }
    bc?.currentWindowGlobal?.getActor("Controllers").doCommand(command);
  },

  find(tab, msg) {
    const finder = tab.browser?.finder;
    if (!finder) {
      return;
    }
    if (!tab.findListener) {
      tab.findListener = {
        onFindResult: data => {
          this.send({ t: "find_result", id: tab.id, found: data.result !== Ci.nsITypeAheadFind.FIND_NOTFOUND });
        },
        onMatchesCountResult: data => {
          this.send({ t: "find_count", id: tab.id, current: data.current, total: data.total });
        },
        onHighlightFinished() {},
        onCurrentSelection() {},
      };
      finder.addResultListener(tab.findListener);
    }
    const text = typeof msg.text === "string" ? msg.text.slice(0, 1000) : "";
    if (msg.action === "close" || !text) {
      finder.removeSelection();
      finder.highlight(false, "", false);
      return;
    }
    if (msg.action === "next" || msg.action === "prev") {
      finder.findAgain(text, msg.action === "prev", false, true);
    } else {
      finder.fastFind(text, false, true);
    }
    finder.requestMatchesCount(text, false);
  },

  /* ---------- favicons and context menus (from MelonPage actor) ---------- */

  async onPageIcon(browser, { url, bytes, type }) {
    const tab = this.tabForBrowser(browser);
    this.log(`icon ${url} tab=${tab?.id} bytes=${bytes?.byteLength} type=${type}`);
    if (!tab || !(bytes instanceof ArrayBuffer) || bytes.byteLength > FAVICON_MAX_BYTES) {
      return;
    }
    tab.lastIconUrl = url;
    const rgba = await rasterizeIcon(tab.engineWindow.win, bytes, type, e => this.log(`icon decode failed: ${e}`));
    if (!rgba || tab.lastIconUrl !== url || !this.tabs.has(tab.id)) {
      return;
    }
    this.send({
      t: "favicon",
      id: tab.id,
      size: FAVICON_SIZE,
      rgba: rgba.toBase64 ? rgba.toBase64() : btoa(String.fromCharCode(...rgba)),
    });
  },

  onContextMenu(browser, info) {
    const tab = this.tabForBrowser(browser);
    if (tab) {
      this.send({ t: "context_menu", id: tab.id, ...info });
    }
  },

  /* ---------- downloads ---------- */

  async initDownloads() {
    try {
      const list = await lazy.Downloads.getList(lazy.Downloads.ALL);
      await list.addView({
        onDownloadAdded: d => this.reportDownload(d, true),
        onDownloadChanged: d => this.reportDownload(d, false),
        onDownloadRemoved: d => {
          const did = this.downloadIds.get(d);
          if (did) {
            this.downloadsById.delete(did);
            this.send({ t: "download_removed", did });
          }
        },
      });
      this.downloadList = list;
    } catch (e) {
      console.error("melon-engine: downloads unavailable", e);
    }
  },

  reportDownload(download, added) {
    let did = this.downloadIds.get(download);
    if (!did) {
      did = this.nextDownloadId++;
      this.downloadIds.set(download, did);
      this.downloadsById.set(did, download);
    }
    const finalState = download.succeeded || download.error || download.canceled;
    if (!added && !finalState && download.stopped === false) {
      // Coalesce progress updates.
      if (this.downloadTimers.has(did)) {
        return;
      }
      this.downloadTimers.set(
        did,
        setTimeout(() => {
          this.downloadTimers.delete(did);
          this.sendDownload(did, download);
        }, DOWNLOAD_PROGRESS_INTERVAL_MS)
      );
      return;
    }
    this.sendDownload(did, download);
  },

  sendDownload(did, d) {
    let state = "downloading";
    if (d.succeeded) {
      state = "done";
    } else if (d.error) {
      state = "failed";
    } else if (d.canceled) {
      state = d.hasPartialData ? "paused" : "canceled";
    } else if (d.stopped) {
      state = "paused";
    }
    this.send({
      t: "download",
      did,
      url: d.source.url.length <= MAX_URL_LENGTH ? d.source.url : d.source.url.slice(0, 2048),
      path: d.target.path,
      state,
      received: d.currentBytes,
      total: d.hasProgress ? d.totalBytes : -1,
      mime: d.contentType ?? "",
      private: !!d.source.isPrivate,
      error: d.error ? String(d.error.message ?? d.error) : "",
    });
  },

  downloadAction(did, action) {
    const d = this.downloadsById.get(did);
    if (!d) {
      return;
    }
    switch (action) {
      case "cancel":
        d.cancel().catch(() => {});
        break;
      case "pause":
        if (d.hasPartialData !== undefined) {
          d.tryToKeepPartialData = true;
        }
        d.cancel().catch(() => {});
        break;
      case "resume":
      case "retry":
        d.start().catch(() => {});
        break;
      case "open":
        if (d.succeeded) {
          d.launch().catch(() => {});
        }
        break;
      case "show":
        d.showContainingDirectory().catch(() => {});
        break;
      case "remove":
        d.finalize(true)
          .then(() => this.downloadList?.remove(d))
          .catch(() => {});
        break;
    }
  },

  /* ---------- diagnostics ---------- */

  log(text) {
    if (!this.logEnabled || !this.logPath) {
      return;
    }
    const line = `${new Date().toISOString()} ${text}\n`;
    this.logQueue = this.logQueue
      .then(() => IOUtils.writeUTF8(this.logPath, line, { mode: "appendOrCreate" }))
      .catch(() => {});
  },
};

function isTabId(id) {
  return Number.isSafeInteger(id) && id > 0;
}

/** Decodes any image Gecko supports (PNG, ICO, SVG, WebP...) and returns
 *  FAVICON_SIZE x FAVICON_SIZE straight RGBA pixels. Decoding happens on a
 *  blob: URL in the privileged engine document; SVG images run no script. */
async function rasterizeIcon(win, bytes, type, onError) {
  const blob = new win.Blob([bytes], { type: type || "image/x-icon" });
  const url = win.URL.createObjectURL(blob);
  try {
    const img = new win.Image(FAVICON_SIZE, FAVICON_SIZE);
    img.src = url;
    await img.decode();
    const canvas = win.document.createElementNS("http://www.w3.org/1999/xhtml", "canvas");
    canvas.width = FAVICON_SIZE;
    canvas.height = FAVICON_SIZE;
    const ctx = canvas.getContext("2d");
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(img, 0, 0, FAVICON_SIZE, FAVICON_SIZE);
    return new Uint8Array(ctx.getImageData(0, 0, FAVICON_SIZE, FAVICON_SIZE).data.buffer);
  } catch (e) {
    onError?.(e);
    return null;
  } finally {
    win.URL.revokeObjectURL(url);
  }
}
