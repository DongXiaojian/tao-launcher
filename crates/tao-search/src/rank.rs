use pinyin::ToPinyin;
use tao_core::now_secs;

use crate::AppEntry;

#[derive(Debug, Clone)]
pub(crate) struct SearchTerm {
    pub lower: String,
    pub pinyin: String,
    pub initials: String,
}

impl SearchTerm {
    pub fn new(text: &str) -> Self {
        let (pinyin, initials) = pinyin_fields(text);
        Self {
            lower: text.to_lowercase(),
            pinyin,
            initials,
        }
    }
}

pub(crate) fn pinyin_fields(name: &str) -> (String, String) {
    let mut full = String::new();
    let mut initials = String::new();

    for character in name.chars() {
        if character.is_whitespace() {
            continue;
        }

        if let Some(pinyin) = character.to_pinyin() {
            let plain = pinyin.plain();
            full.push_str(plain);
            if let Some(first) = plain.chars().next() {
                initials.push(first);
            }
        } else {
            for lower in character.to_lowercase() {
                full.push(lower);
            }
            if let Some(lower) = character.to_lowercase().next() {
                initials.push(lower);
            }
        }
    }

    (full, initials)
}

pub(crate) fn normalize_query(value: &str) -> String {
    value.trim().to_lowercase()
}

pub(crate) fn score_app(entry: &AppEntry, query: &str) -> Option<f64> {
    let usage_boost = f64::from(entry.uses.min(20)) * 5.0;
    if query.is_empty() {
        return Some(100.0 + usage_boost);
    }

    let name = &entry.name_term;
    let aliases = &entry.alias_terms;

    let base = if name.lower == query {
        1000.0
    } else if aliases.iter().any(|alias| alias.lower == query) {
        900.0
    } else if name.lower.starts_with(query) {
        800.0
    } else if aliases.iter().any(|alias| alias.lower.starts_with(query)) {
        750.0
    } else if name.lower.contains(query) {
        600.0
    } else if aliases.iter().any(|alias| alias.lower.contains(query)) {
        550.0
    } else if name.pinyin.starts_with(query) {
        520.0
    } else if aliases.iter().any(|alias| alias.pinyin.starts_with(query)) {
        500.0
    } else if name.initials.starts_with(query) {
        480.0
    } else if aliases
        .iter()
        .any(|alias| alias.initials.starts_with(query))
    {
        460.0
    } else if is_subsequence(query, &name.lower) {
        300.0
    } else {
        return None;
    };

    Some(base + usage_boost + recency_boost(entry.last_used_at))
}

fn recency_boost(last_used_at: i64) -> f64 {
    if last_used_at <= 0 {
        return 0.0;
    }

    let age = (now_secs() - last_used_at).max(0);
    if age <= 3_600 {
        30.0
    } else if age <= 86_400 {
        15.0
    } else if age <= 604_800 {
        8.0
    } else if age <= 2_592_000 {
        3.0
    } else {
        0.0
    }
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut chars = haystack.chars();
    needle
        .chars()
        .all(|wanted| chars.any(|candidate| candidate == wanted))
}
