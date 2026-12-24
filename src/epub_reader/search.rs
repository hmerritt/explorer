use super::book::{Block, Book, ContentPoint, check_cancel};
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::AtomicBool;

use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct SearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub offset: usize,
}

struct Folded {
    text: String,
    // Only graphemes whose byte length changed need a mapping.
    changes: Vec<(usize, usize, usize, usize)>,
}

impl Folded {
    fn new(source: &str, case_sensitive: bool) -> Self {
        if source.is_ascii() {
            return Self {
                text: if case_sensitive {
                    source.into()
                } else {
                    source.to_ascii_lowercase()
                },
                changes: vec![],
            };
        }
        let mut text = String::with_capacity(source.len());
        let mut changes = Vec::new();
        for (i, g) in source.grapheme_indices(true) {
            let start = text.len();
            if case_sensitive {
                text.extend(g.nfc())
            } else {
                text.extend(g.chars().flat_map(char::to_lowercase).nfc())
            }
            if text.len() - start != g.len() {
                changes.push((start, text.len(), i, i + g.len()));
            }
        }
        Self { text, changes }
    }

    fn source_offset(&self, offset: usize, end: bool) -> usize {
        let n = self.changes.partition_point(|c| c.0 < offset);
        if n == 0 {
            return offset;
        }
        let (_, after, start, original_end) = self.changes[n - 1];
        if offset < after {
            if end { original_end } else { start }
        } else {
            original_end + (offset - after)
        }
    }
}

pub(super) struct IndexedChapter {
    folded: Vec<Folded>,
    pub words: usize,
    pub href: String,
    pub title: String,
    pub blocks: Vec<String>,
    pub weight: usize,
    pub linear: bool,
    block_weights: Vec<usize>,
    checkpoints: Vec<Vec<usize>>,
}

impl IndexedChapter {
    fn new(href: String, title: String, blocks: Vec<String>, linear: bool) -> Self {
        let mut block_weights = vec![0];
        let mut checkpoints = Vec::new();
        for text in &blocks {
            let mut count = 0;
            let mut offsets = Vec::new();
            for (index, (offset, _)) in text.char_indices().enumerate() {
                if index % 256 == 0 {
                    offsets.push(offset);
                }
                count = index + 1;
            }
            block_weights.push(block_weights.last().copied().unwrap_or(0) + count);
            checkpoints.push(offsets);
        }
        let weight = block_weights.last().copied().unwrap_or(0).max(1);
        let folded = blocks.iter().map(|text| Folded::new(text, false)).collect();
        let words = blocks.iter().map(|s| s.unicode_words().count()).sum();
        Self {
            folded,
            words,
            href,
            title,
            blocks,
            weight,
            linear,
            block_weights,
            checkpoints,
        }
    }

    pub fn position_weight(&self, point: ContentPoint) -> usize {
        let before = self
            .block_weights
            .get(point.block)
            .copied()
            .unwrap_or(self.weight);
        let Some(text) = self.blocks.get(point.block) else {
            return before;
        };
        let offset = point.offset.min(text.len());
        let Some(checkpoints) = self.checkpoints.get(point.block) else {
            return before;
        };
        if checkpoints.is_empty() {
            return before;
        }
        let checkpoint = checkpoints
            .partition_point(|start| *start <= offset)
            .saturating_sub(1);
        // Count at most 256 characters on the UI thread, even in a huge paragraph.
        before
            + checkpoint * 256
            + text[checkpoints[checkpoint]..]
                .char_indices()
                .take_while(|(start, _)| *start + checkpoints[checkpoint] < offset)
                .count()
    }
}

#[derive(Default)]
pub(super) struct BookIndex {
    pub chapters: Vec<IndexedChapter>,
    pub total: usize,
    pub incomplete: bool,
}

#[derive(Clone, Debug)]
pub(super) struct SearchMatch {
    pub href: String,
    pub title: String,
    pub excerpt: String,
    pub start: ContentPoint,
    pub end: ContentPoint,
}

impl BookIndex {
    pub fn preview(href: String, title: String, chapter: &super::book::Chapter) -> Self {
        let blocks = chapter
            .blocks
            .iter()
            .map(|b| match b {
                Block::Text { text, .. } => text.clone(),
                _ => String::new(),
            })
            .collect();
        Self {
            chapters: vec![IndexedChapter::new(href, title, blocks, true)],
            total: 0,
            incomplete: true,
        }
    }

    pub fn build(book: &Book, cancel: &AtomicBool) -> Result<Self, String> {
        let mut index = Self::default();
        let mut budget = 96usize * 1024 * 1024;
        let mut queue: VecDeque<_> = book
            .sections
            .iter()
            .filter(|section| !book.is_cover(&section.href))
            .map(|section| (section.href.clone(), section.title.clone(), true))
            .collect();
        let mut seen: HashSet<String> = book
            .sections
            .iter()
            .map(|section| section.href.clone())
            .collect();
        while let Some((href, title, linear)) = queue.pop_front() {
            check_cancel(cancel)?;
            match book.shared_chapter(&href, cancel) {
                Ok(chapter) => {
                    for block in &chapter.blocks {
                        if let Block::Text { spans, .. } = block {
                            for span in spans {
                                if let Some(target) = &span.style.link {
                                    let target = target.split('#').next().unwrap_or(target);
                                    if !book.is_cover(target)
                                        && book.readable_location(target)
                                        && seen.insert(target.to_owned())
                                    {
                                        let title = book
                                            .toc
                                            .iter()
                                            .find(|item| {
                                                item.target.as_deref().is_some_and(|href| {
                                                    href.split('#').next() == Some(target)
                                                })
                                            })
                                            .map(|item| item.title.clone())
                                            .unwrap_or_else(|| "Supplement".into());
                                        queue.push_back((target.to_owned(), title, false));
                                    }
                                }
                            }
                        }
                    }
                    let cost = chapter
                        .blocks
                        .iter()
                        .map(|b| match b {
                            Block::Text { text, .. } => 192 + text.len() * 2,
                            _ => 192,
                        })
                        .sum::<usize>();
                    if cost > budget {
                        index.incomplete = true;
                        break;
                    }
                    budget -= cost;
                    let blocks: Vec<_> = chapter
                        .blocks
                        .iter()
                        .map(|block| match block {
                            Block::Text { text, .. } => text.clone(),
                            _ => String::new(),
                        })
                        .collect();
                    let chapter = IndexedChapter::new(href, title, blocks, linear);
                    if linear {
                        index.total += chapter.weight;
                    }
                    index.chapters.push(chapter);
                }
                Err(_) => {
                    check_cancel(cancel)?;
                    index.incomplete = true;
                }
            }
        }
        Ok(index)
    }

    pub fn progress(&self, href: &str, point: ContentPoint) -> Option<u8> {
        let mut before = 0;
        for chapter in &self.chapters {
            if !chapter.linear {
                continue;
            }
            if chapter.href == href {
                let within = chapter.position_weight(point);
                return Some(
                    ((before + within.min(chapter.weight)) as f64 * 100.0
                        / self.total.max(1) as f64)
                        .round()
                        .clamp(0.0, 100.0) as u8,
                );
            }
            before += chapter.weight;
        }
        None
    }

    pub fn at_percent(&self, percent: u8) -> Option<(String, ContentPoint)> {
        let mut goal = (self.total.saturating_sub(1) * percent.min(100) as usize) / 100;
        for chapter in self.chapters.iter().filter(|c| c.linear) {
            if goal >= chapter.weight {
                goal -= chapter.weight;
                continue;
            }
            let block = chapter
                .block_weights
                .partition_point(|&v| v <= goal)
                .saturating_sub(1)
                .min(chapter.blocks.len().saturating_sub(1));
            let inner = goal.saturating_sub(chapter.block_weights[block]);
            let offset = chapter
                .checkpoints
                .get(block)
                .and_then(|points| points.get(inner / 256))
                .and_then(|&base| {
                    chapter.blocks[block][base..]
                        .char_indices()
                        .nth(inner % 256)
                        .map(|(i, _)| base + i)
                })
                .unwrap_or(0);
            return Some((chapter.href.clone(), ContentPoint { block, offset }));
        }
        None
    }

    #[cfg(test)]
    pub fn search(&self, query: &str, cancel: &AtomicBool) -> Result<Vec<SearchMatch>, String> {
        self.find(query, SearchOptions::default(), cancel)
            .map(|v| v.0)
    }

    pub fn find(
        &self,
        query: &str,
        opts: SearchOptions,
        cancel: &AtomicBool,
    ) -> Result<(Vec<SearchMatch>, usize), String> {
        let query = Folded::new(query.trim(), opts.case_sensitive).text;
        let mut results = Vec::new();
        let mut total = 0;
        if query.is_empty() {
            return Ok((results, 0));
        }
        for chapter in &self.chapters {
            for (block, text) in chapter.blocks.iter().enumerate() {
                check_cancel(cancel)?;
                let exact;
                let folded = if opts.case_sensitive {
                    exact = Folded::new(text, true);
                    &exact
                } else {
                    &chapter.folded[block]
                };
                let mut boundaries = None;
                for (offset, _) in folded.text.match_indices(&query) {
                    check_cancel(cancel)?;
                    let start = folded.source_offset(offset, false);
                    let end = folded.source_offset(offset + query.len(), true);
                    if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
                        continue;
                    }
                    if opts.whole_word {
                        let words = boundaries.get_or_insert_with(|| {
                            text.split_word_bound_indices()
                                .map(|v| v.0)
                                .chain([text.len()])
                                .collect::<Vec<_>>()
                        });
                        if words.binary_search(&start).is_err()
                            || words.binary_search(&end).is_err()
                        {
                            continue;
                        }
                    }
                    total += 1;
                    if total <= opts.offset || results.len() >= 200 {
                        continue;
                    }
                    let prefix: String = text[..start]
                        .chars()
                        .rev()
                        .take(32)
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect();
                    let suffix: String = text[end..].chars().take(48).collect();
                    let hit: String = text[start..end].chars().take(128).collect();
                    results.push(SearchMatch {
                        href: chapter.href.clone(),
                        title: chapter.title.clone(),
                        excerpt: format!("{prefix}{hit}{suffix}"),
                        start: ContentPoint {
                            block,
                            offset: start,
                        },
                        end: ContentPoint { block, offset: end },
                    });
                }
            }
        }
        Ok((results, total))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_matches_keep_original_offsets_and_progress_is_content_based() {
        let index = BookIndex {
            chapters: vec![IndexedChapter::new(
                "c".into(),
                "Chapter".into(),
                vec!["café İ 字 café".into()],
                true,
            )],
            total: 13,
            incomplete: false,
        };
        let cancel = AtomicBool::new(false);
        let matches = index.search("CAFÉ", &cancel).unwrap();
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].end.offset, 5);
        let matches = index.search("i", &cancel).unwrap();
        assert_eq!(
            &index.chapters[0].blocks[0][matches[0].start.offset..matches[0].end.offset],
            "İ"
        );
        assert_eq!(index.progress("c", ContentPoint::default()), Some(0));
        let long = "café 字 İ ".repeat(1000);
        let chapter = IndexedChapter::new(
            "long".into(),
            "Long".into(),
            vec!["Before".into(), long.clone()],
            true,
        );
        for (offset, _) in long.char_indices().step_by(137) {
            assert_eq!(
                chapter.position_weight(ContentPoint { block: 1, offset }),
                6 + long[..offset].chars().count()
            );
        }
        assert_eq!(
            chapter.position_weight(ContentPoint {
                block: 2,
                offset: 0
            }),
            chapter.weight
        );
        assert!(index.search(" ", &cancel).unwrap().is_empty());
    }
}
