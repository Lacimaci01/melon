// Installed into <gecko runtime>\defaults\pref\ by scripts\setup-runtime.ps1.
// AutoConfig only honours these values from the runtime (GRE) directory, never
// from a user profile. The .cfg it names is the engine host's startup hook:
// prebuilt Gecko no longer lets chrome.manifest register XPCOM components.
pref("general.config.filename", "melon.cfg");
pref("general.config.obscure_value", 0);
pref("general.config.sandbox_enabled", false);
