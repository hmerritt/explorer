use super::*;

struct ManualRow(usize);
struct DragName(String);
impl Render for DragName {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        group()
            .p(px(8.))
            .max_w(px(320.))
            .shadow_md()
            .child(caption(self.0.clone()).truncate())
    }
}

const GUTTER: f32 = 7.;
const PADDING: f32 = 16.;
const GRIP: f32 = 20.;

impl PowerRename {
    pub(super) fn sidebar(&self, w: &Window) -> f32 {
        let width = f32::from(w.viewport_size().width);
        if width < STACKED_WIDTH {
            0.
        } else {
            self.table.sidebar.clamp(300., width - 440.)
        }
    }

    fn grid(&self, w: &Window) -> (f32, f32) {
        let side = self.sidebar(w);
        let left = if side > 0. { side + GUTTER } else { 0. };
        // Pane padding, border, row padding, checkbox, gap and column divider.
        let grip = if self.manual() { GRIP } else { 0. };
        let available = f32::from(w.viewport_size().width)
            - grip
            - left
            - PADDING * 2.
            - 2.
            - 24.
            - 17.
            - 8.
            - GUTTER;
        (left + PADDING + 1. + 12. + 17. + 8. + grip, available)
    }

    pub(super) fn resize(&mut self, e: &MouseMoveEvent, w: &mut Window, cx: &mut Context<Self>) {
        self.scroll_drag(e, cx);
        let Some(divider) = self.table.drag else {
            return;
        };
        if e.pressed_button != Some(MouseButton::Left) {
            self.table.drag = None;
            return;
        }
        let x = f32::from(e.position.x) - GUTTER / 2.;
        match divider {
            Divider::Sidebar => {
                self.table.sidebar = x;
                self.table.sidebar = self.sidebar(w);
            }
            Divider::Names => {
                let (left, available) = self.grid(w);
                self.table.ratio = ((x - left) / available).clamp(0.22, 0.78);
            }
        }
        cx.notify();
    }

    pub(super) fn divider(&self, divider: Divider, cx: &Context<Self>) -> Stateful<Div> {
        let id = if divider == Divider::Sidebar {
            "rules-divider"
        } else {
            "names-divider"
        };
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .w(px(GUTTER))
            .flex_none()
            .h_full()
            .flex()
            .justify_center()
            .cursor(CursorStyle::ResizeColumn)
            .hover(|d| d.bg(rgb(0xd6ebfc)))
            .child(
                div()
                    .w(px(1.))
                    .h_full()
                    .bg(rgb(if self.table.drag == Some(divider) {
                        ACCENT
                    } else {
                        BORDER
                    })),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    if e.click_count == 2 {
                        match divider {
                            Divider::Sidebar => this.table.sidebar = SIDEBAR_WIDTH,
                            Divider::Names => this.table.ratio = 0.5,
                        }
                    } else {
                        this.table.drag = Some(divider);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .tooltip(explorer_tooltip("Drag to resize · Double-click to reset"))
    }

    fn preview_row(&mut self, i: usize, w: &Window, cx: &Context<Self>) -> AnyElement {
        let item = &self.items[i].entry;
        let row = self
            .preview
            .as_ref()
            .map_or(&self.previous_rows, |p| &p.rows)
            .get(i);
        let checked = self.checked[i];
        let error = row.and_then(|r| r.error.as_ref());
        let before = &item.name;
        let after = row.map_or(before.as_str(), |r| r.name.as_str());
        let changed = checked && !after.is_empty() && after != before;
        let path = folder_address(&item.path, cx);
        let edited = self.overrides.contains_key(&i);
        let tip = format!(
            "{path}\n{before} → {}{}{}",
            if after.is_empty() {
                "Empty name"
            } else {
                after
            },
            if edited { "\nManual override" } else { "" },
            error.map_or(String::new(), |e| format!("\n{e}"))
        );
        let (_, available) = self.grid(w);
        let left = (available * self.table.ratio).round();
        let right = available - left;
        let font = crate::settings::current_app_font(cx);
        let mut after_font = font.clone();
        if changed {
            after_font.weight = FontWeight::SEMIBOLD;
        }
        let mut lift = 0.;
        let mut tint = 0.;
        let mut previous = None;
        if let Some((start, old)) = &self.transition
            && let Some(old) = old.get(i)
            && old.name != after
            && checked
            && self.table.motion
        {
            previous = Some(old.name.as_str());
            let elapsed = cx
                .background_executor()
                .now()
                .duration_since(*start)
                .as_secs_f32();
            lift = (1. - elapsed / LIFT_DURATION.as_secs_f32()).max(0.).powi(2);
            tint = (1. - elapsed / TINT_DURATION.as_secs_f32()).max(0.);
        }
        let manual = self.manual();
        let diff = self
            .table
            .diffs
            .entry(i)
            .or_insert_with(|| diff::Difference::new(before, after, previous));
        let show = self.table.differences && checked;
        let original = diff.original.render(
            before,
            &diff.before,
            &diff.removed,
            show,
            tint,
            left,
            &font,
            w,
        );
        let proposed = diff.proposed.render(
            after,
            &diff.after,
            &diff.added,
            show,
            tint,
            right - if edited { 21. } else { 0. },
            &after_font,
            w,
        );
        let focus = self.keyboard_focus && self.table.focus.is_focused(w) && self.table.cursor == i;
        let has_error = error.is_some();
        let h = self.table.row_height(self.multiple_folders);
        column()
            .id(("power-row", i))
            .debug_selector(move || format!("power-row-{i}"))
            .w_full()
            .h(px(h))
            .justify_center()
            .px(px(12.))
            .border_t_1()
            .border_color(rgb(BORDER))
            .when(error.is_some(), |d| d.bg(rgb(0xfff3f2)))
            .when(focus, |d| {
                d.bg(rgb(0xe5f1fb))
                    .border_1()
                    .px(px(11.))
                    .border_color(rgb(TEXT))
            })
            .hover(move |s| s.bg(rgb(if has_error { 0xffe5e3 } else { 0xe5f1fb })))
            .tooltip(explorer_tooltip(tip))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, w, cx| {
                    this.row_menu(i, e.position, w, cx);
                    cx.stop_propagation();
                }),
            )
            .on_click(cx.listener(move |this, e: &ClickEvent, w, cx| {
                if e.standard_click() {
                    this.table.focus.focus(w);
                    this.select_row(i, e.modifiers().shift, cx);
                }
            }))
            .child(
                line()
                    .gap(px(0.))
                    .when(manual, |d| {
                        let label = before.clone();
                        d.child(
                            column()
                                .justify_center()
                                .gap(px(2.))
                                .children((0..3).map(|_| {
                                    let dot = || div().size(px(2.)).rounded_full().bg(rgb(MUTED));
                                    line().gap(px(2.)).child(dot()).child(dot())
                                }))
                                .id(("number-grip", i))
                                .debug_selector(move || format!("number-grip-{i}"))
                                .w(px(GRIP))
                                .h(px(22.))
                                .flex()
                                .items_center()
                                .text_color(rgb(MUTED))
                                .cursor(CursorStyle::OpenHand)
                                .tooltip(explorer_tooltip("Drag to reorder · Alt + Up / Down"))
                                .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                                    this.table.cursor = i;
                                    this.table.reset_range();
                                    this.table.focus.focus(w);
                                    cx.stop_propagation();
                                }))
                                .on_drag(ManualRow(i), move |_, _, _, cx| {
                                    cx.new(|_| DragName(label.clone()))
                                }),
                        )
                    })
                    .child(check(checked).mr(px(8.)))
                    .child(
                        div()
                            .w(px(left))
                            .flex_none()
                            .truncate()
                            .text_color(rgb(if checked { TEXT } else { MUTED }))
                            .child(original),
                    )
                    .child(div().w(px(GUTTER)).flex_none())
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_color(rgb(if error.is_some() {
                                ERROR
                            } else if changed {
                                ACCENT
                            } else {
                                MUTED
                            }))
                            .when(changed, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .when(lift > 0., |d| {
                                d.relative().top(px(2. * lift)).opacity(1. - 0.22 * lift)
                            })
                            .when(after.is_empty(), |d| d.italic().child("Empty name"))
                            .when(!after.is_empty(), |d| d.child(proposed)),
                    )
                    .when(edited, |d| {
                        d.child(
                            glyph("\u{E70F}")
                                .id(("manual-name", i))
                                .debug_selector(move || format!("manual-name-{i}"))
                                .ml(px(3.))
                                .w(px(18.))
                                .text_color(rgb(ACCENT))
                                .rounded(px(3.))
                                .hover(|s| s.bg(rgb(0xcce4fa)))
                                .tooltip(explorer_tooltip(
                                    "Manual name · Click to edit · Right-click the row to reset",
                                ))
                                .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                                    this.command(Command::Edit(i), w, cx);
                                    cx.stop_propagation();
                                })),
                        )
                    }),
            )
            .when(self.multiple_folders, |d| {
                d.child(
                    caption(middle_ellipsized_text(&path, available, &font, 12., w))
                        .pl(px(25. + if manual { GRIP } else { 0. }))
                        .truncate(),
                )
            })
            .when_some(error, |d, e| {
                d.child(
                    caption(e.clone())
                        .pl(px(25. + if manual { GRIP } else { 0. }))
                        .text_color(rgb(ERROR))
                        .truncate(),
                )
            })
            .into_any_element()
    }

    fn sort_header(
        &mut self,
        column: Sort,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let sort = self.table.sort;
        self.control(label, false, cx, move |this, _, _| {
            this.table.sort = match sort {
                Some((c, true)) if c == column => None,
                Some((c, false)) if c == column => Some((column, true)),
                _ => Some((column, false)),
            };
            this.refilter();
            this.table.reveal();
        })
        .h(px(28.))
        .gap(px(6.))
        .child(caption(label))
        .when_some(sort.filter(|(c, _)| *c == column), |d, (_, desc)| {
            d.child(glyph(if desc { "\u{E70D}" } else { "\u{E70E}" }).text_size(px(10.)))
        })
        .tooltip(explorer_tooltip(
            "Sort preview only · Set numbering order in Numbering",
        ))
    }

    fn insertion(&self, w: &Window) -> Option<(usize, f32, f32)> {
        let handle = &self.table.scroll.0.borrow().base_handle;
        let bounds = handle.bounds();
        let mouse = w.mouse_position();
        if !bounds.contains(&mouse) {
            return None;
        }
        let y = f32::from(mouse.y - bounds.top());
        let height = f32::from(bounds.size.height);
        let offset = f32::from(handle.offset().y);
        let row = self.table.row_height(self.multiple_folders);
        let slot = (((y - offset) / row).round() as usize).min(self.table.visible.len());
        let line = (offset + row * slot as f32).clamp(0., (height - 2.).max(0.));
        let step = ((y - height + 28.).max(0.) - (28. - y).max(0.)) * 0.35;
        Some((slot, line, step))
    }

    fn reorder_overlay(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Option<Div> {
        if !self.table.dragging_row {
            return None;
        }
        if !self.manual() || !cx.has_active_drag() {
            self.table.dragging_row = false;
            return None;
        }
        let (_, y, delta) = self.insertion(w)?;
        if delta != 0. {
            cx.on_next_frame(w, move |this, _, cx| {
                if this.table.dragging_row && cx.has_active_drag() {
                    let handle = &this.table.scroll.0.borrow().base_handle;
                    let mut offset = handle.offset();
                    offset.y = (offset.y - px(delta)).clamp(-handle.max_offset().height, px(0.));
                    if offset != handle.offset() {
                        handle.set_offset(offset);
                        cx.notify();
                    }
                }
            });
        }
        Some(
            div()
                .absolute()
                .left(px(4.))
                .right(px(12.))
                .top(px(y))
                .h(px(2.))
                .bg(rgb(ACCENT)),
        )
    }

    pub(super) fn preview_list(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let insertion = self.reorder_overlay(w, cx);
        let count = self.table.checked_count;
        let visible = self.table.visible.len();
        let selected = self.table.visible_checked;
        let all = visible > 0 && selected == visible;
        let toggle = self
            .control("power-toggle-all", false, cx, move |this, w, cx| {
                this.command(Command::Select(!all), w, cx)
            })
            .child(checkbox((all || selected == 0).then_some(all)))
            .tooltip(explorer_tooltip(if all {
                "Exclude all shown"
            } else {
                "Include all shown"
            }));
        let filter = self.table.filter;
        let differences = self.table.differences;
        let compact = self.table.compact;
        let (_, available) = self.grid(w);
        let heading_row = line()
            .h(px(28.))
            .flex_none()
            .child(heading("Preview"))
            .child(
                caption(format!("{visible} shown · {count} included"))
                    .truncate()
                    .flex_1(),
            )
            .child(
                self.control("differences", differences, cx, |this, _, _| {
                    this.table.differences = !this.table.differences
                })
                .gap(px(6.))
                .px(px(4.))
                .h(px(28.))
                .child(check(differences))
                .child("Differences")
                .tooltip(explorer_tooltip("Keep changed characters highlighted")),
            )
            .child(
                self.control("compact", compact, cx, |this, _, _| {
                    this.table.compact = !this.table.compact
                })
                .gap(px(6.))
                .px(px(4.))
                .h(px(28.))
                .child(check(compact))
                .child("Compact"),
            );
        let toolbar = line()
            .flex_none()
            .child(
                self.control(
                    "preview-filter",
                    filter != Filter::All,
                    cx,
                    |this, w, cx| {
                        let entries = Filter::ALL
                            .into_iter()
                            .map(|f| {
                                (
                                    format!("{}  ({})", f.label(), this.table.counts[f as usize]),
                                    Command::Filter(f),
                                )
                            })
                            .collect();
                        let pos = if this.keyboard_focus {
                            let bounds = this.table.scroll.0.borrow().base_handle.bounds();
                            bounds.origin - gpui::point(px(0.), px(43.))
                        } else {
                            w.mouse_position()
                        };
                        this.menu(entries, pos, w, cx);
                    },
                )
                .h(px(32.))
                .px(px(9.))
                .gap(px(8.))
                .bg(rgb(WHITE))
                .border_color(rgb(if filter == Filter::All {
                    BORDER
                } else {
                    ACCENT
                }))
                .child(format!("{}  {visible}", filter.label()))
                .child(glyph("\u{E70D}").text_size(px(10.))),
            )
            .child(
                line()
                    .flex_1()
                    .h(px(32.))
                    .gap(px(2.))
                    .px(px(7.))
                    .bg(rgb(WHITE))
                    .border_1()
                    .rounded(px(4.))
                    .border_color(rgb(
                        if self.table.search.read(cx).focus_handle(cx).is_focused(w) {
                            ACCENT
                        } else {
                            BORDER
                        },
                    ))
                    .child(glyph("\u{E721}").text_color(rgb(MUTED)))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .debug_selector(|| "preview-search".into())
                            .child(self.table.search.clone()),
                    )
                    .when(!self.table.query.is_empty(), |d| {
                        d.child(
                            self.control("clear-search", false, cx, |this, _, cx| {
                                this.clear_search(cx)
                            })
                            .size(px(22.))
                            .justify_center()
                            .child(glyph("\u{E711}")),
                        )
                    }),
            )
            .child(
                self.control("preview-actions", false, cx, |this, w, cx| {
                    this.action_menu(w, cx)
                })
                .size(px(32.))
                .justify_center()
                .bg(rgb(WHITE))
                .border_color(rgb(BORDER))
                .child(glyph("\u{E712}"))
                .tooltip(explorer_tooltip("Inclusion and preview options")),
            );
        let header = line()
            .gap(px(0.))
            .pl(px(11.))
            .pr(px(12.))
            .h(px(36.))
            .flex_none()
            .when(self.manual(), |d| d.child(div().w(px(GRIP)).flex_none()))
            .child(toggle.mr(px(7.)))
            .child(
                self.sort_header(Sort::Before, "Before", cx)
                    .flex_none()
                    .w(px((available * self.table.ratio).round())),
            )
            .child(self.divider(Divider::Names, cx))
            .child(self.sort_header(Sort::After, "After", cx).flex_1());
        let list = uniform_list(
            "power-rename-preview",
            visible,
            cx.processor(|this, range: std::ops::Range<usize>, w, cx| {
                if this.table.diffs.len() > 512 {
                    let visible = &this.table.visible[range.clone()];
                    this.table.diffs.retain(|i, _| visible.contains(i));
                }
                range
                    .map(|pos| this.preview_row(this.table.visible[pos], w, cx))
                    .collect()
            }),
        )
        .track_scroll(self.table.scroll.clone())
        .flex_1()
        .min_h(px(0.))
        .w_full();
        column()
            .min_h(px(0.))
            .gap(px(if w.viewport_size().height < px(570.) {
                4.
            } else {
                9.
            }))
            .px(px(PADDING))
            .child(heading_row)
            .child(toolbar)
            .child(
                group()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .child(header)
                    .child(
                        column()
                            .flex_1()
                            .min_h(px(0.))
                            .relative()
                            .track_focus(&self.table.focus)
                            .when(self.manual(), |d| {
                                d.on_drag_move::<ManualRow>(cx.listener(|this, _, _, cx| {
                                    this.table.dragging_row = true;
                                    cx.notify();
                                }))
                                .on_drop(cx.listener(
                                    |this, source: &ManualRow, w, cx| {
                                        this.table.dragging_row = false;
                                        if let Some((slot, _, _)) = this.insertion(w) {
                                            this.drop_number(source.0, slot, cx);
                                            this.table.focus.focus(w);
                                        }
                                        cx.stop_propagation();
                                        cx.notify();
                                    },
                                ))
                            })
                            .when(visible > 0, |d| {
                                d.child(self.scroll_pane(Pane::Preview, list, cx))
                            })
                            .children(insertion)
                            .when(visible == 0, |d| {
                                d.items_center()
                                    .justify_center()
                                    .child(caption("No matching items"))
                            }),
                    ),
            )
    }

    fn action_menu(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        use Command::*;
        let mut entries = vec![
            ("Include all shown".into(), Select(true)),
            ("Exclude all shown".into(), Select(false)),
            ("Invert shown items".into(), Invert),
            ("Include only shown changes".into(), Changed),
            ("Exclude shown issues".into(), ExcludeIssues),
        ];
        if let Some(p) = &self.preview
            && !p.suggestions.is_empty()
        {
            entries.push((
                format!("Number conflicts ({})", p.suggestions.len()),
                Resolve,
            ));
        }
        if !self.overrides.is_empty() {
            let shown = self
                .table
                .visible
                .iter()
                .filter(|i| self.overrides.contains_key(i))
                .count();
            if shown > 0 && shown < self.overrides.len() {
                entries.push((format!("Reset shown edits ({shown})"), ClearShown));
            }
            entries.push((
                format!("Reset all edits ({})", self.overrides.len()),
                ClearEdits,
            ));
        }
        if self.multiple_folders {
            entries.push((
                if self.table.grouped {
                    "Ungroup folders"
                } else {
                    "Group by folder"
                }
                .into(),
                Group,
            ));
        }
        entries.push((
            if self.table.motion {
                "Turn off animations"
            } else {
                "Turn on animations"
            }
            .into(),
            Motion,
        ));
        entries.push(("Reset dividers".into(), ResetDividers));
        if !self.partial_failure {
            entries.push(("Refresh preview    F5".into(), Refresh));
        }
        let pos = if self.keyboard_focus {
            let bounds = self.table.scroll.0.borrow().base_handle.bounds();
            gpui::point(bounds.right(), bounds.top() - px(43.))
        } else {
            w.mouse_position()
        };
        self.menu(entries, pos, w, cx);
    }

    pub(super) fn overlay(&mut self, w: &Window, cx: &mut Context<Self>) -> Option<Div> {
        if let Some(i) = self.table.editing {
            let cancel = self
                .control("edit-cancel", false, cx, |this, w, cx| {
                    this.finish_edit(false, w, cx)
                })
                .px(px(16.))
                .h(px(32.))
                .border_color(rgb(BORDER))
                .child("Cancel");
            let save = self
                .control("edit-save", false, cx, |this, w, cx| {
                    this.finish_edit(true, w, cx)
                })
                .px(px(16.))
                .h(px(32.))
                .bg(rgb(ACCENT))
                .text_color(rgb(WHITE))
                .child("Use name");
            let mut buttons = line().justify_end();
            if self.overrides.contains_key(&i) {
                buttons = buttons
                    .child(
                        self.control("edit-reset", false, cx, move |this, w, cx| {
                            this.table.editing = None;
                            this.command(Command::Reset(i), w, cx);
                        })
                        .px(px(8.))
                        .h(px(32.))
                        .text_color(rgb(ACCENT))
                        .child("Reset to rules"),
                    )
                    .child(div().flex_1());
            }
            let entry = &self.items[i].entry;
            let hint = if let Some(suffix) =
                super::super::super::rename::hidden_rename_suffix(entry, true)
            {
                format!("Keep the protected {suffix} extension.")
            } else {
                "This name overrides rules and includes the item in the batch.".into()
            };
            return Some(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(gpui::rgba(0x00000033))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        group()
                            .shadow_lg()
                            .w(px(460.))
                            .p(px(20.))
                            .gap(px(10.))
                            .child(heading("Edit proposed name"))
                            .child(
                                caption(entry.name.clone())
                                    .truncate()
                                    .id("edit-original")
                                    .tooltip(explorer_tooltip(entry.name.clone())),
                            )
                            .child(
                                div()
                                    .border_1()
                                    .border_color(rgb(ACCENT))
                                    .rounded(px(4.))
                                    .overflow_hidden()
                                    .child(self.table.edit.clone()),
                            )
                            .child(caption(hint))
                            .child(buttons.child(cancel).child(save)),
                    ),
            );
        }
        let menu = self.table.menu.as_ref()?;
        let x = menu
            .position
            .x
            .min(w.viewport_size().width - px(254.))
            .max(px(6.));
        let y = menu
            .position
            .y
            .min(w.viewport_size().height - px(18. + 30. * menu.entries.len() as f32))
            .max(px(6.));
        let popup = group()
            .absolute()
            .left(x)
            .top(y)
            .w(px(248.))
            .shadow_lg()
            .p(px(4.))
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.table.menu = None;
                cx.stop_propagation();
                cx.notify();
            }))
            .children(menu.entries.iter().enumerate().map(|(i, (label, action))| {
                let action = *action;
                line()
                    .id(("preview-command", i))
                    .debug_selector(move || format!("preview-command-{i}"))
                    .h(px(30.))
                    .px(px(9.))
                    .rounded(px(4.))
                    .when(self.keyboard_focus && i == menu.index, |d| {
                        d.bg(rgb(0xd6ebfc))
                    })
                    .hover(|s| s.bg(rgb(0xe5f1fb)))
                    .child(label.clone())
                    .when(
                        matches!(action, Command::Filter(f) if f==self.table.filter),
                        |d| d.child(div().flex_1()).child(glyph("\u{E73E}")),
                    )
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.command(action, w, cx);
                        cx.stop_propagation();
                    }))
            }));
        Some(popup)
    }

    pub(super) fn table_key(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = e.keystroke.key.as_str();
        let m = e.keystroke.modifiers;
        let primary = m.control || m.platform;
        if let Some(menu) = self.table.menu.as_mut() {
            let n = menu.entries.len();
            match key {
                "up" => menu.index = (menu.index + n - 1) % n,
                "tab" if m.shift => menu.index = (menu.index + n - 1) % n,
                "down" | "tab" => menu.index = (menu.index + 1) % n,
                "enter" | "space" => {
                    let action = menu.entries[menu.index].1;
                    self.command(action, w, cx);
                }
                "escape" => self.table.menu = None,
                _ => {}
            }
            return true;
        }
        if !self.table.focus.is_focused(w) {
            return false;
        }
        if m.alt && matches!(key, "up" | "down") && self.manual() {
            self.move_number(self.table.cursor, key == "down", cx);
            return true;
        }
        let t = &mut self.table;
        if t.visible.is_empty() {
            return false;
        }
        let i = t.cursor;
        let pos = t.visible.iter().position(|&j| j == i).unwrap_or(0);
        let last = t.visible.len() - 1;
        let row_height = t.row_height(self.multiple_folders);
        let bounds = t.scroll.0.borrow().base_handle.bounds();
        let page = ((f32::from(bounds.size.height) / row_height) as usize).max(1);
        let dest = match key {
            "up" => pos.saturating_sub(1),
            "down" => (pos + 1).min(last),
            "home" => 0,
            "end" => last,
            "pageup" => pos.saturating_sub(page),
            "pagedown" => (pos + page).min(last),
            "space" => {
                self.select_row(i, m.shift, cx);
                return true;
            }
            "enter" | "f2" if !primary => {
                self.command(Command::Edit(i), w, cx);
                return true;
            }
            "a" if primary => {
                self.command(Command::Select(true), w, cx);
                return true;
            }
            "f10" if m.shift => {
                self.row_menu(i, bounds.center(), w, cx);
                return true;
            }
            _ => return false,
        };
        let dest = t.visible[dest];
        if m.shift {
            t.anchor.get_or_insert(i);
            self.select_row(dest, true, cx);
        } else {
            t.cursor = dest;
            t.baseline = None;
            t.anchor = Some(dest);
        }
        self.table.reveal();
        true
    }
}
