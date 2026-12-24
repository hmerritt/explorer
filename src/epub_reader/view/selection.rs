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
    let front = page.front_at(position);
    for item in page.items.iter().rev() {
        if let PageItem::Text {
            block,
            range,
            line,
            x,
            y,
            height,
            ..
        } = item
        {
            if page.ignores_pointer(*block) || front.is_some_and(|b| b != *block) {
                continue;
            }
            let position = page
                .transforms
                .get(&(*block, range.start))
                .map_or(position, |t| t.local(position, *x, *y));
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
    let front = page.front_at(position);
    for item in page.items.iter().rev() {
        if let PageItem::Text {
            block,
            range,
            line,
            x,
            y,
            height,
            ..
        } = item
        {
            if page.ignores_pointer(*block) || front.is_some_and(|b| b != *block) {
                continue;
            }
            let position = page
                .transforms
                .get(&(*block, range.start))
                .map_or(position, |t| t.local(position, *x, *y));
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Selection {
    pub anchor: Location,
    pub focus: Location,
}

fn section(book: &Book, href: &str) -> Option<usize> {
    book.sections.iter().position(|s| s.href == href)
}

impl Selection {
    pub fn collapsed(&self) -> bool {
        self.anchor.href == self.focus.href && self.anchor.point == self.focus.point
    }

    fn ordered(&self, book: &Book) -> Option<(&Location, &Location)> {
        let (a, b) = (&self.anchor, &self.focus);
        let reverse = if a.href == b.href {
            a.point > b.point
        } else {
            section(book, &a.href)? > section(book, &b.href)?
        };
        Some(if reverse { (b, a) } else { (a, b) })
    }

    pub(super) fn extract(
        &self,
        book: &Book,
        mut fetch: impl FnMut(&str) -> Option<Arc<Chapter>>,
    ) -> Option<Annotation> {
        let (start, end) = self.ordered(book)?;
        let mut quote = String::new();
        let mut append = |href: &str| {
            let ch = fetch(href)?;
            let (a, b) = endpoints(href, &ch, start, end);
            let part = selected_text(&ch, a, b);
            if !part.is_empty() {
                if !quote.is_empty() {
                    quote.push_str("\n\n");
                }
                if quote.len() + part.len() > 16 * 1024 * 1024 {
                    return None;
                }
                quote.push_str(&part);
            }
            Some(())
        };
        if start.href == end.href {
            append(&start.href)?;
        } else {
            for s in &book.sections[section(book, &start.href)?..=section(book, &end.href)?] {
                append(&s.href)?;
            }
        }
        Some(Annotation {
            start: start.clone(),
            end: end.clone(),
            quote,
            note: String::new(),
            color: 0,
        })
    }
}

// Only the first and last chapter need to recover semantic locations.
fn endpoints(
    href: &str,
    ch: &Chapter,
    start: &Location,
    end: &Location,
) -> (ContentPoint, ContentPoint) {
    let a = if href == start.href {
        start.recover(ch)
    } else {
        ContentPoint::default()
    };
    let b = if href == end.href {
        end.recover(ch)
    } else {
        ContentPoint {
            block: ch.blocks.len(),
            offset: 0,
        }
    };
    (a, b)
}

impl Reader {
    pub(super) fn local_selection(
        &self,
        href: &str,
        a: ContentPoint,
        b: ContentPoint,
    ) -> Selection {
        let at = |p| Location::at(href.into(), p, self.chapters.get(href).map(Arc::as_ref));
        Selection {
            anchor: at(a),
            focus: at(b),
        }
    }

    pub(super) fn chapter_range(
        &self,
        href: &str,
        start: &Location,
        end: &Location,
    ) -> Option<(ContentPoint, ContentPoint)> {
        if href != start.href && href != end.href {
            if start.href == end.href {
                return None;
            }
            let book = self.book.as_ref()?;
            let i = section(book, href)?;
            if i <= section(book, &start.href)? || i >= section(book, &end.href)? {
                return None;
            }
        }
        Some(endpoints(href, self.chapters.get(href)?, start, end))
    }

    pub(super) fn selected_range(&self, href: &str) -> Option<(ContentPoint, ContentPoint)> {
        let (start, end) = self.selection.as_ref()?.ordered(self.book.as_ref()?)?;
        self.chapter_range(href, start, end)
    }

    fn cached_chapter(&self, href: &str) -> Option<Arc<Chapter>> {
        self.chapters.get(href).cloned().or_else(|| {
            self.empty_sections
                .contains(href)
                .then(|| Arc::new(Chapter::default()))
        })
    }

    pub(super) fn use_selection(
        &mut self,
        tool: Option<Tool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(selection), Some(book)) = (self.selection.clone(), self.book.clone()) else {
            return;
        };
        if selection.collapsed() {
            return;
        }
        if let Some(item) = selection.extract(&book, |href| self.cached_chapter(href)) {
            self.finish_selection(item, tool, window, cx);
            return;
        }
        // Dragging can outlive the chapter cache. Never copy a partial range.
        let cancel = self.load_cancel.clone();
        let expected = selection.clone();
        let panel = self.active;
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    selection.extract(&book, |href| book.shared_chapter(href, &cancel).ok())
                })
                .await;
            let _ = this.update_in(cx, |r, w, cx| {
                if r.selection.as_ref() != Some(&expected) || r.active != panel {
                    return;
                }
                if let Some(item) = result {
                    r.finish_selection(item, tool, w, cx);
                } else {
                    r.note = Some((
                        "Selection unavailable".into(),
                        "A chapter could not be read or the selection exceeds 16 MiB.".into(),
                    ));
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

impl Reader {
    pub(super) fn update_focus(&mut self, pos: Point<Pixels>) {
        if let Some((href, point)) = self
            .surface_at(pos)
            .and_then(|(href, page)| Some((href, hit_point(page, pos)?)))
        {
            let focus = Location::at(
                href.to_owned(),
                point,
                self.chapters.get(href).map(Arc::as_ref),
            );
            if let Some(selection) = self.selection.as_mut() {
                selection.focus = focus;
            }
        }
    }

    pub(super) fn drag_selection(
        &mut self,
        pos: Point<Pixels>,
        direction: isize,
        cx: &mut Context<Self>,
    ) {
        self.update_focus(pos);
        cx.notify();
        if direction == 0 {
            self.drag_edge = None;
            self.drag_task = None;
            return;
        }
        self.drag_edge = Some((direction, pos));
        if self.drag_task.is_some() {
            return;
        }
        self.drag_task = Some(cx.spawn(async move |this, cx| {
            let mut delay = 250;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(delay))
                    .await;
                let Ok(Some(next)) = this.update(cx, |reader, cx| {
                    let (direction, _) = reader.drag_edge?;
                    if !reader.selecting || reader.at_boundary(direction > 0) {
                        reader.drag_task = None;
                        return None;
                    }
                    if reader.request.is_some() || reader.flow.waiting {
                        return Some(80);
                    }
                    if reader.preferences.mode == ReadingMode::Continuous {
                        reader.scroll(
                            gpui::ScrollDelta::Pixels(point(px(0.), px(-36. * direction as f32))),
                            cx,
                        );
                        Some(65)
                    } else {
                        reader.turn(direction, cx);
                        Some(400)
                    }
                }) else {
                    break;
                };
                delay = next;
            }
        }));
    }
}

// Return Ok(None) at a book boundary and Err when a chapter is not cached.
// Traversing sections by index also bounds repeated or image-only spine items.
fn step(
    book: &Book,
    from: &Location,
    forward: bool,
    mut fetch: impl FnMut(&str) -> Option<Arc<Chapter>>,
) -> Result<Option<(Location, Arc<Chapter>)>, ()> {
    use unicode_segmentation::UnicodeSegmentation;
    let mut href = from.href.as_str();
    let mut index = None;
    let mut point = from.point;
    loop {
        let chapter = fetch(href).ok_or(())?;
        point = normalize_point(&chapter, point);
        loop {
            if let Some(Block::Text { text, .. }) = chapter.blocks.get(point.block) {
                let next = if forward {
                    text[point.offset..]
                        .graphemes(true)
                        .next()
                        .map(|g| point.offset + g.len())
                } else {
                    text[..point.offset]
                        .graphemes(true)
                        .next_back()
                        .map(|g| point.offset - g.len())
                };
                if let Some(offset) = next {
                    point.offset = offset;
                    return Ok(Some((
                        Location::at(href.into(), point, Some(&chapter)),
                        chapter,
                    )));
                }
            }
            if forward && point.block + 1 < chapter.blocks.len() {
                point.block += 1;
                point.offset = 0;
            } else if !forward && point.block > 0 {
                point.block -= 1;
                point.offset = match &chapter.blocks[point.block] {
                    Block::Text { text, .. } => text.len(),
                    _ => 0,
                };
            } else {
                break;
            }
        }
        let Some(i) = index.or_else(|| section(book, href)) else {
            return Ok(None);
        };
        index = i.checked_add_signed(if forward { 1 } else { -1 });
        let Some(next) = index.and_then(|i| book.sections.get(i)) else {
            return Ok(None);
        };
        href = &next.href;
        point = ContentPoint {
            block: if forward { 0 } else { usize::MAX },
            offset: 0,
        };
    }
}

impl Reader {
    pub(super) fn extend_selection(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.active != Panel::None {
            return;
        }
        let Some(book) = self.book.clone() else {
            return;
        };
        let selection = self
            .selection
            .clone()
            .unwrap_or_else(|| self.local_selection(&self.href, self.anchor, self.anchor));
        match step(&book, &selection.focus, forward, |h| self.cached_chapter(h)) {
            Ok(Some((focus, ch))) => self.reveal_selection(selection, focus, ch, cx),
            Ok(None) => {}
            Err(()) => {
                let expected = self.selection.clone();
                let cancel = self.chapter_cancel.clone();
                cx.spawn(async move |this, cx| {
                    let from = selection.focus.clone();
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            step(&book, &from, forward, |href| {
                                book.shared_chapter(href, &cancel).ok()
                            })
                        })
                        .await;
                    let _ = this.update(cx, |reader, cx| {
                        if reader.selection == expected
                            && reader.active == Panel::None
                            && let Ok(Some((focus, ch))) = result
                        {
                            reader.reveal_selection(selection, focus, ch, cx);
                        }
                    });
                })
                .detach();
            }
        }
    }

    fn reveal_selection(
        &mut self,
        mut selection: Selection,
        focus: Location,
        ch: Arc<Chapter>,
        cx: &mut Context<Self>,
    ) {
        let visible = self.current_page.as_ref().is_some_and(|page| {
            self.surfaces(page).any(|(href, page)| {
                href == focus.href
                    && page.items.iter().any(|item| {
                        let PageItem::Text { block, range, .. } = item else {
                            return false;
                        };
                        if *block != focus.point.block
                            || !(range.start..=range.end).contains(&focus.point.offset)
                        {
                            return false;
                        }
                        let (_, y, _, h) = page.item_bounds(item);
                        self.layouts
                            .get(href)
                            .is_some_and(|l| y + h > 0. && y < l.geometry.height)
                    })
            })
        });
        if !visible {
            let request = PageRequest::Anchor(focus.point);
            if self.href == focus.href {
                self.request = Some(request);
            } else {
                self.chapters.insert(focus.href.clone(), ch);
                self.open_section(focus.href.clone(), request, None, cx);
            }
        }
        selection.focus = focus;
        self.selection = Some(selection);
        cx.notify();
    }
}
