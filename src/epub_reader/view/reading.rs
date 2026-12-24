use super::*;

impl Reader {
    pub(super) fn geometry(&self, bounds: Bounds<Pixels>) -> (PageGeometry, Option<f32>) {
        let width = f32::from(bounds.size.width);
        let spread = (self.preferences.mode == ReadingMode::Spread
            && width >= 850.
            && self
                .book
                .as_ref()
                .is_some_and(|book| !book.is_cover(&self.href)))
        .then_some(width / 2.);
        let g = PageGeometry::with_margin(
            spread.unwrap_or(width),
            f32::from(bounds.size.height),
            self.preferences.reading_width as f32,
            self.preferences.margin as f32,
        );
        (g, spread)
    }

    pub(super) fn compose(
        &mut self,
        mut page: Page,
        chapter: &Chapter,
        spread: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Page {
        let continuous = self.preferences.mode == ReadingMode::Continuous;
        if !continuous && spread.is_none() {
            return page;
        }
        let color = self.color();
        let link = self.link_color();
        let layout = self.layouts.get_mut(&self.href).unwrap();
        let geometry = layout.geometry;
        let rtl = self.book.as_ref().is_some_and(|b| b.rtl);
        let next = self.page_index + 1;
        if self.request.is_none() && continuous && next >= layout.starts.len() && layout.complete {
            self.scroll_y = 0.;
        }
        if continuous && self.scroll_y == 0. {
            return page;
        }
        let height = geometry.height + 2. * geometry.margin_y;
        let first_dx = if rtl { spread.unwrap_or(0.) } else { 0. };
        shift(&mut page, first_dx, -self.scroll_y);
        let Some(&start) = layout.starts.get(next) else {
            return page;
        };
        let mut second =
            if let Some((_, cached)) = layout.pages.iter().find(|(index, _)| *index == next) {
                cached.clone()
            } else {
                match layout_page_with_preferences(
                    chapter,
                    start,
                    geometry,
                    &self.font_family,
                    self.preferences.font_size as f32,
                    color,
                    link,
                    &self.images[&self.href],
                    &self.preferences,
                    window,
                ) {
                    Ok(value) => {
                        layout.cache(next, value.clone());
                        value
                    }
                    Err(e) => {
                        self.error = Some(e);
                        cx.notify();
                        return page;
                    }
                }
            };
        shift(
            &mut second,
            if rtl { 0. } else { spread.unwrap_or(0.) },
            if continuous {
                height - self.scroll_y
            } else {
                0.
            },
        );
        if spread.is_some() {
            page.end = second.end;
        }
        page.pending_images.extend(second.pending_images);
        page.items.extend(second.items);
        page
    }

    pub(super) fn scroll(&mut self, delta: gpui::ScrollDelta, cx: &mut Context<Self>) {
        let Some(layout) = self.layouts.get(&self.href) else {
            return;
        };
        if self.active != Panel::None
            || self.note.is_some()
            || self.enlarged_image.is_some()
            || self.request.is_some()
        {
            return;
        }
        let step = match delta {
            gpui::ScrollDelta::Lines(v) => v.y * self.preferences.font_size as f32 * 1.5,
            gpui::ScrollDelta::Pixels(v) => f32::from(v.y),
        };
        if !step.is_finite() || step == 0. {
            return;
        }
        let height = layout.geometry.height + 2. * layout.geometry.margin_y;
        let count = layout.starts.len();
        let y = self.scroll_y - step.clamp(-height, height);
        if y < 0. {
            self.turn(-1, cx);
            if self.page_index > 0 && self.request.is_some() {
                self.scroll_y = (height + y).max(0.);
            }
        } else if y >= height || (layout.complete && self.page_index + 1 >= layout.starts.len()) {
            self.turn(1, cx);
            if self.request.is_some() && self.page_index + 1 < count {
                self.scroll_y = (y - height).max(0.);
            }
        } else {
            self.scroll_y = y;
            self.clear_selection();
        }
        self.scrolled = true;
        cx.notify();
    }

    pub(super) fn reading_event(&mut self, cx: &mut Context<Self>) {
        if self.changed_file {
            return;
        }
        self.remember(cx);
        let now = Instant::now();
        let progress = self
            .index
            .as_ref()
            .and_then(|index| index.progress(&self.href, self.anchor));
        let finished = self.at_boundary(true) && progress.is_some();
        state::update_data(cx, &self.key, |d| {
            if d.last_opened == 0 || d.path != self.source_path {
                d.path = self.source_path.clone();
                d.last_opened = chrono::Utc::now().timestamp();
            }
            d.progress = if finished {
                Some(100)
            } else {
                progress.or(d.progress)
            };
            if finished {
                d.finished = true;
            }
        });
        if now.duration_since(self.last_check) > Duration::from_secs(5) {
            self.last_check = now;
            let path = self.source_path.clone();
            cx.spawn(async move |this, cx| {
                let fingerprint = cx
                    .background_executor()
                    .spawn(async move { Fingerprint::for_path(&path).ok() })
                    .await;
                let _ = this.update(cx, |r, cx| {
                    if r.fingerprint != fingerprint {
                        r.changed_file = true;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    pub(super) fn marks(&self, cx: &App) -> Vec<(ContentPoint, ContentPoint, u32)> {
        let light = self.preferences.light;
        let mut marks = vec![];
        if let Some(data) = state::data(cx, &self.key)
            && let Some(chapter) = self.chapters.get(&self.href)
        {
            let colors = if light {
                [0xffe38a, 0xb6eab9, 0xbadfff, 0xf5bedc]
            } else {
                [0x705929, 0x295e43, 0x305785, 0x703953]
            };
            for a in data
                .annotations
                .iter()
                .filter(|a| a.start.href == self.href)
            {
                marks.push((
                    a.start.recover(chapter),
                    a.end.recover(chapter),
                    colors[a.color.min(3) as usize],
                ));
            }
        }
        if self.search_highlight.is_some() || self.active == Panel::Search {
            for result in self.search_results.iter().filter(|r| r.href == self.href) {
                marks.push((
                    result.start,
                    result.end,
                    if light { 0xfff1be } else { 0x54462a },
                ));
            }
            if let Some(r) = self
                .search_highlight
                .as_ref()
                .filter(|r| r.href == self.href)
            {
                marks.push((r.start, r.end, if light { 0xffc451 } else { 0x976525 }));
            }
        }
        if let Some((a, b)) = self.selection {
            marks.push((a, b, if light { 0xb6d8ff } else { 0x334a70 }));
        }
        marks
    }

    pub(super) fn image_view(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let asset = self.enlarged_image.as_ref().unwrap();
        let bounds = window.viewport_size();
        let width = (f32::from(bounds.width) - 16.).max(1.);
        let height = (f32::from(bounds.height) - 56.).max(1.);
        let scale = (width / asset.width).min(height / asset.height) * self.zoom;
        let w = asset.width * scale;
        let h = asset.height * scale;
        div()
            .id("epub-enlarged-image")
            .absolute()
            .inset_0()
            .occlude()
            .bg(self.palette().surface)
            .flex()
            .flex_col()
            .p_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .flex_shrink_0()
                    .child(self.button(
                        "epub-image-close",
                        "Close".into(),
                        true,
                        Control::Dismiss,
                        cx,
                    ))
                    .child(self.tool_button("zoom-less", "−", Tool::Zoom(-1), cx))
                    .child(self.tool_button("zoom-more", "+", Tool::Zoom(1), cx))
                    .child(self.tool_button("fit", "Fit", Tool::Zoom(0), cx))
                    .child(self.tool_button("actual", "1:1", Tool::Actual, cx)),
            )
            .child(
                div()
                    .flex_1()
                    .relative()
                    .overflow_hidden()
                    .on_scroll_wheel(cx.listener(|r, e: &ScrollWheelEvent, w, cx| {
                        let delta = match e.delta {
                            gpui::ScrollDelta::Lines(l) => l.y,
                            gpui::ScrollDelta::Pixels(p) => f32::from(p.y),
                        };
                        if delta != 0. {
                            r.tool(Tool::Zoom(if delta > 0. { 1 } else { -1 }), w, cx);
                        }
                        cx.stop_propagation();
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|r, e: &MouseDownEvent, _, cx| {
                            r.dragging_image = Some(e.position);
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_move(cx.listener(|r, e: &MouseMoveEvent, _, cx| {
                        if let Some(start) = r.dragging_image
                            && e.pressed_button == Some(MouseButton::Left)
                        {
                            r.pan = r.pan + (e.position - start);
                            r.dragging_image = Some(e.position);
                            cx.notify();
                        } else {
                            r.dragging_image = None;
                        }
                    }))
                    .child(
                        gpui::img(asset.image.clone())
                            .absolute()
                            .w(px(w))
                            .h(px(h))
                            .left(px((width - w) / 2.) + self.pan.x)
                            .top(px((height - h) / 2.) + self.pan.y),
                    ),
            )
            .into_any_element()
    }
}

fn shift(page: &mut Page, dx: f32, dy: f32) {
    for item in &mut page.items {
        match item {
            PageItem::Text { x, y, .. }
            | PageItem::Image { x, y, .. }
            | PageItem::Rule { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
        }
    }
}

impl Reader {
    pub(super) fn load_publisher_font(&mut self, cx: &mut Context<Self>) {
        if !self.preferences.embedded_fonts || self.publisher_font.is_some() || self.font_loading {
            return;
        }
        let Some(book) = self.book.clone() else {
            return;
        };
        self.font_loading = true;
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    book.epub
                        .manifest()
                        .iter()
                        .filter(|entry| {
                            matches!(
                                entry.media_type(),
                                "font/ttf"
                                    | "font/otf"
                                    | "application/x-font-ttf"
                                    | "application/vnd.ms-opentype"
                            )
                        })
                        .take(8)
                        .find_map(|entry| {
                            let bytes =
                                super::super::resource_bytes(&entry, 8 * 1024 * 1024).ok()?;
                            let face = ttf_parser::Face::parse(&bytes, 0).ok()?;
                            if face.is_italic() || face.is_bold() {
                                return None;
                            }
                            let family = face
                                .names()
                                .into_iter()
                                .filter(|n| n.name_id == ttf_parser::name_id::FAMILY)
                                .find_map(|n| n.to_string())?;
                            Some((family, bytes))
                        })
                })
                .await;
            let _ = this.update(cx, |r, cx| {
                r.font_loading = false;
                if !r.preferences.embedded_fonts {
                    return;
                }
                if let Some((family, bytes)) = found
                    && cx
                        .text_system()
                        .add_fonts(vec![std::borrow::Cow::Owned(bytes)])
                        .is_ok()
                {
                    r.publisher_font = Some(family);
                    r.layouts.clear();
                } else {
                    r.message = Some("No usable regular TrueType or OpenType font found.".into());
                    r.preferences.embedded_fonts = false;
                }
                r.apply_preferences(cx);
            });
        })
        .detach();
    }

    pub(super) fn enhance_image(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(book) = self.book.clone() else {
            return;
        };
        let Some(ch) = self.chapters.get(&self.href) else {
            return;
        };
        let Some(asset) = self.enlarged_image.as_ref() else {
            return;
        };
        let image = asset.image.clone();
        let Some(source) = self.current_page.as_ref().and_then(|p| {
            p.items.iter().find_map(|item| {
                if let PageItem::Image {
                    block,
                    x,
                    y,
                    width,
                    height,
                    ..
                } = item
                    && Bounds::new(point(px(*x), px(*y)), size(px(*width), px(*height)))
                        .contains(&position)
                    && let Block::Image { source, .. } = &ch.blocks[*block]
                {
                    return Some(source.clone());
                }
                None
            })
        }) else {
            return;
        };
        if asset.width.max(asset.height) <= 2048. && !matches!(source, ImageSource::Svg { .. }) {
            return;
        }
        let cancel = self.chapter_cancel.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { decode_sized(&book, &source, &cancel, 4096) })
                .await;
            if let Ok(asset) = result {
                let _ = this.update(cx, |r, cx| {
                    if r.enlarged_image
                        .as_ref()
                        .is_some_and(|old| Arc::ptr_eq(&old.image, &image))
                    {
                        r.enlarged_image = Some(asset);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
}

impl Reader {
    fn layout_id(&self, geometry: PageGeometry) -> u64 {
        let key = format!(
            "{}|{}|{}|{}|{:?}|{:?}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            self.href,
            self.font_family,
            geometry,
            self.preferences.layout_key()
        );
        xxhash_rust::xxh3::xxh3_64(key.as_bytes())
    }

    pub(super) fn restore_layout(&self, g: PageGeometry, ch: &Chapter, cx: &App) -> ChapterLayout {
        let mut layout = ChapterLayout::new(g, self.preferences);
        if let Some(cache) = state::data(cx, &self.key).and_then(|data| data.page_cache.as_ref())
            && cache.id == self.layout_id(g)
            && cache.starts.len() <= 4096
            && cache.starts.first() == Some(&ContentPoint::default())
            && cache.starts.windows(2).all(|w| w[0] < w[1])
            && cache
                .starts
                .iter()
                .all(|&p| p.block < ch.blocks.len() && normalize_point(ch, p) == p)
        {
            layout.starts.clone_from(&cache.starts);
            layout.complete = true;
            layout.persisted = true;
        }
        layout
    }

    pub(super) fn save_layout(&mut self, ch: &Chapter, cx: &mut Context<Self>) {
        let Some(layout) = self.layouts.get_mut(&self.href) else {
            return;
        };
        if layout.persisted || !layout.complete {
            return;
        }
        layout.persisted = true;
        if !(2..=4096).contains(&layout.starts.len())
            || ch.blocks.iter().any(|b| matches!(b, Block::Image { .. }))
        {
            return;
        }
        let geometry = layout.geometry;
        let starts = layout.starts.clone();
        let id = self.layout_id(geometry);
        state::update_data(cx, &self.key, |d| {
            d.page_cache = Some(state::SavedLayout { id, starts })
        });
    }
}

// Scroll positions follow the first visible line across font and viewport changes.
fn line_positions(page: &Page) -> impl Iterator<Item = (ContentPoint, f32, f32)> + '_ {
    page.items.iter().filter_map(|item| match item {
        PageItem::Text {
            block,
            range,
            y,
            height,
            ..
        } => Some((
            ContentPoint {
                block: *block,
                offset: range.start,
            },
            *y,
            *height,
        )),
        PageItem::Image {
            block, y, height, ..
        } => Some((
            ContentPoint {
                block: *block,
                offset: 0,
            },
            *y,
            *height,
        )),
        PageItem::Rule { .. } => None,
    })
}

pub(super) fn first_visible(page: &Page, margin: f32) -> Option<ContentPoint> {
    line_positions(page)
        .find(|(_, y, h)| y + h + margin > 0.)
        .map(|(point, ..)| point)
}

pub(super) fn scroll_offset(page: &Page, point: ContentPoint) -> f32 {
    line_positions(page)
        .take_while(|(start, ..)| *start <= point)
        .last()
        .map_or(0., |(_, y, _)| y.max(0.))
}
