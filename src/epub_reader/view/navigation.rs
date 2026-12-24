use super::*;
impl Reader {
    pub(super) fn record_reading_speed(&mut self, cx: &mut Context<Self>) {
        let elapsed = self.last_read.elapsed().as_secs();
        if (2..=180).contains(&elapsed)
            && self.active_page_words > 0
            && state::data(cx, &self.key).is_some_and(|d| d.track_speed)
        {
            state::update_data(cx, &self.key, |d| {
                d.words = d.words.saturating_add(self.active_page_words);
                d.seconds = d.seconds.saturating_add(elapsed);
            });
            self.active_page_words = 0;
        }
    }
    pub(super) fn turn(&mut self, steps: isize, cx: &mut Context<Self>) {
        if self.active != Panel::None
            || self.note.is_some()
            || self.enlarged_image.is_some()
            || self.copy_menu.is_some()
        {
            return;
        }
        if self.chapter_task.is_some() || self.current_page.is_none() || steps == 0 {
            return;
        }
        if self.preferences.mode == ReadingMode::Continuous
            && let Some(layout) = self.layouts.get(&self.href)
        {
            let distance = layout.geometry.height * steps.signum() as f32;
            self.scroll(gpui::ScrollDelta::Pixels(point(px(0.), px(-distance))), cx);
            return;
        }
        if self.request.is_none() {
            if self.at_boundary(steps > 0) {
                return;
            }
        }
        let index = match self.request {
            Some(PageRequest::Index(index)) => index,
            _ => self.page_index as isize,
        };
        self.scroll_y = 0.;
        if steps == 1 {
            self.record_reading_speed(cx);
        }
        let steps = if self.spread {
            if steps > 0
                && self.current_page.as_ref().is_some_and(|p| {
                    self.chapters
                        .get(&self.href)
                        .is_some_and(|ch| p.end.block >= ch.blocks.len())
                })
            {
                self.layouts
                    .get(&self.href)
                    .map_or(steps, |l| l.starts.len() as isize - index)
            } else if steps < 0 && index == 1 {
                -1
            } else {
                steps.saturating_mul(2)
            }
        } else {
            steps
        };
        self.request = Some(PageRequest::Index(
            index.saturating_add(steps.clamp(-10000, 10000)),
        ));
        self.sync_loading_feedback(cx);
        if !self.selecting {
            self.clear_selection();
        }
        cx.notify();
    }

    pub(super) fn at_boundary(&self, end: bool) -> bool {
        if self.preferences.mode == ReadingMode::Continuous {
            if end {
                return self.flow.at_end;
            }
            if self.scroll_y > 0. {
                return false;
            }
        }
        let Some(book) = &self.book else {
            return true;
        };
        let Some(index) = book
            .sections
            .iter()
            .position(|section| section.href == self.href)
        else {
            return false;
        };
        if end {
            self.current_page.as_ref().is_some_and(|page| {
                self.chapters
                    .get(&self.href)
                    .is_some_and(|chapter| page.end.block >= chapter.blocks.len())
            }) && book.sections[index + 1..]
                .iter()
                .all(|section| self.empty_sections.contains(&section.href))
        } else {
            self.page_index == 0
                && book.sections[..index]
                    .iter()
                    .all(|section| self.empty_sections.contains(&section.href))
        }
    }

    pub(super) fn adjacent_href(&self, href: &str, forward: bool) -> Option<String> {
        let sections = &self.book.as_ref()?.sections;
        let index = sections.iter().position(|s| s.href == href)?;
        let section = if forward {
            sections[index + 1..]
                .iter()
                .find(|s| !self.empty_sections.contains(&s.href))
        } else {
            sections[..index]
                .iter()
                .rev()
                .find(|s| !self.empty_sections.contains(&s.href))
        }?;
        Some(section.href.clone())
    }

    pub(super) fn adjacent_section(
        &mut self,
        forward: bool,
        request: PageRequest,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(href) = self.adjacent_href(&self.href, forward) else {
            return false;
        };
        self.open_section(href, request, None, cx);
        true
    }

    pub(super) fn boundary(&mut self, end: bool, cx: &mut Context<Self>) {
        if self.active == Panel::Contents {
            self.contents_cursor = if end {
                self.book
                    .as_ref()
                    .map_or(0, |book| book.toc.len().saturating_sub(1))
            } else {
                0
            };
            self.scroll_to_contents_cursor(cx);
            cx.notify();
            return;
        }
        if self.active != Panel::None || self.note.is_some() || self.enlarged_image.is_some() {
            return;
        }
        let Some(book) = &self.book else {
            return;
        };
        let mut sections = book
            .sections
            .iter()
            .filter(|section| !self.empty_sections.contains(&section.href));
        let Some(section) = (if end {
            sections.next_back()
        } else {
            sections.next()
        }) else {
            return;
        };
        self.open_section(
            section.href.clone(),
            if end {
                PageRequest::FromEnd(0)
            } else {
                PageRequest::Index(0)
            },
            None,
            cx,
        );
    }

    pub(super) fn follow_link(&mut self, target: String, cx: &mut Context<Self>) {
        if target.starts_with("http://") || target.starts_with("https://") {
            cx.background_executor()
                .spawn(async move {
                    let _ = open::that(target);
                })
                .detach();
            return;
        }
        let (href, fragment) = target
            .split_once('#')
            .map_or((target.as_str(), None), |(href, fragment)| {
                (href, Some(fragment.to_owned()))
            });
        let Some(book) = &self.book else {
            return;
        };
        if !book.readable_location(href) {
            return;
        }
        let href = book.reading_href(href).to_owned();
        self.end_search();
        self.record_jump();
        if self.active == Panel::Contents {
            self.active = Panel::None;
        }
        self.open_section(href, PageRequest::Index(0), fragment, cx);
    }

    pub(super) fn back(&mut self, cx: &mut Context<Self>) {
        if let Some(location) = self.history.pop() {
            if self.current_page.is_some() {
                self.forward.push(self.location());
            }
            self.end_search();
            self.active = Panel::None;
            self.resume_location = Some(location.clone());
            self.open_section(location.href, PageRequest::Anchor(location.point), None, cx);
        }
    }

    pub(super) fn open_note(&mut self, target: String, cx: &mut Context<Self>) {
        let Some((href, fragment)) = target.split_once('#') else {
            self.follow_link(target, cx);
            return;
        };
        let Some(book) = self
            .book
            .clone()
            .filter(|book| book.readable_location(href))
        else {
            return;
        };
        let href = href.to_owned();
        let fragment = percent_encoding::percent_decode_str(fragment)
            .decode_utf8_lossy()
            .into_owned();
        self.note_cancel.store(true, Ordering::Relaxed);
        self.note_cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.note_cancel.clone();
        let worker_cancel = cancel.clone();
        self.note = Some(("Footnote".into(), "Loading note…".into()));
        self.note_task = Some(cx.spawn(async move |this, cx| {
            let text = cx
                .background_executor()
                .spawn(async move {
                    let chapter = book.note_chapter(&href, &worker_cancel)?;
                    let range = chapter
                        .notes
                        .get(&fragment)
                        .cloned()
                        .or_else(|| {
                            chapter
                                .anchors
                                .get(&fragment)
                                .map(|point| point.block..point.block + 1)
                        })
                        .ok_or("This note could not be found.".to_owned())?;
                    let text = chapter
                        .blocks
                        .get(range)
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|block| match block {
                            Block::Text { text, .. } => Some(text.as_str()),
                            Block::Image { alt, .. } => Some(alt.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    Ok::<_, String>(text)
                })
                .await;
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let _ = this.update(cx, |reader, cx| {
                reader.note_task = None;
                reader.note = Some(("Footnote".into(), text.unwrap_or_else(|error| error)));
                cx.notify();
            });
        }));
        cx.notify();
    }
}
