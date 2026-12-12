/* Runs in content processes. Reports the page's favicon (fetched here, with
 * the page's own principal, CSP and referrer, as Firefox does) and the target
 * of context-menu clicks. Everything sent to the parent is plain data. */

const lazy = {};
ChromeUtils.defineESModuleGetters(lazy, {
  NetUtil: "resource://gre/modules/NetUtil.sys.mjs",
});

const ICON_MAX_BYTES = 512 * 1024;
const TEXT_MAX = 10 * 1024;
const PREFERRED_ICON_SIZE = 32;

export class MelonPageChild extends JSWindowActorChild {
  #candidates = [];
  #ready = false;
  #sentUrl = null;
  #channel = null;

  handleEvent(event) {
    switch (event.type) {
      case "DOMLinkAdded":
      case "DOMLinkChanged":
        if (!this.browsingContext.parent) {
          this.#onLink(event.target);
        }
        break;
      case "DOMContentLoaded":
      case "pageshow":
        if (!this.browsingContext.parent && event.target === this.document) {
          this.#ready = true;
          this.#sendBestIcon();
        }
        break;
      case "contextmenu":
        this.#onContextMenu(event);
        break;
    }
  }

  didDestroy() {
    this.#channel?.cancel(Cr.NS_BINDING_ABORTED);
    this.#channel = null;
  }

  #onLink(link) {
    if (!link || link.localName !== "link" || link.ownerDocument !== this.document) {
      return;
    }
    const rels = new Set((link.rel || "").toLowerCase().split(/\s+/));
    const isIcon = rels.has("icon");
    const isTouch = rels.has("apple-touch-icon") || rels.has("apple-touch-icon-precomposed");
    if ((!isIcon && !isTouch) || !link.href) {
      return;
    }
    this.#candidates = this.#candidates.filter(c => c.node !== link);
    this.#candidates.push({ node: link, href: link.href, touch: !isIcon, score: scoreIcon(link) });
    if (this.#ready) {
      this.#sendBestIcon();
    }
  }

  #sendBestIcon() {
    const doc = this.document;
    let best = null;
    for (const c of this.#candidates) {
      if (c.node.isConnected && (!best || c.touch < best.touch || (c.touch === best.touch && c.score > best.score))) {
        best = c;
      }
    }
    let iconURI;
    let node = doc;
    try {
      if (best) {
        iconURI = Services.io.newURI(best.href);
        node = best.node;
      } else if (doc.documentURIObject?.schemeIs("http") || doc.documentURIObject?.schemeIs("https")) {
        iconURI = Services.io.newURI("/favicon.ico", null, doc.documentURIObject);
      }
    } catch (e) {
      return;
    }
    if (!iconURI || iconURI.spec === this.#sentUrl) {
      return;
    }
    if (!["http", "https", "data", "blob"].includes(iconURI.scheme)) {
      return;
    }
    this.#sentUrl = iconURI.spec;
    this.#fetchIcon(iconURI, node);
  }

  #fetchIcon(iconURI, node) {
    this.#channel?.cancel(Cr.NS_BINDING_ABORTED);
    let securityFlags = Ci.nsILoadInfo.SEC_ALLOW_CROSS_ORIGIN_INHERITS_SEC_CONTEXT;
    if (node.crossOrigin === "anonymous") {
      securityFlags = Ci.nsILoadInfo.SEC_REQUIRE_CORS_INHERITS_SEC_CONTEXT;
    } else if (node.crossOrigin === "use-credentials") {
      securityFlags =
        Ci.nsILoadInfo.SEC_REQUIRE_CORS_INHERITS_SEC_CONTEXT | Ci.nsILoadInfo.SEC_COOKIES_INCLUDE;
    }
    let channel;
    try {
      channel = Services.io.newChannelFromURI(
        iconURI,
        node,
        node.nodePrincipal,
        node.nodePrincipal,
        securityFlags | Ci.nsILoadInfo.SEC_DISALLOW_SCRIPT,
        Ci.nsIContentPolicy.TYPE_INTERNAL_IMAGE_FAVICON
      );
      if (channel instanceof Ci.nsIHttpChannel) {
        const referrerInfo = Cc["@mozilla.org/referrer-info;1"].createInstance(Ci.nsIReferrerInfo);
        if (node.nodeType === node.DOCUMENT_NODE) {
          referrerInfo.initWithDocument(node);
        } else {
          referrerInfo.initWithElement(node);
        }
        channel.referrerInfo = referrerInfo;
      }
    } catch (e) {
      return;
    }
    this.#channel = channel;
    const url = iconURI.spec;
    lazy.NetUtil.asyncFetch(channel, (stream, status, request) => {
      if (this.#channel !== channel) {
        return;
      }
      this.#channel = null;
      try {
        if (!Components.isSuccessCode(status)) {
          return;
        }
        if (request instanceof Ci.nsIHttpChannel && !request.requestSucceeded) {
          return;
        }
        const available = stream.available();
        if (!available || available > ICON_MAX_BYTES) {
          return;
        }
        const bytes = lazy.NetUtil.readInputStream(stream, available);
        const type = request.QueryInterface(Ci.nsIChannel).contentType || "";
        this.sendAsyncMessage("Icon", { url, bytes, type });
      } catch (e) {
        // A missing or undecodable icon is normal; the tab keeps its default.
      } finally {
        stream.close();
      }
    });
  }

  #onContextMenu(event) {
    // Respect pages that provide their own menu, unless Shift is held.
    if (event.defaultPrevented && !event.shiftKey) {
      return;
    }
    const target = event.composedTarget ?? event.target;
    if (!target || target.nodeType !== target.ELEMENT_NODE) {
      return;
    }
    const info = {
      link: "",
      link_text: "",
      media: "",
      media_kind: "",
      selection: "",
      editable: false,
      frame: !!this.browsingContext.parent,
      page: this.document.documentURI.slice(0, TEXT_MAX),
    };

    const link = target.closest?.("a[href], area[href]");
    if (link?.href) {
      info.link = String(link.href).slice(0, TEXT_MAX);
      info.link_text = (link.textContent || "").trim().slice(0, 500);
    }
    if (target.localName === "img" && (target.currentSrc || target.src)) {
      info.media = String(target.currentSrc || target.src).slice(0, TEXT_MAX);
      info.media_kind = "image";
    } else if ((target.localName === "video" || target.localName === "audio") && target.currentSrc) {
      info.media = String(target.currentSrc).slice(0, TEXT_MAX);
      info.media_kind = target.localName;
    }

    const isTextInput =
      target.localName === "textarea" ||
      (target.localName === "input" &&
        ["text", "search", "url", "email", "tel", "password", "number", ""].includes(target.type));
    if (isTextInput) {
      info.editable = !target.readOnly && !target.disabled;
      if (target.type !== "password" && typeof target.selectionStart === "number") {
        info.selection = target.value
          .substring(target.selectionStart, target.selectionEnd)
          .slice(0, TEXT_MAX);
      }
    } else {
      info.editable = !!target.isContentEditable;
      info.selection = String(this.contentWindow.getSelection() ?? "").slice(0, TEXT_MAX);
    }
    this.sendAsyncMessage("ContextMenu", info);
  }
}

function scoreIcon(link) {
  const type = (link.type || "").toLowerCase();
  if (type === "image/svg+xml" || /\.svg($|[?#])/i.test(link.href)) {
    return 1000;
  }
  const sizes = (link.sizes?.value || "").toLowerCase();
  if (sizes === "any") {
    return 900;
  }
  let best = 0;
  for (const s of sizes.split(/\s+/)) {
    const m = /^(\d+)x(\d+)$/.exec(s);
    if (m) {
      const size = parseInt(m[1], 10);
      // Closest to the preferred size, larger beats smaller.
      const score = size >= PREFERRED_ICON_SIZE ? 500 - (size - PREFERRED_ICON_SIZE) : size;
      best = Math.max(best, score);
    }
  }
  return best || 100;
}
