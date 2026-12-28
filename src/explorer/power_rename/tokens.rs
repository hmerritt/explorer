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

// Accept the card's display notation as well as chrono's strftime syntax.
// Validate against a naive date before formatting to reject zone-only fields.
pub(super) fn date_format(value: &str) -> Option<String> {
    if value.trim().is_empty() || value.len() > 256 {
        return None;
    }
    let format = if value.contains('%') {
        value.to_owned()
    } else {
        value
            .replace("YYYY", "%Y")
            .replace("yyyy", "%Y")
            .replace("MMMM", "%B")
            .replace("MMM", "%b")
            .replace("MM", "%m")
            .replace("DD", "%d")
            .replace("dd", "%d")
            .replace("HH", "%H")
            .replace("mm", "%M")
            .replace("ss", "%S")
    };
    let mut example = String::new();
    write!(example, "{}", NaiveDateTime::default().format(&format)).ok()?;
    if example.is_empty()
        || example
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
    {
        return None;
    }
    Some(format)
}

pub(super) struct Tokens<'a> {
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
            let missing = || format!("No value available for {{{key}}}.");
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
                key if key.starts_with("index:")
                    && key.len() <= 24
                    && key[6..].bytes().all(|b| b == b'0') =>
                {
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
                        .date(source, self.now, self.utc)
                        .ok_or_else(missing)?;
                    result.push_str(&date.format(format).to_string());
                }
                "width" | "height" => {
                    let (w, h) = self.source.dimensions().ok_or_else(missing)?;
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
