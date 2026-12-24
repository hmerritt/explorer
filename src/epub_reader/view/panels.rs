use super::*;
impl Reader {
    pub(super) fn render_chapters(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = self.palette();
        let mut rows = Vec::new();
        let bookmarks = state::bookmarks(cx, &self.key);
        if !bookmarks.is_empty() {
            rows.push(
                div()
                    .px(px(12.0))
                    .py(px(8.0))
                    .child("Bookmarks")
                    .into_any_element(),
            );
            for (index, bookmark) in bookmarks.into_iter().enumerate() {
                let location = bookmark.location;
                let key_location = location.clone();
                rows.push(
                    div()
                        .id(("epub-bookmark-row", index))
                        .debug_selector(move || format!("epub-bookmark-row-{index}"))
                        .key_context("EpubControl")
                        .tab_index(0)
                        .focus(|style| {
                            style.bg(rgb(if self.preferences.light {
                                0xdce9f5
                            } else {
                                0x335a80
                            }))
                        })
                        .flex()
                        .items_center()
                        .px(px(12.0))
                        .py(px(6.0))
                        .cursor(CursorStyle::PointingHand)
                        .on_click(cx.listener(move |reader, _, window, cx| {
                            reader.end_search();
                            reader.record_jump();
                            reader.resume_location = Some(location.clone());
                            if reader.active == Panel::Contents {
                                reader.active = Panel::None;
                            }
                            reader.open_section(
                                location.href.clone(),
                                PageRequest::Anchor(location.point),
                                None,
                                cx,
                            );
                            reader.focus_handle.focus(window);
                        }))
                        .on_action(cx.listener(move |reader, _: &EpubActivate, window, cx| {
                            reader.end_search();
                            reader.record_jump();
                            reader.resume_location = Some(key_location.clone());
                            if reader.active == Panel::Contents {
                                reader.active = Panel::None;
                            }
                            reader.open_section(
                                key_location.href.clone(),
                                PageRequest::Anchor(key_location.point),
                                None,
                                cx,
                            );
                            reader.focus_handle.focus(window);
                            cx.stop_propagation();
                        }))
                        .child(div().flex_1().child(bookmark.name))
                        .child(
                            div()
                                .id(("epub-delete-bookmark", index))
                                .debug_selector(move || format!("epub-delete-bookmark-{index}"))
                                .key_context("EpubControl")
                                .tab_index(0)
                                .focus(|style| {
                                    style.bg(rgb(if self.preferences.light {
                                        0xdce9f5
                                    } else {
                                        0x335a80
                                    }))
                                })
                                .px(px(8.0))
                                .child("×")
                                .tooltip(reader_tooltip("Remove bookmark"))
                                .on_action(cx.listener(move |reader, _: &EpubActivate, _, cx| {
                                    let mut bookmarks = state::bookmarks(cx, &reader.key);
                                    if index < bookmarks.len() {
                                        bookmarks.remove(index);
                                        state::set_bookmarks(cx, &reader.key, bookmarks);
                                    }
                                    cx.stop_propagation();
                                    cx.notify();
                                }))
                                .on_click(cx.listener(move |reader, _, _, cx| {
                                    let mut bookmarks = state::bookmarks(cx, &reader.key);
                                    if index < bookmarks.len() {
                                        bookmarks.remove(index);
                                        state::set_bookmarks(cx, &reader.key, bookmarks);
                                    }
                                    cx.stop_propagation();
                                    cx.notify();
                                })),
                        )
                        .into_any_element(),
                );
            }
            rows.push(
                div()
                    .id("epub-contents-separator")
                    .debug_selector(|| "epub-contents-separator".to_owned())
                    .h(px(1.0))
                    .flex_shrink_0()
                    .mx(px(12.0))
                    .my(px(8.0))
                    .bg(palette.border)
                    .into_any_element(),
            );
        }
        let count = self.book.as_ref().map_or(0, |b| b.toc.len());
        let current = self.current_toc();
        let list = if count > 128 {
            div()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .flex_col()
                .when(!rows.is_empty(), |el| {
                    el.child(
                        div()
                            .id("epub-large-bookmarks")
                            .max_h(px(125.))
                            .overflow_y_scroll()
                            .children(rows),
                    )
                })
                .child(
                    gpui::uniform_list(
                        "epub-contents-list",
                        count,
                        cx.processor(move |r, range: std::ops::Range<usize>, _, cx| {
                            range
                                .map(|i| r.toc_row(i, current, true, cx))
                                .collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(self.toc_scroll.clone())
                    .flex_1()
                    .min_h(px(0.))
                    .w_full(),
                )
                .into_any_element()
        } else {
            rows.extend((0..count).map(|i| self.toc_row(i, current, false, cx)));
            div()
                .id("epub-contents-list")
                .min_h(px(0.))
                .overflow_y_scroll()
                .track_scroll(&self.contents_scroll)
                .children(rows)
                .into_any_element()
        };
        div()
            .id("epub-chapter-popup")
            .debug_selector(|| "epub-chapter-popup".to_owned())
            .w_full()
            .min_h(px(0.0))
            .max_h_full()
            .flex()
            .flex_col()
            .occlude()
            .bg(palette.surface)
            .text_color(self.color())
            .text_size(px(14.0))
            .border_1()
            .border_color(palette.border)
            .rounded(px(8.0))
            .overflow_hidden()
            .on_mouse_down_out(cx.listener(|reader, event, window, cx| {
                if reader.is_panel_trigger(event) {
                    return;
                }
                if reader.active == Panel::Contents {
                    reader.active = Panel::None;
                }
                reader.focus_handle.focus(window);
                cx.notify();
            }))
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .px(px(12.0))
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(palette.border)
                    .child(div().flex_1().child("Contents"))
                    .child(self.button(
                        "epub-contents-close",
                        "×".into(),
                        true,
                        Control::Dismiss,
                        cx,
                    )),
            )
            .when(count > 128, |panel| panel.h_full())
            .child(list)
            .into_any_element()
    }

    pub(super) fn toc_row(
        &self,
        index: usize,
        current: Option<usize>,
        virtualized: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = self.palette();
        let Some(item) = self.book.as_ref().and_then(|book| book.toc.get(index)) else {
            return div().into_any_element();
        };
        let target = item.target.clone();
        div()
            .id(("epub-toc", index))
            .debug_selector(move || format!("epub-toc-{index}"))
            .key_context("EpubControl")
            .tab_index(0)
            .focus(|style| {
                style.bg(rgb(if self.preferences.light {
                    0xdce9f5
                } else {
                    0x335a80
                }))
            })
            .when(current == Some(index), |row| {
                row.bg(rgb(if self.preferences.light {
                    0xdce9f5
                } else {
                    0x293b4c
                }))
            })
            .when(self.contents_cursor == index, |row| {
                row.border_l_2().border_color(palette.accent)
            })
            .w_full()
            .min_h(px(30.0))
            .when(virtualized, |row| row.h(px(32.)).text_ellipsis())
            .pl(px(12.0 + item.depth.min(12) as f32 * 16.0))
            .pr(px(12.0))
            .py(px(6.0))
            .cursor(if target.is_some() {
                CursorStyle::PointingHand
            } else {
                CursorStyle::Arrow
            })
            .hover(|style| {
                style.bg(rgb(if self.preferences.light {
                    0xdadada
                } else {
                    0x383838
                }))
            })
            .on_click(cx.listener(move |reader, _, window, cx| {
                if let Some(target) = &target {
                    reader.follow_link(target.clone(), cx);
                    reader.focus_handle.focus(window);
                }
            }))
            .on_action(cx.listener(move |reader, _: &EpubActivate, window, cx| {
                if let Some(target) = reader
                    .book
                    .as_ref()
                    .and_then(|book| book.toc.get(index))
                    .and_then(|item| item.target.clone())
                {
                    reader.follow_link(target, cx);
                    reader.focus_handle.focus(window);
                }
                cx.stop_propagation();
            }))
            .child(item.title.clone())
            .into_any_element()
    }

    pub(super) fn panel_overlay(&self, panel: AnyElement) -> AnyElement {
        div()
            .absolute()
            .top(px(PANEL_INSET))
            .bottom(px(PANEL_INSET
                + if self.fullscreen {
                    self.toolbar_height
                } else {
                    0.
                }))
            .left(px(PANEL_INSET))
            .right(px(PANEL_INSET))
            .max_w(px(PANEL_WIDTH))
            .flex()
            .flex_col()
            .justify_end()
            .child(panel)
            .into_any_element()
    }

    pub(super) fn panel(&self, id: &'static str) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .w_full()
            .min_h(px(0.0))
            .max_h(px(320.0))
            .overflow_y_scroll()
            .occlude()
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .bg(self.palette().surface)
            .text_color(self.color())
            .text_size(px(14.0))
            .border_1()
            .border_color(self.palette().border)
            .rounded(px(8.0))
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
    }

    pub(super) fn render_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        self.panel("epub-reading-settings")
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(div().flex_1().child("Reading settings"))
                    .child(self.button(
                        "epub-settings-close",
                        "×".into(),
                        true,
                        Control::Dismiss,
                        cx,
                    )),
            )
            .child(
                self.button(
                    "epub-family",
                    if self.preferences.sans {
                        "Font: Sans serif"
                    } else {
                        "Font: Serif"
                    }
                    .into(),
                    true,
                    Control::Sans,
                    cx,
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .child(format!("Font size: {}", self.preferences.font_size)),
                    )
                    .child(self.button(
                        "epub-smaller",
                        "A−".into(),
                        self.preferences.font_size > 12,
                        Control::Smaller,
                        cx,
                    ))
                    .child(self.button(
                        "epub-larger",
                        "A+".into(),
                        self.preferences.font_size < 36,
                        Control::Larger,
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(div().flex_1().child(format!(
                        "Line spacing: {:.1}",
                        self.preferences.line_spacing as f32 / 10.0
                    )))
                    .child(self.button(
                        "epub-spacing-less",
                        "−".into(),
                        self.preferences.line_spacing > 12,
                        Control::Spacing(-1),
                        cx,
                    ))
                    .child(self.button(
                        "epub-spacing-more",
                        "+".into(),
                        self.preferences.line_spacing < 22,
                        Control::Spacing(1),
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .child(format!("Reading width: {}", self.preferences.reading_width)),
                    )
                    .child(self.button(
                        "epub-width-less",
                        "−".into(),
                        self.preferences.reading_width > 400,
                        Control::Width(-100),
                        cx,
                    ))
                    .child(self.button(
                        "epub-width-more",
                        "+".into(),
                        self.preferences.reading_width < 1000,
                        Control::Width(100),
                        cx,
                    )),
            )
            .child(
                self.button(
                    "epub-alignment",
                    if self.preferences.justify {
                        "Alignment: Justified"
                    } else {
                        "Alignment: Left"
                    }
                    .into(),
                    true,
                    Control::Alignment,
                    cx,
                ),
            )
            .child(
                self.button(
                    "epub-publisher",
                    if self.preferences.publisher_styles {
                        "Publisher layout: On"
                    } else {
                        "Publisher layout: Reader settings"
                    }
                    .into(),
                    true,
                    Control::Publisher,
                    cx,
                ),
            )
            .child(
                self.button(
                    "epub-theme",
                    if self.preferences.light {
                        "Theme: Light"
                    } else {
                        "Theme: Dark"
                    }
                    .into(),
                    true,
                    Control::Theme,
                    cx,
                ),
            )
            .child(self.more_settings(cx))
            .on_mouse_down_out(cx.listener(|reader, event, _, cx| {
                if reader.is_panel_trigger(event) {
                    return;
                }
                if reader.active == Panel::Settings {
                    reader.active = Panel::None;
                }
                cx.notify();
            }))
            .into_any_element()
    }

    pub(super) fn render_search(&self, cx: &mut Context<Self>) -> AnyElement {
        let status = if self.index_task.is_some() && !self.search_results.is_empty() {
            format!("{} in this section · indexing book…", self.total_matches)
        } else if self.index_task.is_some() {
            "Preparing book search…".to_owned()
        } else if self.search_busy {
            "Searching…".to_owned()
        } else if self.input.read(cx).text.content.trim().is_empty() {
            String::new()
        } else if let Some(i) = self.match_cursor {
            format!(
                "Match {} of {}",
                i + 1 + self.search_options.offset,
                self.total_matches
            )
        } else if self.total_matches > 200 {
            format!(
                "{}–{} of {}",
                self.search_options.offset + 1,
                self.search_options.offset + self.search_results.len(),
                self.total_matches
            )
        } else {
            format!("{} matches", self.search_results.len())
        };
        self.panel("epub-search-panel")
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(div().flex_1().child("Search book"))
                    .child(self.button(
                        "epub-search-close",
                        "×".into(),
                        true,
                        Control::Dismiss,
                        cx,
                    )),
            )
            .child(self.input.clone())
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .child(self.tool_button(
                        "epub-case",
                        if self.search_options.case_sensitive {
                            "✓ Case"
                        } else {
                            "Case"
                        },
                        Tool::Case,
                        cx,
                    ))
                    .child(self.tool_button(
                        "epub-whole",
                        if self.search_options.whole_word {
                            "✓ Words"
                        } else {
                            "Words"
                        },
                        Tool::Word,
                        cx,
                    ))
                    .child(self.tool_button("epub-prev-result", "↑", Tool::Match(true), cx))
                    .child(self.tool_button("epub-next-result", "↓", Tool::Match(false), cx)),
            )
            .when(self.total_matches > 200, |el| {
                el.child(
                    div()
                        .flex()
                        .child(self.tool_button(
                            "epub-result-prev",
                            "Earlier",
                            Tool::Batch(false),
                            cx,
                        ))
                        .child(self.tool_button(
                            "epub-result-next",
                            "Later",
                            Tool::Batch(true),
                            cx,
                        )),
                )
            })
            .when(!status.is_empty(), |panel| panel.child(status))
            .when(
                self.index.as_ref().is_some_and(|index| index.incomplete),
                |panel| panel.child("Some sections could not be searched."),
            )
            .when(!self.search_results.is_empty(), |panel| {
                panel.child(
                    gpui::uniform_list(
                        "epub-result-list",
                        self.search_results.len(),
                        cx.processor(|r, range: std::ops::Range<usize>, _, cx| {
                            range
                                .filter_map(|index| {
                                    let result = r.search_results.get(index)?;
                                    Some(
                                        div()
                                            .id(("epub-search-result", index))
                                            .key_context("EpubControl")
                                            .tab_index(0)
                                            .focus(|style| {
                                                style.bg(rgb(if r.preferences.light {
                                                    0xdce9f5
                                                } else {
                                                    0x335a80
                                                }))
                                            })
                                            .cursor(CursorStyle::PointingHand)
                                            .h(px(72.))
                                            .overflow_hidden()
                                            .py(px(4.0))
                                            .flex()
                                            .flex_col()
                                            .gap(px(4.0))
                                            .when(r.match_cursor == Some(index), |el| {
                                                el.bg(r.palette().selected)
                                            })
                                            .when(
                                                index == 0
                                                    || r.search_results[index - 1].href
                                                        != result.href,
                                                |el| el.child(result.title.clone()),
                                            )
                                            .child(
                                                div().line_clamp(2).child(result.excerpt.clone()),
                                            )
                                            .on_click(cx.listener(move |reader, _, window, cx| {
                                                reader.open_search_result(index, window, cx)
                                            }))
                                            .on_action(cx.listener(
                                                move |reader, _: &EpubActivate, window, cx| {
                                                    reader.open_search_result(index, window, cx);
                                                    cx.stop_propagation();
                                                },
                                            )),
                                    )
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(self.search_scroll.clone())
                    .h(px(144.))
                    .w_full()
                    .flex_shrink_0(),
                )
            })
            .on_mouse_down_out(cx.listener(|reader, event, window, cx| {
                if reader.is_panel_trigger(event) {
                    return;
                }
                if reader.active == Panel::Search {
                    reader.active = Panel::None;
                }
                reader.focus_handle.focus(window);
                cx.notify();
            }))
            .into_any_element()
    }

    pub(super) fn render_bookmark_input(&self, cx: &mut Context<Self>) -> AnyElement {
        self.panel("epub-bookmark-panel")
            .child("Name this bookmark")
            .child(self.bookmark_input.clone())
            .child(
                div()
                    .flex()
                    .child(self.button(
                        "epub-bookmark-save",
                        "Save".into(),
                        !self.bookmark_input.read(cx).text.content.trim().is_empty(),
                        Control::SaveBookmark,
                        cx,
                    ))
                    .child(self.button(
                        "epub-bookmark-cancel",
                        "Cancel".into(),
                        true,
                        Control::Dismiss,
                        cx,
                    )),
            )
            .on_mouse_down_out(cx.listener(|reader, event, window, cx| {
                if !reader.is_panel_trigger(event) {
                    reader.dismiss(window, cx);
                }
            }))
            .into_any_element()
    }
}
