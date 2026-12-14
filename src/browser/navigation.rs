//! Turns address bar input into a navigation target, and formats URLs for display.

use crate::search::{InternalPage, Resolution, SearchEngines, resolve};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Load in Gecko. `schemeless` asks Gecko's HTTPS-First to try HTTPS first.
    Web { url: String, schemeless: bool },
    Internal(InternalPage),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputError {
    Empty,
    Blocked(String),
}

pub fn target_for_input(input: &str, engines: &SearchEngines) -> Result<Target, InputError> {
    match resolve(input) {
        Resolution::Empty => Err(InputError::Empty),
        Resolution::Navigate { url, schemeless } => Ok(Target::Web { url, schemeless }),
        Resolution::Search { query } => {
            Ok(Target::Web { url: engines.default_engine().search_url(&query), schemeless: false })
        }
        Resolution::Internal(page) => Ok(Target::Internal(page)),
        Resolution::Blocked { scheme } => Err(InputError::Blocked(scheme)),
    }
}

/// Searches with a specific engine regardless of the input's shape.
pub fn search_target(query: &str, engines: &SearchEngines, engine_id: Option<&str>) -> Option<Target> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    let engine = engine_id.and_then(|id| engines.get(id)).unwrap_or_else(|| engines.default_engine());
    Some(Target::Web { url: engine.search_url(query), schemeless: false })
}

/// Text the address bar shows for a committed URL. Blank tabs show nothing
/// (the placeholder asks for input); everything else shows the full URL so
/// the scheme is always visible.
pub fn display_url(url: &str) -> &str {
    if url.is_empty() || url == "about:blank" {
        return "";
    }
    match crate::search::InternalPage::parse(url) {
        Some(crate::search::InternalPage::NewTab) => "",
        // Melon's own pages show their canonical melon:// address.
        Some(page) => page.url(),
        None => url,
    }
}

/// The host part of an http(s) URL, for compact labels.
pub fn host_of(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    (!host.is_empty()).then_some(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_to_target() {
        let mut engines = SearchEngines::default();
        assert_eq!(
            target_for_input("example.com", &engines),
            Ok(Target::Web { url: "http://example.com".into(), schemeless: true })
        );
        assert_eq!(
            target_for_input("hello world", &engines),
            Ok(Target::Web { url: "https://www.google.com/search?q=hello+world".into(), schemeless: false })
        );
        engines.set_default("startpage");
        assert_eq!(
            target_for_input("hello world", &engines),
            Ok(Target::Web { url: "https://www.startpage.com/sp/search?query=hello+world".into(), schemeless: false })
        );
        assert_eq!(target_for_input("melon:settings", &engines), Ok(Target::Internal(InternalPage::Settings)));
        assert_eq!(target_for_input("javascript:1", &engines), Err(InputError::Blocked("javascript".into())));
        assert_eq!(target_for_input("", &engines), Err(InputError::Empty));
    }

    #[test]
    fn explicit_engine_search() {
        let engines = SearchEngines::default();
        assert_eq!(
            search_target("example.com", &engines, Some("bing")),
            Some(Target::Web { url: "https://www.bing.com/search?q=example.com".into(), schemeless: false })
        );
        assert_eq!(search_target("  ", &engines, None), None);
    }

    #[test]
    fn display_and_host() {
        assert_eq!(display_url(""), "");
        assert_eq!(display_url("melon:newtab"), "");
        assert_eq!(display_url("melon://home"), "");
        assert_eq!(display_url("melon:history"), "melon://history");
        assert_eq!(display_url("melon://flags"), "melon://flags");
        assert_eq!(display_url("https://a.example/x"), "https://a.example/x");
        assert_eq!(host_of("https://user@a.example:8080/x?y"), Some("a.example:8080"));
        assert_eq!(host_of("about:blank"), None);
    }
}
