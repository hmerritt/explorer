//! Deliberately bounded publisher CSS: simple/descendant selectors and reading
//! layout properties. Resources are resolved inside the archive only.
use std::{collections::BTreeMap, sync::Arc};
type Rule = (String, Vec<(String, String, bool)>);

#[derive(Clone, Debug)]
pub(super) struct ElementStyle {
    pub tag: String,
    pub id: String,
    pub classes: Vec<String>,
}

#[derive(Default)]
pub(super) struct Stylesheet {
    rules: Vec<Arc<Rule>>,
}

pub(super) fn screen_media(media: &str) -> bool {
    media.trim().is_empty()
        || media.split(',').any(|query| {
            matches!(
                query.trim().to_ascii_lowercase().as_str(),
                "screen" | "all" | "only screen" | "not print"
            )
        })
}

fn declarations(text: &str) -> Vec<(String, String, bool)> {
    let mut result = Vec::new();
    for (name, value, important) in text.split(';').filter_map(|entry| {
        let (name, value) = entry.split_once(':')?;
        let value = value.trim().to_ascii_lowercase();
        let important = value.ends_with("!important");
        Some((
            name.trim().to_ascii_lowercase(),
            value.trim_end_matches("!important").trim().to_owned(),
            important,
        ))
    }) {
        if name == "margin" {
            let parts = value.split_whitespace().collect::<Vec<_>>();
            if (1..=4).contains(&parts.len()) {
                result.push(("margin-top".into(), parts[0].into(), important));
                result.push((
                    "margin-bottom".into(),
                    parts.get(2).unwrap_or(&parts[0]).to_string(),
                    important,
                ));
            }
        } else {
            result.push((name, value, important));
        }
    }
    result
}

impl Stylesheet {
    pub fn extend(&mut self, other: &Self) {
        self.rules
            .extend(other.rules.iter().take(4096 - self.rules.len()).cloned());
    }

    pub fn append(&mut self, css: &str) {
        let mut clean = String::new();
        let mut remaining = css;
        while let Some((before, after)) = remaining.split_once("/*") {
            clean.push_str(before);
            let Some((_, tail)) = after.split_once("*/") else {
                return;
            };
            remaining = tail;
        }
        clean.push_str(remaining);
        self.append_rules(&clean, 0);
    }

    fn append_rules(&mut self, mut tail: &str, nesting: usize) {
        if nesting > 8 {
            return;
        }

        while let Some(open) = tail.find('{') {
            // An ignored statement such as @import must not swallow the next rule.
            let selector = tail[..open].rsplit(';').next().unwrap_or_default().trim();
            let mut depth = 1;
            let mut close = None;
            for (offset, ch) in tail[open + 1..].char_indices() {
                match ch {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    close = Some(open + 1 + offset);
                    break;
                }
            }
            let Some(close) = close else {
                break;
            };
            if let Some(media) = selector.strip_prefix("@media") {
                if screen_media(media) {
                    self.append_rules(&tail[open + 1..close], nesting + 1);
                }
            } else if !selector.contains('@') && !tail[open + 1..close].contains('{') {
                for selector in selector.split(',') {
                    if self.rules.len() >= 4096 {
                        return;
                    }
                    if selector.len() > 512 || close - open > 16384 {
                        continue;
                    }
                    self.rules.push(Arc::new((
                        selector.trim().replace('>', " > "),
                        declarations(&tail[open + 1..close]),
                    )));
                }
            }
            tail = &tail[close + 1..];
        }
    }

    pub fn properties(&self, ancestry: &[ElementStyle], inline: &str) -> BTreeMap<String, String> {
        let mut cascade: BTreeMap<String, ((bool, usize, usize), String)> = BTreeMap::new();
        for (order, rule) in self.rules.iter().enumerate() {
            let (selector, properties) = rule.as_ref();
            if matches_selector(selector, ancestry) {
                let specificity = selector.matches('#').count() * 100
                    + selector.matches('.').count() * 10
                    + selector
                        .split_whitespace()
                        .filter(|part| part.chars().next().is_some_and(char::is_alphabetic))
                        .count();
                for (name, value, important) in properties {
                    let rank = (*important, specificity, order);
                    if cascade.get(name).is_none_or(|(old, _)| rank >= *old) {
                        cascade.insert(name.clone(), (rank, value.clone()));
                    }
                }
            }
        }
        for (name, value, important) in declarations(inline) {
            let rank = (important, 1000, self.rules.len());
            if cascade.get(&name).is_none_or(|(old, _)| rank >= *old) {
                cascade.insert(name, (rank, value));
            }
        }
        cascade
            .into_iter()
            .map(|(name, (_, value))| (name, value))
            .collect()
    }
}

fn matches_simple(selector: &str, element: &ElementStyle) -> bool {
    if selector.contains([':', '[', ']', '+', '~', '>']) {
        return false;
    }
    // Split components without losing whether they are a class or ID.
    let mut start = 0;
    let mut components = Vec::new();
    for (index, ch) in selector.char_indices() {
        if (ch == '.' || ch == '#') && index > start {
            components.push(&selector[start..index]);
            start = index;
        }
    }
    components.push(&selector[start..]);
    components.iter().all(|part| match part.as_bytes().first() {
        Some(b'.') => element.classes.iter().any(|class| class == &part[1..]),
        Some(b'#') => element.id == part[1..],
        _ => *part == "*" || part.eq_ignore_ascii_case(&element.tag),
    })
}

fn matches_selector(selector: &str, ancestry: &[ElementStyle]) -> bool {
    let mut parts = selector.split_whitespace().rev();
    let Some(last) = parts.next() else {
        return false;
    };
    let Some((current, parents)) = ancestry.split_last() else {
        return false;
    };
    if !matches_simple(last, current) {
        return false;
    }
    let mut parents = parents.iter().rev();
    while let Some(part) = parts.next() {
        if part == ">" {
            let (Some(parent), Some(selector)) = (parents.next(), parts.next()) else {
                return false;
            };
            if !matches_simple(selector, parent) {
                return false;
            }
        } else if !parents
            .by_ref()
            .any(|element| matches_simple(part, element))
        {
            return false;
        }
    }
    true
}

/// Store lengths in thousandths of an em, so style keys remain exact and Eq.
pub(super) fn em_length(value: &str) -> Option<i32> {
    let (number, scale) = if let Some(value) = value
        .strip_suffix("rem")
        .or_else(|| value.strip_suffix("em"))
    {
        (value, 1000.0)
    } else if let Some(value) = value.strip_suffix("px") {
        (value, 50.0)
    } else if let Some(value) = value.strip_suffix("pt") {
        (value, 1000.0 / 15.0)
    } else if value == "0" {
        (value, 1000.0)
    } else {
        return None;
    };
    let number = number.parse::<f32>().ok()?;
    number
        .is_finite()
        .then(|| (number * scale).clamp(-5000.0, 10000.0) as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cascade_handles_specificity_important_inline_and_unsupported_rules() {
        let mut css = Stylesheet::default();
        css.append("@import url(https://example.com/ignored.css); /* comment */ p {text-align:left} .verse {text-align:right} #poem {text-align:center !IMPORTANT} body .verse {white-space:pre-wrap} @media print {p {display:none}} p:hover {display:none}");
        let ancestry = vec![
            ElementStyle {
                tag: "body".into(),
                id: String::new(),
                classes: vec![],
            },
            ElementStyle {
                tag: "p".into(),
                id: "poem".into(),
                classes: vec!["verse".into()],
            },
        ];
        let properties = css.properties(&ancestry, "text-align:justify; margin-top:2em");
        assert_eq!(properties["text-align"], "center");
        assert_eq!(properties["white-space"], "pre-wrap");
        assert!(!properties.contains_key("display"));
        assert_eq!(em_length(&properties["margin-top"]), Some(2000));
        assert_eq!(em_length("NaNem"), None);
    }
}

/// Publisher sizes are relative to the reader's base font, in thousandths.
pub(super) fn font_scale(value: &str, inherited: u16) -> Option<u16> {
    let scale = if let Some(p) = value.strip_suffix('%') {
        p.trim().parse::<f32>().ok()? * inherited as f32 / 100.
    } else {
        let units = em_length(value)? as f32;
        if value.ends_with("em") && !value.ends_with("rem") {
            units * inherited as f32 / 1000.
        } else {
            units
        }
    };
    (scale.is_finite() && scale > 0.).then(|| scale.clamp(600., 3000.) as u16)
}

pub(super) fn line_scale(value: &str) -> Option<u16> {
    let em = if let Some(p) = value.strip_suffix('%') {
        p.parse::<f32>().ok()? / 100.
    } else {
        value
            .strip_suffix("em")
            .unwrap_or(value)
            .parse::<f32>()
            .ok()?
    };
    (em.is_finite() && em > 0.).then(|| (em.clamp(1., 3.) * 1000.) as u16)
}
