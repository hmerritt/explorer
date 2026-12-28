use super::super::{
    rename::{hidden_rename_suffix, validate_rename_text},
    url_shortcut::is_reserved_shortcut_name,
};
#[cfg(test)]
use super::{super::entry::FileEntry, Source, sequence::Counter};
use super::{
    sequence::Sequence,
    text_rules::*,
    tokens::{Fallback, Tokens},
};
use chrono::NaiveDateTime;
use heck::{ToKebabCase, ToLowerCamelCase, ToShoutySnakeCase, ToSnakeCase, ToUpperCamelCase};
use regex::{Regex, RegexBuilder};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) enum Scope {
    #[default]
    Name,
    Extension,
    Both,
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) enum Case {
    #[default]
    Same,
    Lower,
    Upper,
    Title,
    Sentence,
    Snake,
    Camel,
    Pascal,
    Kebab,
    Constant,
    Dot,
    Invert,
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) enum Placement {
    #[default]
    Off,
    Prefix,
    Insert,
    Suffix,
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) enum DateSource {
    #[default]
    Now,
    Created,
    Modified,
    Taken,
}

#[derive(Default)]
pub(super) struct Rules {
    pub auto: std::sync::Arc<std::collections::HashSet<usize>>,
    pub scope: Scope,
    pub regex: Option<Substitution>,
    pub literal: Option<Substitution>,
    pub case: Case,
    pub acronyms: bool,
    pub removal: Removal,
    pub left: String,
    pub right: String,
    pub cleanup: Cleanup,
    pub anchor: Anchor,
    pub marker: String,
    pub sequence: Sequence,
    pub fallback: Fallback,
    pub utc: bool,
    pub fixed: Option<NaiveDateTime>,
    pub first: usize,
    pub last: usize,
    pub range: Option<(usize, usize)>,
    pub prefix: String,
    pub insert: String,
    pub position: usize,
    pub suffix: String,
    pub date: Placement,
    pub date_position: usize,
    pub date_format: String,
    pub date_separator: String,
    pub source: DateSource,
    pub number: Placement,
    pub number_position: usize,
    pub number_separator: String,
    pub start: i64,
    pub increment: i64,
    pub pad: usize,
    pub break_at: usize,
}

pub(super) struct Substitution {
    pattern: Regex,
    with: String,
    all: bool,
    literal: bool,
    pub occurrence: Occurrence,
    pub nth: usize,
}

impl Substitution {
    pub fn compile(
        find: &str,
        with: String,
        literal: bool,
        match_case: bool,
        all: bool,
    ) -> Result<Option<Self>, String> {
        Self::compile_with_boundary(find, with, literal, match_case, all, Boundary::Anywhere)
    }

    pub fn compile_with_boundary(
        find: &str,
        with: String,
        literal: bool,
        match_case: bool,
        all: bool,
        boundary: Boundary,
    ) -> Result<Option<Self>, String> {
        if find.is_empty() {
            return Ok(None);
        }
        let pattern = if literal {
            regex::escape(find)
        } else {
            find.to_owned()
        };
        let pattern = match boundary {
            Boundary::Anywhere => pattern,
            Boundary::Word => format!(r"\b{pattern}\b"),
            Boundary::Start => format!("^{pattern}"),
            Boundary::End => format!("{pattern}$"),
        };
        let pattern = RegexBuilder::new(&pattern)
            .case_insensitive(!match_case)
            .build()
            .map_err(|e| {
                e.to_string()
                    .lines()
                    .last()
                    .unwrap_or("Invalid pattern")
                    .trim_start_matches("error: ")
                    .to_owned()
            })?;
        Ok(Some(Self {
            pattern,
            with,
            all,
            literal,
            occurrence: Occurrence::Global,
            nth: 1,
        }))
    }
    pub fn warning(&self) -> Option<String> {
        static REFERENCES: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(r"\$(?:\$|\{([^}]*)\}|([a-zA-Z0-9_]+))").unwrap()
        });
        for cap in REFERENCES.captures_iter(&self.with) {
            if let Some(group) = cap.get(1).or_else(|| cap.get(2)) {
                let id = group.as_str();
                if !id
                    .parse::<usize>()
                    .is_ok_and(|i| i < self.pattern.captures_len())
                    && !self.pattern.capture_names().flatten().any(|n| n == id)
                {
                    return Some(format!("Unknown capture ${id} expands to empty text."));
                }
            }
        }
        None
    }

    fn replace(&self, s: &str, info: &mut MatchInfo) -> Result<String, String> {
        let chosen = match self.occurrence {
            Occurrence::Global if !self.all => Some(1),
            Occurrence::First => Some(1),
            Occurrence::Nth => Some(self.nth),
            Occurrence::Last => Some(self.pattern.find_iter(s).count()),
            _ => None,
        };
        let mut hits = 0;
        let mut out = String::new();
        let mut end = 0;
        for (i, captures) in self.pattern.captures_iter(s).enumerate() {
            if chosen.is_some_and(|n| n != i + 1) {
                continue;
            }
            if !self.literal && info.example.is_none() && hits == 0 {
                info.captures = self
                    .pattern
                    .capture_names()
                    .enumerate()
                    .skip(1)
                    .take(12)
                    .map(|(i, label)| {
                        let key = label.map_or_else(|| i.to_string(), str::to_owned);
                        let value = captures.get(i).map_or("∅", |m| m.as_str());
                        (key, value.to_owned())
                    })
                    .collect();
            }
            hits += 1;
            let found = captures.get(0).unwrap();
            out.push_str(&s[end..found.start()]);
            if self.literal {
                out.push_str(&self.with)
            } else {
                captures.expand(&self.with, &mut out)
            }
            if out.len() > 16384 {
                return Err("Replacement is too long.".into());
            }
            end = found.end();
            if chosen.is_some() {
                break;
            }
        }
        out.push_str(&s[end..]);
        if hits > 0 {
            info.count += hits;
            info.files += 1;
            info.example.get_or_insert_with(|| format!("{s} → {out}"));
        }
        Ok(out)
    }
}

fn capitalize(s: &str) -> String {
    let mut first = true;
    let mut result = String::new();
    for c in s.chars() {
        if first && c.is_alphabetic() {
            result.extend(c.to_uppercase());
            first = false;
        } else {
            result.extend(c.to_lowercase())
        }
    }
    result
}

fn case(s: String, mode: Case, acronyms: bool) -> String {
    if acronyms && matches!(mode, Case::Title | Case::Sentence) {
        let mut first = true;
        return s
            .split_word_bounds()
            .map(|word| {
                let initial = first;
                if word.chars().any(char::is_alphabetic) {
                    first = false;
                }
                if word.chars().filter(|c| c.is_uppercase()).count() > 1
                    && !word.chars().any(char::is_lowercase)
                {
                    word.to_owned()
                } else if initial || mode == Case::Title {
                    capitalize(word)
                } else {
                    word.to_lowercase()
                }
            })
            .collect();
    }
    match mode {
        Case::Same => s,
        Case::Lower => s.to_lowercase(),
        Case::Upper => s.to_uppercase(),
        Case::Title => s.split_word_bounds().map(capitalize).collect(),
        Case::Sentence => capitalize(&s),
        Case::Snake => s.to_snake_case(),
        Case::Camel => s.to_lower_camel_case(),
        Case::Pascal => s.to_upper_camel_case(),
        Case::Kebab => s.to_kebab_case(),
        Case::Constant => s.to_shouty_snake_case(),
        Case::Dot => s.to_snake_case().replace('_', "."),
        Case::Invert => s
            .chars()
            .map(|c| {
                if c.is_uppercase() {
                    c.to_lowercase().to_string()
                } else {
                    c.to_uppercase().to_string()
                }
            })
            .collect(),
    }
}

fn place(s: &mut String, where_: Placement, at: usize, text: &str, separator: &str) {
    let separator = if s.is_empty() { "" } else { separator };
    match where_ {
        Placement::Off => (),
        Placement::Prefix => s.insert_str(0, &format!("{text}{separator}")),
        Placement::Suffix => {
            s.push_str(separator);
            s.push_str(text)
        }
        Placement::Insert => {
            let offset = s
                .grapheme_indices(true)
                .nth(at.saturating_sub(1))
                .map_or(s.len(), |(i, _)| i);
            s.insert_str(offset, &format!("{text}{separator}"));
        }
    }
}

pub(super) fn validate(name: &str) -> Result<(), String> {
    validate_rename_text(name)?;
    if name.ends_with(['.', ' '])
        || name.chars().any(char::is_control)
        || is_reserved_shortcut_name(name)
    {
        return Err("Invalid or reserved file name.".into());
    }
    if name.encode_utf16().count() > 255 {
        return Err("The name is too long.".into());
    }
    Ok(())
}

pub(super) struct Proposal<'a> {
    before: &'a str,
    pub name: String,
    after: &'a str,
}

impl Proposal<'_> {
    pub fn finish(mut self, rules: &Rules, number: Option<&str>) -> String {
        if let Some(value) = number {
            place(
                &mut self.name,
                rules.number,
                rules.number_position,
                value,
                &rules.number_separator,
            );
        }
        self.assembled(rules)
    }

    pub fn assembled(&self, rules: &Rules) -> String {
        let dot = if rules.scope == Scope::Extension && !self.name.is_empty() {
            "."
        } else {
            ""
        };
        format!("{}{dot}{}{}", self.before, self.name, self.after)
    }
}

impl Rules {
    #[cfg(test)]
    fn transform(
        &self,
        item: &FileEntry,
        date: Option<NaiveDateTime>,
        counter: &mut Counter,
    ) -> Result<String, String> {
        if self.date != Placement::Off && date.is_none() {
            return Err("Date unavailable.".into());
        }
        let source = Source::new(item.clone());
        self.process(
            &Tokens {
                cancelled: &|| false,
                source: &source,
                now: date.unwrap_or_default(),
                index: 1,
                utc: false,
            },
            counter,
            &mut Feedback::default(),
            true,
        )
    }

    #[cfg(test)]
    pub fn process(
        &self,
        tokens: &Tokens<'_>,
        counter: &mut Counter,
        feedback: &mut Feedback,
        number: bool,
    ) -> Result<String, String> {
        let Some(proposal) = self.prepare(tokens, feedback, None)? else {
            return Ok(tokens.source.entry.name.clone());
        };
        let value = if number && self.number != Placement::Off {
            let n = counter.reserve(self, tokens.source, &proposal.name, tokens.now)?;
            Some(self.sequence.style.format(n, self.pad)?)
        } else {
            None
        };
        Ok(proposal.finish(self, value.as_deref()))
    }

    fn transform_text(&self, input: &str, feedback: &mut Feedback) -> Result<String, String> {
        let mut name = input.to_owned();
        if let Some(regex) = &self.regex {
            let had_text = !name.is_empty();
            name = regex.replace(&name, &mut feedback.regex)?;
            if had_text && name.is_empty() {
                feedback.regex_empty += 1;
            }
        }
        if let Some(literal) = &self.literal {
            name = literal.replace(&name, &mut feedback.literal)?;
        }
        if self.case != Case::Same {
            let transformed = case(name.clone(), self.case, self.acronyms);
            feedback
                .case
                .get_or_insert_with(|| format!("{name} → {transformed}"));
            name = transformed;
        }
        if self.first != 0 || self.last != 0 || self.range.is_some() {
            let count = name.graphemes(true).count();
            name = name
                .graphemes(true)
                .enumerate()
                .filter_map(|(i, g)| {
                    let pos = if self.removal.reverse {
                        count - i
                    } else {
                        i + 1
                    };
                    let in_range = self
                        .range
                        .is_some_and(|(from, to)| (from..=to).contains(&pos));
                    (i >= self.first && i < count.saturating_sub(self.last) && !in_range)
                        .then_some(g)
                })
                .collect();
        }
        name = self.removal.apply(name, &self.left, &self.right);
        name = self.cleanup.apply(name);
        Ok(name)
    }

    pub fn prepare<'a>(
        &self,
        tokens: &Tokens<'a>,
        feedback: &mut Feedback,
        cached: Option<&mut Option<String>>,
    ) -> Result<Option<Proposal<'a>>, String> {
        let item = &tokens.source.entry;
        let protected = hidden_rename_suffix(item, true);
        let suffix = hidden_rename_suffix(item, false);
        let split = item.name.len() - suffix.as_deref().map_or(0, str::len);
        let (before, input, after) = match self.scope {
            Scope::Extension if protected.is_some() || suffix.is_none() => {
                return Ok(None);
            }
            Scope::Extension => (&item.name[..split], &item.name[split + 1..], ""),
            Scope::Both if protected.is_none() => ("", item.name.as_str(), ""),
            _ => ("", &item.name[..split], &item.name[split..]),
        };
        let mut name = match cached {
            Some(slot) => match slot {
                Some(name) => name.clone(),
                None => {
                    let name = self.transform_text(input, feedback)?;
                    *slot = Some(name.clone());
                    name
                }
            },
            None => self.transform_text(input, feedback)?,
        };
        if !self.insert.is_empty() {
            match self.anchor {
                Anchor::Position => place(
                    &mut name,
                    Placement::Insert,
                    self.position,
                    &tokens.expand(&self.insert)?,
                    "",
                ),
                Anchor::End => {
                    let at = name
                        .graphemes(true)
                        .count()
                        .saturating_sub(self.position.saturating_sub(1));
                    place(
                        &mut name,
                        Placement::Insert,
                        at + 1,
                        &tokens.expand(&self.insert)?,
                        "",
                    );
                }
                Anchor::Before | Anchor::After => {
                    if let Some(i) = name.find(&self.marker) {
                        let offset = if self.anchor == Anchor::After {
                            self.marker.len()
                        } else {
                            0
                        };
                        name.insert_str(i + offset, &tokens.expand(&self.insert)?);
                    }
                }
            }
        }
        name.insert_str(0, &tokens.expand(&self.prefix)?);
        name.push_str(&tokens.expand(&self.suffix)?);
        if !self.prefix.is_empty() || !self.insert.is_empty() || !self.suffix.is_empty() {
            feedback.add.get_or_insert_with(|| name.clone());
        }
        if self.date != Placement::Off {
            let read = |source| {
                tokens
                    .source
                    .checked_date(source, tokens.now, self.utc, tokens.cancelled)
            };
            let primary = if self.fixed.is_some() {
                Ok(self.fixed)
            } else {
                read(self.source)
            };
            let date = match primary.as_ref().ok().copied().flatten() {
                Some(date) => date,
                None => match self.fallback {
                    Fallback::Error => {
                        primary?;
                        return Err(
                            "Date unavailable. Choose a fallback or exclude this item.".into()
                        );
                    }
                    Fallback::Skip => {
                        feedback.skipped += 1;
                        return Ok(None);
                    }
                    Fallback::Use(alt) => {
                        let date = read(alt)?.ok_or("Both dates unavailable.")?;
                        feedback.fallback += 1;
                        date
                    }
                },
            };
            let formatted = date.format(&self.date_format).to_string();
            feedback.date.get_or_insert_with(|| formatted.clone());
            place(
                &mut name,
                self.date,
                self.date_position,
                &formatted,
                &self.date_separator,
            );
        }
        Ok(Some(Proposal {
            before,
            name,
            after,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn file(s: &str) -> FileEntry {
        FileEntry::test(s, false, None, None)
    }
    fn output(rules: &Rules, s: &str) -> String {
        rules
            .transform(&file(s), None, &mut Counter::default())
            .unwrap()
    }
    #[test]
    fn separate_replacements_then_case_removal_additions_and_date() {
        let rules = Rules {
            regex: Substitution::compile(r"^IMG_(\d+)", "a$1".into(), false, true, true).unwrap(),
            literal: Substitution::compile("a", "xy".into(), true, false, true).unwrap(),
            case: Case::Upper,
            first: 1,
            last: 1,
            range: Some((3, 4)),
            prefix: "p".into(),
            insert: "💡".into(),
            position: 2,
            suffix: "s".into(),
            date: Placement::Prefix,
            date_format: "%Y-%m-%d".into(),
            date_separator: " ".into(),
            ..Default::default()
        };
        let date = chrono::NaiveDate::from_ymd_opt(2026, 5, 18)
            .unwrap()
            .and_hms_opt(0, 0, 0);
        assert_eq!(
            rules
                .transform(&file("IMG_1234.JPG"), date, &mut Counter::default())
                .unwrap(),
            "2026-05-18 pY💡3s.JPG"
        );
        assert!(
            rules
                .transform(&file("IMG_1.JPG"), None, &mut Counter::default())
                .is_err()
        );
        assert!(Substitution::compile("(", String::new(), false, false, true).is_err());
    }
    #[test]
    fn removal_can_consume_the_entire_scope_before_other_rules_run() {
        let mut rules = Rules {
            first: usize::MAX,
            ..Default::default()
        };
        assert_eq!(output(&rules, "photo.jpg"), ".jpg");
        assert_eq!(output(&rules, "photo"), "");
        rules.scope = Scope::Extension;
        assert_eq!(output(&rules, "photo.jpg"), "photo");
        assert_eq!(output(&rules, "photo"), "photo");
        rules.scope = Scope::Both;
        assert_eq!(output(&rules, "photo.jpg"), "");
        assert_eq!(output(&rules, "photo.lnk"), ".lnk");
        rules.prefix = "New".into();
        assert_eq!(output(&rules, "photo.jpg"), "New");
        rules.scope = Scope::Name;
        rules.first = 0;
        rules.last = 100;
        assert_eq!(output(&rules, "photo.jpg"), "New.jpg");
        rules.last = 1;
        rules.first = 1;
        assert_eq!(output(&rules, "👩‍💻e\u{301}.txt"), "New.txt");
        rules.first = 0;
        rules.last = 0;
        rules.range = Some((1, 100));
        assert_eq!(output(&rules, "photo.jpg"), "New.jpg");
    }

    #[test]
    fn rebuilding_empty_scope_does_not_leave_dangling_separators() {
        for placement in [Placement::Prefix, Placement::Suffix, Placement::Insert] {
            let rules = Rules {
                first: 100,
                number: placement,
                start: 1,
                pad: 3,
                number_separator: "-".into(),
                ..Default::default()
            };
            assert_eq!(output(&rules, "IMG.jpg"), "001.jpg");
            let mut s = String::new();
            place(&mut s, placement, 1, "2026", "-");
            assert_eq!(s, "2026");
        }
    }

    #[test]
    fn literal_replacement_respects_case_occurrence_and_dollar_signs() {
        let rules = Rules {
            literal: Substitution::compile("a.", "$1".into(), true, false, false).unwrap(),
            ..Default::default()
        };
        assert_eq!(output(&rules, "AxA.a..txt"), "Ax$1a..txt");
        let rules = Rules {
            literal: Substitution::compile("a.", "x".into(), true, true, true).unwrap(),
            ..Default::default()
        };
        assert_eq!(output(&rules, "A.a.a..txt"), "A.xx.txt");
    }

    #[test]
    fn date_and_number_insert_at_visible_character_positions() {
        let rules = Rules {
            date: Placement::Insert,
            date_position: 2,
            date_format: "%Y%m%d".into(),
            date_separator: "_".into(),
            number: Placement::Insert,
            number_position: 2,
            number_separator: "-".into(),
            start: 4,
            pad: 3,
            ..Default::default()
        };
        let when = chrono::NaiveDate::from_ymd_opt(2025, 6, 8)
            .unwrap()
            .and_hms_opt(0, 0, 0);
        let after = rules
            .transform(&file("👩‍💻Trip.JPG"), when, &mut Counter::default())
            .unwrap();
        assert_eq!(after, "👩‍💻004-20250608_Trip.JPG");
    }

    #[test]
    fn scope_and_unicode() {
        let mut rules = Rules {
            case: Case::Lower,
            ..Default::default()
        };
        assert_eq!(output(&rules, "Foo.Bar.TXT"), "foo.bar.TXT");
        assert_eq!(output(&rules, ".ENV"), ".env");
        rules.scope = Scope::Extension;
        assert_eq!(output(&rules, "Foo.Bar.TXT"), "Foo.Bar.txt");
        assert_eq!(output(&rules, ".ENV"), ".ENV");
        rules.scope = Scope::Both;
        assert_eq!(output(&rules, "Foo.LNK"), "foo.LNK");
        assert_eq!(output(&rules, "Foo.TXT"), "foo.txt");
        rules.range = Some((2, 3));
        assert_eq!(output(&rules, "A👩‍💻e\u{301}D"), "ad");
        assert!(validate("CON.txt").is_err());
        assert!(validate("../x").is_err());
    }
    #[test]
    fn cases_and_numbering() {
        for (mode, expected) in [
            (Case::Same, "BLUE sky"),
            (Case::Lower, "blue sky"),
            (Case::Upper, "BLUE SKY"),
            (Case::Title, "Blue Sky"),
            (Case::Sentence, "Blue sky"),
            (Case::Snake, "blue_sky"),
            (Case::Camel, "blueSky"),
        ] {
            assert_eq!(
                output(
                    &Rules {
                        case: mode,
                        ..Default::default()
                    },
                    "BLUE sky"
                ),
                expected
            );
        }
        let rules = Rules {
            number: Placement::Suffix,
            number_separator: "-".into(),
            start: 1,
            increment: 2,
            pad: 2,
            break_at: 2,
            ..Default::default()
        };
        let mut seq = Counter::default();
        let results = ["A1a", "A1b", "A2a", "B2b"]
            .map(|s| rules.transform(&file(s), None, &mut seq).unwrap());
        assert_eq!(results, ["A1a-01", "A1b-03", "A2a-01", "B2b-03"]);
    }
}
