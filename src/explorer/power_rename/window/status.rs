use super::*;
use crate::explorer::power_rename::progress::{Operation, Stage};

fn duration(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

impl PowerRename {
    pub(super) fn progress_overlay(
        &mut self,
        operation: &Operation,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = operation.snapshot();
        // Keep both panes painted. The shield covers their hit targets from
        // the moment a batch starts, even before the delayed progress bar.
        let shield = column().absolute().inset_0().occlude().justify_end();
        if state.started.elapsed() < Duration::from_millis(200) || state.stage == Stage::Finished {
            return shield;
        }
        let restoring = state.stage == Stage::Restoring;
        let stopping = operation.cancelled() && !restoring;
        let title = match state.stage {
            Stage::Restoring => "Restoring original names",
            _ if stopping => "Cancelling…",
            Stage::Checking if state.name.is_empty() => "Checking folders",
            Stage::Checking => "Checking files",
            Stage::Preparing => "Preparing changes",
            _ => "Renaming",
        };
        let fraction = state.done as f32 / state.total.max(1) as f32;
        let units = match state.stage {
            Stage::Preparing => "temporary moves",
            Stage::Restoring => "reverse moves",
            _ => "items",
        };
        let mut status = if stopping {
            "Waiting for the current request, then restoring any moves.".into()
        } else if state.stage == Stage::Checking && state.name.is_empty() {
            "Checking the current folder contents for conflicts…".into()
        } else {
            format!(
                "{} of {} {units}  ·  {} remaining",
                state.done,
                state.total,
                state.total.saturating_sub(state.done)
            )
        };
        let elapsed = state.started.elapsed().as_secs();
        if elapsed >= 2 {
            status.push_str(&format!("  ·  {} elapsed", duration(elapsed)));
            let seconds = state.stage_started.elapsed().as_secs_f64();
            if !stopping && state.stage != Stage::Preparing && state.done >= 3 && seconds >= 2. {
                let remaining = seconds * (state.total - state.done) as f64 / state.done as f64;
                if remaining >= 1. {
                    status.push_str(&format!(
                        "  ·  ~{} left",
                        duration(remaining.round() as u64)
                    ));
                }
            }
        }
        let track = div()
            .w_full()
            .h(px(4.))
            .rounded(px(2.))
            .bg(rgb(colors().border))
            .child(
                div()
                    .h_full()
                    .rounded(px(2.))
                    .w(gpui::relative(fraction))
                    .bg(rgb(colors().primary)),
            );
        let name = state.name;
        shield.child(
            line()
                .debug_selector(|| "rename-progress".into())
                .bg(rgb(colors().surface))
                .border_t_1()
                .border_color(rgb(colors().border))
                .px(px(16.))
                .py(px(10.))
                .gap(px(16.))
                .child(
                    column()
                        .flex_1()
                        .gap(px(5.))
                        .child(
                            line().child(heading(title).flex_none()).child(
                                caption(name.clone())
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .id("operation-name")
                                    .tooltip(explorer_tooltip(name)),
                            ),
                        )
                        .child(track)
                        .child(caption(status).w_full().truncate())
                        .when(state.stage == Stage::Preparing && !stopping, |d| {
                            d.child(
                                caption("Temporary names keep swaps and case changes safe.")
                                    .id("temporary-moves")
                                    .debug_selector(|| "temporary-moves".into())
                                    .truncate(),
                            )
                        }),
                )
                .when(!restoring && !stopping, |d| {
                    d.child(
                        self.control("cancel-operation", false, cx, |this, _, cx| {
                            if let Some(op) = &this.operation {
                                op.cancel();
                                cx.notify();
                            }
                        })
                        .h(px(32.))
                        .min_w(px(98.))
                        .justify_center()
                        .border_color(rgb(colors().border))
                        .child("Cancel")
                        .tooltip(explorer_tooltip(
                            "Stop after the current step and restore original names (Esc)",
                        )),
                    )
                }),
        )
    }

    pub(super) fn failure_panel(&mut self, report: batch::Report, cx: &mut Context<Self>) -> Div {
        let partial = self.partial_failure;
        let neutral = report.cancelled && !partial;
        let rows = report.details;
        let copy = rows.clone();
        let hint = if partial {
            "Check unresolved paths. Use Undo in Explorer to restore remaining names."
        } else if neutral {
            "Review the refreshed preview before renaming again."
        } else {
            &report.message
        };
        let mut panel = column()
            .flex_none()
            .px(px(16.))
            .py(px(6.))
            .gap(px(4.))
            .bg(rgb(if neutral {
                colors().info
            } else {
                colors().problem
            }))
            .child(
                line()
                    .child(
                        column()
                            .flex_1()
                            .child(
                                caption(report.summary.clone())
                                    .w_full()
                                    .truncate()
                                    .text_color(rgb(if neutral {
                                        colors().text
                                    } else {
                                        colors().error
                                    })),
                            )
                            .child(
                                caption(hint.to_owned())
                                    .w_full()
                                    .truncate()
                                    .id("failure-message")
                                    .tooltip(explorer_tooltip(format!(
                                        "{}\n{hint}",
                                        report.summary
                                    ))),
                            ),
                    )
                    .child(
                        self.control("view-report", false, cx, |this, _, _| {
                            this.show_report = !this.show_report
                        })
                        .h(px(28.))
                        .px(px(6.))
                        .child(if self.show_report {
                            "Hide details"
                        } else {
                            "Details"
                        }),
                    )
                    .child(
                        self.control("copy-error", false, cx, move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy.join("\n")))
                        })
                        .h(px(28.))
                        .px(px(6.))
                        .child("Copy details"),
                    )
                    .when(!partial, |d| {
                        d.child(
                            self.control("refresh-preview", false, cx, |this, _, cx| {
                                this.refresh_preview(cx)
                            })
                            .size(px(28.))
                            .justify_center()
                            .child(glyph("\u{E72C}"))
                            .tooltip(explorer_tooltip("Refresh preview (F5)")),
                        )
                        .child(
                            self.control("dismiss", false, cx, |this, w, _| {
                                this.failure = None;
                                this.show_report = false;
                                this.table.focus.focus(w);
                            })
                            .size(px(28.))
                            .justify_center()
                            .child(glyph("\u{E711}"))
                            .tooltip(explorer_tooltip("Dismiss report")),
                        )
                    }),
            );
        if self.show_report {
            panel = panel.child(
                uniform_list(
                    "rename-report",
                    rows.len(),
                    cx.processor(move |_, range: std::ops::Range<usize>, _, _| {
                        range
                            .map(|i| {
                                caption(rows[i].clone())
                                    .h(px(20.))
                                    .w_full()
                                    .truncate()
                                    .id(("report-line", i))
                                    .tooltip(explorer_tooltip(rows[i].clone()))
                            })
                            .collect()
                    }),
                )
                .h(px(88.))
                .w_full(),
            );
        }
        panel
    }
}

impl PowerRename {
    pub(super) fn summary_links(&mut self, w: &Window, cx: &mut Context<Self>) -> Div {
        use Filter::*;
        let totals = self.table.totals;
        let issues = totals[Issues as usize] > 0;
        let small = w.viewport_size().width < px(800.);
        let mut row = line().gap(px(2.)).flex_1().overflow_hidden();
        for (id, filter, label) in [
            ("power-message", Issues, "issues"),
            ("summary-empty", Empty, "empty"),
            ("summary-changed", Changed, "changed"),
            ("summary-unchanged", Unchanged, "unchanged"),
            ("summary-excluded", Excluded, "excluded"),
            ("summary-edited", Edited, "manual"),
            ("summary-auto", Automatic, "auto"),
        ] {
            let n = totals[filter as usize];
            if (n == 0
                && (issues || small || matches!(filter, Issues | Empty | Edited | Automatic)))
                || (small && issues && !matches!(filter, Issues | Empty))
            {
                continue;
            }
            let label = if filter == Issues && n == 1 {
                "issue"
            } else {
                label
            };
            let active = self.table.filter == filter && self.table.query.is_empty();
            let tip = if active {
                "Show all items".to_string()
            } else if filter == Empty {
                "Show empty names · Add text or exclude these items".to_string()
            } else {
                format!("Show {} ({n})", filter.label().to_lowercase())
            };
            row = row.child(
                self.control(id, active, cx, move |this, w, cx| {
                    this.clear_search(cx);
                    this.set_filter(if active { All } else { filter }, cx);
                    this.table.focus.focus(w);
                })
                .h(px(30.))
                .min_w(px(0.))
                .px(px(4.))
                .when(active, |d| d.bg(rgb(colors().selected)))
                .child(caption(format!("{n} {label}")).truncate().text_color(rgb(
                    if issues && matches!(filter, Issues | Empty) {
                        colors().error
                    } else if active {
                        colors().accent
                    } else {
                        colors().text
                    },
                )))
                .tooltip(explorer_tooltip(tip)),
            );
        }
        row
    }
}
