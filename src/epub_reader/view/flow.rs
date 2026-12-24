//! The viewport can contain several chapters. Keep offsets local to their own
//! document, so selection, images and annotations never share block numbers.
use super::*;

#[derive(Default)]
pub(super) struct Flow {
    pub after: Vec<Segment>,
    pub selection_href: Option<String>,
    pub waiting: bool,
    pub at_end: bool,
    fetch: Option<Task<()>>,
    failed: HashMap<String, String>,
}

pub(super) struct Segment {
    pub href: String,
    pub page: Page,
    top: f32,
}

struct Slice {
    href: String,
    index: usize,
    page: Page,
    stride: f32,
}

impl Slice {
    fn new(href: String, index: usize, page: Page, geometry: PageGeometry) -> Self {
        // A short final page occupies just its ink and a margin. There is no
        // viewport-sized blank area before the following chapter.
        let bottom = page
            .items
            .iter()
            .map(|item| match item {
                PageItem::Rule { y, height, .. }
                | PageItem::Text { y, height, .. }
                | PageItem::Image { y, height, .. } => y + height,
            })
            .fold(0.0, f32::max);
        let stride = (bottom + geometry.margin_y).max(24.);
        Self {
            href,
            index,
            page,
            stride,
        }
    }
}

impl Reader {
    pub(super) fn selection_href(&self) -> &str {
        self.flow.selection_href.as_deref().unwrap_or(&self.href)
    }

    pub(super) fn surface_at(&self, pos: Point<Pixels>) -> Option<(&str, &Page)> {
        if let Some(segment) = self
            .flow
            .after
            .iter()
            .rev()
            .find(|s| f32::from(pos.y) >= s.top)
        {
            Some((&segment.href, &segment.page))
        } else {
            Some((&self.href, self.current_page.as_ref()?))
        }
    }

    pub(super) fn surfaces<'a>(
        &'a self,
        page: &'a Page,
    ) -> impl Iterator<Item = (&'a str, &'a Page)> {
        std::iter::once((self.href.as_str(), page))
            .chain(self.flow.after.iter().map(|s| (s.href.as_str(), &s.page)))
    }

    fn fetch_flow_section(&mut self, href: String, cx: &mut Context<Self>) {
        if self.flow.fetch.is_some() || self.prefetch_task.is_some() {
            return;
        }
        let Some(book) = self.book.clone() else {
            return;
        };
        let cancel = self.chapter_cancel.clone();
        self.flow.fetch = Some(cx.spawn(async move |this, cx| {
            let target = href.clone();
            let result = cx
                .background_executor()
                .spawn(async move { book.shared_chapter(&target, &cancel) })
                .await;
            let _ = this.update(cx, |r, cx| {
                r.flow.fetch = None;
                match result {
                    Ok(chapter) => {
                        if chapter.blocks.is_empty() {
                            r.empty_sections.insert(href.clone());
                        } else {
                            r.chapters.insert(href, chapter);
                        }
                    }
                    Err(e) => {
                        r.flow.failed.insert(href, e);
                    }
                }
                cx.notify();
            });
        }));
    }

    // None for the index means the last page of the previous section.
    // Shaping requires GPUI's Window. Yield between pages when walking back
    // into an uncached chapter instead of blocking a frame on the entire book.
    fn flow_slice(
        &mut self,
        href: String,
        wanted: Option<usize>,
        geometry: PageGeometry,
        started: Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Slice> {
        let Some(ch) = self.chapters.get(&href).cloned() else {
            if !self.flow.failed.contains_key(&href) {
                self.fetch_flow_section(href, cx);
            }
            return None;
        };
        if self.layouts.get(&href).is_none_or(|l| {
            l.geometry != geometry || l.preferences.layout_key() != self.preferences.layout_key()
        }) {
            self.layouts
                .insert(href.clone(), ChapterLayout::new(geometry, self.preferences));
        }
        let color = self.color();
        let link = self.link_color();
        let layout = self.layouts.get_mut(&href)?;
        let images = self.images.entry(href.clone()).or_default();
        loop {
            let last = layout.starts.len() - 1;
            let index = wanted.unwrap_or(last).min(last);
            let page = if let Some((_, page)) = layout.pages.iter().find(|(i, _)| *i == index) {
                page.clone()
            } else {
                match layout_page_with_preferences(
                    &ch,
                    layout.starts[index],
                    geometry,
                    &self.font_family,
                    self.preferences.font_size as f32,
                    color,
                    link,
                    images,
                    &self.preferences,
                    window,
                ) {
                    Ok(page) => {
                        layout.cache(index, page.clone());
                        page
                    }
                    Err(e) => {
                        self.flow.failed.insert(href, e);
                        return None;
                    }
                }
            };
            if wanted.is_none() && page.pending_images.iter().any(|i| !images.contains_key(i)) {
                self.load_section_images(href, &page.pending_images, true, cx);
                return None;
            }
            if index == last && !layout.complete {
                if page.end.block >= ch.blocks.len() {
                    layout.complete = true;
                } else {
                    layout.starts.push(page.end);
                }
            }
            if wanted == Some(index) || layout.complete {
                return Some(Slice::new(href, index, page, geometry));
            }
            if started.elapsed() >= Duration::from_millis(4) {
                self.refresh_after_frame(window, cx);
                return None;
            }
        }
    }

    fn flow_unavailable(
        &mut self,
        href: String,
        crossing: bool,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        if let Some(error) = self.flow.failed.get(&href).cloned() {
            // Prefetch failures must not replace the readable page until
            // the user actually tries to enter the failed section.
            if crossing {
                self.chapter_cancel.store(true, Ordering::Relaxed);
                self.prefetch_task = None;
                self.image_task = None;
                self.href = href;
                self.current_page = None;
                self.flow = Flow::default();
                self.clear_selection();
                self.error = Some(error);
                cx.notify();
                return None;
            }
        } else {
            self.flow.waiting = true;
        }
        Some(())
    }

    pub(super) fn continuous_page(
        &mut self,
        page: Page,
        g: PageGeometry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Page> {
        let started = Instant::now();
        let viewport = g.height + 2. * g.margin_y;
        let mut current = Slice::new(self.href.clone(), self.page_index, page, g);
        let mut y = self.scroll_y;
        self.flow.waiting = false;
        self.flow.at_end = false;
        self.flow.after.clear();
        while y < 0. {
            let (href, index) = if current.index > 0 {
                (current.href.clone(), Some(current.index - 1))
            } else if let Some(prev) = self.adjacent_href(&current.href, false) {
                (prev, None)
            } else {
                y = 0.;
                break;
            };
            let Some(prev) = self.flow_slice(href.clone(), index, g, started, window, cx) else {
                self.flow_unavailable(href, true, cx)?;
                break;
            };
            y += prev.stride;
            current = prev;
        }
        let mut slices = VecDeque::from([current]);
        let mut extent = slices[0].stride;
        // Bound lookahead by the viewport, even for books made entirely of
        // one-line chapters. Carry unconsumed wheel distance through async I/O.
        while extent < viewport + y.max(0.) && slices.len() < 96 {
            let last = slices.back().unwrap();
            let (href, index) = if last.page.end.block < self.chapters[&last.href].blocks.len() {
                (last.href.clone(), last.index + 1)
            } else if let Some(next) = self.adjacent_href(&last.href, true) {
                (next, 0)
            } else {
                self.flow.at_end = extent + g.margin_y <= viewport + y.max(0.);
                y = y.min((extent + g.margin_y - viewport).max(0.));
                break;
            };
            let Some(next) = self.flow_slice(href.clone(), Some(index), g, started, window, cx)
            else {
                self.flow_unavailable(href, y >= extent, cx)?;
                break;
            };
            extent += next.stride;
            slices.push_back(next);
        }
        // Retain a filled viewport during disk I/O. Only the unconsumed
        // distance is deferred, so a burst of trackpad events is not lost.
        let pending = if self.flow.waiting {
            y - y.clamp(0., (extent - viewport).max(0.))
        } else {
            0.
        };
        y -= pending;
        while slices.len() > 1 && y >= slices[0].stride {
            y -= slices.pop_front().unwrap().stride;
        }
        let first = slices.pop_front().unwrap();
        self.scroll_y = y + pending;
        let drawn = y.max(0.);
        self.href = first.href;
        self.page_index = first.index;
        let mut top = first.stride - drawn;
        let mut page = first.page;
        reading::shift(&mut page, 0., -drawn);
        for mut slice in slices {
            reading::shift(&mut slice.page, 0., top);
            let same = if slice.href == self.href {
                Some(&mut page)
            } else {
                self.flow
                    .after
                    .last_mut()
                    .filter(|s| s.href == slice.href)
                    .map(|s| &mut s.page)
            };
            if let Some(target) = same {
                target.items.extend(slice.page.items);
                target.pending_images.extend(slice.page.pending_images);
            } else {
                self.flow.after.push(Segment {
                    href: slice.href,
                    page: slice.page,
                    top,
                });
            }
            top += slice.stride;
        }
        let mut keep = self.neighbors();
        keep.extend(self.flow.after.iter().map(|s| s.href.clone()));
        self.chapters.retain(|href, _| keep.contains(href));
        self.layouts.retain(|href, _| keep.contains(href));
        self.images.retain(|href, _| keep.contains(href));
        Some(page)
    }
}
