/* Default preferences of the Melon engine host (a Gecko -app application).
 * Rule: security features stay at Gecko defaults or stricter. Only services
 * that belong to Firefox's front end, or that Melon's Rust side owns
 * (history, session, downloads UI), are turned off here. */

// Multi-process and site isolation (Fission), explicitly on.
pref("browser.tabs.remote.autostart", true);
pref("fission.autostart", true);

// HTTPS-First: scheme-less typed input and http:// loads try HTTPS first and
// fall back to HTTP only when HTTPS is unavailable.
pref("dom.security.https_first", true);
pref("dom.security.https_first_schemeless", true);

// History is owned by melon.exe (SQLite). Gecko's Places stays off so the same
// visit is not written twice. Consequence: no :visited styling.
pref("places.history.enabled", false);

// Popups and new windows: blocked during load; allowed ones open as tabs.
pref("dom.disable_open_during_load", true);
pref("browser.link.open_newwindow", 3);
pref("browser.link.open_newwindow.restriction", 0);
pref("browser.link.open_newwindow.override.external", -1);

// Media: block audible autoplay (Gecko's desktop default), saves CPU too.
pref("media.autoplay.default", 1);

// Downloads go straight to the user's Downloads folder; melon.exe shows them.
pref("browser.download.useDownloadDir", true);
pref("browser.download.folderList", 1);
pref("browser.download.always_ask_before_handling_new_types", false);
pref("browser.download.open_pdf_attachments_inline", true);
pref("browser.helperApps.deleteTempFileOnExit", true);

// PDF viewing through Gecko's built-in pdf.js.
pref("pdfjs.disabled", false);
pref("pdfjs.enabledCache.state", true);

// Certificate and network error pages (toolkit's about:neterror/certerror).
// The page reads these prefs without fallbacks; they are defined in Firefox's
// front end, which is not loaded, so without them the page script throws and
// the page shows no text. Values as in Firefox, except:
// * hideAddException: Melon never offers "Accept the Risk and Continue". A
//   certificate error cannot be bypassed from the error page (stricter than
//   Gecko's default; Melon never bypasses TLS verification).
pref("security.certerror.hideAddException", true);
pref("security.certerrors.permanentOverride", false);
pref("security.certerrors.mitm.priming.enabled", true);
// "Learn more" links on error pages go to Mozilla's support articles, which
// describe Gecko's error pages.
pref("app.support.baseURL", "https://support.mozilla.org/1/firefox/%VERSION%/%OS%/%LOCALE%/");

// Front-end features that need Firefox's UI, which is not loaded.
pref("signon.rememberSignons", false);
pref("browser.formfill.enable", false);
pref("extensions.formautofill.addresses.enabled", false);
pref("extensions.formautofill.creditCards.enabled", false);

// No telemetry or data reporting from the engine host.
pref("toolkit.telemetry.enabled", false);
pref("toolkit.telemetry.unified", false);
pref("toolkit.telemetry.archive.enabled", false);
pref("datareporting.healthreport.uploadEnabled", false);
pref("datareporting.policy.dataSubmissionEnabled", false);
pref("datareporting.usage.uploadEnabled", false);

// Background pings to Mozilla endpoints that only Firefox's UI uses.
pref("network.captive-portal-service.enabled", false);
pref("network.connectivity-service.enabled", false);

// Google Safe Browsing requires an API key issued to the product; Mozilla's key
// belongs to Firefox. Off until Melon has its own key (documented gap).
pref("browser.safebrowsing.malware.enabled", false);
pref("browser.safebrowsing.phishing.enabled", false);
pref("browser.safebrowsing.downloads.enabled", false);
pref("browser.safebrowsing.blockedURIs.enabled", false);

// Add-ons are not supported by the engine host.
pref("extensions.enabledScopes", 1);
pref("extensions.autoDisableScopes", 15);
pref("extensions.update.enabled", false);
pref("extensions.getAddons.cache.enabled", false);

// Startup: no safe-mode prompt after crashes, no first-run pages.
pref("toolkit.startup.max_resumed_crashes", -1);
pref("browser.startup.homepage_override.mstone", "ignore");

// Engine host diagnostics (melon-engine.log in the engine profile).
pref("melon.engine.log", false);
