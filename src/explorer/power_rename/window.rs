use super::*;
use crate::explorer::{
    RenameCancel, RenameCommit, icons::nav_icon_font, tooltip::explorer_tooltip,
};
use gpui::{
    AnyElement, ClickEvent, Div, FontWeight, KeyDownEvent, Stateful, div, rgb, uniform_list,
};
use std::{ops::Range, rc::Rc};

const TEXT: u32 = 0x1a1a1a;
const MUTED: u32 = 0x616161;
const ACCENT: u32 = 0x0067c0;
const BORDER: u32 = 0xe1e1e1;
const ERROR: u32 = 0xb32628;
const WHITE: u32 = 0xffffff;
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
        .text_color(rgb(MUTED))
        .child(label.into())
}
fn heading(label: impl Into<gpui::SharedString>) -> Div {
    div()
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label.into())
}
fn check(value: bool) -> Div {
    div()
        .size(px(17.))
        .flex_none()
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(if value { ACCENT } else { 0x808080 }))
        .bg(rgb(if value { ACCENT } else { WHITE }))
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(WHITE))
        .text_size(px(11.))
        .font(nav_icon_font())
        .when(value, |d| d.child("\u{E73E}"))
}

impl PowerRename {
    fn control(
        &mut self,
        id: &'static str,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let focus = self
            .controls
            .entry(id)
            .or_insert_with(|| cx.focus_handle().tab_stop(true));
        let action = Rc::new(action);
        let key_action = action.clone();
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .track_focus(focus)
            .flex()
            .items_center()
            .rounded(px(4.))
            .border_1()
            .border_color(gpui::transparent_black())
            .hover(move |s| {
                s.bg(rgb(if id == "power-apply" {
                    0x1976c6
                } else {
                    0xf3f3f3
                }))
            })
            .active(move |s| {
                s.bg(rgb(if id == "power-apply" {
                    0x3184cd
                } else {
                    BORDER
                }))
            })
            .focus(|s| s.border_color(rgb(TEXT)))
            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                action(this, w, cx);
                cx.stop_propagation();
                cx.notify()
            }))
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, w, cx| {
                if matches!(e.keystroke.key.as_str(), "space" | "enter") {
                    key_action(this, w, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
    }

    fn choices<T: Copy + Eq + 'static>(
        &mut self,
        options: &[(&'static str, &'static str, T)],
        get: fn(&mut Form) -> &mut T,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut row = line().gap(px(4.)).flex_wrap();
        for &(id, label, value) in options {
            let active = *get(&mut self.form) == value;
            row = row.child(
                self.control(id, cx, move |this, _, cx| {
                    *get(&mut this.form) = value;
                    if id.starts_with("date-") {
                        this.body.scroll_to_item(6);
                    } else if id.starts_with("num-") {
                        this.body.scroll_to_item(7);
                    }
                    this.update_preview(cx);
                })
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

    fn field(&self, id: &'static str, label: &'static str, w: &Window, cx: &App) -> Div {
        let input = self.inputs[id].clone();
        let focus = input.read(cx).focus_handle(cx);
        let focused = focus.is_focused(w);
        column()
            .flex_1()
            .gap(px(3.))
            .when(!label.is_empty(), |d| d.child(caption(label)))
            .child(
                div()
                    .id((
                        "rename-field",
                        FIELDS.iter().position(|f| f.0 == id).unwrap(),
                    ))
                    .debug_selector(move || format!("power-rename-{id}"))
                    .border_1()
                    .rounded(px(4.))
                    .overflow_hidden()
                    .border_color(rgb(BORDER))
                    .bg(rgb(WHITE))
                    .on_click(move |_, w, _| focus.focus(w))
                    .child(input)
                    .child(
                        div()
                            .w_full()
                            .h(px(if focused { 2. } else { 1. }))
                            .bg(rgb(if focused { ACCENT } else { 0x888888 })),
                    ),
            )
    }

    fn section(&mut self, i: usize, w: &Window, cx: &mut Context<Self>) -> Div {
        let open = self.sections[i];
        let text = |id: &str| !self.form.text[id].is_empty();
        let active = match i {
            0 => text("pattern"),
            1 => text("find"),
            2 => self.form.case != Case::Same,
            3 => ["first", "last", "from", "to"].into_iter().any(text),
            4 => ["prefix", "insert", "suffix"].into_iter().any(text),
            5 => self.form.date != Placement::Off,
            _ => self.form.number != Placement::Off,
        };
        let top = self
            .control(SECTIONS[i], cx, move |this, _, cx| {
                this.sections[i] = !this.sections[i];
                if this.sections[i] {
                    this.body.scroll_to_item(i + 1)
                }
                cx.notify();
            })
            .flex_none()
            .w_full()
            .h(px(36.))
            .px(px(11.))
            .gap(px(8.))
            .child(heading(SECTIONS[i]).flex_1())
            .when(active, |d| d.child(caption("On").text_color(rgb(ACCENT))))
            .child(
                div()
                    .font(nav_icon_font())
                    .text_size(px(11.))
                    .child(if open { "\u{E70E}" } else { "\u{E70D}" }),
            );
        let card = group().flex_none().child(top);
        if !open {
            return card;
        }
        let content = column().px(px(12.)).pb(px(12.)).gap(px(8.));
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

    fn editor(&mut self, w: &Window, cx: &mut Context<Self>) -> Div {
        let match_case = self.form.match_case;
        let all = self.form.all;
        let options = column()
            .flex_none()
            .gap(px(8.))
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
                        self.control("match-case", cx, |this, _, cx| {
                            this.form.match_case = !this.form.match_case;
                            this.update_preview(cx)
                        })
                        .gap(px(6.))
                        .py(px(3.))
                        .child(check(match_case))
                        .child("Match case"),
                    )
                    .child(
                        self.control("all-matches", cx, |this, _, cx| {
                            this.form.all = !this.form.all;
                            this.update_preview(cx)
                        })
                        .gap(px(6.))
                        .py(px(3.))
                        .child(check(all))
                        .child("All occurrences"),
                    ),
            );
        column()
            .gap(px(8.))
            .child(options)
            .children((0..7).map(|i| self.section(i, w, cx)))
    }

    fn preview_row(&self, i: usize, cx: &Context<Self>) -> AnyElement {
        let item = &self.items[i].entry;
        let row = self.preview.as_ref().map(|p| &p.rows[i]);
        let checked = self.checked[i];
        let error = row.and_then(|row| row.error.clone());
        let after = row.map(|r| r.name.clone()).unwrap_or_default();
        let changed = checked && !after.is_empty() && after != item.name;
        let before = item.name.clone();
        let path = batch::display(item.path.parent().unwrap());
        let tip = if let Some(e) = &error {
            format!("{path}\n{before} → {after}\n{e}")
        } else {
            format!("{path}\n{before} → {after}")
        };
        column()
            .id(("power-row", i))
            .debug_selector(move || format!("power-row-{i}"))
            .w_full()
            .h(px(if self.multiple_folders { 65. } else { 48. }))
            .justify_center()
            .px(px(12.))
            .border_t_1()
            .border_color(rgb(BORDER))
            .when(error.is_some(), |d| d.bg(rgb(0xfff3f2)))
            .hover(|s| s.bg(rgb(0xe5f1fb)))
            .tooltip(explorer_tooltip(tip))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.checked[i] = !this.checked[i];
                this.update_preview(cx);
            }))
            .child(
                line()
                    .child(check(checked))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_color(rgb(if checked { TEXT } else { MUTED }))
                            .child(before),
                    )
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
                            .child(after),
                    ),
            )
            .when(self.multiple_folders, |d| {
                d.child(caption(path).pl(px(25.)).truncate())
            })
            .when_some(error, |d, e| {
                d.child(caption(e).pl(px(25.)).text_color(rgb(ERROR)).truncate())
            })
            .into_any_element()
    }

    fn preview_list(&mut self, cx: &mut Context<Self>) -> Div {
        let count = self.checked.iter().filter(|b| **b).count();
        let all = count == self.items.len();
        let toggle = self
            .control("power-toggle-all", cx, move |this, _, cx| {
                this.checked.fill(!all);
                this.update_preview(cx);
            })
            .child(check(all))
            .tooltip(explorer_tooltip(if all {
                "Clear all"
            } else {
                "Select all"
            }));
        column()
            .min_h(px(0.))
            .gap(px(10.))
            .child(
                line()
                    .child(heading("Preview").flex_1())
                    .child(caption(format!("{count} of {} selected", self.items.len()))),
            )
            .child(
                group()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .child(
                        line()
                            .px(px(11.))
                            .h(px(38.))
                            .flex_none()
                            .child(toggle)
                            .child(caption("Before").flex_1())
                            .child(caption("After").flex_1()),
                    )
                    .child(
                        uniform_list(
                            "power-rename-preview",
                            self.items.len(),
                            cx.processor(|this, range: Range<usize>, _, cx| {
                                range.map(|i| this.preview_row(i, cx)).collect()
                            }),
                        )
                        .flex_1()
                        .min_h(px(0.))
                        .w_full(),
                    ),
            )
    }

    fn cancel(&mut self, _: &RenameCancel, window: &mut Window, cx: &mut Context<Self>) {
        if !self.busy {
            window.remove_window()
        }
        cx.stop_propagation();
    }

    fn key_down(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        match e.keystroke.key.as_str() {
            "escape" if !self.busy => w.remove_window(),
            "tab" => {
                if e.keystroke.modifiers.shift {
                    w.focus_prev()
                } else {
                    w.focus_next()
                }
                let field = self
                    .inputs
                    .iter()
                    .find(|(_, v)| v.read(cx).focus_handle(cx).is_focused(w));
                let control = self
                    .controls
                    .iter()
                    .find_map(|(id, h)| h.is_focused(w).then_some(*id));
                let index = match field.map(|(id, _)| *id) {
                    Some("pattern" | "replacement") => 1,
                    Some("find" | "with") => 2,
                    Some("first" | "last" | "from" | "to") => 4,
                    Some("prefix" | "insert" | "at" | "suffix") => 5,
                    Some("date_sep" | "date_at") => 6,
                    Some(_) => 7,
                    None => match control {
                        Some(id) if id.starts_with("power-") => {
                            cx.stop_propagation();
                            return;
                        }
                        Some(id) if id.starts_with("num-") => 7,
                        Some(
                            "now" | "created" | "modified" | "taken" | "iso" | "compact" | "dmy"
                            | "datetime",
                        ) => 6,
                        Some(id) if id.starts_with("date-") => 6,
                        Some(
                            "same" | "lower" | "upper" | "title" | "sentence" | "snake" | "camel",
                        ) => 3,
                        _ => SECTIONS
                            .iter()
                            .position(|id| Some(*id) == control)
                            .map_or(0, |n| n + 1),
                    },
                };
                self.body.scroll_to_item(index);
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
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
        let stacked = w.viewport_size().width < px(800.);
        let root = column()
            .size_full()
            .bg(rgb(0xf3f3f3))
            .text_size(px(13.))
            .line_height(px(18.))
            .font(crate::settings::current_app_font(cx))
            .text_color(rgb(TEXT))
            .track_focus(&self.focus)
            .tab_group()
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(|this, _: &RenameCommit, w, cx| {
                this.submit(w, cx);
                cx.stop_propagation()
            }));
        if self.busy {
            return root
                .justify_center()
                .items_center()
                .child(heading("Renaming items…"));
        }
        let (message, error) = if let Some(error) = self.error.as_ref() {
            (error.clone(), true)
        } else if let Some(p) = &self.preview {
            if p.errors > 0 {
                (
                    if p.errors == 1 {
                        "Fix or uncheck the highlighted row.".into()
                    } else {
                        format!("Fix or uncheck the {} highlighted rows.", p.errors)
                    },
                    true,
                )
            } else if p.changes.is_empty() {
                ("No names will change.".into(), false)
            } else {
                (
                    format!(
                        "{} of {} names will change.",
                        p.changes.len(),
                        self.items.len()
                    ),
                    false,
                )
            }
        } else {
            ("Updating preview…".into(), false)
        };
        let ready = self.ready();
        let editor = self
            .editor(w, cx)
            .id("power-rename-rules")
            .track_scroll(&self.body)
            .overflow_y_scroll()
            .min_h(px(0.))
            .p(px(20.))
            .flex_none()
            .when(stacked, |d| d.flex_1().w_full())
            .when(!stacked, |d| d.w(px(354.)).h_full());
        let list = self
            .preview_list(cx)
            .flex_1()
            .p(px(20.))
            .when(stacked, |d| d.pt(px(10.)));
        let cancel = self
            .control("power-cancel", cx, |_, w, _| w.remove_window())
            .justify_center()
            .min_w(px(84.))
            .h(px(32.))
            .bg(rgb(WHITE))
            .border_color(rgb(BORDER))
            .child("Cancel");
        let rename = if ready {
            self.control("power-apply", cx, Self::submit)
                .bg(rgb(ACCENT))
        } else {
            div()
                .id("power-apply-disabled")
                .flex()
                .items_center()
                .bg(rgb(0xa1a1a1))
                .rounded(px(4.))
        };
        root.child(
            line()
                .flex_none()
                .px(px(20.))
                .py(px(14.))
                .border_b_1()
                .border_color(rgb(BORDER))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(18.))
                        .line_height(px(24.))
                        .child("Power Rename"),
                )
                .child(
                    caption(if self.multiple_folders {
                        "Multiple folders".into()
                    } else {
                        batch::display(self.items[0].entry.path.parent().unwrap())
                    })
                    .ml(px(6.))
                    .truncate(),
                ),
        )
        .child(
            div()
                .flex()
                .flex_1()
                .min_h(px(0.))
                .when(stacked, |d| d.flex_col())
                .child(editor)
                .child(
                    div()
                        .flex_none()
                        .bg(rgb(BORDER))
                        .when(stacked, |d| d.h(px(1.)))
                        .when(!stacked, |d| d.w(px(1.))),
                )
                .child(list),
        )
        .child(
            line()
                .flex_none()
                .px(px(20.))
                .py(px(12.))
                .bg(rgb(0xf9f9f9))
                .border_t_1()
                .border_color(rgb(BORDER))
                .child(
                    caption(message.clone())
                        .id("power-message")
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .tooltip(explorer_tooltip(message))
                        .when(error, |d| d.text_color(rgb(ERROR))),
                )
                .child(cancel)
                .child(
                    rename
                        .min_w(px(84.))
                        .h(px(32.))
                        .justify_center()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(WHITE))
                        .child("Rename"),
                ),
        )
    }
}
