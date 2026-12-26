use super::{Bookmark, Server, protocol, runtime};
use crate::{
    dialog_height::DialogHeight,
    explorer::{
        RenameCancel, RenameCommit,
        navigation::HistoryMode,
        remote_dialog::{DialogTextInput, remote_button, remote_window_options},
        view::ExplorerView,
    },
};
use futures::{StreamExt, channel::mpsc};
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, KeyDownEvent, Render, WeakEntity, Window, div,
    prelude::*, px, rgb,
};
use std::path::PathBuf;

struct MediaDialog {
    explorer: WeakEntity<ExplorerView>,
    focus: FocusHandle,
    address: Entity<DialogTextInput>,
    name: Entity<DialogTextInput>,
    location: Option<Bookmark>,
    original: Option<Bookmark>,
    results: Vec<Server>,
    search: Option<tokio::task::AbortHandle>,
    generation: u64,
    status: String,
    error: Option<String>,
    busy: bool,
}

impl ExplorerView {
    pub(in crate::explorer) fn is_media_view(&self) -> bool {
        !self.is_sidebar_group_view() && super::is_media(&self.path)
    }

    pub(in crate::explorer) fn has_media_bookmark(&self, path: &std::path::Path) -> bool {
        super::key(path)
            .is_some_and(|key| self.sidebar_settings.media.iter().any(|b| b.key() == key))
    }

    pub(in crate::explorer) fn open_media_dialog(
        &mut self,
        path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.open_utility_menu = None;
        if self.active_dialog_window.is_some() {
            return;
        }
        let location = path.as_deref().and_then(Bookmark::from_path);
        let original = location.as_ref().and_then(|b| {
            self.sidebar_settings
                .media
                .iter()
                .find(|s| s.key() == b.key())
                .cloned()
        });
        let title = if location.is_some() {
            "Network location"
        } else {
            "Connect to a media server"
        };
        let mut options =
            remote_window_options(title, if location.is_some() { 256. } else { 400. }, cx);
        self.dialog_placement.apply(&mut options);
        let explorer = cx.weak_entity();
        match cx.open_window(options, move |window, cx| {
            let initial = location
                .as_ref()
                .map(|b| b.server.address.clone())
                .unwrap_or_default();
            let label = original
                .as_ref()
                .or(location.as_ref())
                .map(Bookmark::name)
                .unwrap_or_default();
            let address = cx.new(|cx| {
                DialogTextInput::new(
                    initial,
                    "Hostname, IP, host:port or device description URL",
                    false,
                    cx.focus_handle(),
                )
            });
            let name = cx.new(|cx| {
                DialogTextInput::new(label, "Use the server name", false, cx.focus_handle())
            });
            if location.is_some() {
                name.read(cx).focus_handle(cx).focus(window)
            } else {
                address.read(cx).focus_handle(cx).focus(window)
            }
            cx.new(|cx| {
                cx.on_release(|this: &mut MediaDialog, cx| {
                    this.stop();
                    let _ = this.explorer.update(cx, |view, cx| {
                        view.active_dialog_window = None;
                        cx.notify()
                    });
                })
                .detach();
                let mut dialog = MediaDialog {
                    explorer,
                    focus: cx.focus_handle(),
                    address,
                    name,
                    location,
                    original,
                    results: Vec::new(),
                    search: None,
                    generation: 0,
                    status: String::new(),
                    error: None,
                    busy: false,
                };
                if dialog.location.is_none() {
                    dialog.refresh(cx);
                }
                dialog
            })
        }) {
            Ok(handle) => self.active_dialog_window = Some(handle.into()),
            Err(e) => self.set_error_notice(e.to_string()),
        }
        cx.stop_propagation();
        cx.notify()
    }
}

impl MediaDialog {
    fn stop(&mut self) {
        if let Some(task) = self.search.take() {
            task.abort()
        }
        self.generation += 1;
    }
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.stop();
        let generation = self.generation;
        self.results.clear();
        self.error = None;
        self.status = "Searching the local network…".into();
        let (tx, mut rx) = mpsc::unbounded();
        self.search = Some(
            runtime()
                .spawn(async move {
                    let result = protocol::discover(None, |device| {
                        let _ = tx.unbounded_send(Ok(device.server));
                    })
                    .await;
                    if let Err(e) = result {
                        let _ = tx.unbounded_send(Err(e));
                    }
                })
                .abort_handle(),
        );
        cx.spawn(async move |this, cx| {
            while let Some(result) = rx.next().await {
                if this
                    .update(cx, |view, cx| {
                        if generation != view.generation {
                            return;
                        }
                        match result {
                            Ok(server) => view.results.push(server),
                            Err(e) => view.error = Some(e),
                        }
                        cx.notify()
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = this.update(cx, |view, cx| {
                if generation != view.generation {
                    return;
                }
                view.search = None;
                view.status = match view.results.len() {
                    0 => "No servers found. Enter an address below.".into(),
                    1 => "1 server found".into(),
                    n => format!("{n} servers found"),
                };
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    fn submit(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let input = self.address.read(cx).content().trim().to_owned();
        let label = self.name.read(cx).content().trim().to_owned();
        let location = self.location.clone();
        let original = self.original.clone();
        let open = location.is_none();
        let parsed = protocol::Address::parse(&input);
        let matches: Vec<_> = self
            .results
            .iter()
            .filter(|s| parsed.as_ref().is_ok_and(|a| a.matches(&s.address)))
            .collect();
        let address = if matches.len() == 1 {
            matches[0].address.clone()
        } else {
            input
        };
        let resolve = runtime().spawn(async move {
            let mut b = if let Some(mut b) = location {
                if b.server.address != address {
                    let device = protocol::resolve(&address).await?;
                    if b.server.id != device.server.id {
                        return Err("This address belongs to a different media server.".to_owned());
                    }
                    b.server = device.server;
                }
                b
            } else {
                let device = protocol::resolve(&address).await?;
                Bookmark {
                    server: device.server,
                    trail: Vec::new(),
                    label: None,
                }
            };
            b.label = (!label.is_empty()).then_some(label);
            Ok(b)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = resolve.await.map_err(|e| e.to_string()).and_then(|v| v);
            let next = this.update_in(cx, |dialog, window, cx| {
                let mut b = match result {
                    Ok(b) => b,
                    Err(e) => {
                        dialog.fail(e, cx);
                        return None;
                    }
                };
                if !save {
                    dialog.finish(Some(b), window, cx);
                    return None;
                }
                if open && b.label.is_none() {
                    b.label = dialog
                        .explorer
                        .read_with(cx, |v, _| {
                            v.sidebar_settings
                                .media
                                .iter()
                                .find(|old| old.key() == b.key())
                                .and_then(|s| s.label.clone())
                        })
                        .ok()
                        .flatten();
                }
                match crate::settings::update_media_sidebar_item(
                    original.as_ref(),
                    Some(b.clone()),
                    cx,
                ) {
                    Ok(task) => Some((task, b)),
                    Err(e) => {
                        dialog.fail(e, cx);
                        None
                    }
                }
            });
            if let Ok(Some((task, b))) = next {
                let result = task.await;
                let _ = this.update_in(cx, |dialog, window, cx| match result {
                    Ok(()) => {
                        b.register();
                        if !open {
                            let _ = dialog.explorer.update(cx, |view, cx| {
                                if view.is_media_view()
                                    && view.read_error.is_some()
                                    && super::key(&view.path) == Some(b.key())
                                {
                                    view.refresh_with_entry_metadata_resolution(cx);
                                }
                            });
                        }
                        dialog.finish(open.then_some(b), window, cx)
                    }
                    Err(e) => dialog.fail(e, cx),
                });
            }
        })
        .detach();
        cx.notify()
    }
    fn forget(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        match crate::settings::update_media_sidebar_item(self.original.as_ref(), None, cx) {
            Ok(saved) => {
                self.busy = true;
                cx.spawn_in(window, async move |this, cx| {
                    let result = saved.await;
                    let _ = this.update_in(cx, |dialog, window, cx| match result {
                        Ok(()) => dialog.finish(None, window, cx),
                        Err(e) => dialog.fail(e, cx),
                    });
                })
                .detach();
            }
            Err(e) => self.fail(e, cx),
        }
    }
    fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        self.busy = false;
        self.error = Some(error);
        cx.notify()
    }
    fn finish(&mut self, location: Option<Bookmark>, window: &mut Window, cx: &mut Context<Self>) {
        self.stop();
        let _ = self.explorer.update(cx, |view, cx| {
            view.active_dialog_window = None;
            if let Some(b) = location {
                b.register();
                view.navigate_to_directory_with_watcher(b.path(), HistoryMode::Record, cx);
            }
            cx.notify()
        });
        window.remove_window();
        cx.stop_propagation();
    }
    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let address = self.address.read(cx).focus_handle(cx);
        match e.keystroke.key.as_str() {
            "tab" => {
                if address.is_focused(window) {
                    self.name.read(cx).focus_handle(cx).focus(window)
                } else {
                    address.focus(window)
                }
            }
            "up" | "down" if !self.results.is_empty() && address.is_focused(window) => {
                let current = self
                    .results
                    .iter()
                    .position(|s| s.address == self.address.read(cx).content());
                let n = self.results.len();
                let index = if e.keystroke.key == "down" {
                    current.map_or(0, |i| (i + 1) % n)
                } else {
                    (current.unwrap_or(0) + n - 1) % n
                };
                self.select(self.results[index].address.clone(), cx);
            }
            _ => return,
        }
        cx.stop_propagation()
    }
    fn select(&mut self, value: String, cx: &mut Context<Self>) {
        self.error = None;
        self.address.update(cx, |field, cx| {
            field.set_content(value, false);
            cx.notify()
        });
        cx.notify()
    }
}

impl Focusable for MediaDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Render for MediaDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editing = self.location.is_some();
        let body = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(px(16.)).child(if editing {
                "Network location"
            } else {
                "Connect to a media server"
            }))
            .when(!editing, |body| {
                body.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(self.status.clone())
                        .child(
                            remote_button("media-refresh", "Refresh")
                                .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                        ),
                )
                .child(
                    div()
                        .id("media-results")
                        .h(px(110.))
                        .overflow_y_scroll()
                        .border_1()
                        .border_color(rgb(0xc7c7c7))
                        .children(self.results.iter().enumerate().map(|(index, server)| {
                            let value = server.address.clone();
                            let selected = self.address.read(cx).content() == value;
                            div()
                                .id(("media-server", index))
                                .px(px(8.))
                                .py(px(5.))
                                .overflow_hidden()
                                .when(selected, |d| d.bg(rgb(0xcce4f7)))
                                .hover(|d| d.bg(rgb(0xe5f3ff)))
                                .child(div().truncate().child(server.name.clone()))
                                .child(
                                    div()
                                        .truncate()
                                        .text_color(rgb(0x555555))
                                        .child(value.clone()),
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.select(value.clone(), cx);
                                    this.address.read(cx).focus_handle(cx).focus(window);
                                }))
                        })),
                )
            })
            .child("Address")
            .child(self.address.clone())
            .child("Name (optional)")
            .child(self.name.clone())
            .when(self.busy, |d| d.child("Connecting…"))
            .when_some(self.error.clone(), |d, e| {
                d.child(div().text_color(rgb(0x9b1c1c)).child(e))
            });
        let actions =
            div()
                .flex()
                .justify_end()
                .gap(px(8.))
                .mt(px(18.))
                .when(self.original.is_some(), |d| {
                    d.child(
                        remote_button("media-forget", "Forget")
                            .on_click(cx.listener(|this, _, window, cx| this.forget(window, cx))),
                    )
                })
                .when(!editing, |d| {
                    d.child(remote_button("media-open", "Open").on_click(
                        cx.listener(|this, _, window, cx| this.submit(false, window, cx)),
                    ))
                })
                .child(
                    remote_button("media-save", if editing { "Save" } else { "Save & open" })
                        .on_click(cx.listener(|this, _, window, cx| this.submit(true, window, cx))),
                )
                .child(
                    remote_button("media-cancel", "Cancel")
                        .on_click(cx.listener(|this, _, window, cx| this.finish(None, window, cx))),
                );
        div()
            .font(crate::settings::current_app_font(cx))
            .key_context("ExplorerRenameInput")
            .track_focus(&self.focus)
            .size_full()
            .bg(rgb(0xffffff))
            .text_color(rgb(0x202020))
            .p(px(20.))
            .text_size(px(12.))
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|this, _: &RenameCommit, window, cx| {
                this.submit(this.location.is_some(), window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &RenameCancel, window, cx| this.finish(None, window, cx)),
            )
            .child(
                DialogHeight::new(window, cx, false, None)
                    .layout(body.into_any_element(), Some(actions.into_any_element())),
            )
    }
}
