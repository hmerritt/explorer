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
    App, Context, Div, FocusHandle, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, Pixels,
    Point, ScrollStrategy, Stateful, Task, TitlebarOptions, UniformListScrollHandle, Window,
    WindowBounds, WindowDecorations, WindowOptions, div, prelude::*, px, rgb, size, uniform_list,
};
use windows::Win32::{Foundation::HWND, UI::Shell::IsUserAnAdmin};

use super::{
    parameters,
    scan::{self, Identity, Results, Row},
};
use crate::{
    explorer::{
        constants::{
            FILE_ICON_SIZE, HEADER_HEIGHT, ROW_HEIGHT, STATUS_BAR_HEIGHT,
            STATUS_BAR_HORIZONTAL_PADDING, STATUS_BAR_TEXT_COLOR, STATUS_BAR_TEXT_SIZE,
            UTILITY_BAR_HEIGHT, UTILITY_BAR_HORIZONTAL_PADDING, UTILITY_BUTTON_HEIGHT,
        },
        dialog_placement::DialogPlacement,
        icons::{
            NavIcon, RUN_ELEVATED_ICON, executable_icon_sized, file_icon_for_path, folder_icon,
            nav_icon_font,
        },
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
const FILES_HEADER_HEIGHT: f32 = 26.;
const FILE_HEIGHT: f32 = 22.;

#[cfg(test)]
mod tests;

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
            let mut view = Locksmith::new(paths, admin, cx);
            view.focus.focus(window);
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
    target_is_folder: bool,
    admin: bool,
    focus: FocusHandle,
    results: Results,
    selected: Option<Identity>,
    menu: Option<Point<Pixels>>,
    busy: Option<Work>,
    error: Option<String>,
    cancel: Arc<AtomicBool>,
    watcher: Option<Task<()>>,
    scroll: UniformListScrollHandle,
    files_scroll: UniformListScrollHandle,
}

impl Drop for Locksmith {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Locksmith {
    fn new(paths: Vec<PathBuf>, admin: bool, cx: &mut Context<Self>) -> Self {
        Self {
            paths: paths.into(),
            target_is_folder: false,
            admin,
            focus: cx.focus_handle().tab_stop(true),
            results: Results::default(),
            selected: None,
            menu: None,
            busy: None,
            error: None,
            cancel: Arc::default(),
            watcher: None,
            scroll: UniformListScrollHandle::new(),
            files_scroll: UniformListScrollHandle::new(),
        }
    }

    fn selected_row(&self) -> Option<&Row> {
        let id = self.selected?;
        self.results.rows.iter().find(|row| row.id == id)
    }

    fn select(&mut self, id: Option<Identity>) {
        self.menu = None;
        if self.selected != id {
            self.selected = id;
            self.files_scroll
                .scroll_to_item_strict(0, ScrollStrategy::Top);
        }
    }

    fn remove_processes(&mut self, exited: impl Fn(Identity) -> bool) {
        self.results.rows.retain(|row| !exited(row.id));
        if self.selected.is_some_and(exited) {
            self.select(None);
        }
    }

    fn show_results(&mut self, results: Results, previous: Option<Identity>) {
        self.results = results;
        let index = previous.and_then(|id| self.results.rows.iter().position(|row| row.id == id));
        self.select(index.map(|i| self.results.rows[i].id));
        self.scroll
            .scroll_to_item(index.unwrap_or(0), ScrollStrategy::Top);
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.watcher = None;
        self.busy = Some(Work::Scan);
        self.error = None;
        let previous = self.selected;
        self.select(None);
        self.results = Results::default();
        let paths = self.paths.clone();
        let cancel = self.cancel.clone();
        cx.spawn(async move |this, cx| {
            let (target_is_folder, result) = cx
                .background_executor()
                .spawn(async move {
                    let folder = paths.len() == 1 && paths[0].is_dir();
                    (folder, scan::scan(&paths, &cancel))
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.target_is_folder = target_is_folder;
                view.busy = None;
                match result {
                    Ok(results) => {
                        view.show_results(results, previous);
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
                        view.remove_processes(|id| exited.contains(&id));
                        cx.notify();
                    });
                }
            }
        }));
    }

    fn end_target(&self) -> Option<Identity> {
        self.selected_row()
            .filter(|row| self.busy.is_none() && row.can_end)
            .map(|row| row.id)
    }

    fn end_task(&mut self, id: Identity, cx: &mut Context<Self>) {
        if self.end_target() != Some(id) {
            return;
        }
        self.menu = None;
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
                    Ok(()) => view.remove_processes(|other| other == id),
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

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if self.menu.is_some() {
            match key {
                "escape" | "tab" => self.menu = None,
                "enter" | "space" => {
                    if let Some(id) = self.end_target() {
                        self.end_task(id, cx);
                    }
                }
                _ => {}
            }
        } else {
            match key {
                "escape" => window.remove_window(),
                "tab" if event.keystroke.modifiers.shift => window.focus_prev(),
                "tab" => window.focus_next(),
                "f5" => self.reload(cx),
                _ if !self.focus.is_focused(window) || self.results.rows.is_empty() => return,
                "up" | "down" | "home" | "end" => {
                    let rows = &self.results.rows;
                    let last = rows.len() - 1;
                    let current = rows.iter().position(|row| Some(row.id) == self.selected);
                    let index = match key {
                        "home" => 0,
                        "end" => last,
                        "up" => current.map_or(last, |i| i.saturating_sub(1)),
                        _ => current.map_or(0, |i| (i + 1).min(last)),
                    };
                    self.select(Some(rows[index].id));
                    self.scroll.scroll_to_item(
                        index,
                        if matches!(key, "up" | "home") {
                            ScrollStrategy::Top
                        } else {
                            ScrollStrategy::Bottom
                        },
                    );
                }
                _ => return,
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn row(&self, row: &Row, cx: &Context<Self>) -> Stateful<Div> {
        let id = row.id;
        let selected = self.selected == Some(id);
        let user = row.user.as_deref().unwrap_or("Unavailable");
        line()
            .id(("locksmith-row", id.pid as usize))
            .debug_selector(move || format!("locksmith-row-{}", id.pid))
            .w_full()
            .h(px(ROW_HEIGHT))
            .when(selected, |d| d.bg(rgb(0xcce8ff)))
            .when(!selected && self.menu.is_none(), |d| {
                d.hover(|s| s.bg(rgb(0xe5f3ff)))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, window, cx| {
                    view.focus.focus(window);
                    view.select(Some(id));
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, e: &MouseDownEvent, window, cx| {
                    view.focus.focus(window);
                    view.select(Some(id));
                    view.menu = Some(e.position);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(
                cell(0)
                    .gap(px(8.))
                    .child(executable_icon_sized(FILE_ICON_SIZE))
                    .child(div().flex_1().truncate().child(row.name.clone()))
                    .id(("locksmith-name", id.pid as usize))
                    .tooltip(explorer_tooltip(row.name.clone())),
            )
            .child(cell(1).child(id.pid.to_string()))
            .child(
                cell(2)
                    .child(div().flex_1().truncate().child(user.to_owned()))
                    .id(("locksmith-user", id.pid as usize))
                    .tooltip(explorer_tooltip(user.to_owned())),
            )
            .child(cell(3).child(row.files.len().to_string()))
    }

    fn end_button(&self, menu: bool, cx: &Context<Self>) -> Stateful<Div> {
        let target = self.end_target();
        let protected = self.selected_row().is_some_and(|r| !r.can_end);
        command(
            if menu {
                "locksmith-menu-end"
            } else {
                "locksmith-end"
            },
            target.is_some(),
        )
        .when(menu, |d| d.w_full().tab_stop(false))
        .child(glyph("\u{EA39}"))
        .child(if matches!(self.busy, Some(Work::End(_))) {
            "Ending…"
        } else {
            "End task"
        })
        .when(protected, |d| {
            d.tooltip(explorer_tooltip("This process is protected."))
        })
        .when_some(target, |d, id| {
            d.on_click(cx.listener(move |view, _, window, cx| {
                view.focus.focus(window);
                view.end_task(id, cx);
            }))
        })
    }

    fn commands(&self, cx: &Context<Self>) -> Div {
        let enabled = self.busy.is_none();
        line()
            .h(px(UTILITY_BAR_HEIGHT))
            .flex_none()
            .px(px(UTILITY_BAR_HORIZONTAL_PADDING))
            .gap(px(8.))
            .bg(rgb(0xf9f9f9))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                command("locksmith-reload", enabled)
                    .child(glyph(NavIcon::Refresh.glyph()).text_color(rgb(ACCENT)))
                    .child("Reload")
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.focus.focus(window);
                        view.reload(cx);
                    })),
            )
            .child(separator())
            .child(self.end_button(false, cx))
            .when(!self.admin, |d| {
                d.child(div().flex_1()).child(
                    command("locksmith-admin", enabled)
                        .child(gpui::img(RUN_ELEVATED_ICON.clone()).size(px(FILE_ICON_SIZE)))
                        .child("Restart as administrator")
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.focus.focus(window);
                            view.elevate(window, cx);
                        })),
                )
            })
    }

    fn empty_message(&self) -> &'static str {
        if self.busy == Some(Work::Scan) {
            "Checking open files…"
        } else if self.error.is_some() {
            "Scan unavailable"
        } else if self.results.partial {
            "No matches found. Some processes couldn’t be checked."
        } else {
            "No matching processes found"
        }
    }

    fn processes(&self, cx: &Context<Self>) -> Stateful<Div> {
        let count = self.results.rows.len();
        column()
            .id("locksmith-list")
            .track_focus(&self.focus)
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    view.focus.focus(window);
                    view.select(None);
                    cx.notify();
                }),
            )
            .when(count == 0, |d| {
                d.items_center()
                    .justify_center()
                    .child(div().text_color(rgb(MUTED)).child(self.empty_message()))
            })
            .when(count > 0, |d| {
                d.child(
                    uniform_list(
                        "locksmith-processes",
                        count,
                        cx.processor(|view, range: std::ops::Range<usize>, _, cx| {
                            view.results.rows[range]
                                .iter()
                                .map(|row| view.row(row, cx))
                                .collect()
                        }),
                    )
                    .track_scroll(self.scroll.clone())
                    .size_full(),
                )
            })
    }

    fn details(&self, window: &Window, cx: &Context<Self>) -> Div {
        let height = f32::from(window.viewport_size().height);
        // Leave room for the heading, two paths and the divider at minimum size.
        let minimum = FILES_HEADER_HEIGHT + 2. * FILE_HEIGHT + 1.;
        let pane = column()
            .h(px((height * 0.30).clamp(minimum, 280.)))
            .flex_none()
            .overflow_hidden()
            .border_t_1()
            .border_color(rgb(BORDER));
        let Some(row) = self.selected_row() else {
            return pane.items_center().justify_center().child(
                div()
                    .text_color(rgb(MUTED))
                    .child("Select a process to see the files it’s using."),
            );
        };
        pane.child(
            line()
                .flex_none()
                .h(px(FILES_HEADER_HEIGHT))
                .px(px(16.))
                .gap(px(6.))
                .child(
                    div()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("Files in use by {}", row.name)),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(rgb(MUTED))
                        .child(format!("(PID {})", row.id.pid)),
                ),
        )
        .child(
            uniform_list(
                "locksmith-files",
                row.files.len(),
                cx.processor(|view, range: std::ops::Range<usize>, window, cx| {
                    let Some(row) = view.selected_row() else {
                        return Vec::new();
                    };
                    let width = f32::from(window.viewport_size().width) - 58.;
                    row.files
                        .iter()
                        .enumerate()
                        .skip(range.start)
                        .take(range.len())
                        .map(|(i, path)| {
                            line()
                                .h(px(FILE_HEIGHT))
                                .w_full()
                                .px(px(16.))
                                .gap(px(8.))
                                .child(file_icon_for_path(path))
                                .child(path_label(
                                    ("locksmith-file", i),
                                    path.display().to_string(),
                                    width,
                                    window,
                                    cx,
                                ))
                        })
                        .collect()
                }),
            )
            .track_scroll(self.files_scroll.clone())
            .flex_1()
            .min_h(px(0.))
            .w_full(),
        )
    }

    fn status(&self) -> Div {
        let count = self.results.rows.len();
        let label = if self.busy == Some(Work::Scan) {
            "Checking open files…".to_owned()
        } else if count == 0 && self.error.is_some() {
            "Scan unavailable".to_owned()
        } else if count == 1 {
            "1 process".to_owned()
        } else {
            format!("{count} processes")
        };
        line()
            .h(px(STATUS_BAR_HEIGHT))
            .flex_none()
            .px(px(STATUS_BAR_HORIZONTAL_PADDING))
            .gap(px(12.))
            .text_color(rgb(STATUS_BAR_TEXT_COLOR))
            .text_size(px(STATUS_BAR_TEXT_SIZE))
            .bg(rgb(0xf9f9f9))
            .border_t_1()
            .border_color(rgb(BORDER))
            .child(label)
            .when(self.selected.is_some(), |d| {
                d.child(separator()).child("1 selected")
            })
            .when(self.results.partial, |d| {
                d.child(separator()).child(
                    div()
                        .id("locksmith-partial")
                        .text_color(rgb(0x925400))
                        .child("Scan incomplete")
                        .tooltip(explorer_tooltip(
                            "Some processes couldn’t be checked. Results may be incomplete.",
                        )),
                )
            })
    }
}

fn column() -> Div {
    div().flex().flex_col().min_w(px(0.))
}

fn line() -> Div {
    div().flex().items_center().min_w(px(0.))
}

fn separator() -> Div {
    div().flex_none().w(px(1.)).h(px(16.)).bg(rgb(BORDER))
}

fn cell(index: usize) -> Div {
    line()
        .w(gpui::relative([0.40, 0.18, 0.24, 0.18][index]))
        .px(px(12.))
        .overflow_hidden()
}

fn glyph(text: &'static str) -> Div {
    div().font(nav_icon_font()).text_size(px(15.)).child(text)
}

fn command(id: &'static str, enabled: bool) -> Stateful<Div> {
    line()
        .id(id)
        .debug_selector(move || id.to_owned())
        .flex_none()
        .h(px(UTILITY_BUTTON_HEIGHT))
        .gap(px(7.))
        .px(px(8.))
        .rounded(px(4.))
        .border_1()
        .border_color(gpui::transparent_black())
        .when(!enabled, |d| d.opacity(0.5))
        .when(enabled, |d| {
            d.tab_index(0)
                .focus(|s| s.border_color(rgb(TEXT)))
                .hover(|s| s.bg(rgb(0xeeeeee)))
                .active(|s| s.bg(rgb(BORDER)))
        })
}

fn path_label(
    id: impl Into<gpui::ElementId>,
    text: String,
    width: f32,
    window: &Window,
    cx: &App,
) -> Stateful<Div> {
    let label = middle_ellipsized_text(&text, width, &current_app_font(cx), 13., window);
    div()
        .id(id)
        .whitespace_nowrap()
        .overflow_hidden()
        .tooltip(explorer_tooltip(text))
        .child(label)
}

impl Render for Locksmith {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = window.viewport_size();
        let selection = if self.paths.len() == 1 {
            self.paths[0].display().to_string()
        } else {
            format!("{} items selected", self.paths.len())
        };
        let header = line()
            .h(px(HEADER_HEIGHT))
            .flex_none()
            .text_color(rgb(0x515d6b))
            .text_size(px(12.))
            .border_b_1()
            .border_color(rgb(BORDER))
            .children(
                ["Name", "PID", "User", "Items"]
                    .into_iter()
                    .enumerate()
                    .map(|(i, label)| {
                        cell(i)
                            .when(i > 0, |d| d.border_l_1().border_color(rgb(BORDER)))
                            .child(label)
                    }),
            );
        column()
            .size_full()
            .relative()
            .bg(rgb(SURFACE))
            .text_color(rgb(TEXT))
            .font(current_app_font(cx))
            .text_size(px(13.))
            .line_height(px(18.))
            .tab_group()
            .on_key_down(cx.listener(Self::key_down))
            .child(self.commands(cx))
            .child(
                line()
                    .flex_none()
                    .h(px(32.))
                    .px(px(16.))
                    .gap(px(8.))
                    .when(self.paths.len() == 1, |d| {
                        d.child(if self.target_is_folder {
                            folder_icon()
                        } else {
                            file_icon_for_path(&self.paths[0])
                        })
                    })
                    .child(path_label(
                        "locksmith-selection",
                        selection,
                        f32::from(size.width) - 58.,
                        window,
                        cx,
                    )),
            )
            .when(self.busy == Some(Work::Scan), |d| {
                d.child(linear_indeterminate(
                    "locksmith-progress",
                    LinearProgressStyle {
                        color: ACCENT,
                        track_color: BORDER,
                        height: 2.,
                    },
                ))
            })
            .child(header)
            .child(self.processes(cx))
            .when(!self.results.rows.is_empty(), |d| {
                d.child(self.details(window, cx))
            })
            .when_some(self.error.clone(), |d, err| {
                d.child(
                    div()
                        .id("locksmith-error")
                        .flex_none()
                        .truncate()
                        .px(px(16.))
                        .py(px(3.))
                        .text_color(rgb(0xb32628))
                        .tooltip(explorer_tooltip(err.clone()))
                        .child(err),
                )
            })
            .child(self.status())
            .when_some(self.menu, |d, pos| {
                d.child(
                    column()
                        .absolute()
                        .left(pos.x.min(size.width - px(182.)).max(px(4.)))
                        .top(pos.y.min(size.height - px(46.)).max(px(4.)))
                        .w(px(178.))
                        .bg(rgb(0xf9f9f9))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .rounded(px(8.))
                        .shadow_lg()
                        .p(px(4.))
                        .occlude()
                        .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                            view.menu = None;
                            cx.stop_propagation();
                            cx.notify();
                        }))
                        .child(self.end_button(true, cx)),
                )
            })
    }
}
