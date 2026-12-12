/* Parent side of the MelonPage actor. Content processes are untrusted, so
 * every field is type-checked and size-limited before it reaches the engine
 * controller (and from there melon.exe). */

const lazy = {};
ChromeUtils.defineESModuleGetters(lazy, {
  MelonEngine: "resource://melon-engine/Engine.sys.mjs",
});

const TEXT_MAX = 10 * 1024;
const ICON_MAX_BYTES = 512 * 1024;

function str(value, max = TEXT_MAX) {
  return typeof value === "string" ? value.slice(0, max) : "";
}

export class MelonPageParent extends JSWindowActorParent {
  receiveMessage({ name, data }) {
    const browser = this.browsingContext.top?.embedderElement;
    if (!browser || !data || typeof data !== "object") {
      return;
    }
    switch (name) {
      case "Icon":
        if (
          this.browsingContext.parent === null &&
          data.bytes instanceof ArrayBuffer &&
          data.bytes.byteLength <= ICON_MAX_BYTES
        ) {
          lazy.MelonEngine.onPageIcon(browser, {
            url: str(data.url),
            bytes: data.bytes,
            type: str(data.type, 100),
          });
        }
        break;
      case "ContextMenu":
        lazy.MelonEngine.onContextMenu(browser, {
          link: str(data.link),
          link_text: str(data.link_text, 500),
          media: str(data.media),
          media_kind: ["image", "video", "audio"].includes(data.media_kind) ? data.media_kind : "",
          selection: str(data.selection),
          editable: data.editable === true,
          frame: data.frame === true,
          page: str(data.page),
        });
        break;
    }
  }
}
