use super::*;

impl Reader {
    pub(super) fn scrubber(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(index) = &self.index else {
            return div().child("Preparing book progress…").into_any_element();
        };
        let percent = self
            .scrub
            .or_else(|| index.progress(&self.href, self.anchor))
            .unwrap_or_default();
        let heading = index
            .at_percent(percent)
            .and_then(|(href, _)| index.chapters.iter().find(|ch| ch.href == href))
            .map_or("", |ch| ch.title.as_str());
        let entity = cx.entity();
        let accent = self.palette().accent;
        let bg = self.palette().border;
        div()
            .child(format!("{percent}% · {heading}"))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _cx| {
                        window.paint_quad(fill(bounds, bg));
                        window.paint_quad(fill(
                            Bounds::new(
                                bounds.origin,
                                size(
                                    bounds.size.width * (percent as f32 / 100.),
                                    bounds.size.height,
                                ),
                            ),
                            accent,
                        ));
                        let value = move |x: Pixels| {
                            ((x - bounds.left()) / bounds.size.width * 100.)
                                .round()
                                .clamp(0., 100.) as u8
                        };
                        let start = entity.clone();
                        window.on_mouse_event(move |e: &MouseDownEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble
                                && e.button == MouseButton::Left
                                && bounds.contains(&e.position)
                            {
                                start.update(cx, |r, cx| {
                                    r.scrub = Some(value(e.position.x));
                                    cx.notify();
                                });
                                cx.stop_propagation();
                            }
                        });
                        let drag = entity.clone();
                        window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble
                                && e.pressed_button == Some(MouseButton::Left)
                                && drag.read(cx).scrub.is_some()
                            {
                                drag.update(cx, |r, cx| {
                                    r.scrub = Some(value(e.position.x));
                                    cx.notify();
                                });
                            }
                        });
                        window.on_mouse_event(move |e: &MouseUpEvent, phase, w, cx| {
                            if phase == DispatchPhase::Bubble
                                && e.button == MouseButton::Left
                                && entity.read(cx).scrub.is_some()
                            {
                                entity.update(cx, |r, cx| {
                                    r.scrub = None;
                                    r.editor.update(cx, |ed, _| {
                                        ed.text =
                                            crate::explorer::text_input::EditableTextState::new(
                                                format!("{}%", value(e.position.x)),
                                            )
                                    });
                                    r.submit_tool(w, cx);
                                });
                            }
                        });
                    },
                )
                .w_full()
                .h(px(16.)),
            )
            .into_any_element()
    }

    pub(super) fn load_info_cover(&mut self, cx: &mut Context<Self>) {
        if self.cover_task.is_some() || self.info_cover.is_some() {
            return;
        }
        let Some(book) = self.book.clone() else {
            return;
        };
        let Some(href) = book.cover_href.clone() else {
            return;
        };
        if self
            .images
            .get(&href)
            .is_some_and(|images| images.values().any(|s| s.asset.is_some()))
        {
            return;
        }
        let cancel = self.load_cancel.clone();
        self.cover_task = Some(cx.spawn(async move |this, cx| {
            let cover = cx
                .background_executor()
                .spawn(async move {
                    let chapter = book.shared_chapter(&href, &cancel).ok()?;
                    chapter.blocks.iter().find_map(|b| match b {
                        Block::Image { source, .. } => {
                            images::decode_sized(&book, source, &cancel, 320).ok()
                        }
                        _ => None,
                    })
                })
                .await;
            let _ = this.update(cx, |r, cx| {
                r.info_cover = cover;
                r.cover_task = None;
                cx.notify();
            });
        }));
    }

    pub(super) fn book_info(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(book) = &self.book else {
            return div().into_any_element();
        };
        let m = book.epub.metadata();
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .flex_shrink_0()
            .child(book.title.clone());
        if let Some(asset) = book
            .cover_href
            .as_ref()
            .and_then(|href| self.images.get(href))
            .and_then(|images| images.values().find_map(|s| s.asset.as_ref()))
            .or(self.info_cover.as_ref())
        {
            panel = panel.child(
                gpui::img(asset.image.clone())
                    .object_fit(gpui::ObjectFit::Contain)
                    .h(px(120.))
                    .w_full(),
            );
        }
        for (label, value) in [
            (
                "Author",
                m.creators()
                    .map(|v| v.value())
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            (
                "Publisher",
                m.publishers()
                    .map(|v| v.value())
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            (
                "Published",
                m.published_entry().map_or("", |v| v.value()).to_owned(),
            ),
            (
                "Language",
                m.language().map_or("", |v| v.value()).to_owned(),
            ),
            (
                "Identifier",
                m.identifier().map_or("", |v| v.value()).to_owned(),
            ),
            ("EPUB", m.version_str().to_string()),
            (
                "Description",
                m.description().map_or("", |v| v.value()).to_owned(),
            ),
            ("File", self.source_path.display().to_string()),
            (
                "Size",
                format!("{} bytes", self.fingerprint.as_ref().map_or(0, |f| f.size)),
            ),
        ] {
            if !value.is_empty() {
                panel = panel.child(format!("{label} · {value}"));
            }
        }
        if book.fixed {
            panel = panel.child("Fixed layout · enable publisher layout for positioned pages");
        }
        if book.rtl {
            panel = panel.child("Right-to-left language");
        }
        if let Some(data) = state::data(cx, &self.key) {
            if let Some(when) = chrono::DateTime::from_timestamp(data.last_opened, 0) {
                panel = panel.child(format!(
                    "Opened {}",
                    when.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M")
                ));
            }
            if let Some(index) = &self.index {
                let words = index
                    .chapters
                    .iter()
                    .filter(|c| c.linear)
                    .map(|c| c.words)
                    .sum::<usize>();
                let speed = if data.track_speed && data.seconds >= 60 {
                    (data.words.saturating_mul(60) / data.seconds).clamp(40, 1000) as usize
                } else {
                    225
                };
                let remaining = 100 - index.progress(&self.href, self.anchor).unwrap_or(0) as usize;
                panel = panel.child(format!(
                    "{words} words · about {} min left at {speed} wpm",
                    (words * remaining).div_ceil(speed * 100)
                ));
                if let Some(ch) = index.chapters.iter().find(|c| c.href == self.href) {
                    let left = ch.words
                        * (ch.weight - ch.position_weight(self.anchor).min(ch.weight))
                        / ch.weight;
                    panel = panel.child(format!(
                        "About {} min left in this chapter",
                        left.div_ceil(speed)
                    ));
                }
            }
            let finished = data.finished;
            panel = panel
                .child(self.tool_button(
                    "track-speed",
                    if data.track_speed {
                        "Stop and clear speed tracking"
                    } else {
                        "Track reading speed"
                    },
                    Tool::TrackSpeed,
                    cx,
                ))
                .child(self.tool_button(
                    "finished",
                    if finished {
                        "Mark unread"
                    } else {
                        "Mark as read"
                    },
                    Tool::Finished,
                    cx,
                ))
                .child(self.tool_button(
                    "reset-position",
                    "Reset reading position",
                    Tool::ResetPosition,
                    cx,
                ));
        }
        panel
            .child(self.tool_button("info-folder", "Open containing folder", Tool::Folder, cx))
            .into_any_element()
    }

    pub(super) fn export(&mut self, html: bool, cx: &mut Context<Self>) {
        let Some(book) = self.book.clone() else {
            return;
        };
        let notes = state::data(cx, &self.key)
            .map(|d| d.annotations.clone())
            .unwrap_or_default();
        let Some(parent) = self.source_path.parent() else {
            return;
        };
        let path = cx.prompt_for_new_path(
            parent,
            Some(if html {
                "Reading copy.html"
            } else {
                "Highlights.md"
            }),
        );
        let cancel = self.load_cancel.clone();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut file = tempfile::NamedTempFile::new_in(
                        path.parent()
                            .ok_or_else(|| "Invalid destination".to_string())?,
                    )
                    .map_err(|e| e.to_string())?;
                    if html {
                        super::super::accessible::write_book(&book, &mut file, &cancel)?;
                    } else {
                        use std::io::Write;
                        writeln!(file, "# {}\n", book.title).map_err(|e| e.to_string())?;
                        for a in notes {
                            let title = book
                                .sections
                                .iter()
                                .find(|s| s.href == a.start.href)
                                .map_or(&a.start.href, |s| &s.title);
                            let title = if a.start.href != a.end.href {
                                let end = book
                                    .sections
                                    .iter()
                                    .find(|s| s.href == a.end.href)
                                    .map_or(&a.end.href, |s| &s.title);
                                format!("{title} – {end}")
                            } else {
                                title.clone()
                            };
                            writeln!(
                                file,
                                "## {title}\n\n> {}\n\n{}\n",
                                a.quote.replace('\n', "\n> "),
                                a.note
                            )
                            .map_err(|e| e.to_string())?;
                        }
                    }
                    file.persist_noclobber(path)
                        .map_err(|e| e.error.to_string())?;
                    Ok::<_, String>(())
                })
                .await;
            let _ = this.update(cx, |reader, cx| {
                reader.message = Some(result.map_or_else(
                    |e| format!("Could not export. {e}"),
                    |_| "Saved.".to_owned(),
                ));
                cx.notify();
            });
        })
        .detach();
    }
}
