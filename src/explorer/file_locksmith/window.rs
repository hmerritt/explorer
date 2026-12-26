use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gpui::{
    App, ClickEvent, Context, Div, FocusHandle, FontWeight, KeyDownEvent, ScrollHandle, Stateful,
    Task, TitlebarOptions, Window, WindowBounds, WindowDecorations, WindowOptions, div, prelude::*,
    px, rgb, size,
};
use windows::Win32::{Foundation::HWND, UI::Shell::IsUserAnAdmin};

use super::{
    parameters,
    scan::{self, Identity, Results, Row},
};
use crate::{
    explorer::{
        dialog_placement::DialogPlacement,
        icons::{RUN_ELEVATED_ICON, nav_icon_font},
        tooltip::{explorer_tooltip, middle_ellipsized_text},
        windows_shell,
    },
    loaders::{LinearProgressStyle, linear_indeterminate},
    settings::current_app_font,
};

const BORDER: u32 = 0xe1e1e1;
const ACCENT: u32 = 0x0067c0;
const TEXT: u32 = 0x1a1a1a;
const MUTED: u32 = 0x616161;
const SURFACE: u32 = 0xffffff;

pub(super) fn open(paths: Vec<PathBuf>, placement: DialogPlacement, cx: &mut App) -> bool {
    let admin = unsafe { IsUserAnAdmin().as_bool() };
    let mut options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(size(px(650.), px(460.)), cx)),
        window_min_size: Some(size(px(480.), px(310.))),
        titlebar: Some(TitlebarOptions {
            title: Some(
                if admin {
                    "File Locksmith (Administrator)"
                } else {
                    "File Locksmith"
                }
                .into(),
            ),
            ..Default::default()
        }),
        window_decorations: Some(WindowDecorations::Server),
        ..Default::default()
    };
    placement.apply(&mut options);
    let result = cx.open_window(options, move |window, cx| {
        cx.new(|cx| {
            let focus = cx.focus_handle();
            focus.focus(window);
            let mut view = Locksmith {
                paths: paths.into(),
                admin,
                focus,
                results: Results::default(),
                cancel: Arc::default(),
                expanded: HashSet::new(),
                busy: None,
                error: None,
                watcher: None,
                scroll: ScrollHandle::new(),
            };
            view.reload(cx);
            view
        })
    });
    if let Err(err) = result {
        eprintln!("Cannot open File Locksmith: {err}");
        return false;
    }
    true
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Work {
    Scan,
    End(Identity),
    Elevate,
}

struct Locksmith {
    paths: Arc<[PathBuf]>,
    admin: bool,
    focus: FocusHandle,
    results: Results,
    expanded: HashSet<Identity>,
    busy: Option<Work>,
    error: Option<String>,
    cancel: Arc<AtomicBool>,
    watcher: Option<Task<()>>,
    scroll: ScrollHandle,
}

impl Drop for Locksmith {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Locksmith {
    fn reload(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.watcher = None;
        self.busy = Some(Work::Scan);
        self.error = None;
        self.results = Results::default();
        let paths = self.paths.clone();
        let cancel = self.cancel.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { scan::scan(&paths, &cancel) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.busy = None;
                match result {
                    Ok(results) => {
                        view.expanded
                            .retain(|id| results.rows.iter().any(|r| r.id == *id));
                        view.results = results;
                        view.watch_exits(cx);
                    }
                    Err(error) => {
                        view.error = Some(format!("Couldn’t check the selection. {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // Reload discovers new matches. Between scans, check only the processes
    // already shown, without keeping their handles open on the UI thread.
    fn watch_exits(&mut self, cx: &mut Context<Self>) {
        if self.results.rows.is_empty() {
            return;
        }
        self.watcher = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let Ok(ids) = this.read_with(cx, |view, _| {
                    view.results.rows.iter().map(|r| r.id).collect::<Vec<_>>()
                }) else {
                    break;
                };
                if ids.is_empty() {
                    break;
                }
                let exited = cx
                    .background_executor()
                    .spawn(async move {
                        ids.into_iter()
                            .filter(|id| !scan::running(*id))
                            .collect::<HashSet<_>>()
                    })
                    .await;
                if !exited.is_empty() {
                    let _ = this.update(cx, |view, cx| {
                        view.results.rows.retain(|r| !exited.contains(&r.id));
                        view.expanded.retain(|id| !exited.contains(id));
                        cx.notify();
                    });
                }
            }
        }));
    }

    fn end_task(&mut self, id: Identity, cx: &mut Context<Self>) {
        if self.busy.is_some() || !self.results.rows.iter().any(|r| r.id == id && r.can_end) {
            return;
        }
        self.busy = Some(Work::End(id));
        self.error = None;
        let paths = self.paths.clone();
        let cancel = self.cancel.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { scan::end_task(id, &paths, &cancel) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.busy = None;
                match result {
                    Ok(()) => {
                        view.results.rows.retain(|r| r.id != id);
                        view.expanded.remove(&id);
                    }
                    Err(message) => view.error = Some(format!("Couldn’t end task. {message}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn elevate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() || self.admin {
            return;
        }
        self.busy = Some(Work::Elevate);
        self.error = None;
        let parent = windows_shell::parent_hwnd(window).map(|h| h.0 as usize);
        let paths = self.paths.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    windows_shell::run_current_exe_elevated(
                        &parameters(&paths),
                        parent.map(|p| HWND(p as _)),
                    )
                })
                .await;
            let _ = this.update_in(cx, |view, window, cx| {
                view.busy = None;
                match result {
                    Ok(true) => window.remove_window(),
                    Ok(false) => {}
                    Err(err) => {
                        view.error = Some(format!("Couldn’t restart as administrator. {err}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn row(&self, row: &Row, width: f32, window: &Window, cx: &Context<Self>) -> Stateful<Div> {
        let id = row.id;
        let expanded = self.expanded.contains(&id);
        let count = row.files.len();
        let toggle = div()
            .id(("locksmith-details", id.pid as usize))
            .tab_index(0)
            .flex()
            .flex_1()
            .min_w(px(0.))
            .items_center()
            .gap(px(12.))
            .border_1()
            .border_color(rgb(SURFACE))
            .rounded(px(4.))
            .px(px(8.))
            .py(px(5.))
            .focus(|s| s.border_color(rgb(TEXT)))
            .hover(|s| s.bg(rgb(0xf3f3f3)))
            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                if !view.expanded.remove(&id) {
                    view.expanded.insert(id);
                }
                cx.notify();
            }))
            .child(
                div()
                    .font(nav_icon_font())
                    .text_size(px(11.))
                    .child(if expanded { "\u{E70D}" } else { "\u{E76C}" }),
            )
            .child(
                column()
                    .flex_1()
                    .gap(px(2.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(14.))
                            .truncate()
                            .child(row.name.clone()),
                    )
                    .child(secondary().child(if count == 1 {
                        "1 item".to_owned()
                    } else {
                        format!("{count} items")
                    })),
            );
        let ending = self.busy == Some(Work::End(id));
        let end = button(
            ("locksmith-end", id.pid as usize),
            false,
            self.busy.is_none() && row.can_end,
        )
        .child(if ending { "Ending…" } else { "End task" })
        .when(!row.can_end, |d| {
            d.tooltip(explorer_tooltip("This process is protected."))
        })
        .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| view.end_task(id, cx)));

        column()
            .id(("locksmith-row", id.pid as usize))
            .flex_none()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(SURFACE))
            .child(
                line()
                    .pl(px(6.))
                    .pr(px(14.))
                    .py(px(7.))
                    .child(toggle)
                    .child(end),
            )
            .when(expanded, |d| {
                let details = column()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .pl(px(40.))
                    .pr(px(14.))
                    .py(px(12.))
                    .gap(px(6.))
                    .child(field("Process ID", div().child(id.pid.to_string())))
                    .child(field(
                        "User",
                        div()
                            .truncate()
                            .child(row.user.clone().unwrap_or_else(|| "Unavailable".into())),
                    ))
                    .child(field(
                        "Paths",
                        column()
                            .flex_1()
                            .gap(px(4.))
                            .children(row.files.iter().enumerate().map(|(i, path)| {
                                path_label(
                                    ("locksmith-path", i),
                                    path.display().to_string(),
                                    width - 208.,
                                    window,
                                    cx,
                                )
                            })),
                    ));
                d.child(details)
            })
    }
}

fn column() -> Div {
    div().flex().flex_col().min_w(px(0.))
}
fn line() -> Div {
    div().flex().items_center().gap(px(8.)).min_w(px(0.))
}
fn secondary() -> Div {
    div()
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(rgb(MUTED))
}
fn field(label: &'static str, value: Div) -> Div {
    line()
        .items_start()
        .child(
            div()
                .w(px(76.))
                .flex_none()
                .text_color(rgb(MUTED))
                .child(label),
        )
        .child(value)
}

fn path_label(
    id: impl Into<gpui::ElementId>,
    text: String,
    width: f32,
    window: &Window,
    cx: &App,
) -> Stateful<Div> {
    let label = middle_ellipsized_text(&text, width, &current_app_font(cx), 12., window);
    secondary()
        .id(id)
        .whitespace_nowrap()
        .overflow_hidden()
        .tooltip(explorer_tooltip(text))
        .child(label)
}

fn button(id: impl Into<gpui::ElementId>, primary: bool, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(7.))
        .h(px(32.))
        .min_w(px(84.))
        .px(px(12.))
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(SURFACE))
        .when(primary, |d| {
            d.bg(rgb(ACCENT))
                .border_color(rgb(ACCENT))
                .text_color(rgb(SURFACE))
        })
        .when(!enabled, |d| d.opacity(0.5))
        .when(enabled, |d| {
            d.tab_index(0)
                .focus(|s| s.border_color(rgb(TEXT)))
                .hover(move |s| s.bg(rgb(if primary { 0x1976c6 } else { 0xf9f9f9 })))
                .active(move |s| s.bg(rgb(if primary { 0x3184cd } else { BORDER })))
        })
}

impl Render for Locksmith {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = f32::from(window.viewport_size().width);
        let count = self.results.rows.len();
        let scanning = self.busy == Some(Work::Scan);
        let status = if scanning {
            "Checking open files…".to_owned()
        } else if count == 0 && self.error.is_some() {
            "Scan unavailable".to_owned()
        } else if count == 0 {
            "No matching processes found".to_owned()
        } else if count == 1 {
            "1 process found".to_owned()
        } else {
            format!("{count} processes found")
        };
        let selection = if self.paths.len() == 1 {
            self.paths[0].display().to_string()
        } else {
            format!("{} items selected", self.paths.len())
        };
        let heading = line()
            .flex_none()
            .justify_between()
            .px(px(20.))
            .py(px(16.))
            .when(width < 550. && !self.admin, |d| d.flex_col().items_start())
            .child(
                column()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(18.))
                            .line_height(px(24.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(status),
                    )
                    .child(path_label(
                        "locksmith-selection",
                        selection,
                        width
                            - if self.admin || width < 550. {
                                44.
                            } else {
                                266.
                            },
                        window,
                        cx,
                    )),
            )
            .when(!self.admin, |d| {
                d.child(
                    button("locksmith-admin", false, self.busy.is_none())
                        .child(gpui::img(RUN_ELEVATED_ICON.clone()).size(px(16.)))
                        .child("Restart as administrator")
                        .on_click(cx.listener(|view, _: &ClickEvent, w, cx| view.elevate(w, cx))),
                )
            });
        let body = column()
            .id("locksmith-results")
            .track_scroll(&self.scroll)
            .overflow_y_scroll()
            .min_h(px(0.))
            .flex_1()
            .px(px(20.))
            .pb(px(16.))
            .gap(px(8.))
            .when(scanning, |d| {
                d.child(linear_indeterminate(
                    "locksmith-progress",
                    LinearProgressStyle {
                        color: ACCENT,
                        track_color: BORDER,
                        height: 4.,
                    },
                ))
            })
            .children(
                self.results
                    .rows
                    .iter()
                    .map(|row| self.row(row, width, window, cx)),
            )
            .when(self.results.partial, |d| {
                d.child(
                    secondary()
                        .text_color(rgb(0x925400))
                        .child("Some processes couldn’t be checked. Results may be incomplete."),
                )
            });
        let footer = line()
            .flex_none()
            .justify_end()
            .px(px(20.))
            .py(px(12.))
            .bg(rgb(0xf9f9f9))
            .border_t_1()
            .border_color(rgb(BORDER))
            .child(
                button("locksmith-close", false, true)
                    .child("Close")
                    .on_click(|_, window, _| window.remove_window()),
            )
            .child(
                button("locksmith-reload", true, self.busy.is_none())
                    .child("Reload")
                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| view.reload(cx))),
            );
        column()
            .size_full()
            .bg(rgb(0xf3f3f3))
            .text_color(rgb(TEXT))
            .font(current_app_font(cx))
            .text_size(px(13.))
            .line_height(px(18.))
            .track_focus(&self.focus)
            .tab_group()
            .on_key_down(|event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => window.remove_window(),
                    "tab" if event.keystroke.modifiers.shift => window.focus_prev(),
                    "tab" => window.focus_next(),
                    _ => return,
                }
                cx.stop_propagation();
            })
            .child(heading)
            .child(body)
            .when_some(self.error.clone(), |d, err| {
                d.child(
                    div()
                        .text_color(rgb(0xb32628))
                        .px(px(20.))
                        .pb(px(12.))
                        .child(err),
                )
            })
            .child(footer)
    }
}
