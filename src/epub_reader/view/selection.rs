use super::*;
pub(super) fn word_selection(
    chapter: &Chapter,
    point: ContentPoint,
) -> Option<(ContentPoint, ContentPoint)> {
    let Block::Text { text, .. } = chapter.blocks.get(point.block)? else {
        return None;
    };
    if text.is_empty() {
        return None;
    }
    let point = normalize_point(chapter, point);
    let mut selected = point.offset.min(text.len());
    if selected == text.len() {
        selected = text.char_indices().last()?.0;
    }
    use unicode_segmentation::UnicodeSegmentation;
    let (start, word) = text
        .split_word_bound_indices()
        .find(|(i, w)| *i + w.len() > selected)?;
    let end = start + word.len();
    Some((
        ContentPoint {
            block: point.block,
            offset: start,
        },
        ContentPoint {
            block: point.block,
            offset: end,
        },
    ))
}

pub(super) fn hit_point(page: &Page, position: Point<Pixels>) -> Option<ContentPoint> {
    let mut nearest = None;
    let mut distance = f32::MAX;
    for item in &page.items {
        if let PageItem::Text {
            block,
            range,
            line,
            x,
            y,
            height,
        } = item
        {
            let py = f32::from(position.y);
            let delta = if py < *y {
                *y - py
            } else if py > y + height {
                py - y - height
            } else {
                0.0
            };
            let dx = (f32::from(position.x) - *x).clamp(0., f32::from(line.width)) + *x
                - f32::from(position.x);
            let delta = delta * delta + dx * dx;
            if delta < distance {
                distance = delta;
                let offset = line
                    .closest_index_for_x(position.x - px(*x))
                    .min(range.len());
                nearest = Some(ContentPoint {
                    block: *block,
                    offset: range.start + offset,
                });
            }
        }
    }
    nearest
}

pub(super) fn link_at(page: &Page, chapter: &Chapter, position: Point<Pixels>) -> Option<String> {
    for item in &page.items {
        if let PageItem::Text {
            block,
            range,
            line,
            x,
            y,
            height,
        } = item
        {
            if position.y < px(*y)
                || position.y >= px(y + height)
                || position.x < px(*x)
                || position.x > px(*x) + line.width
            {
                continue;
            }
            let index = range.start + line.index_for_x(position.x - px(*x))?;
            if let Block::Text { spans, .. } = &chapter.blocks[*block] {
                return spans
                    .iter()
                    .find(|span| span.range.contains(&index))
                    .and_then(|span| span.style.link.clone());
            }
        }
    }
    None
}
