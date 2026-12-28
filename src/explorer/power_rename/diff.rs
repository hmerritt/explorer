use super::super::tooltip::popup_text_width_at_size;
use gpui::{Font, HighlightStyle, Hsla, StyledText, Window, rgb};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

// Match graphemes, then return UTF-8 byte ranges for GPUI. Most typing changes
// only one span. A longest common subsequence keeps the text between separate
// edits (e.g. replacing every occurrence) out of the highlight.
fn changed_ranges(previous: &str, current: &str) -> Vec<Range<usize>> {
    if previous == current {
        return Vec::new();
    }
    let old: Vec<_> = previous.graphemes(true).collect();
    let new: Vec<_> = current.grapheme_indices(true).collect();
    let start = old
        .iter()
        .zip(&new)
        .take_while(|(a, (_, b))| *a == b)
        .count();
    let tail = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, (_, b))| *a == b)
        .count();
    let old = &old[start..old.len() - tail];
    let new = &new[start..new.len() - tail];
    if new.is_empty() {
        return Vec::new();
    }
    // Invalid replacement strings can be much longer than a filesystem name.
    if old.is_empty() || old.len() > 255 || new.len() > 255 {
        let (end, last) = new[new.len() - 1];
        return std::iter::once(new[0].0..end + last.len()).collect();
    }
    let stride = new.len() + 1;
    let mut lengths = vec![0u16; (old.len() + 1) * stride];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            let k = i * stride + j;
            lengths[k] = if old[i] == new[j].1 {
                1 + lengths[k + stride + 1]
            } else {
                lengths[k + stride].max(lengths[k + 1])
            };
        }
    }
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut i = 0;
    for (j, &(offset, grapheme)) in new.iter().enumerate() {
        while i < old.len()
            && old[i] != grapheme
            && lengths[i * stride + j] == lengths[(i + 1) * stride + j]
        {
            i += 1;
        }
        if i < old.len() && old[i] == grapheme {
            i += 1;
        } else if let Some(last) = ranges.last_mut().filter(|r| r.end == offset) {
            last.end += grapheme.len();
        } else {
            ranges.push(offset..offset + grapheme.len());
        }
    }
    ranges
}

// Ranges always refer to complete filenames. The shortened label is only
// produced at paint time, after measuring the actual column and font.
pub(super) struct Difference {
    pub original: LabelCache,
    pub proposed: LabelCache,
    pub before: Vec<Range<usize>>,
    pub after: Vec<Range<usize>>,
    pub removed: Vec<Range<usize>>,
    pub added: Vec<Range<usize>>,
}

impl Difference {
    pub fn new(before: &str, after: &str, previous: Option<&str>) -> Self {
        let mut diff = Self {
            original: LabelCache::default(),
            proposed: LabelCache::default(),
            before: changed_ranges(after, before),
            after: changed_ranges(before, after),
            removed: Vec::new(),
            added: Vec::new(),
        };
        if let Some(old) = previous.filter(|old| *old != after) {
            diff.added = if old == before {
                diff.after.clone()
            } else {
                changed_ranges(old, after)
            };
            // Only tint deletions that are still visible in the original name.
            let already_removed = changed_ranges(old, before);
            for range in &diff.before {
                let mut start = range.start;
                for prev in &already_removed {
                    if prev.start >= range.end {
                        break;
                    }
                    if prev.end <= start {
                        continue;
                    }
                    if prev.start > start {
                        diff.removed.push(start..prev.start);
                    }
                    start = prev.end;
                }
                if start < range.end {
                    diff.removed.push(start..range.end);
                }
            }
        }
        diff
    }
}

struct Label {
    text: String,
    // Original byte ranges and where each starts in the visible string.
    spans: Vec<(Range<usize>, usize)>,
}

impl Label {
    fn project(&self, ranges: &[Range<usize>]) -> Vec<Range<usize>> {
        let mut visible = Vec::new();
        for (span, offset) in &self.spans {
            for r in ranges {
                let start = span.start.max(r.start);
                let end = span.end.min(r.end);
                if start < end {
                    visible.push(offset + start - span.start..offset + end - span.start);
                }
            }
        }
        visible
    }
}

// Keep the first change in view even if it lies in the middle of a long
// filename. Retain the extension or a short tail when space allows.
fn shorten(name: &str, focus: Option<usize>, fits: impl Fn(&str) -> bool) -> Label {
    if fits(name) {
        return Label {
            text: name.to_owned(),
            spans: vec![(0..name.len(), 0)],
        };
    }
    let mut bounds: Vec<_> = name.grapheme_indices(true).map(|(i, _)| i).collect();
    let n = bounds.len();
    bounds.push(name.len());
    let focus = bounds
        .partition_point(|&b| b < focus.unwrap_or(0))
        .min(n.saturating_sub(1));
    let mut best = Label {
        text: "…".into(),
        spans: vec![],
    };
    let mut low = 1;
    let mut high = n;
    while low <= high {
        let count = (low + high) / 2;
        let tail = (count / 3).min(8);
        let start = focus.saturating_sub((count - tail) / 2).min(n - count);
        let end = if start + count == n {
            n
        } else {
            start + count - tail
        };
        let mut candidate = Label {
            text: String::new(),
            spans: Vec::new(),
        };
        if start > 0 {
            candidate.text.push('…');
        }
        let span = bounds[start]..bounds[end];
        candidate.spans.push((span.clone(), candidate.text.len()));
        candidate.text.push_str(&name[span]);
        if end < n {
            candidate.text.push('…');
            if tail > 0 {
                let span = bounds[n - tail]..name.len();
                candidate.spans.push((span.clone(), candidate.text.len()));
                candidate.text.push_str(&name[span]);
            }
        }
        if fits(&candidate.text) {
            best = candidate;
            low = count + 1;
        } else {
            high = count - 1;
        }
    }
    best
}

// The text and ranges are immutable for the lifetime of a Difference.
// Resize and font changes invalidate its measurements, animation ticks do not.
#[derive(Default)]
pub(super) struct LabelCache {
    measured: Option<(f32, Font, Label)>,
}

impl LabelCache {
    pub fn render(
        &mut self,
        name: &str,
        ranges: &[Range<usize>],
        flash: &[Range<usize>],
        persistent: bool,
        intensity: f32,
        width: f32,
        font: &Font,
        w: &Window,
    ) -> StyledText {
        if self
            .measured
            .as_ref()
            .is_none_or(|(old_width, old_font, _)| *old_width != width || old_font != font)
        {
            let label = shorten(name, ranges.first().map(|r| r.start), |s| {
                popup_text_width_at_size(s, font, 13., w) <= width
            });
            self.measured = Some((width, font.clone(), label));
        }
        let label = &self.measured.as_ref().unwrap().2;
        let (highlight, opacity) = if persistent {
            (ranges, 0.14 + intensity * 0.12)
        } else {
            (flash, intensity * 0.22)
        };
        if opacity <= 0. || highlight.is_empty() {
            return StyledText::new(label.text.clone());
        }
        let style = HighlightStyle {
            background_color: Some(Hsla::from(rgb(super::theme::colors().accent)).alpha(opacity)),
            ..Default::default()
        };
        let visible = label.project(highlight);
        StyledText::new(label.text.clone()).with_highlights(visible.into_iter().map(|r| (r, style)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shortening_preserves_graphemes_and_never_tints_ellipses() {
        let name = "Long holiday 👩‍💻 photo taken in London.jpg";
        let start = name.find('👩').unwrap();
        let short = shorten(name, Some(start), |s| s.graphemes(true).count() <= 16);
        assert!(short.text.contains("👩‍💻") && short.text.ends_with(".jpg"));
        for range in short.project(&[0..name.len()]) {
            assert!(!short.text[range].contains('…'));
        }
        let diff = Difference::new("abc.txt", "c.txt", Some("bc.txt"));
        assert_eq!(diff.removed, vec![1..2]);
    }

    #[test]
    fn highlights_only_new_graphemes_between_unchanged_spans() {
        let highlighted = |old: &str, new: &str| {
            changed_ranges(old, new)
                .into_iter()
                .map(|range| new[range].to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(highlighted("Trip.jpg", "Trips.jpg"), ["s"]);
        assert_eq!(highlighted("a-a.txt", "bb-bb.txt"), ["bb", "bb"]);
        assert_eq!(highlighted("img_A.jpg", "IMG_A.JPG"), ["IMG", "JPG"]);
        assert_eq!(highlighted("e👩.txt", "e\u{301}👩‍💻.txt"), ["e\u{301}👩‍💻"]);
        assert!(highlighted("IMG_001.jpg", "001.jpg").is_empty());
        assert!(highlighted("same", "same").is_empty());
        assert!(highlighted("photo.jpg", "").is_empty());
    }
}
