//! Search engines: built-in list, custom engines, URL template expansion.

use std::fmt;

/// Placeholder replaced by the encoded query in a search URL template.
pub const SEARCH_TERMS: &str = "{searchTerms}";
const MAX_NAME_CHARS: usize = 64;
const MAX_TEMPLATE_BYTES: usize = 2048;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchEngine {
    /// Stable identifier: built-ins use fixed ids, custom engines `custom-<n>`.
    pub id: String,
    pub name: String,
    pub template: String,
    pub builtin: bool,
}

impl SearchEngine {
    /// Builds the search URL for `query` (already trimmed by the caller).
    pub fn search_url(&self, query: &str) -> String {
        self.template.replace(SEARCH_TERMS, &encode_query(query))
    }

    /// Hostname shown in the selector next to the name, e.g. `duckduckgo.com`.
    pub fn host(&self) -> &str {
        let rest = self.template.split_once("://").map_or("", |(_, r)| r);
        let end = rest.find(['/', '?', '#', ':']).unwrap_or(rest.len());
        rest[..end].strip_prefix("www.").unwrap_or(&rest[..end])
    }
}

/// The search engines Melon ships with, in selector order.
pub fn builtin_engines() -> Vec<SearchEngine> {
    const LIST: [(&str, &str, &str); 6] = [
        ("google", "Google", "https://www.google.com/search?q={searchTerms}"),
        ("bing", "Bing", "https://www.bing.com/search?q={searchTerms}"),
        ("duckduckgo", "DuckDuckGo", "https://duckduckgo.com/?q={searchTerms}"),
        ("brave", "Brave Search", "https://search.brave.com/search?q={searchTerms}"),
        ("ecosia", "Ecosia", "https://www.ecosia.org/search?q={searchTerms}"),
        ("startpage", "Startpage", "https://www.startpage.com/sp/search?query={searchTerms}"),
    ];
    LIST.iter()
        .map(|(id, name, template)| SearchEngine {
            id: (*id).into(),
            name: (*name).into(),
            template: (*template).into(),
            builtin: true,
        })
        .collect()
}

pub const DEFAULT_ENGINE_ID: &str = "google";

/// Percent-encodes a query for a URL query component
/// (`application/x-www-form-urlencoded` style: space becomes `+`).
pub fn encode_query(query: &str) -> String {
    let mut out = String::with_capacity(query.len() * 3);
    for &b in query.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0xF) as usize] as char);
            }
        }
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
pub enum EngineError {
    EmptyName,
    NameTooLong,
    DuplicateName,
    TemplateTooLong,
    TemplateNotHttps,
    TemplateMissingTerms,
    TemplateInvalid,
    NotFound,
    BuiltinReadOnly,
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::EmptyName => "The name is empty.",
            Self::NameTooLong => "The name is longer than 64 characters.",
            Self::DuplicateName => "A search engine with this name already exists.",
            Self::TemplateTooLong => "The URL is longer than 2048 characters.",
            Self::TemplateNotHttps => "The URL must start with https:// (or http:// for localhost).",
            Self::TemplateMissingTerms => "The URL must contain {searchTerms} where the query goes.",
            Self::TemplateInvalid => "The URL is not valid.",
            Self::NotFound => "No such search engine.",
            Self::BuiltinReadOnly => "Built-in search engines cannot be removed.",
        })
    }
}

impl std::error::Error for EngineError {}

/// Validates a custom search URL template.
pub fn validate_template(template: &str) -> Result<(), EngineError> {
    if template.len() > MAX_TEMPLATE_BYTES {
        return Err(EngineError::TemplateTooLong);
    }
    if !template.contains(SEARCH_TERMS) {
        return Err(EngineError::TemplateMissingTerms);
    }
    if template.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(EngineError::TemplateInvalid);
    }
    let lower = template.to_ascii_lowercase();
    let (scheme, rest) = lower.split_once("://").ok_or(EngineError::TemplateInvalid)?;
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..host_end];
    let host = authority.rsplit_once(':').map_or(authority, |(h, port)| {
        if port.chars().all(|c| c.is_ascii_digit()) { h } else { authority }
    });
    if host.is_empty() || host.contains('{') || host.contains('}') || host.contains('@') {
        return Err(EngineError::TemplateInvalid);
    }
    let local = host == "localhost" || host == "127.0.0.1" || host == "[::1]";
    match scheme {
        "https" => Ok(()),
        "http" if local => Ok(()),
        "http" => Err(EngineError::TemplateNotHttps),
        _ => Err(EngineError::TemplateNotHttps),
    }
}

/// The set of engines available in the selector plus the current default.
#[derive(Clone, Debug)]
pub struct SearchEngines {
    engines: Vec<SearchEngine>,
    default: usize,
}

impl Default for SearchEngines {
    fn default() -> Self {
        Self::new(Vec::new(), DEFAULT_ENGINE_ID)
    }
}

impl SearchEngines {
    /// Built-ins followed by `custom`; unknown `default_id` falls back to Google.
    pub fn new(custom: Vec<SearchEngine>, default_id: &str) -> Self {
        let mut engines = builtin_engines();
        engines.extend(custom.into_iter().map(|mut e| {
            e.builtin = false;
            e
        }));
        let default = engines.iter().position(|e| e.id == default_id).unwrap_or(0);
        Self { engines, default }
    }

    pub fn all(&self) -> &[SearchEngine] {
        &self.engines
    }

    pub fn default_engine(&self) -> &SearchEngine {
        &self.engines[self.default]
    }

    pub fn default_index(&self) -> usize {
        self.default
    }

    pub fn get(&self, id: &str) -> Option<&SearchEngine> {
        self.engines.iter().find(|e| e.id == id)
    }

    /// Makes `id` the default. Returns false (and changes nothing) if unknown.
    pub fn set_default(&mut self, id: &str) -> bool {
        match self.engines.iter().position(|e| e.id == id) {
            Some(i) => {
                self.default = i;
                true
            }
            None => false,
        }
    }

    pub fn custom(&self) -> impl Iterator<Item = &SearchEngine> {
        self.engines.iter().filter(|e| !e.builtin)
    }

    /// Adds a custom engine and returns its id.
    pub fn add_custom(&mut self, name: &str, template: &str) -> Result<String, EngineError> {
        let name = name.trim();
        let template = template.trim();
        if name.is_empty() {
            return Err(EngineError::EmptyName);
        }
        if name.chars().count() > MAX_NAME_CHARS {
            return Err(EngineError::NameTooLong);
        }
        if self.engines.iter().any(|e| e.name.eq_ignore_ascii_case(name)) {
            return Err(EngineError::DuplicateName);
        }
        validate_template(template)?;
        let next = self
            .custom()
            .filter_map(|e| e.id.strip_prefix("custom-")?.parse::<u32>().ok())
            .max()
            .map_or(1, |n| n + 1);
        let id = format!("custom-{next}");
        self.engines.push(SearchEngine {
            id: id.clone(),
            name: name.to_owned(),
            template: template.to_owned(),
            builtin: false,
        });
        Ok(id)
    }

    /// Removes a custom engine. If it was the default, Google becomes default.
    pub fn remove_custom(&mut self, id: &str) -> Result<(), EngineError> {
        let index = self.engines.iter().position(|e| e.id == id).ok_or(EngineError::NotFound)?;
        if self.engines[index].builtin {
            return Err(EngineError::BuiltinReadOnly);
        }
        let default_id = self.default_engine().id.clone();
        self.engines.remove(index);
        self.default = self.engines.iter().position(|e| e.id == default_id).unwrap_or(0);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_templates_match_spec() {
        let engines = builtin_engines();
        let ids: Vec<_> = engines.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["google", "bing", "duckduckgo", "brave", "ecosia", "startpage"]);
        for e in &engines {
            assert!(validate_template(&e.template).is_ok(), "{}", e.template);
        }
    }

    #[test]
    fn search_urls_for_every_builtin() {
        let q = "rust gecko";
        let expected = [
            "https://www.google.com/search?q=rust+gecko",
            "https://www.bing.com/search?q=rust+gecko",
            "https://duckduckgo.com/?q=rust+gecko",
            "https://search.brave.com/search?q=rust+gecko",
            "https://www.ecosia.org/search?q=rust+gecko",
            "https://www.startpage.com/sp/search?query=rust+gecko",
        ];
        for (engine, url) in builtin_engines().iter().zip(expected) {
            assert_eq!(engine.search_url(q), url);
        }
    }

    #[test]
    fn encodes_reserved_and_unicode() {
        assert_eq!(encode_query("a+b=c&d"), "a%2Bb%3Dc%26d");
        assert_eq!(encode_query("100% #1 /?"), "100%25+%231+%2F%3F");
        assert_eq!(encode_query("ünïcödé"), "%C3%BCn%C3%AFc%C3%B6d%C3%A9");
        assert_eq!(encode_query("日本"), "%E6%97%A5%E6%9C%AC");
        assert_eq!(encode_query("safe-_.~AZaz09"), "safe-_.~AZaz09");
        assert_eq!(encode_query("\"<script>\""), "%22%3Cscript%3E%22");
    }

    #[test]
    fn template_validation() {
        assert_eq!(validate_template("https://s.example/?q={searchTerms}"), Ok(()));
        assert_eq!(validate_template("http://localhost:8080/?q={searchTerms}"), Ok(()));
        assert_eq!(validate_template("http://s.example/?q={searchTerms}"), Err(EngineError::TemplateNotHttps));
        assert_eq!(validate_template("https://s.example/?q="), Err(EngineError::TemplateMissingTerms));
        assert_eq!(validate_template("javascript:{searchTerms}"), Err(EngineError::TemplateInvalid));
        assert_eq!(validate_template("ftp://s.example/{searchTerms}"), Err(EngineError::TemplateNotHttps));
        assert_eq!(validate_template("https://{searchTerms}.example/"), Err(EngineError::TemplateInvalid));
        assert_eq!(validate_template("https://user@evil.example/?q={searchTerms}"), Err(EngineError::TemplateInvalid));
        assert_eq!(validate_template("https://s.example/?q={searchTerms} x"), Err(EngineError::TemplateInvalid));
    }

    #[test]
    fn switching_default_engine() {
        let mut set = SearchEngines::default();
        assert_eq!(set.default_engine().id, "google");
        assert!(set.set_default("duckduckgo"));
        assert_eq!(set.default_engine().name, "DuckDuckGo");
        assert_eq!(set.default_engine().search_url("x y"), "https://duckduckgo.com/?q=x+y");
        assert!(!set.set_default("nope"));
        assert_eq!(set.default_engine().id, "duckduckgo");
        let unknown = SearchEngines::new(Vec::new(), "missing");
        assert_eq!(unknown.default_engine().id, "google");
    }

    #[test]
    fn custom_engines() {
        let mut set = SearchEngines::default();
        let id = set.add_custom("Wiki", "https://en.wikipedia.org/w/index.php?search={searchTerms}").unwrap();
        assert_eq!(id, "custom-1");
        assert_eq!(set.add_custom("wiki", "https://x.example/?q={searchTerms}"), Err(EngineError::DuplicateName));
        assert_eq!(set.add_custom("  ", "https://x.example/?q={searchTerms}"), Err(EngineError::EmptyName));
        assert!(set.set_default(&id));
        assert_eq!(
            set.default_engine().search_url("Rust (language)"),
            "https://en.wikipedia.org/w/index.php?search=Rust+%28language%29"
        );
        assert_eq!(set.remove_custom("google"), Err(EngineError::BuiltinReadOnly));
        set.remove_custom(&id).unwrap();
        assert_eq!(set.default_engine().id, "google");
        let id2 = set.add_custom("A", "https://a.example/?q={searchTerms}").unwrap();
        let id3 = set.add_custom("B", "https://b.example/?q={searchTerms}").unwrap();
        assert_eq!((id2.as_str(), id3.as_str()), ("custom-1", "custom-2"));
        let restored = SearchEngines::new(set.custom().cloned().collect(), "custom-2");
        assert_eq!(restored.default_engine().name, "B");
        assert_eq!(restored.all().len(), 8);
    }

    #[test]
    fn host_for_display() {
        let set = SearchEngines::default();
        assert_eq!(set.get("google").unwrap().host(), "google.com");
        assert_eq!(set.get("brave").unwrap().host(), "search.brave.com");
    }
}
