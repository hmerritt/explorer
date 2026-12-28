use super::*;
use crate::explorer::{
    RenameCancel, RenameCommit,
    icons::nav_icon_font,
    tooltip::{explorer_tooltip, middle_ellipsized_text},
};
use gpui::{
    AnyElement, ClickEvent, Div, FontWeight, HighlightStyle, Hsla, KeyDownEvent, Stateful,
    StyledText, div, rgb, uniform_list,
};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

const TEXT: u32 = 0x1a1a1a;
const MUTED: u32 = 0x616161;
const ACCENT: u32 = 0x0067c0;
const BORDER: u32 = 0xe1e1e1;
const ERROR: u32 = 0xb32628;
const WHITE: u32 = 0xffffff;
const STACKED_WIDTH: f32 = 800.;
const SIDEBAR_WIDTH: f32 = 354.;
const LIFT_DURATION: Duration = Duration::from_millis(150);
const SECTIONS: [&str; 7] = [
    "Regex",
    "Replace",
    "Case",
    "Remove",
    "Add",
    "Date",
    "Numbering",
];

// Match graphemes, then return UTF-8 byte ranges for GPUI. Most typing changes
// only one span. A longest common subsequence keeps the text between separate
// edits (e.g. replacing every occurrence) out of the highlight.
fn changed_ranges(previous: &str, current: &str) -> Vec<Range<usize>> {
    let old: Vec<_> = previous.graphemes(true).collect();
    let new: Vec<_> = current.grapheme_indices(true).collect();
    let start = old
        .iter()
        .zip(&new)
        .take_while(|(a, (_, b))| *a == b)
        .count();
    let tail = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, (_, b))| *a == b)
        .count();
    let old = &old[start..old.len() - tail];
    let new = &new[start..new.len() - tail];
    if new.is_empty() {
        return Vec::new();
    }
    // Invalid replacement strings can be much longer than a filesystem name.
    if old.is_empty() || old.len() > 255 || new.len() > 255 {
        let (end, last) = new[new.len() - 1];
        return std::iter::once(new[0].0..end + last.len()).collect();
    }
    let stride = new.len() + 1;
    let mut lengths = vec![0u16; (old.len() + 1) * stride];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            let k = i * stride + j;
            lengths[k] = if old[i] == new[j].1 {
                1 + lengths[k + stride + 1]
            } else {
                lengths[k + stride].max(lengths[k + 1])
            };
        }
    }
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut i = 0;
    for (j, &(offset, grapheme)) in new.iter().enumerate() {
        while i < old.len()
            && old[i] != grapheme
            && lengths[i * stride + j] == lengths[(i + 1) * stride + j]
        {
            i += 1;
        }
        if i < old.len() && old[i] == grapheme {
            i += 1;
        } else if let Some(last) = ranges.last_mut().filter(|r| r.end == offset) {
            last.end += grapheme.len();
        } else {
            ranges.push(offset..offset + grapheme.len());
        }
    }
    ranges
}

fn highlighted_text(
    label: gpui::SharedString,
    ranges: Vec<Range<usize>>,
    strength: f32,
) -> StyledText {
    if ranges.is_empty() {
        return StyledText::new(label);
    }
    let style = HighlightStyle {
        background_color: Some(Hsla::from(rgb(ACCENT)).alpha(0.18 * strength)),
        ..Default::default()
    };
    StyledText::new(label).with_highlights(ranges.into_iter().map(|r| (r, style)))
}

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
                .filter(|(_, id)| !text(id).is_empty())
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
                s.bg(rgb(if id == "power-apply" {
                    0x1976c6
                } else if selected {
                    0xd6ebfc
                } else {
                    0xf3f3f3
                }))
            })
            .active(move |s| {
                s.bg(rgb(if id == "power-apply" {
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
        for &(id, label, value) in options {
            let active = *get(&mut self.form) == value;
            row = row.child(
                self.control(id, active, cx, move |this, _, cx| {
                    *get(&mut this.form) = value;
                    if !this.keyboard_focus && id.starts_with("date-") {
                        this.body.scroll_to_item(5);
                    } else if !this.keyboard_focus && id.starts_with("num-") {
                        this.body.scroll_to_item(6);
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
        self.tab_stops
            .track(column(), focus.clone())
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
                            .h(px(2.))
                            .when(!focused, |d| d.border_t_1().border_color(rgb(WHITE)))
                            .bg(rgb(if focused { ACCENT } else { 0x888888 })),
                    ),
            )
    }

    fn section(&mut self, i: usize, w: &Window, cx: &mut Context<Self>) -> Div {
        let open = self.sections[i];
        let summary = self.form.summary(i);
        let top = self
            .control(SECTIONS[i], false, cx, move |this, _, cx| {
                this.sections[i] = !this.sections[i];
                if this.sections[i] && !this.keyboard_focus {
                    this.body.scroll_to_item(i)
                }
                cx.notify();
            })
            .flex_none()
            .w_full()
            .h(px(36.))
            .px(px(11.))
            .gap(px(8.))
            .child(heading(SECTIONS[i]).flex_none())
            .child(div().flex_1())
            .when_some(summary, |d, summary| {
                let label = if open {
                    "On".to_owned()
                } else {
                    summary.clone()
                };
                d.child(
                    caption(label)
                        .min_w(px(0.))
                        .truncate()
                        .text_color(rgb(ACCENT)),
                )
                .tooltip(explorer_tooltip(summary))
            })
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
        let content = column().p(px(12.)).gap(px(8.));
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

    fn preview_row(&self, i: usize, w: &Window, cx: &Context<Self>) -> AnyElement {
        let item = &self.items[i].entry;
        let row = self.displayed_rows().get(i);
        let checked = self.checked[i];
        let error = row.and_then(|row| row.error.clone());
        let after = row.map_or(item.name.as_str(), |r| r.name.as_str());
        let changed = checked && !after.is_empty() && after != item.name;
        let before = &item.name;
        let path = folder_address(&item.path, cx);
        let tip = if let Some(e) = &error {
            format!("{path}\n{before} → {after}\n{e}")
        } else {
            format!("{path}\n{before} → {after}")
        };
        // Subtract the pane padding, border, row padding, checkbox and gaps.
        let width = f32::from(w.viewport_size().width);
        let pane = if width < STACKED_WIDTH {
            width
        } else {
            width - SIDEBAR_WIDTH - 1.
        };
        let row_width = pane - 40. - 2. - 24. - 17. - 8.;
        let cell_width = (row_width - 8.) / 2.;
        let font = crate::settings::current_app_font(cx);
        let before_label = middle_ellipsized_text(before, cell_width, &font, 13., w);
        let mut after_font = font.clone();
        if changed {
            after_font.weight = FontWeight::SEMIBOLD;
        }
        let after_label = middle_ellipsized_text(after, cell_width, &after_font, 13., w);
        let mut lift = 0.;
        let mut before_ranges = Vec::new();
        let mut after_ranges = Vec::new();
        if let Some((start, previous)) = &self.transition
            && previous[i].name != after
        {
            let elapsed = cx.background_executor().now().duration_since(*start);
            let remaining = (1. - elapsed.as_secs_f32() / LIFT_DURATION.as_secs_f32()).max(0.);
            lift = remaining * remaining;
            after_ranges = changed_ranges(&previous[i].name, &after_label);
            // A deletion has no new glyph to tint. Show the removed characters
            // in Before when it is the name from which we just removed them.
            if after_ranges.is_empty() && previous[i].name == *before {
                before_ranges = changed_ranges(after, &before_label);
            }
        }
        let has_error = error.is_some();
        column()
            .id(("power-row", i))
            .debug_selector(move || format!("power-row-{i}"))
            .w_full()
            .h(px(if self.multiple_folders { 65. } else { 48. }))
            .justify_center()
            .px(px(12.))
            .border_t_1()
            .border_color(rgb(BORDER))
            .when(has_error, |d| d.bg(rgb(0xfff3f2)))
            .hover(move |s| s.bg(rgb(if has_error { 0xffe5e3 } else { 0xe5f1fb })))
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
                            .child(highlighted_text(before_label, before_ranges, lift)),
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
                            .when(lift > 0., |d| {
                                d.relative().top(px(2. * lift)).opacity(1. - 0.27 * lift)
                            })
                            .child(highlighted_text(after_label, after_ranges, lift)),
                    ),
            )
            .when(self.multiple_folders, |d| {
                d.child(
                    caption(middle_ellipsized_text(&path, row_width, &font, 12., w))
                        .pl(px(25.))
                        .truncate(),
                )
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
            .control("power-toggle-all", false, cx, move |this, _, cx| {
                this.checked.fill(!all);
                this.update_preview(cx);
            })
            .child(checkbox((all || count == 0).then_some(all)))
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
                            .pl(px(11.))
                            .pr(px(12.))
                            .h(px(38.))
                            .flex_none()
                            .child(toggle.mr(px(-1.)))
                            .child(caption("Before").flex_1())
                            .child(caption("After").flex_1()),
                    )
                    .child(
                        uniform_list(
                            "power-rename-preview",
                            self.items.len(),
                            cx.processor(|this, range: Range<usize>, w, cx| {
                                range.map(|i| this.preview_row(i, w, cx)).collect()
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
                self.keyboard_focus = true;
                if self.editor_focus.contains_focused(w, cx) {
                    self.tab_stops.reveal(w, &self.body);
                }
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
            } else if p.has_empty_names {
                ("Add text or uncheck items with empty names.".into(), false)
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
        if let Some((start, _)) = &self.transition {
            if cx.background_executor().now().duration_since(*start) < LIFT_DURATION {
                w.request_animation_frame();
            } else {
                self.transition = None;
            }
        }
        let ready = self.ready();
        self.tab_stops.0.borrow_mut().clear();
        let editor = column()
            .gap(px(8.))
            .children((0..SECTIONS.len()).map(|i| self.section(i, w, cx)))
            .id("power-rename-rules")
            .track_focus(&self.editor_focus)
            .debug_selector(|| "power-rename-rules".into())
            .track_scroll(&self.body)
            .overflow_y_scroll()
            .min_h(px(0.))
            .p(px(20.))
            .py(px(12.))
            .flex_none()
            .when(stacked, |d| d.flex_1().w_full())
            .when(!stacked, |d| d.w(px(SIDEBAR_WIDTH)).h_full());
        let options = self.options(cx);
        let list = self
            .preview_list(cx)
            .flex_1()
            .p(px(20.))
            .when(stacked, |d| d.pt(px(10.)));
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
            f32::from(w.viewport_size().width) - 206.,
            &crate::settings::current_app_font(cx),
            12.,
            w,
        );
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
                    caption(label)
                        .id("power-folder")
                        .tooltip(explorer_tooltip(path))
                        .ml(px(6.))
                        .truncate(),
                ),
        )
        .child(options)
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

#[cfg(test)]
mod tests {
    use super::changed_ranges;

    #[test]
    fn highlights_only_new_graphemes_between_unchanged_spans() {
        let highlighted = |old: &str, new: &str| {
            changed_ranges(old, new)
                .into_iter()
                .map(|range| new[range].to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(highlighted("Trip.jpg", "Trips.jpg"), ["s"]);
        assert_eq!(highlighted("a-a.txt", "bb-bb.txt"), ["bb", "bb"]);
        assert_eq!(highlighted("img_A.jpg", "IMG_A.JPG"), ["IMG", "JPG"]);
        assert_eq!(highlighted("e👩.txt", "e\u{301}👩‍💻.txt"), ["e\u{301}👩‍💻"]);
        assert!(highlighted("IMG_001.jpg", "001.jpg").is_empty());
        assert!(highlighted("same", "same").is_empty());
        assert!(highlighted("photo.jpg", "").is_empty());
    }
}
