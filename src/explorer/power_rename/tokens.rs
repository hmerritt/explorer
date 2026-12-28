use super::super::{portable_devices, remote_fs, rename::hidden_rename_suffix};
use super::{DateSource, Source};
use chrono::NaiveDateTime;
use std::fmt::Write;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) enum Fallback {
    #[default]
    Error,
    Skip,
    Use(DateSource),
}

// Display tokens are case sensitive (MM is month, mm is minute).
// Quoting lets literal text coexist with the compact date notation.
pub(super) fn date_format(value: &str) -> Result<String, String> {
    if value.trim().is_empty() {
        return Err("Enter a date format.".into());
    }
    if value.len() > 256 {
        return Err("Use a shorter date format.".into());
    }
    const PARTS: [(&str, &str); 10] = [
        ("YYYY", "%Y"),
        ("yyyy", "%Y"),
        ("MMMM", "%B"),
        ("MMM", "%b"),
        ("MM", "%m"),
        ("DD", "%d"),
        ("dd", "%d"),
        ("HH", "%H"),
        ("mm", "%M"),
        ("ss", "%S"),
    ];
    let mut format = String::new();
    let mut rest = value;
    let mut quoted = false;
    let mut display = false;
    let mut percent = false;
    while let Some(c) = rest.chars().next() {
        if c == '\'' {
            rest = &rest[1..];
            if let Some(tail) = rest.strip_prefix('\'') {
                format.push('\'');
                rest = tail;
            } else {
                quoted = !quoted;
            }
            continue;
        }
        if quoted {
            if c == '%' {
                format.push('%');
            }
            format.push(c);
            rest = &rest[c.len_utf8()..];
            continue;
        }
        if c == '%' {
            percent = true;
            let end = rest[1..]
                .char_indices()
                .find(|(_, d)| d.is_ascii_alphabetic() || *d == '%')
                .map(|(i, _)| i + 2)
                .ok_or("Complete the strftime code after %.")?;
            format.push_str(&rest[..end]);
            rest = &rest[end..];
        } else if let Some(&(token, code)) = PARTS.iter().find(|(token, _)| rest.starts_with(token))
        {
            display = true;
            format.push_str(code);
            rest = &rest[token.len()..];
        } else if c.is_ascii_alphabetic() && c != 'T' && !value.contains('%') {
            let bad = rest
                .split(|ch: char| !ch.is_ascii_alphabetic())
                .next()
                .unwrap_or(rest);
            return Err(format!(
                "Unknown date token “{bad}”. Use single quotes for literal text."
            ));
        } else {
            format.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    if quoted {
        return Err("Close the single quote around literal text.".into());
    }
    if display && percent {
        return Err("Use either YYYY-MM-DD or %Y-%m-%d notation throughout.".into());
    }
    let mut example = String::new();
    write!(example, "{}", NaiveDateTime::default().format(&format))
        .map_err(|_| "Unsupported strftime code. Time zone codes are unavailable.")?;
    if example.is_empty()
        || example
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
    {
        return Err(
            "Date would produce an invalid filename. Use dashes instead of slashes or colons."
                .into(),
        );
    }
    Ok(format)
}

pub(super) const CHOICES: [(&str, &str); 14] = [
    ("{name}", "Original name without the extension"),
    ("{ext}", "Original extension without its dot"),
    ("{parent}", "Parent folder name"),
    ("{index}", "Position in numbering order, starting at 1"),
    (
        "{index:000}",
        "Position in numbering order, at least three digits",
    ),
    ("{date}", "Current date · YYYY-MM-DD"),
    ("{year}", "Current year"),
    ("{month}", "Current month"),
    ("{day}", "Current day"),
    ("{created}", "Creation date"),
    ("{modified}", "Last modified date"),
    ("{taken}", "Date taken from the camera clock"),
    ("{width}", "Image width in pixels"),
    ("{height}", "Image height in pixels"),
];

fn padded_index(key: &str) -> bool {
    key.starts_with("index:")
        && (7..=24).contains(&key.len())
        && key[6..].bytes().all(|b| b == b'0')
}

pub(super) fn spans(text: &str) -> Vec<(std::ops::Range<usize>, bool)> {
    let mut ranges = Vec::new();
    let mut rest = text;
    while let Some((_, tail)) = rest.split_once('{') {
        if let Some(escaped) = tail.strip_prefix('{') {
            rest = escaped;
            continue;
        }
        let Some((key, tail)) = tail.split_once('}') else {
            break;
        };
        rest = tail;
        let end = text.len() - tail.len();
        let range = end - key.len() - 2..end;
        let known = padded_index(key) || CHOICES.iter().any(|(s, _)| *s == &text[range.clone()]);
        ranges.push((range, known));
    }
    ranges
}

pub(super) struct Tokens<'a> {
    pub cancelled: &'a dyn Fn() -> bool,
    pub source: &'a Source,
    pub now: NaiveDateTime,
    pub index: usize,
    pub utc: bool,
}

impl Tokens<'_> {
    pub fn expand(&self, text: &str) -> Result<String, String> {
        if !text.contains('{') {
            return Ok(text.to_owned());
        }
        let entry = &self.source.entry;
        let suffix = hidden_rename_suffix(entry, false).unwrap_or_default();
        let mut rest = text;
        let mut result = String::new();
        while let Some((head, tail)) = rest.split_once('{') {
            result.push_str(head);
            if let Some(escaped) = tail.strip_prefix('{') {
                result.push('{');
                rest = escaped;
                continue;
            }
            let Some((key, tail)) = tail.split_once('}') else {
                result.push('{');
                result.push_str(tail);
                return Ok(result);
            };
            rest = tail;
            let missing = || match key {
                "width" | "height" => {
                    format!("No {{{key}}} value. Image dimensions could not be read.")
                }
                "taken" => "No {taken} value. The image has no readable camera date.".into(),
                _ => format!("No value available for {{{key}}}."),
            };
            match key {
                "name" => result.push_str(&entry.name[..entry.name.len() - suffix.len()]),
                "ext" => result.push_str(suffix.trim_start_matches('.')),
                "parent" => {
                    let path = entry.path.parent().ok_or_else(missing)?;
                    let value = remote_fs::display_name(path)
                        .or_else(|| {
                            portable_devices::display_address(path)
                                .and_then(|s| s.rsplit(['/', '\\']).next().map(str::to_owned))
                        })
                        .or_else(|| path.file_name()?.to_str().map(str::to_owned))
                        .ok_or_else(missing)?;
                    result.push_str(&value);
                }
                "index" => result.push_str(&self.index.to_string()),
                key if padded_index(key) => {
                    result.push_str(&format!("{:0width$}", self.index, width = key.len() - 6));
                }
                "year" | "month" | "day" | "created" | "modified" | "taken" | "date" => {
                    let (source, format) = match key {
                        "year" => (DateSource::Now, "%Y"),
                        "month" => (DateSource::Now, "%m"),
                        "day" => (DateSource::Now, "%d"),
                        "created" => (DateSource::Created, "%Y-%m-%d"),
                        "modified" => (DateSource::Modified, "%Y-%m-%d"),
                        "taken" => (DateSource::Taken, "%Y-%m-%d"),
                        _ => (DateSource::Now, "%Y-%m-%d"),
                    };
                    let date = self
                        .source
                        .checked_date(source, self.now, self.utc, self.cancelled)?
                        .ok_or_else(missing)?;
                    result.push_str(&date.format(format).to_string());
                }
                "width" | "height" => {
                    let (w, h) = self
                        .source
                        .image_dimensions(self.cancelled)?
                        .ok_or_else(missing)?;
                    result.push_str(&if key == "width" { w } else { h }.to_string());
                }
                _ => {
                    result.push('{');
                    result.push_str(key);
                    result.push('}');
                }
            }
            if result.len() > 16384 {
                return Err("Expanded text is too long.".into());
            }
        }
        result.push_str(rest);
        Ok(result)
    }
}
