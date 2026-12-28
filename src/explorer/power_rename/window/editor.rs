use super::*;

pub(super) const CASES: &[(&str, &str, Case)] = &[
    ("same", "Original", Case::Same),
    ("lower", "lowercase", Case::Lower),
    ("upper", "UPPERCASE", Case::Upper),
    ("title", "Title Case", Case::Title),
    ("sentence", "Sentence case", Case::Sentence),
    ("snake", "snake_case", Case::Snake),
    ("camel", "camelCase", Case::Camel),
    ("pascal", "PascalCase", Case::Pascal),
    ("kebab", "kebab-case", Case::Kebab),
    ("constant", "CONSTANT_CASE", Case::Constant),
    ("dot", "dot.case", Case::Dot),
    ("invert", "iNVERT", Case::Invert),
];

pub(super) const DELIMITERS: usize = 8;
const WHITESPACE: usize = 9;
pub(super) const RESTART: usize = 10;
const NUMBER_OPTIONS: usize = 11;

pub(in crate::explorer::power_rename) fn pattern_runs(
    text: &str,
    base: gpui::TextRun,
) -> Vec<gpui::TextRun> {
    let mut escaped = false;
    let mut class = false;
    let mut runs: Vec<gpui::TextRun> = Vec::new();
    for c in text.chars() {
        let color = if escaped {
            escaped = false;
            rgb(colors().escape).into()
        } else if c == '\\' {
            escaped = true;
            rgb(colors().escape).into()
        } else if c == '[' || class {
            class = c != ']';
            rgb(colors().operator).into()
        } else if "(){}|".contains(c) {
            rgb(colors().capture).into()
        } else if "^$*+?.".contains(c) {
            rgb(colors().accent).into()
        } else {
            base.color
        };
        if let Some(last) = runs.last_mut().filter(|r| r.color == color) {
            last.len += c.len_utf8();
        } else {
            runs.push(gpui::TextRun {
                len: c.len_utf8(),
                color,
                ..base.clone()
            });
        }
    }
    runs
}

pub(in crate::explorer::power_rename) fn token_runs(
    text: &str,
    base: gpui::TextRun,
) -> Vec<gpui::TextRun> {
    let mut runs = Vec::new();
    let mut end = 0;
    for (span, known) in tokens::spans(text) {
        if span.start > end {
            runs.push(gpui::TextRun {
                len: span.start - end,
                ..base.clone()
            });
        }
        runs.push(gpui::TextRun {
            len: span.len(),
            color: rgb(if known {
                colors().accent
            } else {
                colors().warning_text
            })
            .into(),
            ..base.clone()
        });
        end = span.end;
    }
    if end < text.len() {
        runs.push(gpui::TextRun {
            len: text.len() - end,
            ..base
        });
    }
    runs
}

fn example(id: &'static str, text: String) -> Stateful<Div> {
    caption(text.clone())
        .id(id)
        .debug_selector(move || id.to_owned())
        .w_full()
        .flex_none()
        .when(text.chars().count() > 32, |d| d.truncate())
        .text_color(rgb(colors().accent))
        .tooltip(explorer_tooltip(text))
}

impl PowerRename {
    pub(super) fn history_button(&mut self, redo: bool, cx: &mut Context<Self>) -> AnyElement {
        let icon = glyph(if redo { "\u{E7A6}" } else { "\u{E7A7}" });
        let id = if redo { "redo-rule" } else { "undo-rule" };
        self.controls
            .entry(id)
            .or_insert_with(|| cx.focus_handle().tab_stop(true));
        if !self.history.can_restore(redo) {
            return line()
                .size(px(30.))
                .justify_center()
                .text_color(rgb(colors().disabled))
                .child(icon)
                .into_any_element();
        }
        self.control(id, false, cx, move |this, w, cx| {
            this.controls[id].focus(w);
            this.restore(redo, w, cx)
        })
        .size(px(30.))
        .justify_center()
        .child(icon)
        .tooltip(explorer_tooltip(if redo {
            "Redo rule edit"
        } else {
            "Undo rule edit"
        }))
        .into_any_element()
    }

    fn flag(
        &mut self,
        id: &'static str,
        label: &'static str,
        get: fn(&mut Form) -> &mut bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let on = *get(&mut self.form);
        self.access.describe(id, label, State::Check(Some(on)));
        self.control(id, false, cx, move |this, _, cx| {
            *get(&mut this.form) = !on;
            this.update_preview(cx);
        })
        .gap(px(7.))
        .h(px(26.))
        .px(px(3.))
        .child(check(on))
        .child(label)
    }

    fn more(&mut self, i: usize, label: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        let open = self.extras[i];
        self.access.describe(label, label, State::Expand(open));
        self.control(label, false, cx, move |this, w, _| {
            this.extras[i] = !open;
            this.controls[label].focus(w);
            this.reveal_field = Some(!open);
        })
        .h(px(26.))
        .gap(px(6.))
        .px(px(3.))
        .text_color(rgb(colors().accent))
        .child(glyph(if open { "\u{E70D}" } else { "\u{E76C}" }).text_size(px(10.)))
        .child(label)
    }

    pub(super) fn rule_fields(
        &mut self,
        i: usize,
        panel: Div,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        match i {
            0 | 1 => self.replace_fields(i, panel, w, cx),
            2 => {
                let mut panel = panel.child(self.choices(CASES, |f| &mut f.case, cx));
                if matches!(self.form.case, Case::Title | Case::Sentence) {
                    panel = panel.child(self.flag(
                        "acronyms",
                        "Preserve uppercase acronyms",
                        |f| &mut f.acronyms,
                        cx,
                    ));
                }
                panel.when_some(self.feedback().case.clone(), |d, s| {
                    d.child(example("case-example", s))
                })
            }
            3 => self.remove_fields(panel, w, cx),
            4 => self.add_fields(panel, w, cx),
            5 => self.date_fields(panel, w, cx),
            6 => self.number_fields(panel, w, cx),
            _ => panel
                .gap(px(4.))
                .child(self.flag(
                    "clean-trim",
                    "Trim surrounding whitespace",
                    |f| &mut f.cleanup.trim,
                    cx,
                ))
                .child(self.flag(
                    "clean-collapse",
                    "Collapse whitespace",
                    |f| &mut f.cleanup.collapse,
                    cx,
                ))
                .child(self.flag(
                    "clean-underscores",
                    "Replace underscores with spaces",
                    |f| &mut f.cleanup.underscores,
                    cx,
                ))
                .child(self.flag(
                    "clean-hyphens",
                    "Replace hyphens with spaces",
                    |f| &mut f.cleanup.hyphens,
                    cx,
                ))
                .child(self.flag(
                    "clean-separators",
                    "Collapse repeated . _ - separators",
                    |f| &mut f.cleanup.separators,
                    cx,
                ))
                .child(self.flag(
                    "clean-brackets",
                    "Remove bracketed text ( ) [ ] { }",
                    |f| &mut f.cleanup.brackets,
                    cx,
                ))
                .child(self.flag(
                    "clean-zeroes",
                    "Strip leading zeroes in numbers",
                    |f| &mut f.cleanup.zeroes,
                    cx,
                ))
                .child(self.flag(
                    "clean-unicode",
                    "Normalize Unicode (NFC)",
                    |f| &mut f.cleanup.normalize,
                    cx,
                )),
        }
    }

    fn replace_fields(&mut self, i: usize, panel: Div, w: &Window, cx: &mut Context<Self>) -> Div {
        let regex = i == 0;
        let (find, with) = if regex {
            ("pattern", "replacement")
        } else {
            ("find", "with")
        };
        let mut panel = panel
            .child(self.field(find, if regex { "Match" } else { "Replace" }, w, cx))
            .child(if regex {
                self.field(with, "Replace", w, cx)
            } else {
                // Keep the two inputs adjacent in the tab order.
                column()
                    .relative()
                    .child(self.field(with, "With", w, cx))
                    .child(
                        self.more(i, "Match options", cx)
                            .absolute()
                            .right(px(0.))
                            .top(px(-3.))
                            .h(px(22.)),
                    )
            });
        if self.form.text[find].is_empty()
            && !self.form.text[with].is_empty()
            && !self.form.disabled[i]
        {
            panel = panel.child(caption(if regex {
                "Enter a pattern to apply this replacement."
            } else {
                "Enter text to replace."
            }));
        }
        if !self.form.text[find].is_empty() && !self.form.disabled[i] && self.issue.is_none() {
            let info = if regex {
                &self.feedback().regex
            } else {
                &self.feedback().literal
            };
            if info.count == 0 && self.preview.is_some() {
                panel = panel.child(
                    caption("No matches in the included names.")
                        .debug_selector(|| "no-matches".into()),
                );
            } else {
                panel = panel.child(caption(format!(
                    "{} {} across {} {}",
                    info.count,
                    if info.count == 1 { "match" } else { "matches" },
                    info.files,
                    if info.files == 1 { "item" } else { "items" }
                )));
            }
            if let Some(s) = &info.example {
                panel = panel.child(example(
                    if regex {
                        "regex-example"
                    } else {
                        "literal-example"
                    },
                    s.clone(),
                ));
            }
            if let Some(warning) = &info.warning {
                panel =
                    panel.child(caption(warning.clone()).text_color(rgb(colors().warning_text)));
            }
            let captures = info.captures.clone();
            if regex
                && self.feedback().regex_empty > 0
                && self.feedback().regex_empty == self.table.checked_count
            {
                let warning = "Regex clears every name in this scope. Add text or another rule to rebuild them.";
                panel = panel.child(caption(warning).text_color(rgb(colors().warning_text)));
            }
            if !captures.is_empty() {
                const IDS: [&str; 12] = [
                    "capture-1",
                    "capture-2",
                    "capture-3",
                    "capture-4",
                    "capture-5",
                    "capture-6",
                    "capture-7",
                    "capture-8",
                    "capture-9",
                    "capture-10",
                    "capture-11",
                    "capture-12",
                ];
                let mut chips = line().flex_wrap().gap(px(4.));
                for (id, (reference, value)) in IDS.into_iter().zip(captures) {
                    let caption = format!("${reference} = {value}");
                    let replacement = format!("${{{reference}}}");
                    let tip = format!("Insert {replacement} into Replace");
                    self.access
                        .describe(id, format!("{caption}. {tip}"), State::Button);
                    chips = chips.child(
                        self.control(id, false, cx, move |this, w, cx| {
                            this.insert_text("replacement", &replacement, w, cx)
                        })
                        .h(px(26.))
                        .px(px(6.))
                        .border_color(rgb(colors().border))
                        .max_w_full()
                        .child(div().truncate().child(caption))
                        .tooltip(explorer_tooltip(tip)),
                    );
                }
                panel = panel.child(chips);
            }
        }
        if regex {
            panel = panel.child(
                line()
                    .justify_between()
                    .child(self.more(i, "Regex help", cx))
                    .child(
                        self.control("clear-pattern", false, cx, |this, _, cx| {
                            this.form.reset(0);
                            this.sync_inputs(cx);
                        })
                        .px(px(6.))
                        .h(px(26.))
                        .child("Clear"),
                    ),
            );
            if self.extras[i] {
                panel = panel
                    .child(caption(r"^ start   $ end   \d digit   \s space   . any"))
                    .child(caption(r"+ one or more   * zero or more   [a-z] range"))
                    .child(caption(
                        r"Reuse (text) with $1 or (?P<tag>text) with $tag. Use $$ for a literal $.",
                    ))
                    .child(caption("Load an example"))
                    .child(
                        line().flex_wrap().gap(px(4.)).children(
                            [
                                ("regex-num", "Digits", r"(\d+)", "[$1]"),
                                ("regex-space", "Spaces", r"\s+", "_"),
                                ("regex-swap", "Swap parts", r"^([^-]+)-(.+)$", "$2-$1"),
                                ("regex-img", "Camera", r"^IMG_(?P<id>\d+)$", "Photo_$id"),
                            ]
                            .into_iter()
                            .map(|(id, label, pat, repl)| {
                                self.control(id, false, cx, move |this, _, cx| {
                                    this.form.text.insert("pattern", pat.to_owned());
                                    this.form.text.insert("replacement", repl.to_owned());
                                    this.sync_inputs(cx);
                                })
                                .border_color(rgb(colors().border))
                                .px(px(6.))
                                .h(px(26.))
                                .child(label)
                            }),
                        ),
                    );
            }
        } else if self.extras[i] {
            panel = panel
                .child(self.choices(
                    &[
                        ("anywhere", "Anywhere", Boundary::Anywhere),
                        ("word", "Whole word", Boundary::Word),
                        ("starts", "Start", Boundary::Start),
                        ("ends", "End", Boundary::End),
                    ],
                    |f| &mut f.boundary,
                    cx,
                ))
                .child(caption("Occurrences"))
                .child(self.choices(
                    &[
                        ("occ-global", "Default", Occurrence::Global),
                        ("occ-all", "All", Occurrence::All),
                        ("occ-first", "First", Occurrence::First),
                        ("occ-last", "Last", Occurrence::Last),
                        ("occ-n", "Nth", Occurrence::Nth),
                    ],
                    |f| &mut f.occurrence,
                    cx,
                ));
            if self.form.occurrence != Occurrence::Global {
                panel = panel.child(caption(
                    "This choice overrides All occurrences for Replace.",
                ));
            }
            if self.form.occurrence == Occurrence::Nth {
                panel = panel.child(self.field("nth", "Occurrence number", w, cx));
            }
        }
        panel
    }

    fn remove_fields(&mut self, panel: Div, w: &Window, cx: &mut Context<Self>) -> Div {
        let panel =
            panel.child(self.flag("remove-all", "Remove all text", |f| &mut f.removal.all, cx));
        if self.form.removal.all {
            return panel.child(caption("Use Add, Date or Numbering to build the new name."));
        }
        let mut panel = panel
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
            ))
            .child(self.flag(
                "reverse-range",
                "Count range from the end",
                |f| &mut f.removal.reverse,
                cx,
            ))
            .child(self.more(3, "Character types", cx));
        if self.extras[3] {
            panel = panel.child(
                column()
                    .gap(px(3.))
                    .child(self.flag("rm-digits", "Digits", |f| &mut f.removal.digits, cx))
                    .child(self.flag("rm-letters", "Letters", |f| &mut f.removal.letters, cx))
                    .child(self.flag(
                        "rm-punctuation",
                        "Punctuation",
                        |f| &mut f.removal.punctuation,
                        cx,
                    ))
                    .child(self.flag("rm-symbols", "Symbols", |f| &mut f.removal.symbols, cx))
                    .child(self.flag(
                        "rm-repeats",
                        "Repeated characters",
                        |f| &mut f.removal.repeated,
                        cx,
                    )),
            );
        }
        panel = panel.child(self.more(WHITESPACE, "Whitespace", cx));
        if self.extras[WHITESPACE] {
            panel = panel.child(
                column()
                    .gap(px(3.))
                    .child(self.flag("rm-spaces", "All whitespace", |f| &mut f.removal.spaces, cx))
                    .child(self.flag(
                        "rm-start",
                        "Leading whitespace",
                        |f| &mut f.removal.trim_start,
                        cx,
                    ))
                    .child(self.flag(
                        "rm-end",
                        "Trailing whitespace",
                        |f| &mut f.removal.trim_end,
                        cx,
                    )),
            );
        }
        panel = panel.child(self.more(DELIMITERS, "Delimiters", cx));
        if !self.extras[DELIMITERS] {
            return panel;
        }
        panel = panel.child(self.choices(
            &[
                ("cut-none", "Off", Cut::Off),
                ("cut-before", "Before", Cut::Before),
                ("cut-after", "After", Cut::After),
                ("cut-between", "Between", Cut::Between),
            ],
            |f| &mut f.removal.cut,
            cx,
        ));
        if self.form.removal.cut != Cut::Off {
            panel = panel
                .child(
                    line()
                        .child(self.field("left", "First delimiter", w, cx))
                        .when(self.form.removal.cut == Cut::Between, |d| {
                            d.child(self.field("right", "End delimiter", w, cx))
                        }),
                )
                .child(self.flag(
                    "cut-include",
                    "Include delimiters",
                    |f| &mut f.removal.include,
                    cx,
                ));
        }
        panel
    }

    fn insert_text(
        &mut self,
        id: &'static str,
        text: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.inputs[id].update(cx, |input, cx| {
            input.insert_at_selection(text);
            input.focus_handle(cx).focus(w);
            cx.notify();
        });
        self.reveal_field = Some(false);
    }

    fn add_fields(&mut self, panel: Div, w: &Window, cx: &mut Context<Self>) -> Div {
        if let Some(id) = ["prefix", "insert", "suffix"]
            .into_iter()
            .find(|id| self.inputs[id].read(cx).focus_handle(cx).is_focused(w))
        {
            self.token_target = id;
        }
        let anchor = self.form.anchor;
        let panel = panel
            .child(self.field("prefix", "Prefix", w, cx))
            .child(line().child(self.field("insert", "Insert", w, cx)).child(
                if matches!(anchor, Anchor::Before | Anchor::After) {
                    self.field("marker", "Match text", w, cx)
                } else {
                    self.field(
                        "at",
                        if anchor == Anchor::End {
                            "From end"
                        } else {
                            "At position"
                        },
                        w,
                        cx,
                    )
                },
            ))
            .child(self.field("suffix", "Suffix", w, cx))
            .child(self.choices(
                &[
                    ("at-start", "Position", Anchor::Position),
                    ("at-end", "From end", Anchor::End),
                    ("insert-before", "Before", Anchor::Before),
                    ("insert-after", "After", Anchor::After),
                ],
                |f| &mut f.anchor,
                cx,
            ))
            .child(caption(match anchor {
                Anchor::Position => "Position 1 inserts before the first character.",
                Anchor::End => "Position 1 inserts after the last character.",
                _ => "Insert by the first exact match. Skip if missing.",
            }))
            .child(self.more(4, "Insert a token", cx));
        let mut panel = panel;
        if !self.form.disabled[4] {
            if let Some(s) = &self.feedback().add {
                panel = panel.child(example("add-example", s.clone()));
            }
            for id in ["prefix", "insert", "suffix"] {
                let text = &self.form.text[id];
                if let Some((range, _)) = tokens::spans(text).into_iter().find(|(_, known)| !*known)
                {
                    panel = panel.child(
                        caption(format!(
                            "Unknown token “{}” will be kept as text.",
                            &text[range]
                        ))
                        .text_color(rgb(colors().warning_text)),
                    );
                }
            }
        }
        if !self.extras[4] {
            return panel;
        }
        let mut targets = line();
        for (id, key, label) in [
            ("target-prefix", "prefix", "Prefix"),
            ("target-insert", "insert", "Insert"),
            ("target-suffix", "suffix", "Suffix"),
        ] {
            let active = self.token_target == key;
            self.access
                .describe(id, format!("Insert into {label}"), State::Choice(active));
            targets = targets.child(
                self.control(id, active, cx, move |this, w, _| {
                    this.controls[id].focus(w);
                    this.token_target = key;
                })
                .gap(px(5.))
                .child(check(active))
                .child(label),
            );
        }
        let mut buttons = line().flex_wrap().gap(px(4.));
        for (key, hint) in tokens::CHOICES {
            self.access.describe(key, hint, State::Button);
            buttons = buttons.child(
                self.control(key, false, cx, move |this, w, cx| {
                    this.insert_text(this.token_target, key, w, cx);
                })
                .tooltip(explorer_tooltip(hint))
                .border_color(rgb(colors().border))
                .px(px(6.))
                .h(px(26.))
                .child(key),
            );
        }
        panel.child(targets).child(buttons).child(caption(
            "Name and extension use the original file. Index follows numbering order. F5 refreshes dates. Type {{ for a literal opening brace.",
        ))
    }

    fn date_fields(&mut self, panel: Div, w: &Window, cx: &mut Context<Self>) -> Div {
        let mut panel = panel.child(self.choices(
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
        panel = panel.child(self.flag("fixed", "Use a specific date", |f| &mut f.fixed, cx));
        if self.form.fixed {
            panel = panel.child(self.field("fixed_date", "Date and optional time", w, cx));
        } else {
            panel = panel.child(caption("Date source")).child(self.choices(
                &[
                    ("now", "Current", DateSource::Now),
                    ("created", "Created", DateSource::Created),
                    ("modified", "Modified", DateSource::Modified),
                    ("taken", "Taken (EXIF)", DateSource::Taken),
                ],
                |f| &mut f.source,
                cx,
            ));
            if self.form.source != DateSource::Now {
                let mut options = vec![
                    ("date-error", "Report issue", Fallback::Error),
                    ("date-skip", "Skip item", Fallback::Skip),
                ];
                for (id, label, src) in [
                    ("alt-mod", "Modified", DateSource::Modified),
                    ("alt-created", "Created", DateSource::Created),
                    ("alt-taken", "Taken", DateSource::Taken),
                    ("alt-now", "Current", DateSource::Now),
                ] {
                    if src != self.form.source {
                        options.push((id, label, Fallback::Use(src)));
                    }
                }
                panel = panel.child(caption("If unavailable")).child(self.choices(
                    &options,
                    |f| &mut f.fallback,
                    cx,
                ));
            } else {
                panel = panel.child(
                    self.control("refresh-clock", false, cx, |this, _, cx| {
                        this.now = Local::now().naive_local();
                        this.update_preview(cx);
                    })
                    .h(px(26.))
                    .gap(px(6.))
                    .child(glyph("\u{E72C}"))
                    .child("Refresh current time"),
                );
            }
            panel =
                panel.child(self.flag("utc", "Use UTC for system timestamps", |f| &mut f.utc, cx));
        }
        if self.form.source == DateSource::Taken && !self.form.fixed {
            panel = panel.child(caption(
                "Date taken uses the camera clock, even with UTC enabled.",
            ));
        }
        let ids = [
            "iso",
            "date-compact",
            "dmy",
            "datetime",
            "year",
            "time",
            "month",
            "date-custom",
        ];
        let formats: Vec<_> = FORMATS
            .iter()
            .enumerate()
            .map(|(i, (label, _))| (ids[i], *label, i))
            .collect();
        panel = panel
            .child(caption("Format"))
            .child(self.choices(&formats, |f| &mut f.format, cx));
        if self.form.format == FORMATS.len() - 1 {
            panel = panel
                .child(self.field("custom_format", "Custom format", w, cx))
                .child(caption(
                    "YYYY, MMMM, MMM, MM, DD, HH, mm, ss or strftime such as %Y-%m-%d. Quote literal words, e.g. 'Trip' YYYY.",
                ));
        }
        panel = panel.child(
            line()
                .when(self.form.date == Placement::Insert, |d| {
                    d.child(self.field("date_at", "At position", w, cx))
                })
                .child(self.field("date_sep", "Separator", w, cx)),
        );
        if !self.form.disabled[5] {
            if let Some(date) = &self.feedback().date {
                panel = panel.child(example("date-example", date.clone()));
            }
            if self.feedback().skipped + self.feedback().fallback > 0 {
                panel = panel.child(caption(format!(
                    "{} used fallback · {} skipped",
                    self.feedback().fallback,
                    self.feedback().skipped
                )));
            }
        }
        panel
    }

    fn number_fields(&mut self, panel: Div, w: &Window, cx: &mut Context<Self>) -> Div {
        let mut panel = panel.child(self.choices(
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
        if !self.form.disabled[6] && !self.feedback().numbers.is_empty() {
            panel = panel.child(example(
                "number-example",
                self.feedback().numbers.join("   ·   "),
            ));
        }
        panel = panel
            .child(
                line()
                    .child(self.field("start", "Start", w, cx))
                    .child(self.field("step", "Increment", w, cx)),
            )
            .child(caption("Use a negative increment to count down."))
            .child(self.choices(
                &[
                    ("digits", "123", Style::Digits),
                    ("upper-letters", "ABC", Style::Letters),
                    ("lower-letters", "abc", Style::LowerLetters),
                    ("roman", "I, II, III", Style::Roman),
                ],
                |f| &mut f.sequence.style,
                cx,
            ));
        if self.form.text["step"].trim().parse::<i64>() == Ok(0) {
            panel = panel.child(
                caption("An increment of 0 repeats the starting number.")
                    .text_color(rgb(colors().warning_text)),
            );
        }
        if self.form.sequence.style == Style::Digits {
            panel = panel.child(self.flag(
                "auto-pad",
                "Automatic padding",
                |f| &mut f.sequence.auto_pad,
                cx,
            ));
        }
        let pad = self.form.sequence.style == Style::Digits && !self.form.sequence.auto_pad;
        panel = panel
            .child(
                line()
                    .when(pad, |d| d.child(self.field("pad", "Minimum digits", w, cx)))
                    .child(self.field("num_sep", "Separator", w, cx)),
            )
            .when(self.form.number == Placement::Insert, |d| {
                d.child(self.field("num_at", "At position", w, cx))
            })
            .child(self.more(6, "Numbering order", cx));
        if self.extras[6] {
            panel = panel
                .child(self.choices(
                    &[
                        ("order-original", "Explorer", Order::Explorer),
                        ("order-name", "Name", Order::Name),
                        ("order-created", "Created", Order::Created),
                        ("order-modified", "Modified", Order::Modified),
                        ("order-taken", "Taken", Order::Taken),
                        ("order-size", "Size", Order::Size),
                        ("order-manual", "Manual", Order::Manual),
                    ],
                    |f| &mut f.sequence.order,
                    cx,
                ))
                .child(self.flag(
                    "reverse-order",
                    "Reverse order",
                    |f| &mut f.sequence.reverse,
                    cx,
                ));
            if self.preview.is_some() || self.manual() {
                panel = panel.child(
                    self.control("use-preview", false, cx, |this, _, cx| {
                        this.use_preview_order(cx)
                    })
                    .h(px(28.))
                    .px(px(6.))
                    .border_color(rgb(colors().border))
                    .child("Use current preview order"),
                );
            } else {
                panel = panel.child(caption("Use current preview order").h(px(28.)).px(px(6.)));
            }
            if self.form.sequence.order == Order::Manual {
                panel = panel
                    .child(caption("Drag the grips or use Alt + Up / Down to reorder."))
                    .child(
                        self.control("restore-order", false, cx, |this, w, cx| {
                            this.form.sequence.order = Order::Explorer;
                            this.form.sequence.reverse = false;
                            this.form.sequence.manual = Arc::default();
                            this.table.sort = None;
                            this.table.grouped = false;
                            this.controls["Numbering order"].focus(w);
                            this.update_preview(cx);
                        })
                        .h(px(28.))
                        .px(px(6.))
                        .text_color(rgb(colors().accent))
                        .child("Restore Explorer order"),
                    );
            }
        }
        panel = panel.child(self.more(RESTART, "Restart numbering", cx));
        if self.extras[RESTART] {
            panel = panel.child(self.choices(
                &[
                    ("restart-none", "Never", Restart::Continuous),
                    ("restart-folder", "Per folder", Restart::Folder),
                    ("restart-extension", "Per extension", Restart::Extension),
                    ("restart-day", "Modified day", Restart::Day),
                    ("restart-char", "Character changes", Restart::Character),
                ],
                |f| &mut f.sequence.restart,
                cx,
            ));
            if self.form.sequence.restart == Restart::Character {
                panel = panel.child(self.field("break", "Character position", w, cx));
            }
        }
        panel = panel.child(self.more(NUMBER_OPTIONS, "Numbering options", cx));
        if !self.extras[NUMBER_OPTIONS] {
            return panel;
        }
        panel
            .child(self.flag(
                "number-gaps",
                "Count excluded items",
                |f| &mut f.sequence.gaps,
                cx,
            ))
            .child(self.flag(
                "number-duplicates",
                "Number only duplicate results",
                |f| &mut f.sequence.duplicates,
                cx,
            ))
    }
}
