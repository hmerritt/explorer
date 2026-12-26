use super::{Bookmark, Server, protocol, runtime};
use crate::{
    dialog_height::DialogHeight,
    explorer::{
        RenameCancel, RenameCommit,
        dialog::check_box,
        icons::nav_icon_font,
        navigation::HistoryMode,
        remote_dialog::{DialogTextInput, remote_button, remote_window_options},
        remote_fs::RemoteLocation,
        view::ExplorerView,
    },
    settings::RemoteSidebarItem,
};
use futures::{StreamExt, channel::mpsc};
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, KeyDownEvent, MouseButton, MouseDownEvent,
    Render, WeakEntity, Window, div, prelude::*, px, rgb,
};
use std::path::{Path, PathBuf};

const CONNECT_TITLE: &str = "Connect to SFTP or media server";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AddressKind {
    Empty,
    Sftp,
    Media,
    Ambiguous,
    Invalid,
}

fn sftp_location(input: &str) -> Result<RemoteLocation, String> {
    if input.contains("://") {
        RemoteLocation::parse(input)
    } else {
        RemoteLocation::parse(&format!("sftp://{input}"))
    }
}

fn address_kind(input: &str) -> AddressKind {
    let input = input.trim();
    if input.is_empty() {
        return AddressKind::Empty;
    }
    if let Some((scheme, _)) = input.split_once("://") {
        return match scheme.to_ascii_lowercase().as_str() {
            "http" | "https" => AddressKind::Media,
            "sftp" => AddressKind::Sftp,
            _ => AddressKind::Invalid,
        };
    }
    // A host, port or path alone cannot distinguish an SSH alias from a media server.
    match (
        sftp_location(input).is_ok(),
        protocol::Address::parse(input).is_ok(),
    ) {
        (true, true) => AddressKind::Ambiguous,
        (true, false) => AddressKind::Sftp,
        (false, true) => AddressKind::Media,
        (false, false) => AddressKind::Invalid,
    }
}

struct ConnectDialog {
    explorer: WeakEntity<ExplorerView>,
    focus: FocusHandle,
    address: Entity<DialogTextInput>,
    name: Entity<DialogTextInput>,
    site: Option<RemoteSidebarItem>,
    kind: AddressKind,
    media_override: bool,
    save_override: Option<bool>,
    expanded: bool,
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

    pub(in crate::explorer) fn open_connect_dialog(
        &mut self,
        prefill: bool,
        cx: &mut Context<Self>,
    ) {
        self.open_server_dialog(None, prefill, cx);
    }

    pub(in crate::explorer) fn open_media_location(
        &mut self,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let Some(location) = Bookmark::from_path(&path) else {
            self.set_error_notice("Unknown media server.");
            return;
        };
        self.open_server_dialog(Some(location), false, cx);
    }

    fn open_server_dialog(
        &mut self,
        location: Option<Bookmark>,
        prefill: bool,
        cx: &mut Context<Self>,
    ) {
        self.open_utility_menu = None;
        if self.active_dialog_window.is_some() {
            return;
        }
        let original = location.as_ref().and_then(|b| {
            self.sidebar_settings
                .media
                .iter()
                .find(|s| s.key() == b.key())
                .cloned()
        });
        let (site, label, initial) = if let Some(b) = &location {
            (
                None,
                original.as_ref().unwrap_or(b).name(),
                b.server.address.clone(),
            )
        } else {
            let path = (prefill && !self.is_sidebar_group_view()).then_some(self.path.as_path());
            site_dialog_initial_values(path, &self.sidebar_settings.remote)
        };
        let title = if location.is_some() {
            "Network location"
        } else {
            CONNECT_TITLE
        };
        let mut options =
            remote_window_options(title, if location.is_some() { 256. } else { 266. }, cx);
        self.dialog_placement.apply(&mut options);
        let explorer = cx.weak_entity();
        match cx.open_window(options, move |window, cx| {
            let kind = address_kind(&initial);
            let mut previous = initial.clone();
            let address = cx.new(|cx| {
                DialogTextInput::new(
                    initial,
                    if location.is_some() {
                        "Hostname, IP, host:port or device description URL"
                    } else {
                        "sftp://user@host/folder or http://host:1338"
                    },
                    false,
                    cx.focus_handle().tab_stop(true),
                )
            });
            let name = cx.new(|cx| {
                DialogTextInput::new(
                    label,
                    if location.is_some() {
                        "Use the server name"
                    } else {
                        "Shortcut name"
                    },
                    false,
                    cx.focus_handle().tab_stop(true),
                )
            });
            if location.is_some() {
                name.read(cx).focus_handle(cx).focus(window)
            } else {
                address.read(cx).focus_handle(cx).focus(window)
            }
            cx.new(|cx| {
                cx.on_release(|this: &mut ConnectDialog, cx| {
                    this.stop();
                    let _ = this.explorer.update(cx, |view, cx| {
                        view.active_dialog_window = None;
                        cx.notify()
                    });
                })
                .detach();
                if location.is_none() {
                    cx.observe(&address, move |this: &mut ConnectDialog, input, cx| {
                        let value = input.read(cx).content();
                        if value == previous {
                            return;
                        }
                        previous = value.to_owned();
                        this.error = None;
                        let kind = address_kind(value);
                        this.update_name_suggestion(&previous, cx);
                        if kind != this.kind {
                            this.kind = kind;
                            this.media_override = false;
                            this.type_changed(cx);
                        }
                        cx.notify();
                    })
                    .detach();
                }
                ConnectDialog {
                    explorer,
                    focus: cx.focus_handle(),
                    address,
                    name,
                    site,
                    kind,
                    media_override: false,
                    save_override: None,
                    expanded: false,
                    location,
                    original,
                    results: Vec::new(),
                    search: None,
                    generation: 0,
                    status: String::new(),
                    error: None,
                    busy: false,
                }
            })
        }) {
            Ok(handle) => self.active_dialog_window = Some(handle.into()),
            Err(e) => self.set_error_notice(e.to_string()),
        }
        cx.stop_propagation();
        cx.notify()
    }
}

impl ConnectDialog {
    fn is_media(&self) -> bool {
        self.location.is_some()
            || self.kind == AddressKind::Media
            || (self.kind == AddressKind::Ambiguous && self.media_override)
    }

    fn save(&self) -> bool {
        self.save_override.unwrap_or(!self.is_media())
    }

    fn type_changed(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        if self.is_media()
            && let Some(site) = self.site.take()
        {
            // A fresh media connection must never edit or forget the original SFTP shortcut.
            self.name.update(cx, |field, cx| {
                if site.label.as_deref() == Some(field.content()) {
                    field.set_content(String::new(), false);
                    cx.notify();
                }
            });
        }
    }

    fn toggle_search(&mut self, cx: &mut Context<Self>) {
        self.expanded = !self.expanded;
        if self.expanded {
            self.refresh(cx);
        } else {
            self.stop();
            self.results.clear();
            cx.notify();
        }
    }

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
                            Err(e) => {
                                view.status = e;
                                view.search = None;
                            }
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
                if view.search.take().is_none() {
                    return;
                }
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
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let input = self.address.read(cx).content().trim().to_owned();
        let label = self.name.read(cx).content().trim().to_owned();
        let save = self.location.is_some() || self.save();
        if !self.is_media() {
            let location = match self.kind {
                AddressKind::Empty | AddressKind::Invalid => {
                    self.fail(
                        "Enter a server address or use sftp://, http:// or https://.".into(),
                        cx,
                    );
                    return;
                }
                _ => match sftp_location(&input) {
                    Ok(location) => location,
                    Err(error) => return self.fail(error, cx),
                },
            };
            let path = location.provider_path();
            if !save {
                self.finish(Some(path), window, cx);
                return;
            }
            let site = RemoteSidebarItem {
                address: location.site.trim_end_matches('/').to_owned(),
                path: location.path,
                label: (!label.is_empty()).then_some(label),
            };
            self.update_site(Some(site), Some(path), window, cx);
            return;
        }
        self.submit_media(input, label, save, window, cx);
    }

    fn submit_media(
        &mut self,
        input: String,
        label: String,
        save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
                    b.register();
                    dialog.finish(Some(b.path()), window, cx);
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
                        dialog.finish(open.then(|| b.path()), window, cx)
                    }
                    Err(e) => dialog.fail(e, cx),
                });
            }
        })
        .detach();
        cx.notify()
    }
    fn update_site(
        &mut self,
        item: Option<RemoteSidebarItem>,
        path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saved = match crate::settings::update_remote_sidebar_item(self.site.as_ref(), item, cx)
        {
            Ok(saved) => saved,
            Err(error) => return self.fail(error, cx),
        };
        self.busy = true;
        cx.spawn_in(window, async move |this, cx| {
            let result = saved.await;
            let _ = this.update_in(cx, |dialog, window, cx| match result {
                Ok(()) => {
                    if path.is_none() {
                        let _ = dialog.explorer.update(cx, |view, cx| {
                            view.reload_with_entry_metadata_resolution(cx)
                        });
                    }
                    dialog.finish(path, window, cx);
                }
                Err(error) => dialog.fail(error, cx),
            });
        })
        .detach();
        cx.notify();
    }

    fn forget(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.site.is_some() {
            self.update_site(None, None, window, cx);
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
    fn finish(&mut self, location: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.stop();
        let _ = self.explorer.update(cx, |view, cx| {
            view.active_dialog_window = None;
            if let Some(path) = location {
                view.navigate_to_directory_with_watcher(path, HistoryMode::Record, cx);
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
                if e.keystroke.modifiers.shift {
                    window.focus_prev();
                } else {
                    window.focus_next();
                }
            }
            "up" | "down"
                if self.expanded && !self.results.is_empty() && address.is_focused(window) =>
            {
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
    fn update_name_suggestion(&self, value: &str, cx: &mut Context<Self>) {
        let suggestion = self
            .results
            .iter()
            .find(|s| s.address == value)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "Shortcut name".into());
        self.name.update(cx, |field, cx| {
            field.set_placeholder(suggestion);
            cx.notify();
        });
    }

    fn select(&mut self, value: String, cx: &mut Context<Self>) {
        self.error = None;
        if self.address.read(cx).content() == value {
            self.update_name_suggestion(&value, cx);
        }
        self.address.update(cx, |field, cx| {
            field.set_content(value, false);
            cx.notify()
        });
        cx.notify()
    }
}

impl Focusable for ConnectDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
fn option_control(id: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .tab_index(0)
        .flex()
        .items_center()
        .gap(px(6.))
        .border_1()
        .border_color(gpui::transparent_black())
        .focus(|s| s.border_color(rgb(0x0078d4)))
        .hover(|s| s.bg(rgb(0xe5f3ff)))
}

impl ConnectDialog {
    fn keep_input_focus(
        &mut self,
        _: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Keep typing in the active field, or return from a keyboard-focused control.
        window.prevent_default();
        if !self.name.read(cx).focus_handle(cx).is_focused(window) {
            self.address.read(cx).focus_handle(cx).focus(window);
        }
    }

    fn protocol_choice(&self, cx: &Context<Self>) -> gpui::Div {
        div().flex().gap(px(14.)).children(
            [
                ("connect-sftp", "SFTP", false),
                ("connect-media", "Media server", true),
            ]
            .into_iter()
            .map(|(id, label, media)| {
                let selected = self.media_override == media;
                option_control(id)
                    .child(
                        div()
                            .size(px(14.))
                            .rounded_full()
                            .border_1()
                            .border_color(rgb(if selected { 0x0078d4 } else { 0x707070 }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(selected, |d| {
                                d.child(div().size(px(8.)).rounded_full().bg(rgb(0x0078d4)))
                            }),
                    )
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.media_override = media;
                        this.type_changed(cx);
                        cx.notify();
                    }))
            }),
        )
    }
}

impl Render for ConnectDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editing = self.location.is_some();
        let body = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .when(editing, |body| {
                body.child(div().text_size(px(16.)).child("Network location"))
            })
            .when(!editing, |body| {
                body.child(
                    option_control("media-search")
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::keep_input_focus))
                        .text_color(rgb(0x005da6))
                        .child(div().font(nav_icon_font()).text_size(px(10.)).child(
                            if self.expanded {
                                "\u{E70D}"
                            } else {
                                "\u{E76C}"
                            },
                        ))
                        .child("Search for media servers")
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_search(cx))),
                )
            })
            .when(self.expanded, |body| {
                body.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().flex_1().child(self.status.clone()))
                        .child(
                            remote_button("media-refresh", "Refresh")
                                .tab_index(0)
                                .focus(|s| s.border_color(rgb(0x0078d4)))
                                .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                        ),
                )
                .child(
                    div()
                        .id("media-results")
                        .debug_selector(|| "media-results".into())
                        .h(px(110.))
                        .overflow_y_scroll()
                        .border_1()
                        .border_color(rgb(0xc7c7c7))
                        .children(self.results.iter().enumerate().map(|(index, server)| {
                            let value = server.address.clone();
                            let selected = self.address.read(cx).content() == value;
                            div()
                                .id(("media-server", index))
                                .debug_selector(move || format!("media-server-{index}"))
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
            .child(
                div()
                    .debug_selector(|| "connect-address-label".into())
                    .child("Address"),
            )
            .child(self.address.clone())
            .when(!editing, |body| {
                if self.kind == AddressKind::Ambiguous {
                    body.child(self.protocol_choice(cx))
                } else {
                    body.child(div().text_color(rgb(0x555555)).child(match self.kind {
                        AddressKind::Empty => "Enter a server address or an SSH config alias.",
                        AddressKind::Sftp => "SFTP",
                        AddressKind::Media => "Media server",
                        _ => "Use sftp://, http:// or https://.",
                    }))
                }
            })
            .child("Name (optional)")
            .child(self.name.clone())
            .when(self.busy, |d| d.child("Connecting…"))
            .when_some(self.error.clone(), |d, e| {
                d.child(div().text_color(rgb(0x9b1c1c)).child(e))
            });
        let button = |id, label| {
            remote_button(id, label)
                .tab_index(0)
                .focus(|s| s.border_color(rgb(0x0078d4)))
        };
        let buttons = div()
            .flex()
            .gap(px(8.))
            .when(self.original.is_some() || self.site.is_some(), |d| {
                let forget = if editing {
                    button("media-forget", "Forget")
                } else {
                    button("site-forget", "Forget site")
                };
                d.child(forget.on_click(cx.listener(|this, _, window, cx| this.forget(window, cx))))
            })
            .child(
                (if editing {
                    button("media-save", "Save")
                } else {
                    button("site-connect", "Connect")
                })
                .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            )
            .child(
                button(
                    if editing {
                        "media-cancel"
                    } else {
                        "site-cancel"
                    },
                    "Cancel",
                )
                .on_click(cx.listener(|this, _, window, cx| this.finish(None, window, cx))),
            );
        let actions = div()
            .flex()
            .items_center()
            .justify_end()
            .mt(px(18.))
            .when(!editing, |d| {
                d.justify_between().flex_wrap().gap(px(8.)).child(
                    option_control("save-to-network")
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::keep_input_focus))
                        .child(check_box(Some(self.save())))
                        .child("Save to Network")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.save_override = Some(!this.save());
                            cx.notify();
                        })),
                )
            })
            .child(buttons);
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
                // Focused buttons receive their own keyboard click on key-up.
                if this.address.read(cx).focus_handle(cx).is_focused(window)
                    || this.name.read(cx).focus_handle(cx).is_focused(window)
                {
                    this.submit(window, cx);
                }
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

fn site_dialog_initial_values(
    path: Option<&Path>,
    remote: &[RemoteSidebarItem],
) -> (Option<RemoteSidebarItem>, String, String) {
    let location = path.and_then(RemoteLocation::from_provider);
    let original = location.as_ref().and_then(|location| {
        remote
            .iter()
            .find(|item| {
                item.endpoint().is_ok_and(|site| site == location.site)
                    && item.path.trim_end_matches('/') == location.path.trim_end_matches('/')
            })
            .cloned()
    });
    let name = original
        .as_ref()
        .and_then(|item| item.label.clone())
        .unwrap_or_default();
    let address = location.map(|loc| loc.address()).unwrap_or_default();
    (original, name, address)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explorer::{
        filesystem::NetworkDriveState,
        sidebar::{SidebarItem, SidebarItemKind},
        test_support::TempDir,
    };
    use crate::settings::SidebarGroupKind;
    use crate::settings::{ExplorerSettings, SettingsState};

    #[gpui::test]
    fn connect_menu_starts_fresh_and_toolbar_prefills_saved_site(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        cx.set_global(SettingsState::for_test(ExplorerSettings::default()));
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window);
            let mut view = ExplorerView::new_with_focus_handle_for_test(path, focus);
            view.sidebar_sections.network_drives.clear();
            view
        });
        let address = "sftp://alice@example.com:2222/team";
        let remote = RemoteLocation::parse(address).unwrap();
        let saved = RemoteSidebarItem {
            address: remote.site.trim_end_matches('/').to_owned(),
            path: remote.path.clone(),
            label: Some("Team files".into()),
        };
        cx.run_until_parked();
        assert!(cx.debug_bounds("explorer-sidebar-group-network").is_none());
        assert!(cx.debug_bounds("utility-connect-sftp").is_none());

        let check_dialog = |cx: &mut gpui::VisualTestContext, prefilled: bool| {
            assert_eq!(cx.windows().len(), 2);
            let dialog = cx.read_entity(&view, |view, _| {
                assert!(view.open_utility_menu.is_none());
                view.active_dialog_window.unwrap()
            });
            cx.cx.update(|app| {
                dialog
                    .downcast::<ConnectDialog>()
                    .unwrap()
                    .update(app, |dialog, window, cx| {
                        assert_eq!(dialog.site.as_ref(), prefilled.then_some(&saved));
                        assert_eq!(
                            dialog.name.read(cx).content(),
                            if prefilled { "Team files" } else { "" }
                        );
                        assert_eq!(
                            dialog.address.read(cx).content(),
                            if prefilled { address } else { "" }
                        );
                        assert!(dialog.address.read(cx).focus_handle(cx).is_focused(window));
                        assert!(!dialog.expanded);
                        assert!(dialog.search.is_none());
                        window.remove_window();
                    })
                    .unwrap();
            });
            cx.run_until_parked();
            assert_eq!(cx.windows().len(), 1);
        };

        click(cx, "utility-new");
        let connect = cx.debug_bounds("utility-new-connect").unwrap();
        for row in [
            "utility-new-folder",
            "utility-new-file",
            "utility-new-shortcut",
        ] {
            assert!(cx.debug_bounds(row).unwrap().bottom() < connect.top());
        }
        click(cx, "utility-new-connect");
        check_dialog(cx, false);

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.path = remote.provider_path();
                view.sidebar_settings.remote = vec![saved.clone()];
                view.sidebar_sections.network_drives = vec![SidebarItem {
                    path: view.path.clone(),
                    label: "Team files".into(),
                    kind: SidebarItemKind::Remote(NetworkDriveState::Disconnected),
                    configured_index: None,
                }];
                cx.notify();
            });
        });
        cx.run_until_parked();
        click(cx, "utility-connect-sftp");
        check_dialog(cx, true);
        click(cx, "utility-new");
        click(cx, "utility-new-connect");
        check_dialog(cx, false);

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.navigate_to_sidebar_group(SidebarGroupKind::Network, cx);
                cx.notify();
            });
        });
        cx.run_until_parked();
        click(cx, "utility-connect-sftp");
        check_dialog(cx, false);
        click(cx, "utility-new");
        let menu = cx.debug_bounds("utility-menu").unwrap();
        let connect = cx.debug_bounds("utility-new-connect").unwrap();
        assert!(connect.top() - menu.top() <= px(8.0));
        assert!(menu.bottom() - connect.bottom() <= px(8.0));
        click(cx, "utility-new-connect");
        check_dialog(cx, false);
    }

    #[test]
    fn detects_server_types_without_guessing_from_ports() {
        for (input, expected) in [
            ("  ", AddressKind::Empty),
            ("SFTP://host/photos", AddressKind::Sftp),
            ("alice@nas:2222/photos", AddressKind::Sftp),
            ("https://nas/device.xml", AddressKind::Media),
            ("HTTP://nas:1338", AddressKind::Media),
            ("nas", AddressKind::Ambiguous),
            ("nas/photos", AddressKind::Ambiguous),
            ("nas:22", AddressKind::Ambiguous),
            ("192.0.2.15:1338", AddressKind::Ambiguous),
            ("[::1]:8200", AddressKind::Ambiguous),
            ("::1", AddressKind::Media),
            ("ftp://host", AddressKind::Invalid),
        ] {
            assert_eq!(address_kind(input), expected, "{input}");
        }
        assert!(sftp_location("sftp://alice:password@nas").is_err());
        assert_eq!(sftp_location("alice@nas/photos").unwrap().path, "/photos");
    }

    fn new_dialog(
        cx: &mut gpui::TestAppContext,
    ) -> (
        Entity<ExplorerView>,
        gpui::WindowHandle<ConnectDialog>,
        gpui::VisualTestContext,
    ) {
        let settings = ExplorerSettings::default();
        cx.set_global(SettingsState::for_test(settings.clone()));
        let path = Path::new("local-folder");
        let explorer = cx.new(|cx| {
            ExplorerView::new_unloaded_with_settings_for_test(
                path.to_path_buf(),
                Some(cx.focus_handle()),
                &settings,
            )
        });
        let window = explorer.update(cx, |view, cx| {
            view.open_connect_dialog(false, cx);
            view.active_dialog_window.unwrap()
        });
        let dialog = window.downcast::<ConnectDialog>().unwrap();
        (
            explorer,
            dialog,
            gpui::VisualTestContext::from_window(window, cx),
        )
    }

    fn click(cx: &mut gpui::VisualTestContext, id: &'static str) {
        let position = cx.debug_bounds(id).expect(id).center();
        cx.simulate_click(position, gpui::Modifiers::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn ambiguous_addresses_offer_an_override_and_remember_manual_save(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_view, dialog, mut cx) = new_dialog(cx);
        crate::dialog_height::settle_dialog_height(&mut cx);
        assert!(cx.debug_bounds("connect-media").is_none());
        assert!(cx.debug_bounds("media-results").is_none());
        assert!(cx.debug_bounds("site-forget").is_none());
        cx.simulate_keystrokes("tab");
        dialog
            .update(&mut cx, |d, window, cx| {
                assert!(d.name.read(cx).focus_handle(cx).is_focused(window));
            })
            .unwrap();
        cx.simulate_keystrokes("shift-tab");
        cx.simulate_input("nas");
        crate::dialog_height::settle_dialog_height(&mut cx);
        let state = |cx: &mut gpui::VisualTestContext| {
            dialog
                .update(cx, |d, _, _| (d.is_media(), d.save()))
                .unwrap()
        };
        assert_eq!(state(&mut cx), (false, true));
        click(&mut cx, "connect-media");
        assert_eq!(state(&mut cx), (true, false));
        click(&mut cx, "save-to-network");
        assert_eq!(state(&mut cx), (true, true));
        click(&mut cx, "connect-sftp");
        click(&mut cx, "connect-media");
        assert_eq!(state(&mut cx), (true, true));
    }

    #[gpui::test]
    fn one_time_sftp_opens_the_folder_without_saving(cx: &mut gpui::TestAppContext) {
        let (view, dialog, mut cx) = new_dialog(cx);
        let location = RemoteLocation::parse("sftp://alice@127.0.0.1:1/music").unwrap();
        dialog
            .update(&mut cx, |d, _, cx| d.select(location.address(), cx))
            .unwrap();
        crate::dialog_height::settle_dialog_height(&mut cx);
        click(&mut cx, "save-to-network");
        dialog
            .update(&mut cx, |d, window, cx| {
                assert!(d.address.read(cx).focus_handle(cx).is_focused(window));
            })
            .unwrap();
        click(&mut cx, "site-connect");
        cx.cx.update(|app| {
            assert_eq!(view.read(app).path, location.provider_path());
            assert!(
                app.global::<SettingsState>()
                    .value
                    .sidebar
                    .remote
                    .is_empty()
            );
        });
    }

    #[gpui::test]
    fn changing_a_saved_site_to_media_drops_only_the_inherited_name(cx: &mut gpui::TestAppContext) {
        let site = RemoteSidebarItem {
            address: "sftp://alice@nas".into(),
            path: "/music".into(),
            label: Some("Team files".into()),
        };
        let mut settings = ExplorerSettings::default();
        settings.sidebar.remote = vec![site.clone()];
        cx.set_global(SettingsState::for_test(settings.clone()));
        let view = cx.new(|cx| {
            ExplorerView::new_unloaded_with_settings_for_test(
                RemoteLocation::from_bookmark(&site)
                    .unwrap()
                    .provider_path(),
                Some(cx.focus_handle()),
                &settings,
            )
        });
        let window = view.update(cx, |view, cx| {
            view.open_connect_dialog(true, cx);
            view.active_dialog_window.unwrap()
        });
        let dialog = window.downcast::<ConnectDialog>().unwrap();
        let mut cx = gpui::VisualTestContext::from_window(window, cx);
        crate::dialog_height::settle_dialog_height(&mut cx);
        assert!(cx.debug_bounds("site-forget").is_some());
        dialog
            .update(&mut cx, |d, _, cx| d.select("http://nas:1338".into(), cx))
            .unwrap();
        cx.run_until_parked();
        assert!(cx.debug_bounds("site-forget").is_none());
        dialog
            .update(&mut cx, |d, _, cx| {
                assert!(d.is_media());
                assert!(!d.save());
                assert!(d.site.is_none());
                assert!(d.name.read(cx).content().is_empty());
                assert_eq!(
                    cx.global::<SettingsState>().value.sidebar.remote,
                    vec![site]
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn discovery_suggests_names_and_collapses_without_losing_input(cx: &mut gpui::TestAppContext) {
        let (_view, dialog, mut cx) = new_dialog(cx);
        let height = crate::dialog_height::settle_dialog_height(&mut cx).height;
        let search = cx.debug_bounds("media-search").unwrap();
        assert!(search.bottom() < cx.debug_bounds("connect-address-label").unwrap().top());
        dialog
            .update(&mut cx, |d, _, cx| {
                // Simulate discovery results without sending network traffic.
                d.expanded = true;
                for i in 0..2 {
                    d.results.push(Server {
                        id: format!("uuid:{i}"),
                        name: format!("Library {i}"),
                        address: format!("http://nas:{}/root.xml", 8200 + i),
                    });
                }
                cx.notify();
            })
            .unwrap();
        assert!(crate::dialog_height::settle_dialog_height(&mut cx).height > height);
        let results = cx.debug_bounds("media-results").unwrap();
        assert!(search.bottom() < results.top());
        assert!(results.bottom() < cx.debug_bounds("connect-address-label").unwrap().top());
        click(&mut cx, "media-server-0");
        dialog
            .update(&mut cx, |d, _, cx| {
                assert!(d.is_media());
                assert!(!d.save());
                assert!(d.name.read(cx).content().is_empty());
                assert_eq!(d.name.read(cx).placeholder(), "Library 0");
                d.name.update(cx, |field, cx| {
                    field.set_content("My music".into(), false);
                    cx.notify();
                });
            })
            .unwrap();
        cx.simulate_keystrokes("down");
        // Move back through Refresh to the search toggle, then collapse with the mouse.
        cx.simulate_keystrokes("shift-tab shift-tab");
        dialog
            .update(&mut cx, |d, window, cx| {
                assert!(!d.address.read(cx).focus_handle(cx).is_focused(window));
            })
            .unwrap();
        click(&mut cx, "media-search");
        crate::dialog_height::settle_dialog_height(&mut cx);
        assert!(cx.debug_bounds("media-results").is_none());
        dialog
            .update(&mut cx, |d, window, cx| {
                assert!(d.address.read(cx).focus_handle(cx).is_focused(window));
            })
            .unwrap();
        cx.simulate_keystrokes("down");
        dialog
            .update(&mut cx, |d, _, cx| {
                assert!(!d.expanded && d.results.is_empty() && d.search.is_none());
                assert_eq!(d.address.read(cx).content(), "http://nas:8201/root.xml");
                assert_eq!(d.name.read(cx).content(), "My music");
                assert_eq!(d.name.read(cx).placeholder(), "Library 1");
            })
            .unwrap();
    }

    #[gpui::test]
    fn site_dialog_fits_actions_with_and_without_wrapped_error(cx: &mut gpui::TestAppContext) {
        let (_view, dialog, mut cx) = new_dialog(cx);
        let check_bottom_padding = |cx: &mut gpui::VisualTestContext| {
            let size = crate::dialog_height::settle_dialog_height(cx);
            let height = size.height;
            let connect = cx.debug_bounds("site-connect").unwrap();
            let cancel = cx.debug_bounds("site-cancel").unwrap();
            assert_eq!(cancel.left() - connect.right(), px(8.));
            assert_eq!(cancel.right(), size.width - px(20.));
            for id in ["site-connect", "site-cancel"] {
                let bottom = cx.debug_bounds(id).unwrap().bottom();
                assert!((height - bottom - px(20.)).abs() <= px(1.0));
            }
            height
        };

        let initial_height = check_bottom_padding(&mut cx);
        dialog
            .update(&mut cx, |dialog, _, cx| {
                dialog.error = Some("Could not save the site settings. ".repeat(8));
                cx.notify();
            })
            .unwrap();
        assert!(check_bottom_padding(&mut cx) >= initial_height + px(46.0));
    }

    #[test]
    fn local_folder_starts_with_blank_site_name_and_address() {
        let (original, name, address) =
            site_dialog_initial_values(Some(Path::new("local-folder")), &[]);
        assert!(original.is_none());
        assert!(name.is_empty());
        assert!(address.is_empty());
    }

    #[test]
    fn saved_sftp_location_prefills_site_name_and_address() {
        let location = RemoteLocation::parse("sftp://alice@example.com:2222/team").unwrap();
        let saved = RemoteSidebarItem {
            address: location.site.trim_end_matches('/').to_owned(),
            path: location.path.clone(),
            label: Some("Team files".to_owned()),
        };
        let (original, name, address) =
            site_dialog_initial_values(Some(&location.provider_path()), &[saved.clone()]);
        assert_eq!(original, Some(saved));
        assert_eq!(name, "Team files");
        assert_eq!(address, "sftp://alice@example.com:2222/team");
    }
}
