use super::super::{
    entry::FileEntry,
    rename::{hidden_rename_suffix, validate_rename_text},
    url_shortcut::is_reserved_shortcut_name,
};
use chrono::NaiveDateTime;
use heck::{ToLowerCamelCase, ToSnakeCase};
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
    pub scope: Scope,
    pub regex: Option<Substitution>,
    pub literal: Option<Substitution>,
    pub case: Case,
    pub first: usize,
    pub last: usize,
    pub range: Option<(usize, usize)>,
    pub prefix: String,
    pub insert: String,
    pub position: usize,
    pub suffix: String,
    pub date: Placement,
    pub date_position: usize,
    pub date_format: &'static str,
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
}

impl Substitution {
    pub fn compile(
        find: &str,
        with: String,
        literal: bool,
        match_case: bool,
        all: bool,
    ) -> Result<Option<Self>, String> {
        if find.is_empty() {
            return Ok(None);
        }
        let pattern = if literal {
            regex::escape(find)
        } else {
            find.to_owned()
        };
        let pattern = RegexBuilder::new(&pattern)
            .case_insensitive(!match_case)
            .build()
            .map_err(|e| {
                format!(
                    "Invalid pattern: {}",
                    e.to_string()
                        .lines()
                        .last()
                        .unwrap_or("Check the expression.")
                )
            })?;
        Ok(Some(Self {
            pattern,
            with,
            all,
            literal,
        }))
    }
    fn apply(&self, s: &str) -> Result<String, String> {
        let mut out = String::new();
        let mut end = 0;
        for captures in self.pattern.captures_iter(s) {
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
            if !self.all {
                break;
            }
        }
        out.push_str(&s[end..]);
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

fn case(s: String, mode: Case) -> String {
    match mode {
        Case::Same => s,
        Case::Lower => s.to_lowercase(),
        Case::Upper => s.to_uppercase(),
        Case::Title => s.split_word_bounds().map(capitalize).collect(),
        Case::Sentence => capitalize(&s),
        Case::Snake => s.to_snake_case(),
        Case::Camel => s.to_lower_camel_case(),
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

#[derive(Default)]
pub(super) struct Counter {
    previous: Option<String>,
    value: Option<i64>,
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

impl Rules {
    pub fn transform(
        &self,
        item: &FileEntry,
        date: Option<NaiveDateTime>,
        counter: &mut Counter,
    ) -> Result<String, String> {
        let protected = hidden_rename_suffix(item, true);
        let suffix = hidden_rename_suffix(item, false);
        let split = item.name.len() - suffix.as_deref().map_or(0, str::len);
        let (before, input, after) = match self.scope {
            Scope::Extension if protected.is_some() || suffix.is_none() => {
                return Ok(item.name.clone());
            }
            Scope::Extension => (&item.name[..split], &item.name[split + 1..], ""),
            Scope::Both if protected.is_none() => ("", item.name.as_str(), ""),
            _ => ("", &item.name[..split], &item.name[split..]),
        };
        let mut name = input.to_owned();
        for rule in [&self.regex, &self.literal].into_iter().flatten() {
            name = rule.apply(&name)?;
        }
        name = case(name, self.case);
        if self.first != 0 || self.last != 0 || self.range.is_some() {
            let count = name.graphemes(true).count();
            name = name
                .graphemes(true)
                .enumerate()
                .filter_map(|(i, g)| {
                    let in_range = self.range.is_some_and(|(from, to)| i >= from - 1 && i < to);
                    (i >= self.first && i < count.saturating_sub(self.last) && !in_range)
                        .then_some(g)
                })
                .collect();
        }
        if !self.insert.is_empty() {
            place(
                &mut name,
                Placement::Insert,
                self.position,
                &self.insert,
                "",
            )
        }
        name.insert_str(0, &self.prefix);
        name.push_str(&self.suffix);
        if self.date != Placement::Off {
            let date =
                date.ok_or("Date unavailable. Choose another source or uncheck this item.")?;
            place(
                &mut name,
                self.date,
                self.date_position,
                &date.format(self.date_format).to_string(),
                &self.date_separator,
            );
        }
        if self.number != Placement::Off {
            let key = self
                .break_at
                .checked_sub(1)
                .and_then(|i| name.graphemes(true).nth(i))
                .map(str::to_owned);
            let value = match counter.value {
                Some(value) if counter.previous == key => value
                    .checked_add(self.increment)
                    .ok_or("Number exceeds the supported range.")?,
                _ => self.start,
            };
            counter.previous = key;
            counter.value = Some(value);
            let number = format!("{value:0width$}", width = self.pad);
            place(
                &mut name,
                self.number,
                self.number_position,
                &number,
                &self.number_separator,
            );
        }
        if self.scope == Scope::Extension && !name.is_empty() {
            name.insert(0, '.')
        }
        // Removing the whole stem can still leave a valid name such as ".jpg".
        // The preview handles a completely empty result as an unfinished edit.
        Ok(format!("{before}{name}{after}"))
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
            date_format: "%Y-%m-%d",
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
            date_format: "%Y%m%d",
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
