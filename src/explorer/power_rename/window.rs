use super::*;
use crate::explorer::{
    RenameCancel, RenameCommit,
    icons::nav_icon_font,
    tooltip::{explorer_tooltip, middle_ellipsized_text},
};
use gpui::{
    Animation, AnimationExt, AnyElement, ClickEvent, ClipboardItem, CursorStyle, Div, FontWeight,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, Stateful, div, px, rgb,
    uniform_list,
};

use super::table::{Command, Divider, Filter, Sort};
mod editor;
mod preview;
pub(super) mod scroll;
mod status;
pub(super) use editor::{pattern_runs, token_runs};
use scroll::Pane;

use super::access::State;
use super::theme::colors;
const STACKED_WIDTH: f32 = 800.;
pub(super) const SIDEBAR_WIDTH: f32 = 354.;
const LIFT_DURATION: Duration = Duration::from_millis(175);
const TINT_DURATION: Duration = Duration::from_millis(290);
const SECTIONS: [&str; 8] = [
    "Regex",
    "Replace",
    "Case",
    "Remove",
    "Add",
    "Date",
    "Numbering",
    "Clean up",
];
const CARD_ORDER: [usize; 8] = [0, 1, 2, 3, 7, 4, 5, 6];
fn column() -> Div {
    div().flex().flex_col().min_w(px(0.))
}
fn line() -> Div {
    div().flex().items_center().min_w(px(0.)).gap(px(8.))
}
fn group() -> Div {
    column()
        .bg(rgb(colors().surface))
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(colors().border))
}
fn caption(label: impl Into<gpui::SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(rgb(colors().muted))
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
        .border_color(rgb(if filled {
            colors().accent
        } else {
            colors().outline
        }))
        .bg(rgb(if filled {
            colors().primary
        } else {
            colors().surface
        }))
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(colors().on_primary))
        .text_size(px(11.))
        .font(nav_icon_font())
        .when(value == Some(true), |d| d.child("\u{E73E}"))
        .when(value.is_none(), |d| {
            d.child(div().w(px(9.)).h(px(2.)).bg(rgb(colors().on_primary)))
        })
}

// Store the actual tab stop bounds from the last layout. A rule can be taller
// than the whole editor, so scrolling its enclosing section isn't sufficient.
#[derive(Clone, Default)]
pub(super) struct TabStops(
    std::rc::Rc<std::cell::RefCell<Vec<(FocusHandle, gpui::Bounds<gpui::Pixels>)>>>,
);

impl TabStops {
    fn track(&self, element: Div, focus: FocusHandle) -> Div {
        let stops = self.clone();
        element.on_children_prepainted(move |children, _, _| {
            if let Some(first) = children.first() {
                stops.0.borrow_mut().push((
                    focus.clone(),
                    children
                        .iter()
                        .copied()
                        .fold(*first, |b, next| b.union(&next)),
                ));
            }
        })
    }

    pub(super) fn bounds(&self, handle: &FocusHandle) -> Option<gpui::Bounds<gpui::Pixels>> {
        self.0
            .borrow()
            .iter()
            .find(|(focus, _)| focus == handle)
            .map(|(_, b)| *b)
    }

    fn reveal(&self, window: &Window, body: &ScrollHandle, expanding: bool) {
        let stops = self.0.borrow();
        if let Some((_, bounds)) = stops.iter().find(|(focus, _)| focus.is_focused(window)) {
            let (top, bottom) = (&bounds.top(), &bounds.bottom());
            let viewport = body.bounds();
            let mut offset = body.offset();
            // Reveal enough of a newly opened group to start editing. Keep
            // the header in place when the first controls already fit.
            let room = (viewport.size.height - (*bottom - *top) - px(24.)).max(px(0.));
            let extra = if expanding {
                room.min(px(112.))
            } else {
                px(0.)
            };
            offset.y += (viewport.top() + px(12.) - *top).max(px(0.))
                + (viewport.bottom() - px(12.) - *bottom - extra).min(px(0.));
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
                    let mut summary = format!("{} → {replacement}", text(find));
                    if section == 1 {
                        match self.occurrence {
                            Occurrence::Nth => summary.push_str(&format!(" · #{}", text("nth"))),
                            Occurrence::Global => (),
                            other => summary.push_str(&format!(" · {other:?}")),
                        }
                    }
                    summary
                })
            }
            2 if self.case != Case::Same => editor::CASES
                .iter()
                .find(|c| c.2 == self.case)
                .map(|c| c.1.to_owned()),
            3 if self.removal.all => Some("All text".into()),
            3 => {
                let r = self.removal;
                let mut labels = Vec::new();
                if let Some(counts) = parts(&[("First", "first"), ("Last", "last")]) {
                    labels.push(counts);
                }
                if !text("from").trim().is_empty() && !text("to").trim().is_empty() {
                    labels.push(format!(
                        "{}–{}{}",
                        text("from"),
                        text("to"),
                        if r.reverse { " from end" } else { "" }
                    ));
                }
                for (on, label) in [
                    (r.digits, "Digits"),
                    (r.letters, "Letters"),
                    (r.punctuation, "Punctuation"),
                    (r.symbols, "Symbols"),
                    (r.repeated, "Repeats"),
                    (r.spaces, "Whitespace"),
                    (r.trim_start, "Trim start"),
                    (r.trim_end, "Trim end"),
                ] {
                    if on {
                        labels.push(label.into());
                    }
                }
                match r.cut {
                    Cut::Off => (),
                    Cut::Between => {
                        labels.push(format!("Between {} and {}", text("left"), text("right")))
                    }
                    cut => labels.push(format!("{cut:?} {}", text("left"))),
                }
                (!labels.is_empty()).then(|| labels.join(", "))
            }
            7 => self.cleanup.summary(),
            4 => parts(&[
                ("Prefix", "prefix"),
                ("Insert", "insert"),
                ("Suffix", "suffix"),
            ]),
            5 if self.date != Placement::Off => Some(format!(
                "{:?} · {}",
                self.date,
                if self.format == FORMATS.len() - 1 {
                    text("custom_format")
                } else {
                    FORMATS[self.format].0
                }
            )),
            6 if self.number != Placement::Off => Some(format!(
                "{:?} · {:?}{} · Start {}, step {}",
                self.number,
                self.sequence.order,
                if self.sequence.reverse { " ↓" } else { "" },
                text("start"),
                text("step")
            )),
            _ => None,
        }
    }
}

impl PowerRename {
    pub(super) fn sync_inputs(&mut self, cx: &mut Context<Self>) {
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
        self.overrides = Arc::default();
        self.form.auto = Arc::default();
        self.sync_inputs(cx);
    }

    fn step(&mut self, id: &'static str, delta: i64, cx: &mut Context<Self>) {
        let min = match id {
            "start" | "step" => i64::MIN,
            "from" | "to" | "at" | "date_at" | "num_at" | "nth" | "break" => 1,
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
        let action: access::Activate = std::rc::Rc::new(action);
        self.access
            .register(id, focus.clone(), Some(action.clone()), None);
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
                    colors().primary_hover
                } else if selected {
                    colors().hover
                } else {
                    colors().canvas
                }))
            })
            .active(move |s| {
                s.bg(rgb(if matches!(id, "power-apply" | "edit-save") {
                    colors().primary_pressed
                } else if selected {
                    colors().pressed
                } else {
                    colors().border
                }))
            })
            .when(colors().contrast && selected, |d| {
                d.border_color(rgb(colors().text))
                    .font_weight(FontWeight::BOLD)
            })
            .when(self.keyboard_focus, |d| {
                d.focus(|s| s.border_color(rgb(colors().text)))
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
            self.access.describe(id, label, State::Choice(active));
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
                    this.reveal_field = Some(false);
                    *get(&mut this.form) = target.2;
                    this.update_preview(cx);
                    cx.stop_propagation();
                }))
                .px(px(8.))
                .h(px(28.))
                .border_color(rgb(colors().border))
                .when(active, |d| {
                    d.bg(rgb(colors().selected))
                        .border_color(rgb(colors().accent))
                        .text_color(rgb(colors().selected_text))
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .child(label),
            );
        }
        row
    }

    fn field(
        &mut self,
        id: &'static str,
        label: &'static str,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let input = self.inputs[id].clone();
        let focus = input.read(cx).focus_handle(cx);
        self.access
            .describe(id, if label.is_empty() { id } else { label }, State::Button);
        self.access
            .register(id, focus.clone(), None, Some(input.clone()));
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
            .when(id == "replacement", |d| {
                let tip = "Use $1 or $name to insert a capture, ${1} before letters, and $$ for a literal dollar sign.";
                d.tooltip(explorer_tooltip(tip))
            })
            .border_1()
            .rounded(px(4.))
            .overflow_hidden()
            .border_color(rgb(if invalid { colors().error } else { colors().border }))
            .bg(rgb(colors().surface))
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
                                    .hover(|s| s.bg(rgb(colors().subtle)))
                                    .active(|s| s.bg(rgb(colors().border)))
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
                        d.border_t_1().border_color(rgb(colors().surface))
                    })
                    .bg(rgb(if invalid {
                        colors().error
                    } else if focused {
                        colors().accent
                    } else {
                        colors().outline
                    })),
            );
        self.tab_stops
            .track(column(), focus)
            .flex_1()
            .when(numeric_field(id), |d| d.min_w(px(98.)))
            .gap(px(4.))
            .when(!label.is_empty(), |d| d.child(caption(label)))
            .child(field)
            .when_some(issue, |d, issue| {
                d.child(
                    caption(issue.message.clone())
                        .when(invalid, |d| d.text_color(rgb(colors().error))),
                )
            })
    }

    fn section(&mut self, i: usize, w: &Window, cx: &mut Context<Self>) -> Div {
        let open = self.sections[i];
        let mut summary = self.form.summary(i);
        if i == 6
            && summary.is_some()
            && !self.form.disabled[6]
            && !self.feedback().numbers.is_empty()
            && self.preview.is_some()
        {
            let samples = &self.feedback().numbers;
            summary = Some(format!(
                "{:?}{} · {}",
                self.form.sequence.order,
                if self.form.sequence.reverse {
                    " ↓"
                } else {
                    ""
                },
                samples[..samples.len().min(3)].join(", ")
            ));
        }
        const TOGGLES: [&str; 8] = [
            "enable-regex",
            "enable-replace",
            "enable-case",
            "enable-remove",
            "enable-add",
            "enable-date",
            "enable-number",
            "enable-clean",
        ];
        const RESETS: [&str; 8] = [
            "reset-regex",
            "reset-replace",
            "reset-case",
            "reset-remove",
            "reset-add",
            "reset-date",
            "reset-number",
            "reset-clean",
        ];
        let disabled = self.form.disabled[i];
        let configured = summary.is_some()
            || (i == 1
                && (self.form.boundary != Boundary::Anywhere
                    || self.form.occurrence != Occurrence::Global))
            || (i == 2 && self.form.acronyms)
            || (i == 3 && self.form.removal != Removal::default())
            || (i == 4 && self.form.anchor != Anchor::Position)
            || (i == 5
                && (self.form.format != 0
                    || self.form.fixed
                    || self.form.utc
                    || self.form.source != DateSource::Now
                    || self.form.fallback != Fallback::Error))
            || (i == 6 && self.form.sequence != Sequence::default())
            || disabled
            || FIELDS.iter().any(|&(id, value, _)| {
                SECTION_FIELDS[i].contains(&id) && self.form.text[id] != value
            });
        let issue = self
            .issue
            .as_ref()
            .filter(|e| SECTION_FIELDS[i].contains(&e.field));
        let invalid = issue.is_some_and(|e| !e.incomplete);
        let active = summary.is_some() && !disabled && issue.is_none();
        let has_issue = issue.is_some();
        self.access
            .describe(SECTIONS[i], SECTIONS[i], State::Expand(open));
        self.access.describe(
            TOGGLES[i],
            format!("Enable {}", SECTIONS[i]),
            State::Check(Some(!disabled)),
        );
        self.access
            .describe(RESETS[i], format!("Reset {}", SECTIONS[i]), State::Button);
        let mut top = self
            .control(SECTIONS[i], false, cx, move |this, w, cx| {
                this.sections[i] = !this.sections[i];
                this.controls[SECTIONS[i]].focus(w);
                this.reveal_field = Some(this.sections[i]);
                cx.notify();
            })
            .flex_1()
            .min_w(px(0.))
            .h(px(34.))
            .px(px(8.))
            .gap(px(7.))
            .child(
                glyph(if open { "\u{E70D}" } else { "\u{E76C}" })
                    .text_size(px(10.))
                    .text_color(rgb(colors().muted)),
            )
            .child(
                heading(SECTIONS[i])
                    .flex_none()
                    .when(disabled, |d| d.text_color(rgb(colors().muted))),
            )
            .when(active, |d| {
                d.child(
                    div()
                        .size(px(5.))
                        .flex_none()
                        .rounded_full()
                        .bg(rgb(colors().primary)),
                )
            })
            .child(div().flex_1());
        if let Some(info) = summary {
            top = top
                .tooltip(explorer_tooltip(info.clone()))
                .when(!open && active, |d| {
                    d.child(
                        caption(info)
                            .min_w(px(0.))
                            .truncate()
                            .text_color(rgb(colors().accent)),
                    )
                });
        }
        if disabled {
            top = top.child(caption("Paused"));
        }
        if invalid {
            top = top.child(caption("Check rule").text_color(rgb(colors().error)));
        } else if has_issue {
            top = top.child(caption("Incomplete"));
        }
        let mut header = line()
            .gap(px(2.))
            .flex_none()
            .px(px(3.))
            .h(px(36.))
            .child(top);
        if configured {
            header = header.child(
                self.control(RESETS[i], false, cx, move |this, w, cx| {
                    this.form.reset(i);
                    this.controls[SECTIONS[i]].focus(w);
                    this.sync_inputs(cx);
                })
                .size(px(28.))
                .justify_center()
                .child(glyph("\u{E72C}").text_color(rgb(colors().muted)))
                .tooltip(explorer_tooltip(format!("Reset {}", SECTIONS[i]))),
            );
        }
        if active || disabled || has_issue {
            header = header.child(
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
            .when(invalid, |d| d.border_color(rgb(colors().error)))
            .when(disabled, |d| d.bg(rgb(colors().paused)))
            .child(header);
        if !open {
            return card;
        }
        let content = column()
            .p(px(12.))
            .gap(px(10.))
            .border_t_1()
            .border_color(rgb(colors().subtle))
            .when(disabled, |d| {
                d.child(caption("Paused · Enable to apply these edits."))
            });
        let fields = self.rule_fields(i, content, w, cx);
        if self.motion() {
            card.child(fields.with_animation(
                ("rule-open", i),
                Animation::new(Duration::from_millis(135)),
                |d, t| d.opacity(0.72 + 0.28 * t),
            ))
        } else {
            card.child(fields)
        }
    }

    fn options(&mut self, cx: &mut Context<Self>) -> Div {
        let match_case = self.form.match_case;
        let all = self.form.all;
        self.access
            .describe("match-case", "Match case", State::Check(Some(match_case)));
        self.access
            .describe("all-matches", "All matches", State::Check(Some(all)));
        line()
            .flex_none()
            .flex_wrap()
            .gap(px(12.))
            .px(px(20.))
            .py(px(10.))
            .border_b_1()
            .border_color(rgb(colors().border))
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
        if self.access.help {
            self.access.help = false;
            cx.notify();
        } else if let Some(operation) = &self.operation {
            operation.cancel();
            cx.notify();
        } else if self.table.editing.is_some() {
            self.finish_edit(false, window, cx);
        } else if self.table.menu.is_some() {
            self.dismiss_menu(window);
            cx.notify();
        } else if self.show_report {
            self.show_report = false;
            cx.notify();
        } else if self
            .table
            .search
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
            && !self.table.query.is_empty()
        {
            self.clear_search(cx);
        } else {
            self.close(window, cx)
        }
        cx.stop_propagation();
    }

    fn key_down(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(operation) = &self.operation {
            match e.keystroke.key.as_str() {
                "escape" => operation.cancel(),
                "tab" => {
                    self.keyboard_focus = true;
                    if let Some(cancel) = self.controls.get("cancel-operation") {
                        cancel.focus(w);
                    }
                }
                _ => return,
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let key = e.keystroke.key.as_str();
        if key == "f1" || (key == "escape" && self.access.help) {
            self.access.help = key == "f1" && !self.access.help;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let m = e.keystroke.modifiers;
        let primary = m.control || m.platform;
        if self.table.editing.is_some() {
            match key {
                "escape" => self.finish_edit(false, w, cx),
                "tab" => {
                    let mut handles = vec![self.table.edit.read(cx).focus_handle(cx)];
                    if self
                        .table
                        .editing
                        .is_some_and(|i| self.overrides.contains_key(&i))
                    {
                        handles.push(self.controls["edit-reset"].clone());
                    }
                    handles.push(self.controls["edit-cancel"].clone());
                    if let Some(i) = self.table.editing
                        && batch::validate_candidate(
                            &self.items[i],
                            self.table.edit.read(cx).content(),
                        )
                        .is_ok()
                        && let Some(save) = self.controls.get("edit-save")
                    {
                        handles.push(save.clone());
                    }
                    let i = handles.iter().position(|h| h.is_focused(w)).unwrap_or(0);
                    handles[(i + if m.shift { handles.len() - 1 } else { 1 }) % handles.len()]
                        .focus(w);
                }
                _ => return,
            }
        } else if !self.table_key(e, w, cx) {
            match key {
                "escape" => self.cancel(&RenameCancel, w, cx),
                "f" if primary => self.table.search.read(cx).focus_handle(cx).focus(w),
                "enter" if primary => self.submit(w, cx),
                "z" if primary => self.restore(m.shift, w, cx),
                "y" if primary => self.restore(true, w, cx),
                "f5" => self.refresh_preview(cx),
                "f8" => self.jump_conflict(m.shift, w, cx),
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
                    self.reveal_field = Some(self.sections[i]);
                }
                "tab" => {
                    if m.shift {
                        w.focus_prev()
                    } else {
                        w.focus_next()
                    }
                    if self.editor_focus.contains_focused(w, cx) {
                        self.tab_stops.reveal(w, &self.body, false);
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
        } else if let Some((current, next)) = [("find", "with"), ("pattern", "replacement")]
            .into_iter()
            .find(|(id, _)| self.inputs[id].read(cx).focus_handle(cx).is_focused(w))
        {
            if self
                .issue
                .as_ref()
                .is_some_and(|issue| issue.field == current)
            {
                return;
            }
            self.inputs[next].read(cx).focus_handle(cx).focus(w);
            self.keyboard_focus = true;
            self.reveal_field = Some(false);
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
            match issue.field {
                "left" | "right" => self.extras[editor::DELIMITERS] = true,
                "break" => self.extras[editor::RESTART] = true,
                "nth" => self.extras[1] = true,
                _ => (),
            }
            self.inputs[issue.field].read(cx).focus_handle(cx).focus(w);
            self.reveal_field = Some(false);
        }
        cx.notify();
    }
}

impl Render for PowerRename {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.initialized {
            self.initialized = true;
            #[cfg(not(test))]
            {
                self.refresh_preferences(cx);
                cx.observe_window_activation(w, |this, w, cx| {
                    if w.is_window_active() {
                        this.refresh_preferences(cx);
                    }
                })
                .detach();
            }
            self.inputs["find"].read(cx).focus_handle(cx).focus(w);
            let weak = cx.weak_entity();
            w.on_window_should_close(cx, move |w, cx| {
                weak.upgrade().is_none_or(|v| {
                    v.update(cx, |this, cx| {
                        if this.operation.is_some() {
                            return false;
                        }
                        this.save_layout(w, cx);
                        true
                    })
                })
            });
        }
        let stacked = w.viewport_size().width < px(STACKED_WIDTH);
        self.access.begin();
        let weak = cx.weak_entity();
        let root = column()
            .on_children_prepainted(move |_, w, cx| {
                let _ = weak.update(cx, |this, cx| this.publish_access(w, cx));
            })
            .size_full()
            .bg(rgb(colors().canvas))
            .text_size(px(13.))
            .line_height(px(18.))
            .font(crate::settings::current_app_font(cx))
            .text_color(rgb(colors().text))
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
                    let scrolling = this.scroll_drag.take().is_some();
                    if this.table.drag.take().is_some() || scrolling {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    let scrolling = this.scroll_drag.take().is_some();
                    if this.table.drag.take().is_some() || scrolling {
                        cx.notify();
                    }
                }),
            )
            .on_key_down(cx.listener(Self::key_down))
            // Activate on release so the same key cannot click the restored trigger.
            .capture_key_up(cx.listener(|this, event: &gpui::KeyUpEvent, w, cx| {
                if let Some(menu) = &this.table.menu
                    && matches!(event.keystroke.key.as_str(), "enter" | "space")
                    && !event.keystroke.modifiers.modified()
                {
                    this.command(menu.entries[menu.index].1, w, cx);
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(|this, _: &RenameCommit, w, cx| {
                this.commit_input(w, cx);
                cx.stop_propagation()
            }));
        if let Some((start, _)) = &self.transition {
            if self.motion()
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
            .filter(|&i| {
                !self.form.disabled[i]
                    && self.form.summary(i).is_some()
                    && !self
                        .issue
                        .as_ref()
                        .is_some_and(|e| SECTION_FIELDS[i].contains(&e.field))
            })
            .count();
        let rules = column()
            .gap(px(6.))
            .children(CARD_ORDER.into_iter().map(|i| self.section(i, w, cx)))
            .id("power-rename-rules")
            .track_focus(&self.editor_focus)
            .debug_selector(|| "power-rename-rules".into())
            .track_scroll(&self.body)
            .overflow_y_scroll()
            .min_h(px(0.))
            .flex_1()
            .px(px(16.))
            .pb(px(12.));
        if let Some(expanding) = self.reveal_field.take() {
            let stops = self.tab_stops.clone();
            let body = self.body.clone();
            w.on_next_frame(move |w, _| {
                stops.reveal(w, &body, expanding);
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
            .child(self.scroll_pane(Pane::Rules, rules, cx));
        let options = self.options(cx);
        let list = self
            .preview_list(w, cx)
            .flex_1()
            .py(px(if short { 4. } else { 10. }));
        let cancel = self
            .control("power-cancel", false, cx, |this, w, cx| this.close(w, cx))
            .justify_center()
            .min_w(px(84.))
            .h(px(32.))
            .bg(rgb(colors().surface))
            .border_color(rgb(colors().border))
            .child("Cancel");
        let rename = if ready {
            self.control("power-apply", false, cx, Self::submit)
                .bg(rgb(colors().primary))
        } else {
            div()
                .id("power-apply-disabled")
                .flex()
                .items_center()
                .bg(rgb(if colors().contrast {
                    colors().surface
                } else {
                    colors().disabled
                }))
                .rounded(px(4.))
        };
        let path = if self.multiple_folders {
            "Multiple folders".into()
        } else {
            folder_address(&self.items[0].entry.path, cx)
        };
        let label = middle_ellipsized_text(
            &path,
            f32::from(w.viewport_size().width) - 265.,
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
            .border_color(rgb(colors().border))
            .bg(rgb(colors().surface))
            .child(glyph("\u{E72C}"))
            .child("Reset all")
            .tooltip(explorer_tooltip("Reset rules and manual edits"));
        let mut header = line()
            .flex_none()
            .px(px(16.))
            .py(px(8.))
            .bg(rgb(colors().surface))
            .border_b_1()
            .border_color(rgb(colors().border))
            .child(glyph("\u{E8B7}").text_color(rgb(colors().muted)));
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
                .bg(rgb(colors().border))
                .flex_none()
                .into_any_element()
        } else {
            self.divider(Divider::Sidebar, cx).into_any_element()
        };
        let mut footer = line()
            .flex_none()
            .px(px(16.))
            .py(px(10.))
            .bg(rgb(colors().footer))
            .border_t_1()
            .border_color(rgb(colors().border));
        let hidden = self
            .last_change_count
            .saturating_sub(self.table.visible_changed);
        footer = if let Some(e) = &self.error {
            let error = self.issue.as_ref().is_none_or(|i| !i.incomplete);
            let message = if self.issue.is_some() && !self.previous_rows.is_empty() {
                format!("{e} · Showing previous preview")
            } else {
                e.clone()
            };
            let text = caption(message.clone())
                .min_w(px(0.))
                .truncate()
                .when(error, |d| d.text_color(rgb(colors().error)));
            if self.issue.is_some() {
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
            }
        } else if self.table.filter_job.is_some() {
            footer.child(caption("Filtering preview…").flex_1())
        } else if self.table.checked_count == 0 {
            footer.child(
                self.control("summary-excluded", false, cx, |this, w, cx| {
                    this.clear_search(cx);
                    this.set_filter(Filter::All, cx);
                    this.table.focus.focus(w);
                })
                .flex_1()
                .min_w(px(0.))
                .h(px(30.))
                .child(
                    caption("Include at least one item · Show all")
                        .truncate()
                        .text_color(rgb(colors().accent)),
                ),
            )
        } else if self
            .preview
            .as_ref()
            .is_some_and(|p| p.changes.is_empty() && p.errors == 0 && !p.has_empty_names)
            && active > 0
            && self.overrides.is_empty()
        {
            footer.child(
                caption("No names would change. Check your rules or scope.")
                    .flex_1()
                    .truncate(),
            )
        } else if self.preview.is_none()
            && (self.preview_progress.is_some() || self.previous_rows.is_empty())
        {
            footer.child(caption(self.loading_message()).flex_1().truncate())
        } else if hidden > 0 && (ready || self.preview.is_none()) {
            let message = format!(
                "{hidden} {} hidden by filters · Show all",
                if hidden == 1 { "change" } else { "changes" }
            );
            footer.child(
                self.control("show-all", false, cx, |this, w, cx| {
                    this.clear_search(cx);
                    this.set_filter(Filter::All, cx);
                    this.table.focus.focus(w);
                })
                .flex_1()
                .min_w(px(0.))
                .h(px(30.))
                .child(
                    caption(message.clone())
                        .truncate()
                        .text_color(rgb(colors().accent)),
                )
                .tooltip(explorer_tooltip(message)),
            )
        } else {
            footer.child(self.summary_links(w, cx))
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
                    "Preview automatic suffixes that follow the rules · F8 moves between conflicts",
                )),
            );
        }
        let action = if ready
            && self.failure.is_some()
            && self
                .retry_plan
                .as_ref()
                .is_some_and(|prior| self.preview.as_ref().is_some_and(|p| p.changes == *prior))
        {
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
                .text_color(rgb(if !ready && colors().contrast {
                    colors().muted
                } else {
                    colors().on_primary
                }))
                .child(action)
                .tooltip(explorer_tooltip(if cfg!(target_os = "macos") {
                    "Rename included items · ⌘+Enter"
                } else {
                    "Rename included items · Ctrl+Enter"
                })),
        );
        let mut root = root
            .child(
                header
                    .child(self.history_button(false, cx))
                    .child(self.history_button(true, cx))
                    .child(reset),
            )
            .child(options)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .when(stacked, |d| d.flex_col())
                    .child(editor)
                    .child(divider)
                    .child(list),
            );
        if let Some(operation) = self.operation.clone() {
            return root
                .child(footer)
                .child(self.progress_overlay(&operation, cx));
        }
        if let Some(report) = self.failure.clone() {
            root = root.child(self.failure_panel(report, cx));
        }
        let overlay = self.overlay(w, cx);
        root.child(footer)
            .children(overlay)
            .when(self.access.help, |d| {
                d.child(
                    group()
                        .absolute()
                        .bottom(px(4.))
                        .left(px(12.))
                        .right(px(12.))
                        .px(px(12.))
                        .py(px(8.))
                        .shadow_md()
                        .debug_selector(|| "keyboard-help".into())
                        .child(
                            caption(format!("{} · F1 to close", self.access.help_text(w)))
                                .text_color(rgb(colors().text)),
                        ),
                )
            })
    }
}

#[cfg(test)]
mod contrast_tests {
    use super::*;

    #[test]
    fn summaries_ignore_dormant_modifiers_and_describe_effective_rules() {
        let mut f = Form {
            text: FIELDS
                .iter()
                .map(|&(id, val, _)| (id, val.into()))
                .collect(),
            ..Default::default()
        };
        f.removal.reverse = true;
        f.removal.include = true;
        f.text.insert("first", "0".into());
        assert_eq!(f.summary(3), None);
        f.removal.digits = true;
        assert_eq!(f.summary(3).as_deref(), Some("Digits"));
        f.case = Case::Constant;
        assert_eq!(f.summary(2).as_deref(), Some("CONSTANT_CASE"));
        f.cleanup.trim = true;
        assert_eq!(f.summary(7).as_deref(), Some("Trim"));
        f.date = Placement::Suffix;
        f.format = FORMATS.len() - 1;
        f.text.insert("custom_format", "%Y-%m".into());
        assert!(f.summary(5).unwrap().contains("%Y-%m"));
    }

    fn luminance(rgb: u32) -> f64 {
        let channel = |n: u32| {
            let c = (n & 255) as f64 / 255.;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(rgb >> 16) + 0.7152 * channel(rgb >> 8) + 0.0722 * channel(rgb)
    }

    #[test]
    fn explorer_dialog_text_progress_and_focus_remain_legible() {
        // Normal Explorer palette. High contrast follows system colors.
        for (ink, surface) in [
            (colors().text, colors().surface),
            (colors().muted, colors().surface),
            (colors().muted, colors().canvas),
            (colors().accent, colors().surface),
            (colors().error, colors().problem),
            (colors().text, colors().info),
            (colors().text, colors().selected),
        ] {
            let contrast = (luminance(surface) + 0.05) / (luminance(ink) + 0.05);
            assert!(contrast >= 4.5, "{ink:x} on {surface:x} yields {contrast}");
        }
    }
}
