//! Address bar input resolution: URL, search query, internal page or blocked.
//!
//! Scheme-less addresses resolve to `http://` with `schemeless = true`. The
//! engine passes that flag to Gecko's HTTPS-First mode, which tries HTTPS
//! first and falls back to HTTP only if HTTPS is unavailable (local addresses
//! are exempt). That is the "automatic HTTPS preference": it never sends a
//! user to a dead `https://` URL and never silently stays on HTTP when HTTPS
//! works.

use super::tlds::TLDS;

/// Longest input treated as a possible URL (data: URLs can be long).
const MAX_URL_INPUT: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InternalPage {
    NewTab,
    History,
    Bookmarks,
    Downloads,
    Settings,
    About,
    Diagnostics,
    Flags,
    Processes,
}

impl InternalPage {
    pub const ALL: [InternalPage; 9] = [
        Self::NewTab,
        Self::Settings,
        Self::History,
        Self::Downloads,
        Self::Bookmarks,
        Self::Diagnostics,
        Self::About,
        Self::Flags,
        Self::Processes,
    ];

    /// The page's canonical address, `melon://<name>`.
    pub fn url(&self) -> &'static str {
        match self {
            Self::NewTab => "melon://home",
            Self::History => "melon://history",
            Self::Bookmarks => "melon://bookmarks",
            Self::Downloads => "melon://downloads",
            Self::Settings => "melon://settings",
            Self::About => "melon://about",
            Self::Diagnostics => "melon://diagnostics",
            Self::Flags => "melon://flags",
            Self::Processes => "melon://processes",
        }
    }

    pub fn title(&self) -> &'static str {
        match self {
            Self::NewTab => "New Tab",
            Self::History => "History",
            Self::Bookmarks => "Bookmarks",
            Self::Downloads => "Downloads",
            Self::Settings => "Settings",
            Self::About => "About Melon",
            Self::Diagnostics => "Diagnostics",
            Self::Flags => "Experimental features",
            Self::Processes => "Processes",
        }
    }

    /// Parses `melon://history`, and the older `melon:history` form, with or
    /// without a trailing slash, in any case.
    pub fn parse(url: &str) -> Option<Self> {
        url.get(..6).filter(|s| s.eq_ignore_ascii_case("melon:"))?;
        let name = url[6..].trim_start_matches('/').trim_end_matches('/');
        match name.to_ascii_lowercase().as_str() {
            "" | "newtab" | "home" => Some(Self::NewTab),
            "history" => Some(Self::History),
            "bookmarks" => Some(Self::Bookmarks),
            "downloads" => Some(Self::Downloads),
            "settings" | "preferences" => Some(Self::Settings),
            "about" | "version" => Some(Self::About),
            "diagnostics" => Some(Self::Diagnostics),
            "flags" | "experiments" => Some(Self::Flags),
            "processes" | "tasks" => Some(Self::Processes),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolution {
    Empty,
    Navigate { url: String, schemeless: bool },
    Search { query: String },
    Internal(InternalPage),
    Blocked { scheme: String },
}

/// Schemes refused from the address bar. A typed load runs with the system
/// principal, so privileged schemes must never be reachable this way.
const BLOCKED_SCHEMES: &[&str] = &["javascript", "vbscript", "chrome", "resource", "moz-extension", "jar", "moz-src"];

/// Schemes navigated as typed.
const WEB_SCHEMES: &[&str] = &["http", "https", "file", "about", "view-source", "data"];

/// Non-web schemes handed to Gecko, which asks before opening an external app.
const EXTERNAL_SCHEMES: &[&str] =
    &["mailto", "tel", "sms", "magnet", "irc", "ircs", "news", "webcal", "geo", "xmpp", "ftp"];

pub fn resolve(input: &str) -> Resolution {
    let input = input.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if input.is_empty() {
        return Resolution::Empty;
    }
    // "? query" always searches, like the search shortcut in other browsers.
    if let Some(q) = input.strip_prefix('?') {
        let q = q.trim();
        return if q.is_empty() { Resolution::Empty } else { Resolution::Search { query: q.to_owned() } };
    }
    if input.len() > MAX_URL_INPUT {
        return Resolution::Search { query: input.chars().take(2048).collect() };
    }
    if let Some(page) = InternalPage::parse(input) {
        return Resolution::Internal(page);
    }
    if let Some(path) = windows_path(input) {
        return Resolution::Navigate { url: path, schemeless: false };
    }
    if let Some((scheme, rest)) = split_scheme(input) {
        let lower = scheme.to_ascii_lowercase();
        if BLOCKED_SCHEMES.contains(&lower.as_str()) {
            return Resolution::Blocked { scheme: lower };
        }
        if lower == "http" || lower == "https" {
            let after = rest.trim_start_matches(['/', '\\']);
            if after.is_empty() || after.starts_with(['?', '#']) {
                return Resolution::Search { query: input.to_owned() };
            }
            return Resolution::Navigate {
                url: format!("{lower}://{}", encode_spaces(after)),
                schemeless: false,
            };
        }
        if lower == "view-source" {
            return match resolve(rest) {
                Resolution::Navigate { url, .. } if !url.starts_with("view-source:") => {
                    Resolution::Navigate { url: format!("view-source:{url}"), schemeless: false }
                }
                Resolution::Blocked { scheme } => Resolution::Blocked { scheme },
                _ => Resolution::Search { query: input.to_owned() },
            };
        }
        if WEB_SCHEMES.contains(&lower.as_str()) || EXTERNAL_SCHEMES.contains(&lower.as_str()) {
            if rest.is_empty() {
                return Resolution::Search { query: input.to_owned() };
            }
            if lower != "data" && input.contains(char::is_whitespace) {
                return Resolution::Search { query: input.to_owned() };
            }
            return Resolution::Navigate { url: format!("{lower}:{rest}"), schemeless: false };
        }
        // Unknown scheme: either "host:port..." or ordinary text with a colon.
        if !looks_like_port(rest) {
            return Resolution::Search { query: input.to_owned() };
        }
    }
    if input.contains(char::is_whitespace) {
        return Resolution::Search { query: input.to_owned() };
    }
    if is_address(input) {
        return Resolution::Navigate { url: format!("http://{input}"), schemeless: true };
    }
    Resolution::Search { query: input.to_owned() }
}

/// `scheme:rest` per RFC 3986 (scheme = ALPHA *( ALPHA / DIGIT / "+" / "-" / "." )).
fn split_scheme(input: &str) -> Option<(&str, &str)> {
    let colon = input.find(':')?;
    let scheme = &input[..colon];
    let mut chars = scheme.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() || !chars.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) {
        return None;
    }
    Some((scheme, &input[colon + 1..]))
}

/// True when `rest` (after `host:`) starts with a port number.
fn looks_like_port(rest: &str) -> bool {
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let port = &rest[..end];
    !port.is_empty() && port.len() <= 5 && port.bytes().all(|b| b.is_ascii_digit())
        && port.parse::<u32>().is_ok_and(|p| p <= 65535)
}

fn encode_spaces(s: &str) -> String {
    s.replace(' ', "%20")
}

/// `C:\dir\file.html`, `C:/dir/file.html` or `\\server\share\file` to file: URL.
fn windows_path(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    let unc = input.starts_with("\\\\") && input.len() > 2 && !input[2..].starts_with('\\');
    if !drive && !unc {
        return None;
    }
    let path = input.replace('\\', "/");
    let mut url = if unc { String::from("file:") } else { String::from("file:///") };
    for ch in path.chars() {
        match ch {
            ' ' => url.push_str("%20"),
            '#' => url.push_str("%23"),
            '?' => url.push_str("%3F"),
            '%' => url.push_str("%25"),
            _ => url.push(ch),
        }
    }
    Some(url)
}

/// Does scheme-less, whitespace-free input name a host (with optional port and
/// path)? Hosts must be IP literals, `localhost`, or a domain whose top-level
/// label is a real TLD, so `notes.txt` or `3.14` stay searches.
fn is_address(input: &str) -> bool {
    let host_end = input.find(['/', '?', '#']).unwrap_or(input.len());
    let authority = &input[..host_end];
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    // Bracketed IPv6 literal, optionally with a port.
    if let Some(inner) = authority.strip_prefix('[') {
        let Some((addr, after)) = inner.split_once(']') else { return false };
        let port_ok = after.is_empty() || after.strip_prefix(':').is_some_and(|p| looks_like_port(p) && p.len() == after.len() - 1);
        return port_ok && addr.parse::<std::net::Ipv6Addr>().is_ok();
    }
    let (host, has_port) = match authority.rsplit_once(':') {
        Some((h, p)) if looks_like_port(p) && !p.contains(['/', '?', '#']) => (h, true),
        Some(_) => return false,
        None => (authority, false),
    };
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.is_empty() || host.chars().count() > 253 {
        return false;
    }
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if is_ipv4(host) {
        return true;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.iter().any(|l| !valid_label(l)) {
        return false;
    }
    if labels.len() == 1 {
        // Single-word intranet hosts are only addresses with an explicit port.
        return has_port;
    }
    let tld = labels[labels.len() - 1];
    if tld.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    known_tld(tld)
}

fn is_ipv4(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|p| {
            !p.is_empty() && p.len() <= 3 && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n <= 255)
        })
}

fn valid_label(label: &str) -> bool {
    let count = label.chars().count();
    if count == 0 || count > 63 || label.starts_with('-') || label.ends_with('-') {
        return false;
    }
    label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || (!c.is_ascii() && c.is_alphanumeric()))
}

fn known_tld(tld: &str) -> bool {
    let lower = tld.to_lowercase();
    let ascii = if lower.is_ascii() { lower } else {
        match punycode_encode(&lower) {
            Some(p) => format!("xn--{p}"),
            None => return false,
        }
    };
    TLDS.binary_search(&ascii.as_str()).is_ok()
}

/// RFC 3492 Punycode encoder (used only to look up IDN top-level labels).
pub fn punycode_encode(input: &str) -> Option<String> {
    const BASE: u32 = 36;
    const TMIN: u32 = 1;
    const TMAX: u32 = 26;
    const SKEW: u32 = 38;
    const DAMP: u32 = 700;
    const INITIAL_BIAS: u32 = 72;
    const INITIAL_N: u32 = 128;

    fn adapt(mut delta: u32, num_points: u32, first: bool) -> u32 {
        delta = if first { delta / DAMP } else { delta / 2 };
        delta += delta / num_points;
        let mut k = 0;
        while delta > ((BASE - TMIN) * TMAX) / 2 {
            delta /= BASE - TMIN;
            k += BASE;
        }
        k + (((BASE - TMIN + 1) * delta) / (delta + SKEW))
    }
    fn digit(d: u32) -> char {
        (if d < 26 { b'a' + d as u8 } else { b'0' + (d - 26) as u8 }) as char
    }

    let code_points: Vec<u32> = input.chars().map(|c| c as u32).collect();
    let mut output: String = input.chars().filter(char::is_ascii).collect();
    let basic = output.len() as u32;
    let mut handled = basic;
    if basic > 0 {
        output.push('-');
    }
    let (mut n, mut delta, mut bias) = (INITIAL_N, 0u32, INITIAL_BIAS);
    while (handled as usize) < code_points.len() {
        let m = *code_points.iter().filter(|&&c| c >= n).min()?;
        delta = delta.checked_add((m - n).checked_mul(handled + 1)?)?;
        n = m;
        for &c in &code_points {
            if c < n {
                delta = delta.checked_add(1)?;
            }
            if c == n {
                let mut q = delta;
                let mut k = BASE;
                loop {
                    let t = if k <= bias { TMIN } else if k >= bias + TMAX { TMAX } else { k - bias };
                    if q < t {
                        break;
                    }
                    output.push(digit(t + (q - t) % (BASE - t)));
                    q = (q - t) / (BASE - t);
                    k += BASE;
                }
                output.push(digit(q));
                bias = adapt(delta, handled + 1, handled == basic);
                delta = 0;
                handled += 1;
            }
        }
        delta += 1;
        n += 1;
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nav(url: &str, schemeless: bool) -> Resolution {
        Resolution::Navigate { url: url.into(), schemeless }
    }
    fn search(q: &str) -> Resolution {
        Resolution::Search { query: q.into() }
    }

    #[test]
    fn full_urls() {
        assert_eq!(resolve("https://example.com/a?b=c#d"), nav("https://example.com/a?b=c#d", false));
        assert_eq!(resolve("  HTTP://Example.com  "), nav("http://Example.com", false));
        assert_eq!(resolve("https://example.com/a b"), nav("https://example.com/a%20b", false));
        assert_eq!(resolve("about:config"), nav("about:config", false));
        assert_eq!(resolve("file:///C:/x.html"), nav("file:///C:/x.html", false));
        assert_eq!(resolve("view-source:https://example.com"), nav("view-source:https://example.com", false));
        assert_eq!(resolve("view-source:example.com"), nav("view-source:http://example.com", false));
        assert_eq!(resolve("mailto:a@b.example"), nav("mailto:a@b.example", false));
        assert_eq!(resolve("data:text/plain,hello world"), nav("data:text/plain,hello world", false));
    }

    #[test]
    fn domains_get_https_first() {
        assert_eq!(resolve("example.com"), nav("http://example.com", true));
        assert_eq!(resolve("www.example.co.uk/path?q=1"), nav("http://www.example.co.uk/path?q=1", true));
        assert_eq!(resolve("sub.domain.dev:8443/x"), nav("http://sub.domain.dev:8443/x", true));
        assert_eq!(resolve("example.com."), nav("http://example.com.", true));
        assert_eq!(resolve("EXAMPLE.ORG"), nav("http://EXAMPLE.ORG", true));
        assert_eq!(resolve("my-site.app"), nav("http://my-site.app", true));
    }

    #[test]
    fn local_and_ip_addresses() {
        assert_eq!(resolve("localhost"), nav("http://localhost", true));
        assert_eq!(resolve("localhost:3000/api"), nav("http://localhost:3000/api", true));
        assert_eq!(resolve("127.0.0.1:8080"), nav("http://127.0.0.1:8080", true));
        assert_eq!(resolve("192.168.1.1"), nav("http://192.168.1.1", true));
        assert_eq!(resolve("[::1]:8080"), nav("http://[::1]:8080", true));
        assert_eq!(resolve("intranet:8080"), nav("http://intranet:8080", true));
        assert_eq!(resolve("printer.local"), nav("http://printer.local", true));
        assert_eq!(resolve("app.test"), nav("http://app.test", true));
    }

    #[test]
    fn idn_domains() {
        assert_eq!(punycode_encode("рф").as_deref(), Some("p1ai"));
        assert_eq!(punycode_encode("bücher").as_deref(), Some("bcher-kva"));
        assert_eq!(punycode_encode("中国").as_deref(), Some("fiqs8s"));
        assert_eq!(resolve("пример.рф"), nav("http://пример.рф", true));
        assert_eq!(resolve("bücher.de"), nav("http://bücher.de", true));
    }

    #[test]
    fn searches() {
        assert_eq!(resolve("rust programming"), search("rust programming"));
        assert_eq!(resolve("rust"), search("rust"));
        assert_eq!(resolve("notes.txt"), search("notes.txt"));
        assert_eq!(resolve("report.docx"), search("report.docx"));
        // .rs is a real ccTLD (Serbia), so this one is an address.
        assert_eq!(resolve("main.rs"), nav("http://main.rs", true));
        assert_eq!(resolve("3.14"), search("3.14"));
        assert_eq!(resolve("1.2.3"), search("1.2.3"));
        assert_eq!(resolve("what is example.com"), search("what is example.com"));
        assert_eq!(resolve("user@example.com"), search("user@example.com"));
        assert_eq!(resolve("c++"), search("c++"));
        assert_eq!(resolve("foo:bar"), search("foo:bar"));
        assert_eq!(resolve("re: meeting"), search("re: meeting"));
        assert_eq!(resolve("? example.com"), search("example.com"));
        assert_eq!(resolve("http://"), search("http://"));
        assert_eq!(resolve("-bad-.com"), search("-bad-.com"));
        assert_eq!(resolve("256.1.1.1"), search("256.1.1.1"));
        assert_eq!(resolve("intranet/page"), search("intranet/page"));
    }

    #[test]
    fn blocked_and_empty() {
        assert_eq!(resolve("javascript:alert(1)"), Resolution::Blocked { scheme: "javascript".into() });
        assert_eq!(resolve("JavaScript:void(0)"), Resolution::Blocked { scheme: "javascript".into() });
        assert_eq!(resolve("chrome://melon-engine/content/engine.xhtml"), Resolution::Blocked { scheme: "chrome".into() });
        assert_eq!(resolve("view-source:javascript:x"), Resolution::Blocked { scheme: "javascript".into() });
        assert_eq!(resolve("   "), Resolution::Empty);
        assert_eq!(resolve("?"), Resolution::Empty);
    }

    #[test]
    fn internal_pages() {
        assert_eq!(resolve("melon:history"), Resolution::Internal(InternalPage::History));
        assert_eq!(resolve("melon://settings/"), Resolution::Internal(InternalPage::Settings));
        assert_eq!(resolve("MELON:downloads"), Resolution::Internal(InternalPage::Downloads));
        assert_eq!(InternalPage::parse("melon:nope"), None);
        assert_eq!(resolve("melon://home"), Resolution::Internal(InternalPage::NewTab));
        assert_eq!(resolve("melon://diagnostics"), Resolution::Internal(InternalPage::Diagnostics));
        assert_eq!(resolve("melon://about"), Resolution::Internal(InternalPage::About));
        assert_eq!(resolve("melon://flags"), Resolution::Internal(InternalPage::Flags));
        assert_eq!(resolve("MELON://Processes/"), Resolution::Internal(InternalPage::Processes));
        // Gecko's about: pages are still Gecko's.
        assert!(matches!(resolve("about:config"), Resolution::Navigate { .. }));
        for page in InternalPage::ALL {
            assert!(page.url().starts_with("melon://"));
            assert_eq!(InternalPage::parse(page.url()), Some(page));
        }
    }

    #[test]
    fn windows_paths() {
        assert_eq!(resolve(r"C:\Users\me\My Page.html"), nav("file:///C:/Users/me/My%20Page.html", false));
        assert_eq!(resolve("D:/docs/a#1.pdf"), nav("file:///D:/docs/a%231.pdf", false));
        assert_eq!(resolve(r"\\server\share\f.txt"), nav("file://server/share/f.txt", false));
    }

    #[test]
    fn tld_table_is_sorted() {
        assert!(TLDS.windows(2).all(|w| w[0] < w[1]));
        assert!(known_tld("com") && known_tld("COM") && known_tld("xn--p1ai") && !known_tld("txt"));
    }
}
