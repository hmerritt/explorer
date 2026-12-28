use super::*;
use crate::explorer::{
    RenameCancel, RenameCommit,
    icons::nav_icon_font,
    tooltip::{explorer_tooltip, middle_ellipsized_text},
};
use gpui::{
    AnyElement, ClickEvent, ClipboardItem, CursorStyle, Div, FontWeight, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, Stateful, div, px, rgb, uniform_list,
};

use super::table::{Command, Divider, Filter, Sort};
mod preview;

const TEXT: u32 = 0x1a1a1a;
const MUTED: u32 = 0x616161;
const ACCENT: u32 = 0x0067c0;
const BORDER: u32 = 0xe1e1e1;
const ERROR: u32 = 0xb32628;
const WHITE: u32 = 0xffffff;
const STACKED_WIDTH: f32 = 800.;
pub(super) const SIDEBAR_WIDTH: f32 = 354.;
const LIFT_DURATION: Duration = Duration::from_millis(175);
const TINT_DURATION: Duration = Duration::from_millis(290);
const SECTIONS: [&str; 7] = [
    "Regex",
    "Replace",
    "Case",
    "Remove",
    "Add",
    "Date",
    "Numbering",
];

fn column() -> Div {
    div().flex().flex_col().min_w(px(0.))
}
fn line() -> Div {
    div().flex().items_center().min_w(px(0.)).gap(px(8.))
}
fn group() -> Div {
    column()
        .bg(rgb(WHITE))
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(BORDER))
}
fn caption(label: impl Into<gpui::SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(rgb(MUTED))
        .child(label.into())
}
fn heading(label: impl Into<gpui::SharedString>) -> Div {
    div()
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label.into())
}
fn glyph(icon: &'static str) -> Div {
    div().font(nav_icon_font()).text_size(px(13.)).child(icon)
}

fn check(value: bool) -> Div {
    checkbox(Some(value))
}
fn checkbox(value: Option<bool>) -> Div {
    let filled = value != Some(false);
    div()
        .size(px(17.))
        .flex_none()
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(if filled { ACCENT } else { 0x808080 }))
        .bg(rgb(if filled { ACCENT } else { WHITE }))
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(WHITE))
        .text_size(px(11.))
        .font(nav_icon_font())
        .when(value == Some(true), |d| d.child("\u{E73E}"))
        .when(value.is_none(), |d| {
            d.child(div().w(px(9.)).h(px(2.)).bg(rgb(WHITE)))
        })
}

// Store the actual tab stop bounds from the last layout. A rule can be taller
// than the whole editor, so scrolling its enclosing section isn't sufficient.
#[derive(Clone, Default)]
pub(super) struct TabStops(
    std::rc::Rc<std::cell::RefCell<Vec<(FocusHandle, gpui::Pixels, gpui::Pixels)>>>,
);

impl TabStops {
    fn track(&self, element: Div, focus: FocusHandle) -> Div {
        let stops = self.clone();
        element.on_children_prepainted(move |children, _, _| {
            if let (Some(first), Some(last)) = (children.first(), children.last()) {
                stops
                    .0
                    .borrow_mut()
                    .push((focus.clone(), first.top(), last.bottom()));
            }
        })
    }

    fn reveal(&self, window: &Window, body: &ScrollHandle) {
        let stops = self.0.borrow();
        if let Some((_, top, bottom)) = stops.iter().find(|(focus, _, _)| focus.is_focused(window))
        {
            let viewport = body.bounds();
            let mut offset = body.offset();
            offset.y += (viewport.top() + px(12.) - *top).max(px(0.))
                + (viewport.bottom() - px(12.) - *bottom).min(px(0.));
            body.set_offset(offset);
        }
    }
}

impl Form {
    fn summary(&self, section: usize) -> Option<String> {
        let text = |id: &str| self.text[id].as_str();
        let parts = |fields: &[(&str, &str)]| {
            let values = fields
                .iter()
                .filter(|(_, id)| {
                    !text(id).is_empty()
                        && !(matches!(*id, "first" | "last")
                            && text(id).trim().parse::<usize>() == Ok(0))
                })
                .map(|(label, id)| format!("{label} {}", text(id)))
                .collect::<Vec<_>>();
            (!values.is_empty()).then(|| values.join(", "))
        };
        match section {
            0 | 1 => {
                let (find, with) = if section == 0 {
                    ("pattern", "replacement")
                } else {
                    ("find", "with")
                };
                (!text(find).is_empty()).then(|| {
                    let replacement = if text(with).is_empty() {
                        "∅"
                    } else {
                        text(with)
                    };
                    format!("{} → {replacement}", text(find))
                })
            }
            2 if self.case != Case::Same => Some(format!("{:?}", self.case)),
            3 => parts(&[
                ("First", "first"),
                ("Last", "last"),
                ("From", "from"),
                ("To", "to"),
            ]),
            4 => parts(&[
                ("Prefix", "prefix"),
                ("Insert", "insert"),
                ("Suffix", "suffix"),
            ]),
            5 if self.date != Placement::Off => {
                Some(format!("{:?} · {}", self.date, FORMATS[self.format].0))
            }
            6 if self.number != Placement::Off => Some(format!(
                "{:?} · Start {}, step {}",
                self.number,
                text("start"),
                text("step")
            )),
            _ => None,
        }
    }
}

impl PowerRename {
    fn sync_inputs(&mut self, cx: &mut Context<Self>) {
        for (&id, input) in &self.inputs {
            let value = &self.form.text[id];
            if input.read(cx).content() != value {
                input.update(cx, |input, cx| {
                    input.set_content(value.clone(), false);
                    cx.notify();
                });
            }
        }
        self.update_preview(cx);
    }

    fn reset_all(&mut self, cx: &mut Context<Self>) {
        for i in 0..SECTIONS.len() {
            self.form.reset(i);
        }
        self.form.scope = Scope::Name;
        self.form.match_case = false;
        self.form.all = true;
        self.overrides.clear();
        self.sync_inputs(cx);
    }

    fn step(&mut self, id: &'static str, delta: i64, cx: &mut Context<Self>) {
        let min = match id {
            "start" | "step" => i64::MIN,
            "from" | "to" | "at" | "date_at" | "num_at" => 1,
            _ => 0,
        };
        let n = self.form.text[id].trim().parse::<i64>().unwrap_or(0);
        let value = n
            .saturating_add(delta)
            .clamp(min, if id == "pad" { 255 } else { i64::MAX });
        self.form.text.insert(id, value.to_string());
        self.sync_inputs(cx);
    }

    fn control(
        &mut self,
        id: &'static str,
        selected: bool,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let focus = self
            .controls
            .entry(id)
            .or_insert_with(|| cx.focus_handle().tab_stop(true));
        self.tab_stops
            .track(div(), focus.clone())
            .id(id)
            .debug_selector(move || id.to_owned())
            .track_focus(focus)
            .flex()
            .items_center()
            .rounded(px(4.))
            .border_1()
            .border_color(gpui::transparent_black())
            .hover(move |s| {
                s.bg(rgb(if matches!(id, "power-apply" | "edit-save") {
                    0x1976c6
                } else if selected {
                    0xd6ebfc
                } else {
                    0xf3f3f3
                }))
            })
            .active(move |s| {
                s.bg(rgb(if matches!(id, "power-apply" | "edit-save") {
                    0x3184cd
                } else if selected {
                    0xc4e0f9
                } else {
                    BORDER
                }))
            })
            .when(self.keyboard_focus, |d| {
                d.focus(|s| s.border_color(rgb(TEXT)))
            })
            // GPUI sends a keyboard click on Enter/Space release.
            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                action(this, w, cx);
                cx.stop_propagation();
                cx.notify()
            }))
    }

    fn choices<T: Copy + Eq + 'static>(
        &mut self,
        options: &[(&'static str, &'static str, T)],
        get: fn(&mut Form) -> &mut T,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut row = line().gap(px(4.)).flex_wrap();
        for (current, &(id, label, value)) in options.iter().enumerate() {
            let active = *get(&mut self.form) == value;
            let focus = self
                .controls
                .entry(id)
                .or_insert_with(|| cx.focus_handle())
                .clone()
                .tab_stop(active);
            self.controls.insert(id, focus);
            let prev = options[(current + options.len() - 1) % options.len()];
            let next = options[(current + 1) % options.len()];
            row = row.child(
                self.control(id, active, cx, move |this, _, cx| {
                    if *get(&mut this.form) == value {
                        return;
                    }
                    *get(&mut this.form) = value;
                    this.update_preview(cx);
                })
                .on_key_down(cx.listener(move |this, e: &KeyDownEvent, w, cx| {
                    let target = match e.keystroke.key.as_str() {
                        "left" | "up" => prev,
                        "right" | "down" => next,
                        _ => return,
                    };
                    this.keyboard_focus = true;
                    this.controls[target.0].focus(w);
                    *get(&mut this.form) = target.2;
                    this.update_preview(cx);
                    cx.stop_propagation();
                }))
                .px(px(8.))
                .h(px(28.))
                .border_color(rgb(BORDER))
                .when(active, |d| {
                    d.bg(rgb(0xe5f1fb))
                        .border_color(rgb(ACCENT))
                        .text_color(rgb(0x005498))
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .child(label),
            );
        }
        row
    }

    fn field(&self, id: &'static str, label: &'static str, w: &Window, cx: &Context<Self>) -> Div {
        let input = self.inputs[id].clone();
        let focus = input.read(cx).focus_handle(cx);
        let focused = focus.is_focused(w);
        let numeric = numeric_field(id);
        let issue = self.issue.as_ref().filter(|issue| issue.field == id);
        let invalid = issue.is_some_and(|issue| !issue.incomplete);
        let field = column()
            .id((
                "rename-field",
                FIELDS.iter().position(|f| f.0 == id).unwrap(),
            ))
            .debug_selector(move || format!("power-rename-{id}"))
            .border_1()
            .rounded(px(4.))
            .overflow_hidden()
            .border_color(rgb(if invalid { ERROR } else { BORDER }))
            .bg(rgb(WHITE))
            .on_click({
                let focus = focus.clone();
                move |_, w, _| focus.focus(w)
            })
            .child(
                line()
                    .gap(px(0.))
                    .child(div().flex_1().min_w(px(0.)).child(input))
                    .when(numeric, |mut d| {
                        for (n, delta) in [-1, 1].into_iter().enumerate() {
                            d = d.child(
                                div()
                                    .id((id, n))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(23.))
                                    .h(px(26.))
                                    .rounded(px(3.))
                                    .hover(|s| s.bg(rgb(0xeeeeee)))
                                    .active(|s| s.bg(rgb(BORDER)))
                                    .child(glyph(if delta < 0 { "\u{E738}" } else { "\u{E710}" }))
                                    .on_click(cx.listener(move |this, ev: &ClickEvent, w, cx| {
                                        this.inputs[id].read(cx).focus_handle(cx).focus(w);
                                        this.step(
                                            id,
                                            delta * if ev.modifiers().shift { 10 } else { 1 },
                                            cx,
                                        );
                                        cx.stop_propagation();
                                    })),
                            );
                        }
                        d
                    }),
            )
            .child(
                div()
                    .w_full()
                    .h(px(2.))
                    .when(!focused && !invalid, |d| {
                        d.border_t_1().border_color(rgb(WHITE))
                    })
                    .bg(rgb(if invalid {
                        ERROR
                    } else if focused {
                        ACCENT
                    } else {
                        0x888888
                    })),
            );
        self.tab_stops
            .track(column(), focus)
            .flex_1()
            .gap(px(4.))
            .when(!label.is_empty(), |d| d.child(caption(label)))
            .child(field)
            .when_some(issue, |d, issue| {
                d.child(caption(issue.message.clone()).when(invalid, |d| d.text_color(rgb(ERROR))))
            })
    }

    fn section(&mut self, i: usize, w: &Window, cx: &mut Context<Self>) -> Div {
        let open = self.sections[i];
        let summary = self.form.summary(i);
        const TOGGLES: [&str; 7] = [
            "enable-regex",
            "enable-replace",
            "enable-case",
            "enable-remove",
            "enable-add",
            "enable-date",
            "enable-number",
        ];
        const RESETS: [&str; 7] = [
            "reset-regex",
            "reset-replace",
            "reset-case",
            "reset-remove",
            "reset-add",
            "reset-date",
            "reset-number",
        ];
        let disabled = self.form.disabled[i];
        let configured = summary.is_some()
            || disabled
            || FIELDS.iter().any(|&(id, value, _)| {
                SECTION_FIELDS[i].contains(&id) && self.form.text[id] != value
            });
        let invalid = self
            .issue
            .as_ref()
            .is_some_and(|e| SECTION_FIELDS[i].contains(&e.field) && !e.incomplete);
        let mut top = self
            .control(SECTIONS[i], false, cx, move |this, w, cx| {
                this.sections[i] = !this.sections[i];
                this.controls[SECTIONS[i]].focus(w);
                if this.sections[i] && !this.keyboard_focus {
                    this.body.scroll_to_item(i);
                }
                cx.notify();
            })
            .flex_1()
            .min_w(px(0.))
            .h(px(36.))
            .px(px(8.))
            .gap(px(7.))
            .child(
                glyph(if open { "\u{E70D}" } else { "\u{E76C}" })
                    .text_size(px(10.))
                    .text_color(rgb(MUTED)),
            )
            .child(
                heading(SECTIONS[i])
                    .flex_none()
                    .when(disabled, |d| d.text_color(rgb(MUTED))),
            )
            .child(div().flex_1());
        if let Some(info) = summary {
            top = top
                .tooltip(explorer_tooltip(info.clone()))
                .when(!open && !invalid, |d| {
                    d.child(
                        caption(info)
                            .min_w(px(0.))
                            .truncate()
                            .text_color(rgb(if disabled { MUTED } else { ACCENT })),
                    )
                });
        }
        if invalid {
            top = top.child(caption("Check rule").text_color(rgb(ERROR)));
        }
        let mut header = line()
            .gap(px(2.))
            .flex_none()
            .px(px(3.))
            .h(px(38.))
            .child(top);
        if configured {
            header = header
                .child(
                    self.control(RESETS[i], false, cx, move |this, w, cx| {
                        this.form.reset(i);
                        this.controls[SECTIONS[i]].focus(w);
                        this.sync_inputs(cx);
                    })
                    .size(px(28.))
                    .justify_center()
                    .child(glyph("\u{E72C}").text_color(rgb(MUTED)))
                    .tooltip(explorer_tooltip(format!("Reset {}", SECTIONS[i]))),
                )
                .child(
                    self.control(TOGGLES[i], false, cx, move |this, _, cx| {
                        this.form.disabled[i] = !this.form.disabled[i];
                        this.update_preview(cx);
                    })
                    .size(px(28.))
                    .justify_center()
                    .child(check(!disabled))
                    .tooltip(explorer_tooltip(format!(
                        "{} {}",
                        if disabled { "Enable" } else { "Disable" },
                        SECTIONS[i]
                    ))),
                );
        }
        let card = group()
            .flex_none()
            .when(invalid, |d| d.border_color(rgb(ERROR)))
            .child(header);
        if !open {
            return card;
        }
        let content = column()
            .p(px(12.))
            .gap(px(10.))
            .border_t_1()
            .border_color(rgb(0xeeeeee))
            .when(disabled, |d| {
                d.child(caption("Paused · Enable to apply these edits."))
            });
        let body = match i {
            0 => content
                .child(self.field("pattern", "Match", w, cx))
                .child(self.field("replacement", "Replace", w, cx))
                .child(caption("Use $1 or $2 to reuse captured text.")),
            1 => content
                .child(self.field("find", "Replace", w, cx))
                .child(self.field("with", "With", w, cx)),
            2 => content.child(self.choices(
                &[
                    ("same", "Same", Case::Same),
                    ("lower", "Lower", Case::Lower),
                    ("upper", "Upper", Case::Upper),
                    ("title", "Title", Case::Title),
                    ("sentence", "Sentence", Case::Sentence),
                    ("snake", "Snake", Case::Snake),
                    ("camel", "Camel", Case::Camel),
                ],
                |f| &mut f.case,
                cx,
            )),
            3 => content
                .child(
                    line()
                        .child(self.field("first", "First N", w, cx))
                        .child(self.field("last", "Last N", w, cx)),
                )
                .child(
                    line()
                        .child(self.field("from", "From", w, cx))
                        .child(self.field("to", "To", w, cx)),
                )
                .child(caption(
                    "Positions start at 1. Both endpoints are included.",
                )),
            4 => content
                .child(self.field("prefix", "Prefix", w, cx))
                .child(
                    line()
                        .child(self.field("insert", "Insert", w, cx))
                        .child(self.field("at", "At position", w, cx)),
                )
                .child(self.field("suffix", "Suffix", w, cx))
                .child(caption("Position 1 inserts before the first character.")),
            5 => self.date_fields(content, w, cx),
            _ => self.number_fields(content, w, cx),
        };
        card.child(body)
    }

    fn date_fields(&mut self, content: Div, w: &Window, cx: &mut Context<Self>) -> Div {
        let panel = content.child(self.choices(
            &[
                ("date-off", "Off", Placement::Off),
                ("date-prefix", "Prefix", Placement::Prefix),
                ("date-insert", "Insert", Placement::Insert),
                ("date-suffix", "Suffix", Placement::Suffix),
            ],
            |f| &mut f.date,
            cx,
        ));
        if self.form.date == Placement::Off {
            return panel;
        }
        let source = self.choices(
            &[
                ("now", "Current", DateSource::Now),
                ("created", "Created", DateSource::Created),
                ("modified", "Modified", DateSource::Modified),
                ("taken", "Taken (EXIF)", DateSource::Taken),
            ],
            |f| &mut f.source,
            cx,
        );
        let format = self.choices(
            &[
                ("iso", FORMATS[0].0, 0),
                ("compact", FORMATS[1].0, 1),
                ("dmy", FORMATS[2].0, 2),
                ("datetime", FORMATS[3].0, 3),
            ],
            |f| &mut f.format,
            cx,
        );
        panel
            .child(caption("Date source"))
            .child(source)
            .child(caption("Format"))
            .child(format)
            .child(
                line()
                    .when(self.form.date == Placement::Insert, |d| {
                        d.child(self.field("date_at", "At position", w, cx))
                    })
                    .child(self.field("date_sep", "Separator", w, cx)),
            )
    }

    fn number_fields(&mut self, content: Div, w: &Window, cx: &mut Context<Self>) -> Div {
        let panel = content.child(self.choices(
            &[
                ("num-off", "Off", Placement::Off),
                ("num-prefix", "Prefix", Placement::Prefix),
                ("num-insert", "Insert", Placement::Insert),
                ("num-suffix", "Suffix", Placement::Suffix),
            ],
            |f| &mut f.number,
            cx,
        ));
        if self.form.number == Placement::Off {
            return panel;
        }
        let start = line()
            .child(self.field("start", "Start", w, cx))
            .child(self.field("step", "Increment", w, cx));
        let padding = line()
            .child(self.field("pad", "Pad", w, cx))
            .child(self.field("break", "Break", w, cx));
        let separator = line()
            .when(self.form.number == Placement::Insert, |d| {
                d.child(self.field("num_at", "At position", w, cx))
            })
            .child(self.field("num_sep", "Separator", w, cx));
        panel
            .child(start)
            .child(padding)
            .child(separator)
            .child(caption("Break restarts numbering when the character at that position changes. Leave blank to continue."))
    }

    fn options(&mut self, cx: &mut Context<Self>) -> Div {
        let match_case = self.form.match_case;
        let all = self.form.all;
        line()
            .flex_none()
            .flex_wrap()
            .gap(px(12.))
            .px(px(20.))
            .py(px(10.))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(heading("Apply to"))
            .child(self.choices(
                &[
                    ("name", "Name", Scope::Name),
                    ("extension", "Extension", Scope::Extension),
                    ("both", "Both", Scope::Both),
                ],
                |f| &mut f.scope,
                cx,
            ))
            .child(
                line()
                    .child(
                        self.control("match-case", match_case, cx, |this, _, cx| {
                            this.form.match_case = !this.form.match_case;
                            this.update_preview(cx)
                        })
                        .gap(px(6.))
                        .py(px(3.))
                        .child(check(match_case))
                        .child("Match case"),
                    )
                    .child(
                        self.control("all-matches", all, cx, |this, _, cx| {
                            this.form.all = !this.form.all;
                            this.update_preview(cx)
                        })
                        .gap(px(6.))
                        .py(px(3.))
                        .child(check(all))
                        .child("All occurrences"),
                    ),
            )
    }

    fn cancel(&mut self, _: &RenameCancel, window: &mut Window, cx: &mut Context<Self>) {
        if self.table.editing.is_some() {
            self.finish_edit(false, window, cx);
        } else if self
            .table
            .search
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
            && !self.table.query.is_empty()
        {
            self.clear_search(cx);
        } else if !self.busy {
            window.remove_window()
        }
        cx.stop_propagation();
    }

    fn key_down(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let key = e.keystroke.key.as_str();
        let m = e.keystroke.modifiers;
        let primary = m.control || m.platform;
        if self.table.editing.is_some() {
            match key {
                "escape" => self.finish_edit(false, w, cx),
                "tab" => {
                    let handles = [
                        self.table.edit.read(cx).focus_handle(cx),
                        self.controls["edit-cancel"].clone(),
                        self.controls["edit-save"].clone(),
                    ];
                    let i = handles.iter().position(|h| h.is_focused(w)).unwrap_or(0);
                    handles[(i + if m.shift { 2 } else { 1 }) % 3].focus(w);
                }
                _ => return,
            }
        } else if !self.table_key(e, w, cx) {
            match key {
                "escape" => self.cancel(&RenameCancel, w, cx),
                "f" if primary => self.table.search.read(cx).focus_handle(cx).focus(w),
                "enter" if primary => self.submit(w, cx),
                "f5" => self.update_preview(cx),
                "up" | "down" => {
                    let Some((&id, _)) = self.inputs.iter().find(|(id, input)| {
                        numeric_field(id) && input.read(cx).focus_handle(cx).is_focused(w)
                    }) else {
                        return;
                    };
                    let step = if m.shift { 10 } else { 1 };
                    self.step(id, if key == "up" { step } else { -step }, cx);
                }
                "left" | "right" => {
                    let Some(i) = SECTIONS
                        .iter()
                        .position(|id| self.controls.get(id).is_some_and(|f| f.is_focused(w)))
                    else {
                        return;
                    };
                    self.sections[i] = key == "right";
                }
                "tab" => {
                    if m.shift {
                        w.focus_prev()
                    } else {
                        w.focus_next()
                    }
                    if self.editor_focus.contains_focused(w, cx) {
                        self.tab_stops.reveal(w, &self.body);
                    }
                    if self.table.focus.is_focused(w) {
                        self.table.reveal();
                    }
                }
                _ => return,
            }
        }
        self.keyboard_focus = true;
        cx.notify();
        cx.stop_propagation();
    }

    fn commit_input(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.table.editing.is_some() {
            self.finish_edit(true, w, cx);
        } else if self.table.search.read(cx).focus_handle(cx).is_focused(w) {
            self.table.focus.focus(w);
            self.keyboard_focus = true;
            self.table.reveal();
            cx.notify();
        } else {
            self.submit(w, cx);
        }
    }

    fn show_issue(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(issue) = &self.issue {
            let i = SECTION_FIELDS
                .iter()
                .position(|fields| fields.contains(&issue.field))
                .unwrap();
            self.sections[i] = true;
            self.inputs[issue.field].read(cx).focus_handle(cx).focus(w);
            self.body.scroll_to_item(i);
            self.reveal_field = true;
        } else if self
            .preview
            .as_ref()
            .is_some_and(|p| p.errors > 0 || p.has_empty_names)
        {
            self.clear_search(cx);
            self.set_filter(Filter::Issues);
            self.table.focus.focus(w);
        }
        cx.notify();
    }
}

impl Render for PowerRename {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.initialized {
            self.initialized = true;
            self.inputs["find"].read(cx).focus_handle(cx).focus(w);
            let weak = cx.weak_entity();
            w.on_window_should_close(cx, move |_, cx| {
                weak.upgrade().is_none_or(|v| !v.read(cx).busy)
            });
        }
        let stacked = w.viewport_size().width < px(STACKED_WIDTH);
        let root = column()
            .size_full()
            .bg(rgb(0xf3f3f3))
            .text_size(px(13.))
            .line_height(px(18.))
            .font(crate::settings::current_app_font(cx))
            .text_color(rgb(TEXT))
            .track_focus(&self.focus)
            .tab_group()
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| {
                if this.keyboard_focus {
                    this.keyboard_focus = false;
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(Self::resize))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.table.drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.table.drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(|this, _: &RenameCommit, w, cx| {
                this.commit_input(w, cx);
                cx.stop_propagation()
            }));
        if self.busy {
            return root
                .justify_center()
                .items_center()
                .child(heading("Renaming items…"));
        }
        let (message, error) = if let Some(e) = &self.error {
            (
                if self.issue.is_some() {
                    format!("{e} · Showing previous preview")
                } else {
                    e.clone()
                },
                self.issue.as_ref().is_none_or(|i| !i.incomplete),
            )
        } else if self.preview.is_none() && (self.slow || self.last_summary.is_empty()) {
            ("Updating preview…".into(), false)
        } else {
            (
                self.last_summary.clone(),
                self.preview.as_ref().is_some_and(|p| p.errors > 0),
            )
        };
        if let Some((start, _)) = &self.transition {
            if self.table.motion
                && cx.background_executor().now().duration_since(*start) < TINT_DURATION
            {
                w.request_animation_frame();
            } else {
                self.transition = None;
            }
        }
        let ready = self.ready();
        self.tab_stops.0.borrow_mut().clear();
        let active = (0..SECTIONS.len())
            .filter(|&i| !self.form.disabled[i] && self.form.summary(i).is_some())
            .count();
        let rules = column()
            .gap(px(8.))
            .children((0..SECTIONS.len()).map(|i| self.section(i, w, cx)))
            .id("power-rename-rules")
            .track_focus(&self.editor_focus)
            .debug_selector(|| "power-rename-rules".into())
            .track_scroll(&self.body)
            .overflow_y_scroll()
            .min_h(px(0.))
            .flex_1()
            .px(px(16.))
            .pb(px(12.));
        if std::mem::take(&mut self.reveal_field) {
            let stops = self.tab_stops.clone();
            let body = self.body.clone();
            w.on_next_frame(move |w, _| {
                stops.reveal(w, &body);
                w.refresh();
            });
        }
        let short = stacked && w.viewport_size().height < px(570.);
        let editor = column()
            .min_h(px(0.))
            .flex_none()
            .gap(px(9.))
            .pt(px(10.))
            .when(stacked && !short, |d| d.flex_1().w_full())
            .when(short, |d| d.h(px(110.)).w_full().pt(px(4.)).gap(px(4.)))
            .when(!stacked, |d| d.w(px(self.sidebar(w))).h_full())
            .child(
                line()
                    .flex_none()
                    .px(px(16.))
                    .h(px(28.))
                    .child(heading("Rules"))
                    .child(caption(format!("{active} active")).flex_1())
                    .child(
                        self.control("fold-rules", false, cx, |this, _, _| {
                            let expand = !this.sections.iter().any(|s| *s);
                            this.sections.fill(expand);
                        })
                        .px(px(6.))
                        .h(px(28.))
                        .child(if self.sections.iter().any(|s| *s) {
                            "Collapse all"
                        } else {
                            "Expand all"
                        }),
                    ),
            )
            .child(rules);
        let options = self.options(cx);
        let list = self
            .preview_list(w, cx)
            .flex_1()
            .py(px(if short { 4. } else { 10. }));
        let cancel = self
            .control("power-cancel", false, cx, |_, w, _| w.remove_window())
            .justify_center()
            .min_w(px(84.))
            .h(px(32.))
            .bg(rgb(WHITE))
            .border_color(rgb(BORDER))
            .child("Cancel");
        let rename = if ready {
            self.control("power-apply", false, cx, Self::submit)
                .bg(rgb(ACCENT))
        } else {
            div()
                .id("power-apply-disabled")
                .flex()
                .items_center()
                .bg(rgb(0xa1a1a1))
                .rounded(px(4.))
        };
        let path = if self.multiple_folders {
            "Multiple folders".into()
        } else {
            folder_address(&self.items[0].entry.path, cx)
        };
        let label = middle_ellipsized_text(
            &path,
            f32::from(w.viewport_size().width) - 212.,
            &crate::settings::current_app_font(cx),
            13.,
            w,
        );
        let path_text = path.clone();
        let reset = self
            .control("reset-all", false, cx, |this, _, cx| this.reset_all(cx))
            .h(px(30.))
            .px(px(9.))
            .gap(px(7.))
            .border_color(rgb(BORDER))
            .bg(rgb(WHITE))
            .child(glyph("\u{E72C}"))
            .child("Reset all")
            .tooltip(explorer_tooltip("Reset rules and manual edits"));
        let mut header = line()
            .flex_none()
            .px(px(16.))
            .py(px(8.))
            .bg(rgb(WHITE))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(glyph("\u{E8B7}").text_color(rgb(MUTED)));
        if self.multiple_folders {
            header = header.child(div().flex_1().child(path));
        } else {
            header = header.child(
                self.control("power-folder", false, cx, move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(path_text.clone()))
                })
                .flex_1()
                .min_w(px(0.))
                .h(px(30.))
                .px(px(4.))
                .child(div().truncate().child(label))
                .tooltip(explorer_tooltip(format!("{path}\nCopy folder path"))),
            );
        }
        let divider = if stacked {
            div()
                .h(px(1.))
                .bg(rgb(BORDER))
                .flex_none()
                .into_any_element()
        } else {
            self.divider(Divider::Sidebar, cx).into_any_element()
        };
        let mut footer = line()
            .flex_none()
            .px(px(16.))
            .py(px(10.))
            .bg(rgb(0xf9f9f9))
            .border_t_1()
            .border_color(rgb(BORDER));
        let actionable = self.issue.is_some()
            || self
                .preview
                .as_ref()
                .is_some_and(|p| p.errors > 0 || p.has_empty_names);
        let hidden = if ready && self.table.visible.len() != self.items.len() {
            let shown = self
                .table
                .visible
                .iter()
                .filter(|&&i| self.changed(i))
                .count();
            self.preview
                .as_ref()
                .unwrap()
                .changes
                .len()
                .saturating_sub(shown)
        } else {
            0
        };
        let message = if hidden > 0 {
            format!(
                "{hidden} {} hidden by filters · Show all",
                if hidden == 1 { "change" } else { "changes" }
            )
        } else {
            message
        };
        let text = caption(message.clone())
            .min_w(px(0.))
            .truncate()
            .when(error, |d| d.text_color(rgb(ERROR)));
        footer = if hidden > 0 {
            footer.child(
                self.control("show-all", false, cx, |this, _, cx| {
                    this.clear_search(cx);
                    this.set_filter(Filter::All);
                })
                .flex_1()
                .min_w(px(0.))
                .h(px(30.))
                .child(text.text_color(rgb(ACCENT)))
                .tooltip(explorer_tooltip(message)),
            )
        } else if actionable {
            footer.child(
                self.control("power-message", false, cx, Self::show_issue)
                    .flex_1()
                    .min_w(px(0.))
                    .h(px(30.))
                    .child(text)
                    .tooltip(explorer_tooltip(message)),
            )
        } else {
            footer.child(
                text.flex_1()
                    .id("power-message")
                    .tooltip(explorer_tooltip(message)),
            )
        };
        if self
            .preview
            .as_ref()
            .is_some_and(|p| !p.suggestions.is_empty())
        {
            footer = footer.child(
                self.control("resolve", false, cx, |this, w, cx| {
                    this.command(Command::Resolve, w, cx)
                })
                .h(px(30.))
                .px(px(8.))
                .child("Number conflicts")
                .tooltip(explorer_tooltip(
                    "Preview unique names for all conflicts in this batch",
                )),
            );
        }
        let action = if self.failure.is_some() && !self.partial_failure {
            "Retry".to_owned()
        } else if ready || (self.preview.is_none() && self.last_change_count > 0) {
            format!("Rename {}", self.last_change_count)
        } else {
            "Rename".into()
        };
        let footer = footer.child(cancel).child(
            rename
                .min_w(px(98.))
                .px(px(10.))
                .h(px(32.))
                .justify_center()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(WHITE))
                .child(action),
        );
        let mut root = root.child(header.child(reset)).child(options).child(
            div()
                .flex()
                .flex_1()
                .min_h(px(0.))
                .when(stacked, |d| d.flex_col())
                .child(editor)
                .child(divider)
                .child(list),
        );
        if let Some(message) = self.failure.clone() {
            let detail = if self.partial_failure {
                "Some changes could not be restored. Reopen the selection."
            } else {
                "Rename failed. Review the refreshed preview."
            };
            root = root.child(
                line()
                    .flex_none()
                    .px(px(16.))
                    .py(px(6.))
                    .bg(rgb(0xfff3f2))
                    .child(
                        column()
                            .flex_1()
                            .child(caption(detail).text_color(rgb(ERROR)))
                            .child(
                                caption(message.clone())
                                    .truncate()
                                    .id("failure-message")
                                    .tooltip(explorer_tooltip(message.clone())),
                            ),
                    )
                    .child(
                        self.control("copy-error", false, cx, move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(message.clone()))
                        })
                        .px(px(6.))
                        .child("Copy details"),
                    )
                    .when(!self.partial_failure, |d| {
                        d.child(
                            self.control("dismiss", false, cx, |this, _, _| this.failure = None)
                                .size(px(26.))
                                .justify_center()
                                .child(glyph("\u{E711}")),
                        )
                    }),
            );
        }
        root.child(footer).children(self.overlay(w, cx))
    }
}
