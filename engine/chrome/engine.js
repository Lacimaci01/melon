"use strict";
{
  const { MelonEngine } = ChromeUtils.importESModule(
    "resource://melon-engine/Engine.sys.mjs"
  );
  window.addEventListener("load", () => MelonEngine.attachWindow(window), {
    once: true,
  });
}
