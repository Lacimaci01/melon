//! The search engine dropdown next to the address field.

use super::Action;
use super::popup::{Entry, MenuItem};
use super::theme::glyph;
use crate::search::{InternalPage, SearchEngines};

/// One row per engine (the default is checked), then a link to settings.
pub fn entries(engines: &SearchEngines) -> Vec<Entry> {
    let default = engines.default_engine().id.clone();
    let mut out: Vec<Entry> = engines
        .all()
        .iter()
        .map(|e| {
            Entry::Item(
                MenuItem::new(e.name.clone(), Action::SetSearchEngine(e.id.clone()))
                    .detail(e.host().to_owned())
                    .checked(e.id == default),
            )
        })
        .collect();
    out.push(Entry::Separator);
    out.push(Entry::Item(
        MenuItem::new("Manage search engines", Action::OpenPage(InternalPage::Settings)).icon(glyph::SETTINGS),
    ));
    out
}

/// Index of the current default, for the initial keyboard selection.
pub fn selected_index(engines: &SearchEngines) -> usize {
    engines.default_index()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_engine_is_checked_and_switching_actions_exist() {
        let mut engines = SearchEngines::new(Vec::new(), "duckduckgo");
        let list = entries(&engines);
        let checked: Vec<String> = list
            .iter()
            .filter_map(|e| match e {
                Entry::Item(it) if it.checked => Some(it.label.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(checked, vec!["DuckDuckGo".to_string()]);
        assert!(matches!(&list[selected_index(&engines)], Entry::Item(it) if it.checked));
        assert!(list.iter().any(|e| matches!(e, Entry::Item(it) if it.action == Some(Action::SetSearchEngine("brave".into())))));
        engines.set_default("bing");
        assert!(matches!(&entries(&engines)[selected_index(&engines)], Entry::Item(it) if it.label == "Bing"));
    }
}
