//! What a tool and its fields are called in the language of the interface.
//!
//! The registry is English, and it stays the one place a tool is described: the
//! MCP server and the tests read it too. German sits beside it in one text file,
//! looked up by tool id and by English label, so a translator needs no Rust and a
//! label shared by twelve tools is translated once.
use crate::i18n::{I18n, Locale};
use gpui::App;
use rp_devtools::Tool;
use std::collections::HashMap;
use std::sync::OnceLock;

const DE: &str = include_str!("../locales/tools.de-DE.txt");

#[derive(Default)]
struct Texts {
    tools: HashMap<&'static str, (&'static str, &'static str)>,
    labels: HashMap<&'static str, &'static str>,
}

fn german() -> &'static Texts {
    static TEXTS: OnceLock<Texts> = OnceLock::new();
    TEXTS.get_or_init(|| {
        let mut texts = Texts::default();
        for line in DE.lines() {
            if line.is_empty() || line.starts_with("# ") {
                continue;
            }
            // Labels first: one of them may contain a `|`, no tool line has ` => `.
            if let Some((english, german)) = line.split_once(" => ") {
                texts.labels.insert(english, german);
            } else if let Some((id, rest)) = line.split_once('|')
                && let Some((name, description)) = rest.split_once('|')
            {
                texts.tools.insert(id, (name, description));
            }
        }
        texts
    })
}

fn texts(l: &I18n) -> Option<&'static Texts> {
    match l.locale() {
        Locale::EnUs => None,
        Locale::DeDe => Some(german()),
    }
}

pub fn name_in(l: &I18n, tool: &Tool) -> &'static str {
    texts(l)
        .and_then(|t| t.tools.get(tool.id))
        .map_or(tool.name, |(name, _)| name)
}

pub fn description_in(l: &I18n, tool: &Tool) -> &'static str {
    texts(l)
        .and_then(|t| t.tools.get(tool.id))
        .map_or(tool.description, |(_, description)| description)
}

pub fn name(cx: &App, tool: &Tool) -> &'static str {
    name_in(cx.global::<I18n>(), tool)
}

pub fn description(cx: &App, tool: &Tool) -> &'static str {
    description_in(cx.global::<I18n>(), tool)
}

/// A field's label or an option. What the file does not list reads the same in
/// both languages — "JSON", "SHA-256" — and comes back as it is.
pub fn label(cx: &App, english: &'static str) -> &'static str {
    texts(cx.global::<I18n>())
        .and_then(|t| t.labels.get(english).copied())
        .unwrap_or(english)
}

/// [`rp_devtools::search`], and every tool whose name or description on screen has
/// all the words. English keeps working: "uuid" and "hash" are what people type.
pub fn search(l: &I18n, query: &str) -> Vec<&'static Tool> {
    let found = rp_devtools::search(query);
    if texts(l).is_none() || query.trim().is_empty() {
        return found;
    }
    let q = query.trim().to_lowercase();
    rp_devtools::all()
        .iter()
        .copied()
        .filter(|tool| {
            let shown = format!("{} {}", name_in(l, tool), description_in(l, tool)).to_lowercase();
            found.iter().any(|f| f.id == tool.id)
                || q.split_whitespace().all(|word| shown.contains(word))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_tool_has_a_german_name_and_description_and_no_line_is_left_over() {
        let ids: HashSet<&str> = rp_devtools::all().iter().map(|t| t.id).collect();
        let translated: HashSet<&str> = german().tools.keys().copied().collect();
        assert_eq!(
            ids.symmetric_difference(&translated).collect::<Vec<_>>(),
            Vec::<&&str>::new()
        );
        for (id, (name, description)) in &german().tools {
            assert!(!name.trim().is_empty(), "{id}");
            assert!(!description.trim().is_empty(), "{id}");
        }
    }

    /// Two tools under one name are two rows nobody can tell apart.
    #[test]
    fn german_names_are_unique() {
        let names: HashSet<&str> = german().tools.values().map(|(name, _)| *name).collect();
        assert_eq!(names.len(), german().tools.len());
    }

    /// A label reworded in the registry silently falls back to English; this is
    /// what notices.
    #[test]
    fn every_translated_label_is_still_a_label() {
        let used: HashSet<&str> = rp_devtools::all()
            .iter()
            .flat_map(|t| t.fields)
            .flat_map(|f| std::iter::once(f.label).chain(f.options.iter().copied()))
            .collect();
        let stale: Vec<_> = german()
            .labels
            .keys()
            .filter(|l| !used.contains(*l))
            .collect();
        assert!(stale.is_empty(), "{stale:?}");
    }

    /// And the other way round: a new field label is either translated or listed
    /// here as the same word in both languages.
    #[test]
    fn every_label_is_translated_or_the_same_in_german() {
        const SAME: &[&str] = &[
            "Base64",
            "Domain",
            "Format",
            "JSON",
            "Markdown",
            "Name (v3/v5)",
            "SQL",
            "Snowflake",
            "TOML",
            "Text",
            "XML",
            "YAML",
        ];
        let missing: HashSet<&str> = rp_devtools::all()
            .iter()
            .flat_map(|t| t.fields)
            .map(|f| f.label)
            .filter(|l| !german().labels.contains_key(l) && !SAME.contains(l))
            .collect();
        assert!(missing.is_empty(), "{missing:?}");
    }

    #[test]
    fn the_search_finds_a_tool_by_either_name() {
        let de = I18n::new(Locale::DeDe);
        for query in [
            "stoppuhr",
            "chronometer",
            "farben umrechnen",
            "zahlen römische",
        ] {
            assert!(!search(&de, query).is_empty(), "{query}");
        }
        let en = I18n::new(Locale::EnUs);
        assert!(search(&en, "stoppuhr").is_empty());
    }
}
