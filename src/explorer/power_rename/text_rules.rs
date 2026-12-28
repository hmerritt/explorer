use regex::Regex;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) enum Cut {
    #[default]
    Off,
    Before,
    After,
    Between,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) struct Removal {
    pub all: bool,
    pub reverse: bool,
    pub letters: bool,
    pub digits: bool,
    pub spaces: bool,
    pub punctuation: bool,
    pub symbols: bool,
    pub repeated: bool,
    pub trim_start: bool,
    pub trim_end: bool,
    pub cut: Cut,
    pub include: bool,
}

impl Removal {
    pub fn apply(&self, mut name: String, left: &str, right: &str) -> String {
        if self.all {
            return String::new();
        }
        if self.cut != Cut::Off
            && let Some(pos) = name.find(left)
        {
            let end = pos + left.len();
            match self.cut {
                Cut::Before => name.replace_range(..if self.include { end } else { pos }, ""),
                Cut::After => name.truncate(if self.include { pos } else { end }),
                Cut::Between => {
                    if let Some(len) = name[end..].find(right) {
                        let close = end + len;
                        name.replace_range(
                            if self.include {
                                pos..close + right.len()
                            } else {
                                end..close
                            },
                            "",
                        );
                    }
                }
                Cut::Off => {}
            }
        }
        if self.letters
            || self.digits
            || self.spaces
            || self.punctuation
            || self.symbols
            || self.repeated
        {
            static PUNCT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\p{P}").unwrap());
            static SYMBOL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\p{S}").unwrap());
            let mut last = None;
            name = name
                .graphemes(true)
                .filter(|&g| {
                    let c = g.chars().next().unwrap();
                    if (self.letters && c.is_alphabetic())
                        || (self.digits && c.is_numeric())
                        || (self.spaces && c.is_whitespace())
                        || (self.punctuation && PUNCT.is_match(g))
                        || (self.symbols && SYMBOL.is_match(g))
                        || (self.repeated && last == Some(g))
                    {
                        return false;
                    }
                    last = Some(g);
                    true
                })
                .collect();
        }
        if self.trim_start {
            name = name.trim_start().to_owned();
        }
        if self.trim_end {
            name.truncate(name.trim_end().len());
        }
        name
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Cleanup {
    pub trim: bool,
    pub collapse: bool,
    pub underscores: bool,
    pub hyphens: bool,
    pub separators: bool,
    pub brackets: bool,
    pub zeroes: bool,
    pub normalize: bool,
}

impl Cleanup {
    pub fn apply(&self, mut name: String) -> String {
        if self.normalize {
            name = name.nfc().collect();
        }
        if self.brackets {
            // Only drop balanced pairs, including nested ones. An unfinished
            // bracket should never delete the rest of a filename.
            let mut stack = Vec::new();
            let mut spans = Vec::new();
            for (i, c) in name.char_indices() {
                match c {
                    '(' | '[' | '{' => stack.push((i, c)),
                    ')' | ']' | '}' => {
                        if let Some(&(start, open)) = stack.last()
                            && matches!((open, c), ('(', ')') | ('[', ']') | ('{', '}'))
                        {
                            stack.pop();
                            if stack.is_empty() {
                                spans.push(start..i + 1);
                            }
                        }
                    }
                    _ => {}
                }
            }
            for span in spans.into_iter().rev() {
                name.replace_range(span, "");
            }
        }
        if self.zeroes {
            static ZEROES: LazyLock<Regex> =
                LazyLock::new(|| Regex::new(r"(^|[^0-9])0+([0-9])").unwrap());
            name = ZEROES.replace_all(&name, "$1$2").into_owned();
        }
        if self.underscores {
            name = name.replace('_', " ");
        }
        if self.hyphens {
            name = name.replace('-', " ");
        }
        if self.collapse || self.separators {
            let mut out = String::new();
            let mut space = false;
            let mut separator = false;
            for c in name.chars() {
                let is_space = c.is_whitespace();
                let is_sep = matches!(c, '-' | '_' | '.');
                if !(self.collapse && is_space && space || self.separators && is_sep && separator) {
                    out.push(if self.collapse && is_space { ' ' } else { c });
                }
                space = is_space;
                separator = is_sep;
            }
            name = out;
        }
        if self.trim {
            name = name.trim().to_owned();
        }
        name
    }

    pub fn summary(&self) -> Option<String> {
        let labels = [
            (self.trim, "Trim"),
            (self.collapse, "Collapse spaces"),
            (self.underscores, "_ → space"),
            (self.hyphens, "- → space"),
            (self.separators, "Separators"),
            (self.brackets, "Bracketed text"),
            (self.zeroes, "Leading zeroes"),
            (self.normalize, "Unicode NFC"),
        ]
        .into_iter()
        .filter_map(|(on, label)| on.then_some(label))
        .collect::<Vec<_>>();
        (!labels.is_empty()).then(|| labels.join(", "))
    }
}

#[derive(Default, Clone)]
pub(super) struct MatchInfo {
    pub count: usize,
    pub files: usize,
    pub example: Option<String>,
    pub captures: Vec<(String, String)>,
    pub warning: Option<String>,
}

#[derive(Default, Clone)]
pub(super) struct Feedback {
    pub regex: MatchInfo,
    pub literal: MatchInfo,
    pub case: Option<String>,
    pub add: Option<String>,
    pub regex_empty: usize,
    pub date: Option<String>,
    pub numbers: Vec<String>,
    pub fallback: usize,
    pub skipped: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Anchor {
    #[default]
    Position,
    End,
    Before,
    After,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Occurrence {
    #[default]
    Global,
    First,
    Last,
    Nth,
    All,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Boundary {
    #[default]
    Anywhere,
    Word,
    Start,
    End,
}
