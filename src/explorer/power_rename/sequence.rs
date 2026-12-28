use super::{
    super::{rename::hidden_rename_suffix, sorting::sort_name_indices},
    DateSource, Rules, Source,
};
use chrono::NaiveDateTime;
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) enum Order {
    #[default]
    Explorer,
    Name,
    Created,
    Modified,
    Taken,
    Size,
    Manual,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) enum Restart {
    #[default]
    Continuous,
    Folder,
    Extension,
    Day,
    Character,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) enum Style {
    #[default]
    Digits,
    Letters,
    LowerLetters,
    Roman,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(super) struct Sequence {
    pub order: Order,
    pub reverse: bool,
    pub style: Style,
    pub restart: Restart,
    pub auto_pad: bool,
    pub gaps: bool,
    pub duplicates: bool,
    pub manual: Arc<Vec<usize>>,
}

impl Sequence {
    pub fn indices(
        &self,
        items: &[Source],
        now: NaiveDateTime,
        cancelled: &impl Fn() -> bool,
    ) -> Option<Vec<usize>> {
        let mut indices: Vec<_> = (0..items.len()).collect();
        match self.order {
            Order::Explorer => {}
            Order::Manual => {
                let mut ranks = vec![usize::MAX; items.len()];
                for (pos, &i) in self.manual.iter().enumerate() {
                    ranks[i] = pos;
                }
                indices.sort_by_key(|&i| ranks[i]);
            }
            Order::Name => sort_name_indices(&mut indices, |i| &items[i].entry.name, false),
            Order::Size => {
                let mut sizes = Vec::with_capacity(items.len());
                for item in items {
                    if cancelled() {
                        return None;
                    }
                    sizes.push(item.size());
                }
                indices.sort_by_key(|&i| sizes[i]);
            }
            order => {
                let source = match order {
                    Order::Taken => DateSource::Taken,
                    Order::Created => DateSource::Created,
                    _ => DateSource::Modified,
                };
                let mut dates = vec![None; items.len()];
                for &i in &indices {
                    if cancelled() {
                        return None;
                    }
                    dates[i] = items[i]
                        .checked_date(source, now, true, cancelled)
                        .ok()
                        .flatten();
                }
                indices.sort_by_key(|&i| dates[i]);
            }
        }
        if self.reverse {
            indices.reverse();
        }
        Some(indices)
    }
}

impl Style {
    pub fn format(self, value: i64, width: usize) -> Result<String, String> {
        match self {
            Self::Digits if value < 0 => Ok(format!("-{:0width$}", value.unsigned_abs())),
            Self::Digits => Ok(format!("{value:0width$}")),
            Self::Letters | Self::LowerLetters => {
                if value < 1 {
                    return Err("Letter numbering starts at 1.".into());
                }
                let mut n = value;
                let first = if self == Self::Letters { b'A' } else { b'a' };
                let mut letters = Vec::new();
                while n > 0 {
                    n -= 1;
                    letters.push((first + (n % 26) as u8) as char);
                    n /= 26;
                }
                Ok(letters.into_iter().rev().collect())
            }
            Self::Roman => {
                if !(1..=3999).contains(&value) {
                    return Err("Roman numerals support 1 to 3999.".into());
                }
                let mut n = value;
                let mut s = String::new();
                for (v, d) in [
                    (1000, "M"),
                    (900, "CM"),
                    (500, "D"),
                    (400, "CD"),
                    (100, "C"),
                    (90, "XC"),
                    (50, "L"),
                    (40, "XL"),
                    (10, "X"),
                    (9, "IX"),
                    (5, "V"),
                    (4, "IV"),
                    (1, "I"),
                ] {
                    while n >= v {
                        n -= v;
                        s.push_str(d);
                    }
                }
                Ok(s)
            }
        }
    }
}

#[derive(PartialEq, Eq, Hash)]
enum Group {
    All,
    Folder(PathBuf),
    Extension(String),
    Day(chrono::NaiveDate),
}

#[derive(Default)]
pub(super) struct Counter {
    previous: Option<String>,
    values: HashMap<Group, i64>,
    pub width: usize,
}

impl Counter {
    pub fn reserve(
        &mut self,
        rules: &Rules,
        item: &Source,
        name: &str,
        now: NaiveDateTime,
    ) -> Result<i64, String> {
        let seq = &rules.sequence;
        let key = match seq.restart {
            Restart::Folder => Group::Folder(
                item.entry
                    .path
                    .parent()
                    .map(PathBuf::from)
                    .unwrap_or_default(),
            ),
            Restart::Extension => Group::Extension(
                hidden_rename_suffix(&item.entry, false)
                    .unwrap_or_default()
                    .to_lowercase(),
            ),
            Restart::Day => Group::Day(
                item.date(DateSource::Modified, now, rules.utc)
                    .ok_or("Modified date unavailable.")?
                    .date(),
            ),
            _ => {
                if rules.break_at > 0 {
                    let next = name
                        .graphemes(true)
                        .nth(rules.break_at - 1)
                        .map(str::to_owned);
                    if self.previous != next {
                        self.values.clear();
                    }
                    self.previous = next;
                }
                Group::All
            }
        };
        let value = match self.values.get(&key) {
            Some(v) => v
                .checked_add(rules.increment)
                .ok_or("Number exceeds the supported range.")?,
            None => rules.start,
        };
        self.values.insert(key, value);
        // Track actual values, including reserved slots, across restart groups.
        let digits = value.unsigned_abs().checked_ilog10().unwrap_or(0) as usize + 1;
        self.width = self.width.max(digits);
        Ok(value)
    }
}
