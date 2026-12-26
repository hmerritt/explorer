//! The docked host shares the Properties model and field renderers with the
//! standalone dialog. Only the outer column owns vertical scrolling.
use super::*;
use crate::explorer::{archive_fs, portable_devices, remote_fs, render, trash};
use gpui::{CursorStyle, DispatchPhase, HitboxBehavior, MouseButton, PromptButton, PromptLevel};

const MIN_WIDTH: f32 = 280.;
const MIN_FILES_WIDTH: f32 = 160.;
const SCAN_DELAY: Duration = Duration::from_millis(400);

#[derive(Default)]
pub(in crate::explorer) struct DetailsPane {
    editor: Option<Entity<PropertiesDialog>>,
    revision: u64,
    remote: Option<RemoteDetails>,
    drag: Option<Resize>,
}

struct RemoteDetails {
    path: PathBuf,
    extra: Vec<(&'static str, String)>,
    _task: Task<()>,
}

struct Resize {
    start: f32,
    original: f32,
    width: f32,
}

type Continuation = Box<dyn FnOnce(&mut Window, &mut App)>;

pub(super) struct InlineProperties {
    pub(super) width: f32,
    pub(super) bounds: Bounds<Pixels>,
    pub(super) cached_size: Option<u64>,
    search_results: Option<usize>,
    pub(super) visible_sections: Vec<PropertyTab>,
    confirming: bool,
    pub(super) after_apply: Option<Continuation>,
}

impl DetailsPane {
    pub(in crate::explorer) fn deactivate(&mut self, cx: &App) {
        self.drag = None;
        self.remote = None;
        if !self
            .editor
            .as_ref()
            .is_some_and(|editor| editor.read(cx).busy_or_dirty())
        {
            self.editor = None;
        }
    }
}

fn pane_width(available: f32, preferred: f32) -> Option<f32> {
    let max = available - MIN_FILES_WIDTH;
    (max >= MIN_WIDTH).then(|| preferred.clamp(MIN_WIDTH, max))
}

impl ExplorerView {
    pub(in crate::explorer) fn details_pane_enabled(&self, cx: &App) -> bool {
        !self.is_sidebar_group_view()
            && cx
                .try_global::<SettingsState>()
                .is_some_and(|s| s.value.view.details_pane)
    }

    pub(in crate::explorer) fn toggle_details_pane(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_utility_menu = None;
        self.close_context_menu();
        self.cancel_pending_click_rename();
        if self.is_sidebar_group_view() || !self.commit_active_rename_before_interaction(window, cx)
        {
            return;
        }
        if self.details_pane_enabled(cx) {
            request_hide(window, cx);
        } else {
            crate::settings::set_details_pane(true, cx);
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(in crate::explorer) fn details_width(&self, window: &Window, cx: &App) -> Option<f32> {
        if !self.details_pane_enabled(cx) {
            return None;
        }
        let width = f32::from(window.bounds().size.width);
        let sidebar = render::effective_sidebar_layout_width(
            self.sidebar_width,
            width,
            self.sidebar_auto_hide_expanded,
        );
        let preferred = self
            .details_pane
            .drag
            .as_ref()
            .map(|d| d.width)
            .unwrap_or(cx.global::<SettingsState>().value.view.details_pane_width as f32);
        pane_width(width - sidebar, preferred)
    }

    pub(in crate::explorer) fn render_details_pane(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let Some(width) = self.details_width(window, cx) else {
            self.details_pane.deactivate(cx);
            return None;
        };
        let selected = &self.selection.selected_indices;
        let single = selected.first().and_then(|ix| self.entries.get(*ix));
        let path = single.map_or(self.path.as_path(), |entry| entry.path.as_path());
        let summary = selected.len() > 1
            || self.is_trash_view()
            || archive_fs::is_archive_path(path)
            || portable_devices::is_portable_path(path)
            || remote_fs::is_remote(path);
        if self
            .details_pane
            .editor
            .as_ref()
            .is_some_and(|entity| summary || entity.read(cx).target.paths[0] != path)
        {
            self.details_pane.deactivate(cx);
        }
        let revision_changed = self.details_pane.revision != self.directory_load_generation;
        if selected.len() <= 1 && remote_fs::is_remote(path) {
            if revision_changed
                || self
                    .details_pane
                    .remote
                    .as_ref()
                    .is_none_or(|r| r.path != path)
            {
                self.details_pane.remote = Some(RemoteDetails::load(path.to_owned(), cx));
                self.details_pane.revision = self.directory_load_generation;
            }
        } else {
            self.details_pane.remote = None;
        }
        if self.details_pane.editor.is_none() && !summary {
            let explorer = cx.weak_entity();
            let date_format = self.date_format.clone();
            let target = PropertyTarget {
                paths: vec![path.to_owned()],
            };
            let editor = cx.new(|cx| {
                cx.on_release(|dialog: &mut PropertiesDialog, cx| dialog.release(cx))
                    .detach();
                let mut editor =
                    PropertiesDialog::new(target, explorer, date_format, cx.focus_handle(), cx);
                editor.inline = Some(InlineProperties {
                    width,
                    bounds: Bounds::default(),
                    cached_size: None,
                    search_results: None,
                    visible_sections: Vec::new(),
                    confirming: false,
                    after_apply: None,
                });
                editor
            });
            register_editor(&editor, window, cx);
            self.details_pane.revision = self.directory_load_generation;
            self.details_pane.editor = Some(editor);
        }
        let contents = if let Some(editor) = &self.details_pane.editor {
            let cached_size = single.and_then(|entry| entry.size).or_else(|| {
                cx.try_global::<crate::explorer::folder_size::FolderSizeCache>()
                    .and_then(|cache| cache.get(path))
            });
            let search_results =
                (selected.is_empty() && self.search_is_active()).then_some(self.entries.len());
            editor.update(cx, |editor, cx| {
                if (self.details_pane.revision != self.directory_load_generation
                    || editor.date_format != self.date_format)
                    && !editor.busy_or_dirty()
                    && editor.target.paths[0] == path
                {
                    self.details_pane.revision = self.directory_load_generation;
                    editor.date_format.clone_from(&self.date_format);
                    editor.start_snapshot_task(cx);
                }
                let pane = editor.inline.as_mut().unwrap();
                if pane.width != width
                    || pane.cached_size != cached_size
                    || pane.search_results != search_results
                {
                    pane.width = width;
                    pane.cached_size = cached_size;
                    pane.search_results = search_results;
                    cx.notify();
                }
            });
            editor.clone().into_any_element()
        } else {
            self.details_summary(single, cx)
        };
        Some(
            div()
                .id("details-pane")
                .debug_selector(|| "details-pane".into())
                .relative()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .w(px(width))
                .h_full()
                .min_h(px(0.))
                .bg(rgb(0xffffff))
                .border_l_1()
                .border_color(rgb(PROPERTIES_BORDER))
                .text_color(rgb(0x1f1f1f))
                .text_size(px(12.))
                .font(self.font.clone())
                .child(contents)
                .child(self.details_resize_handle(width, cx))
                .into_any_element(),
        )
    }

    fn provider_label(&self, path: &Path) -> String {
        remote_fs::display_address(path)
            .or_else(|| portable_devices::display_address(path))
            .unwrap_or_else(|| self.address_text_for_path(path))
    }

    fn summary_rows(&self, single: Option<&FileEntry>) -> (String, Vec<(&'static str, String)>) {
        let selected = &self.selection.selected_indices;
        let mut rows = Vec::new();
        let title;
        if selected.len() > 1 || (self.is_trash_view() && selected.is_empty()) {
            let bin = selected.is_empty();
            let summary = if bin {
                Summary::of(self.all_entries.iter())
            } else {
                Summary::of(selected.iter().filter_map(|ix| self.entries.get(*ix)))
            };
            title = if bin {
                trash::label().to_owned()
            } else {
                format!("{} items selected", selected.len().separate_with_commas())
            };
            rows.push(("Files", summary.files.separate_with_commas()));
            rows.push(("Folders", summary.folders.separate_with_commas()));
            if let Some(bytes) = summary.total {
                rows.push(("Total size", format_size(Some(bytes))))
            }
        } else if let Some(entry) = single {
            title = entry.name.clone();
            rows.push(("Type", entry.type_label()));
            if self.is_trash_view() {
                rows.push((
                    "Original location",
                    trash::cached(&entry.path)
                        .map(|e| e.original_location())
                        .unwrap_or_else(|| "Unknown".into()),
                ));
                rows.push((
                    "Date deleted",
                    format_timestamp(entry.modified, &self.date_format),
                ));
            } else {
                let parent = archive_fs::parent(&entry.path)
                    .or_else(|| remote_fs::parent(&entry.path))
                    .or_else(|| portable_devices::parent(&entry.path));
                rows.push((
                    "Location",
                    self.provider_label(parent.as_deref().unwrap_or(&self.path)),
                ));
                if entry.modified.is_some() {
                    rows.push((
                        "Modified",
                        format_timestamp(entry.modified, &self.date_format),
                    ))
                }
            }
            if entry.size.is_some() {
                rows.push(("Size", format_size(entry.size)))
            }
        } else {
            title = self.provider_label(&self.path);
            rows.push(("Items", self.all_entries.len().separate_with_commas()));
            if self.search_is_active() {
                rows.push(("Search results", self.entries.len().separate_with_commas()));
            }
        }
        if let Some(remote) = &self.details_pane.remote {
            rows.extend(remote.extra.iter().cloned());
        }
        (title, rows)
    }

    fn details_summary(&self, single: Option<&FileEntry>, cx: &mut Context<Self>) -> AnyElement {
        let (title, rows) = self.summary_rows(single);
        div()
            .id("details-summary")
            .size_full()
            .overflow_y_scroll()
            .p(px(16.))
            .child(div().text_size(px(15.)).child(title))
            .child(heading("General"))
            .children(rows.into_iter().map(|(label, value)| {
                div()
                    .id(label)
                    .py(px(5.))
                    .flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .w(px(108.))
                            .flex_shrink_0()
                            .text_color(rgb(PROPERTIES_MUTED_TEXT))
                            .child(label),
                    )
                    .child(div().min_w(px(0.)).flex_1().child(value.clone()))
                    .on_click(
                        cx.listener(move |_, _, _, cx| {
                            copy_property_to_clipboard(label, &value, cx)
                        }),
                    )
            }))
            .into_any_element()
    }

    fn details_resize_handle(&self, width: f32, cx: &Context<Self>) -> AnyElement {
        let view = cx.entity();
        div()
            .id("details-resize")
            .debug_selector(|| "details-resize".into())
            .absolute()
            .top_0()
            .left(px(-3.))
            .h_full()
            .w(px(7.))
            .cursor(CursorStyle::ResizeColumn)
            .child(
                canvas(
                    |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal).id,
                    move |_, hitbox, window, _| {
                        let down = view.clone();
                        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture
                                && event.button == MouseButton::Left
                                && hitbox.is_hovered(window)
                            {
                                down.update(cx, |view, cx| {
                                    view.details_pane.drag = Some(Resize {
                                        start: event.position.x.into(),
                                        original: width,
                                        width,
                                    });
                                    cx.stop_propagation();
                                });
                            }
                        });
                        let moving = view.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture
                                && event.pressed_button == Some(MouseButton::Left)
                            {
                                moving.update(cx, |view, cx| {
                                    if let Some(drag) = view.details_pane.drag.as_mut() {
                                        drag.width = (drag.original + drag.start
                                            - f32::from(event.position.x))
                                        .max(MIN_WIDTH);
                                        cx.stop_propagation();
                                        cx.notify();
                                    }
                                });
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture && event.button == MouseButton::Left
                            {
                                view.update(cx, |view, cx| {
                                    let width = view.details_width(window, cx);
                                    if view.details_pane.drag.take().is_some() {
                                        if let Some(width) = width {
                                            crate::settings::set_details_pane_width(
                                                width.round() as u32,
                                                cx,
                                            );
                                        }
                                        cx.stop_propagation();
                                        cx.notify();
                                    }
                                });
                            }
                        });
                    },
                )
                .size_full(),
            )
            .into_any_element()
    }
}

impl RemoteDetails {
    fn load(path: PathBuf, cx: &mut Context<ExplorerView>) -> Self {
        let target = path.clone();
        // Show cached listing fields immediately. Avoid a network stat for
        // every intermediate row during keyboard navigation.
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SCAN_DELAY).await;
            let request = target.clone();
            let Ok(item) = cx
                .background_executor()
                .spawn(async move { collect_remote_property_item(&request) })
                .await
            else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                let Some(remote) = view
                    .details_pane
                    .remote
                    .as_mut()
                    .filter(|r| r.path == target)
                else {
                    return;
                };
                for (label, value) in [
                    ("Owner", item.owner),
                    ("Group", item.group),
                    ("Permissions", item.permission_summary),
                ] {
                    if let Some(value) = value {
                        remote.extra.push((label, value));
                    }
                }
                if item.accessed.is_some() {
                    remote.extra.push((
                        "Accessed",
                        format_timestamp(item.accessed, &view.date_format),
                    ));
                }
                cx.notify();
            });
        });
        Self {
            path,
            extra: Vec::new(),
            _task: task,
        }
    }
}

struct Summary {
    files: usize,
    folders: usize,
    total: Option<u64>,
}

impl Summary {
    fn of<'a>(entries: impl Iterator<Item = &'a FileEntry>) -> Self {
        let mut summary = Self {
            files: 0,
            folders: 0,
            total: Some(0),
        };
        for entry in entries {
            if entry.is_directory_like() {
                summary.folders += 1;
                summary.total = None;
            } else {
                summary.files += 1;
                summary.total = summary
                    .total
                    .zip(entry.size)
                    .and_then(|(a, b)| a.checked_add(b));
            }
        }
        summary
    }
}

pub(super) fn heading(label: &'static str) -> Div {
    div()
        .w_full()
        .flex_shrink_0()
        .border_t_1()
        .border_color(rgb(0xe5e5e5))
        .pt(px(12.))
        .mt(px(12.))
        .pb(px(6.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_size(px(13.))
        .child(label)
}

impl PropertiesDialog {
    fn busy_or_dirty(&self) -> bool {
        self.has_changes()
            || self.apply_task.is_some()
            || self.inline.as_ref().is_some_and(|p| p.confirming)
    }

    pub(super) fn schedule_inline_tree_summary(&mut self, cx: &mut Context<Self>) {
        if !self
            .ready_snapshot()
            .is_some_and(snapshot_needs_tree_summary)
        {
            return;
        }
        // One editor belongs to one target. Replacing it drops both this timer
        // and any scan that has already started.
        self.tree_summary_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SCAN_DELAY).await;
            let _ = this.update(cx, |editor, cx| editor.start_tree_summary_task(cx));
        }));
    }

    fn render_inline_details(
        &mut self,
        snapshot: &PropertySnapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut body = div()
            .w_full()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .child(heading("Details"));
        let mut index = 0;
        for group in self.detail_groups_for_render_cached(snapshot) {
            let file = group.kind == PropertyDetailGroupKind::File;
            if !file {
                body = body.child(detail_group_header(&group.title))
            }
            for field in &group.details {
                if file
                    && matches!(
                        field.name.as_str(),
                        "Name"
                            | "Size"
                            | "Size on disk"
                            | "Directory"
                            | "Item type"
                            | "Accessed"
                            | "Modified"
                            | "Created"
                    )
                {
                    continue;
                }
                body = body.child(detail_row(
                    index,
                    &field.name,
                    &field.value,
                    PROPERTIES_LABEL_WIDTH,
                    cx,
                ));
                index += 1;
            }
        }
        if single_file_path(&snapshot.target, snapshot.item_kind).is_some() {
            let mut checksums = Vec::new();
            push_checksum_detail_rows(
                &self.checksum_state,
                &mut checksums,
                &mut index,
                PROPERTIES_LABEL_WIDTH,
                cx,
            );
            body = body.children(checksums);
        }
        body
    }

    // A section becomes active the first time it approaches the viewport.
    // Cache that decision so scrolling back doesn't restart a decoder or probe.
    fn section_trigger(tab: PropertyTab, cx: &Context<Self>) -> Div {
        let editor = cx.weak_entity();
        div().h(px(1.)).w_full().flex_shrink_0().child(
            canvas(
                move |bounds, window, _| {
                    let clip = window.content_mask().bounds;
                    bounds.top() < clip.bottom() + px(100.)
                },
                move |_, near, window, cx| {
                    if near {
                        window.defer(cx, move |_, cx| {
                            let _ = editor.update(cx, |editor, cx| {
                                let inline = editor.inline.as_mut().unwrap();
                                if inline.visible_sections.contains(&tab) {
                                    return;
                                }
                                inline.visible_sections.push(tab);
                                match tab {
                                    PropertyTab::Details => editor.start_details_task(cx),
                                    PropertyTab::Code => editor.start_code_task(cx),
                                    PropertyTab::Cover => editor.start_cover_task(cx),
                                    PropertyTab::Spectrum => editor.start_spectrum_task(cx),
                                    PropertyTab::Frames => editor.start_frames_task(cx),
                                    PropertyTab::Image | PropertyTab::General => {}
                                }
                                cx.notify();
                            });
                        });
                    }
                },
            )
            .size_full(),
        )
    }

    fn inline_sections(
        &mut self,
        snapshot: &PropertySnapshot,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let width = self.inline.as_ref().unwrap().width;
        let mut column = div()
            .flex()
            .flex_col()
            .w_full()
            .min_w(px(0.))
            .flex_shrink_0()
            .p(px(16.))
            .child(self.general_body(snapshot, window, cx).flex_shrink_0());
        if let Some(count) = self.inline.as_ref().unwrap().search_results {
            column = column.child(property_row(
                "details-search-results",
                "Search results:",
                count.separate_with_commas(),
                cx,
            ));
        }
        for (section, label) in property_tabs_for_snapshot(Some(snapshot)) {
            if section == PropertyTab::General {
                continue;
            }
            let active = self
                .inline
                .as_ref()
                .unwrap()
                .visible_sections
                .contains(&section);
            if !active {
                column = column.child(Self::section_trigger(section, cx));
            }
            if section == PropertyTab::Details {
                column = column.child(self.render_inline_details(snapshot, cx));
                continue;
            }
            column = column.child(heading(label));
            if !active {
                column = column.child(div().h(px(100.)).flex_shrink_0().child("Loading…"));
                continue;
            }
            if section == PropertyTab::Code {
                column = column.child(self.code_body(cx).flex_shrink_0());
                continue;
            }
            if section == PropertyTab::Frames {
                column = column.child(self.inline_frames(cx));
                continue;
            }
            let media = match section {
                PropertyTab::Image => self.render_image(snapshot, window, cx),
                PropertyTab::Cover => self.render_cover(snapshot, window, cx),
                PropertyTab::Spectrum => self.render_spectrum(snapshot, cx),
                _ => unreachable!(),
            };
            column = column.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .w_full()
                    .h(px(width.clamp(260., 520.)))
                    .overflow_hidden()
                    .child(media),
            );
        }
        column
    }

    fn inline_frames(&self, cx: &mut Context<Self>) -> Div {
        let mut body = div().flex().flex_col().w_full().flex_shrink_0();
        match &self.frames_state {
            PropertyFramesState::NotStarted => body,
            PropertyFramesState::Failed(error) => body.child(error_message(error)),
            PropertyFramesState::Ready(frames) | PropertyFramesState::Loading(frames) => {
                if !frames.is_empty() {
                    body = body.child(frame_thumbnail_list(frames, cx));
                }
                if matches!(self.frames_state, PropertyFramesState::Loading(_)) {
                    body = body.child(linear_indeterminate(
                        "inline-frames-loading",
                        LinearProgressStyle::explorer_copy_green(),
                    ));
                } else if frames.is_empty() {
                    body = body.child("No video frames are available.")
                }
                body
            }
        }
    }

    pub(super) fn render_inline(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let content = match self.snapshot_state.clone() {
            PropertySnapshotState::Loading => centered_message("Loading properties…"),
            PropertySnapshotState::Failed(message) => error_message(&message),
            PropertySnapshotState::Ready(snapshot)
                if snapshot.item_kind == PropertyItemKind::Missing =>
            {
                error_message("This item is no longer available.")
            }
            PropertySnapshotState::Ready(snapshot) => self
                .inline_sections(&snapshot, window, cx)
                .into_any_element(),
        };
        let can_edit = self.has_changes()
            && self.apply_task.is_none()
            && !self.inline.as_ref().unwrap().confirming;
        let entity = cx.weak_entity();
        let body = div()
            .id("inline-property-sections")
            .debug_selector(|| "inline-property-sections".into())
            .flex_1()
            .min_h(px(0.))
            .min_w(px(0.))
            .overflow_y_scroll()
            .scrollbar_width(px(0.))
            .track_scroll(&self.details_scroll_handle)
            .on_scroll_wheel(cx.listener(|_, _: &ScrollWheelEvent, _, cx| cx.notify()))
            .child(content);
        let actions =
            div()
                .flex()
                .flex_shrink_0()
                .justify_end()
                .gap(px(8.))
                .p(px(10.))
                .border_t_1()
                .border_color(rgb(PROPERTIES_BORDER))
                .bg(rgb(0xf8f8f8))
                .child(
                    property_button("details-revert", "Revert", can_edit, window.scale_factor())
                        .when(can_edit, |b| {
                            b.on_click(cx.listener(|editor, _, _, cx| {
                                editor.revert_inline(cx);
                                cx.stop_propagation();
                            }))
                        }),
                )
                .child(
                    property_button("details-apply", "Apply", can_edit, window.scale_factor())
                        .when(can_edit, |b| {
                            b.on_click(cx.listener(|editor, _, _, cx| {
                                editor.apply_changes(false, None, cx);
                                cx.stop_propagation();
                            }))
                        }),
                );
        div()
            .id("inline-properties")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .min_h(px(0.))
            .on_action(cx.listener(
                |editor, _: &crate::explorer::ToggleDetailsPane, window, cx| {
                    let explorer = editor.explorer.clone();
                    window.defer(cx, move |window, cx| {
                        let _ =
                            explorer.update(cx, |view, cx| view.toggle_details_pane(window, cx));
                    });
                },
            ))
            .on_action(cx.leaving_item(
                |editor, _: &crate::image_viewer::ImageOpenNext, window, cx| {
                    editor.select_image(true, window, cx)
                },
            ))
            .on_action(cx.leaving_item(
                |editor, _: &crate::image_viewer::ImageOpenPrevious, window, cx| {
                    editor.select_image(false, window, cx)
                },
            ))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .child(body)
                    .when(self.details_scrollbar_metrics().is_some(), |row| {
                        row.child(self.render_details_scrollbar(cx))
                    }),
            )
            .when_some(self.apply_error.as_ref(), |pane, error| {
                pane.child(error_message(error))
            })
            .child(actions)
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let _ = entity.update(cx, |editor, _| {
                            editor.inline.as_mut().unwrap().bounds = bounds
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .children(self.render_image_copy_context_menu_overlay(window, cx))
            .into_any_element()
    }

    fn select_image(&self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.explorer.update(cx, |view, cx| {
            let Some(current) = view
                .entries
                .iter()
                .position(|entry| entry.path == self.target.paths[0])
            else {
                return;
            };
            let count = view.entries.len();
            for step in 1..count {
                let ix = if forward {
                    (current + step) % count
                } else {
                    (current + count - step) % count
                };
                let entry = &view.entries[ix];
                if !entry.is_directory_like() && path_may_have_image_preview(&entry.path) {
                    view.select_single_index(ix);
                    if let Some(focus) = &view.focus_handle {
                        focus.focus(window);
                    }
                    cx.notify();
                    break;
                }
            }
        });
        cx.stop_propagation();
    }

    pub(super) fn revert_inline(&mut self, cx: &mut Context<Self>) {
        if let Some(snapshot) = self.ready_snapshot() {
            self.draft = EditablePropertyDraft::from_snapshot(snapshot);
            self.apply_error = None;
            cx.notify();
        }
    }
}

// A global hide affects every Explorer window. Keep weak references so the
// registry never prolongs the lifetime of a tab or a background scan.
#[derive(Default)]
struct InlineEditors(Vec<(gpui::WindowId, WeakEntity<PropertiesDialog>)>);
impl Global for InlineEditors {}

fn register_editor(editor: &Entity<PropertiesDialog>, window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let editors = &mut cx.default_global::<InlineEditors>().0;
    editors.retain(|(_, e)| e.upgrade().is_some());
    if !editors.iter().any(|(other, _)| *other == id) {
        window.on_window_should_close(cx, may_close_window);
    }
    cx.global_mut::<InlineEditors>()
        .0
        .push((id, editor.downgrade()));
}

fn pending_editor(window: Option<&Window>, cx: &App) -> Option<Entity<PropertiesDialog>> {
    let id = window.map(|w| w.window_handle().window_id());
    cx.try_global::<InlineEditors>()?
        .0
        .iter()
        .filter(|(owner, _)| id.is_none_or(|id| id == *owner))
        .filter_map(|(_, weak)| weak.upgrade())
        .find(|editor| editor.read(cx).busy_or_dirty())
}

pub(in crate::explorer) fn has_pending_edits(window: &Window, cx: &App) -> bool {
    pending_editor(Some(window), cx).is_some()
}

fn request_hide(window: &mut Window, cx: &mut App) {
    if let Some(editor) = pending_editor(None, cx) {
        confirm(editor, window, cx, Box::new(request_hide));
    } else {
        crate::settings::set_details_pane(false, cx);
    }
}

pub(crate) fn may_close_window(window: &mut Window, cx: &mut App) -> bool {
    let Some(editor) = pending_editor(Some(window), cx) else {
        return true;
    };
    confirm(
        editor,
        window,
        cx,
        Box::new(|window, _| window.remove_window()),
    );
    false
}

fn confirm(
    editor: Entity<PropertiesDialog>,
    window: &mut Window,
    cx: &mut App,
    next: Continuation,
) {
    cx.stop_propagation();
    editor.update(cx, |dialog, cx| {
        let inline = dialog.inline.as_mut().unwrap();
        if inline.confirming || dialog.apply_task.is_some() {
            return;
        }
        inline.confirming = true;
        cx.notify();
        let message = format!("Apply changes to “{}”?", dialog.target.paths[0].display());
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            None,
            &[
                PromptButton::new("Apply"),
                PromptButton::new("Discard"),
                PromptButton::cancel("Cancel"),
            ],
            cx,
        );
        cx.spawn_in(window, async move |editor, cx| {
            let response = answer.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                let inline = editor.inline.as_mut().unwrap();
                inline.confirming = false;
                match response {
                    Ok(0) => {
                        inline.after_apply = Some(next);
                        editor.apply_changes(false, Some(window.window_handle()), cx);
                    }
                    Ok(1) => {
                        editor.revert_inline(cx);
                        window.defer(cx, next);
                    }
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    });
}

// Hold the requested command itself. Replaying pointer coordinates after an
// asynchronous save could activate an entirely different file.
pub(in crate::explorer) trait DetailsGuard<T: 'static> {
    fn leaving_item<E: Clone + 'static>(
        &self,
        handler: impl Fn(&mut T, &E, &mut Window, &mut Context<T>) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        self.leaving_item_if(|_, _| true, handler)
    }
    fn leaving_item_if<E: Clone + 'static>(
        &self,
        changes_target: impl Fn(&T, &E) -> bool + 'static,
        handler: impl Fn(&mut T, &E, &mut Window, &mut Context<T>) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static;
}
impl<T: 'static> DetailsGuard<T> for Context<'_, T> {
    fn leaving_item_if<E: Clone + 'static>(
        &self,
        changes_target: impl Fn(&T, &E) -> bool + 'static,
        handler: impl Fn(&mut T, &E, &mut Window, &mut Context<T>) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let receiver = self.weak_entity();
        let listener = std::rc::Rc::new(self.listener(handler));
        move |event, window, cx| {
            if let Some(editor) = pending_editor(Some(window), cx)
                && let Some(receiver) = receiver.upgrade()
                && changes_target(receiver.read(cx), event)
            {
                let event = event.clone();
                let listener = listener.clone();
                confirm(
                    editor,
                    window,
                    cx,
                    Box::new(move |window, cx| listener(&event, window, cx)),
                );
            } else {
                listener(event, window, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explorer::test_support::TempDir;
    use crate::settings::{ExplorerSettings, SidebarGroupKind};
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    #[test]
    fn details_width_reserves_room_for_files() {
        assert_eq!(pane_width(960., 360.), Some(360.));
        assert_eq!(pane_width(490., 360.), Some(330.));
        assert_eq!(pane_width(490., 120.), Some(MIN_WIDTH));
        assert_eq!(pane_width(430., 360.), None);
    }

    #[test]
    fn details_summary_only_totals_known_files() {
        let entry = |dir, bytes| {
            FileEntry::from_provider(PathBuf::from("item"), "item".into(), dir, bytes, None)
        };
        let known = entry(false, Some(16));
        let folder = entry(true, Some(80));
        let unknown = entry(false, None);
        assert_eq!(Summary::of([&known, &known].into_iter()).total, Some(32));
        assert_eq!(Summary::of([&known, &unknown].into_iter()).total, None);
        let mixed = Summary::of([&known, &folder].into_iter());
        assert_eq!((mixed.files, mixed.folders, mixed.total), (1, 1, None));
    }

    fn open(cx: &mut TestAppContext) -> (TempDir, Entity<ExplorerView>, &mut VisualTestContext) {
        let temp = TempDir::new();
        let path = temp.path().to_owned();
        fs::write(path.join("a.txt"), b"abc").unwrap();
        fs::write(path.join("b.txt"), b"1234").unwrap();
        let mut settings = ExplorerSettings::default();
        settings.view.details_pane = true;
        settings.view.native_icons = false;
        cx.update(|app| app.bind_keys(crate::app::platform_key_bindings()));
        cx.set_global(SettingsState::for_test(settings.clone()));
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window);
            ExplorerView::new_with_settings_for_test(path, Some(focus), &settings)
        });
        cx.simulate_resize(size(px(1200.), px(850.)));
        cx.run_until_parked();
        (temp, view, cx)
    }

    fn editor(view: &Entity<ExplorerView>, cx: &VisualTestContext) -> Entity<PropertiesDialog> {
        cx.read_entity(view, |view, _| {
            view.details_pane.editor.clone().expect("inline Properties")
        })
    }

    fn click(cx: &mut VisualTestContext, id: &'static str) {
        let bounds = cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"));
        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn details_pane_follows_selection_and_skips_heading_pages(cx: &mut TestAppContext) {
        let (temp, view, cx) = open(cx);
        let pane = cx.debug_bounds("details-pane").unwrap();
        assert_eq!(pane.size.width, px(360.));
        assert_eq!(pane.right(), px(1200.));
        let folder = editor(&view, cx);
        cx.read_entity(&folder, |dialog, _| {
            assert_eq!(dialog.target.paths[0], temp.path());
            assert!(dialog.tree_summary_task.is_some());
            assert!(dialog.tree_summary_cancel.is_none());
        });
        let weak = folder.downgrade();
        drop(folder);
        click(cx, "explorer-entry-name-hit-0");
        assert!(weak.upgrade().is_none());
        cx.read_entity(&editor(&view, cx), |dialog, _| {
            assert_eq!(dialog.target.paths[0], temp.path().join("a.txt"));
            assert!(matches!(
                dialog.checksum_state,
                PropertyChecksumState::NotRequested
            ));
        });
        cx.dispatch_action(crate::explorer::SelectAll);
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| assert!(view.details_pane.editor.is_none()));
        for group in [
            SidebarGroupKind::Pinned,
            SidebarGroupKind::Drives,
            SidebarGroupKind::Network,
            SidebarGroupKind::Wsl,
        ] {
            cx.update(|_, app| {
                view.update(app, |view, cx| {
                    view.navigate_to_sidebar_group(group, cx);
                    assert!(!view.details_pane_enabled(cx));
                    assert!(cx.global::<SettingsState>().value.view.details_pane);
                    cx.notify();
                })
            });
        }
    }

    #[gpui::test]
    fn details_edits_cancel_discard_and_apply_before_changing_selection(cx: &mut TestAppContext) {
        let (temp, view, cx) = open(cx);
        click(cx, "explorer-entry-name-hit-0");
        let first = editor(&view, cx);
        click(cx, "properties-attribute-readonly");
        cx.read_entity(&first, |dialog, _| assert!(dialog.has_changes()));
        click(cx, "explorer-entry-name-hit-1");
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(first, editor(&view, cx));
        cx.read_entity(&first, |dialog, _| assert!(dialog.has_changes()));
        cx.simulate_keystrokes("alt-shift-p");
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Discard");
        cx.run_until_parked();
        cx.read_entity(&view, |view, cx| assert!(!view.details_pane_enabled(cx)));
        let path = temp.path().join("a.txt");
        let permissions = fs::metadata(&path).unwrap().permissions();
        assert!(!permissions.readonly());
        click(cx, "utility-details-pane");
        click(cx, "properties-attribute-readonly");
        click(cx, "explorer-entry-name-hit-1");
        cx.simulate_prompt_answer("Apply");
        cx.run_until_parked();
        let saved = fs::metadata(&path).unwrap().permissions().readonly();
        fs::set_permissions(&path, permissions).unwrap();
        assert!(saved);
        cx.read_entity(&editor(&view, cx), |dialog, _| {
            assert_eq!(dialog.target.paths[0], temp.path().join("b.txt"))
        });
    }

    #[gpui::test]
    fn trash_shows_deleted_metadata_without_an_editor(cx: &mut TestAppContext) {
        let (temp, view, cx) = open(cx);
        let original = temp.path().join("old").join("lost.txt");
        let mut item = trash::fixture_entry(
            "lost.txt",
            &temp.path().join("a.txt"),
            Some(original.clone()),
        );
        item.deleted = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        let entry = item.file_entry();
        let _fixture = trash::SnapshotFixture::new(vec![item]);
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.path = trash::root();
                view.all_entries = Arc::new(vec![entry.clone()]);
                view.entries = vec![entry.clone()];
                view.clear_selection();
                let (title, rows) = view.summary_rows(None);
                assert_eq!(title, trash::label());
                assert!(rows.contains(&("Files", "1".into())));
                view.select_single_index(0);
                let (title, rows) = view.summary_rows(Some(&entry));
                assert_eq!(title, "lost.txt");
                assert!(rows.contains(&(
                    "Date deleted",
                    format_timestamp(entry.modified, &view.date_format)
                )));
                assert!(rows.contains(&(
                    "Original location",
                    original.parent().unwrap().display().to_string()
                )));
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| assert!(view.details_pane.editor.is_none()));
        click(cx, "utility-details-pane");
        cx.read_entity(&view, |view, cx| assert!(!view.details_pane_enabled(cx)));
    }

    #[gpui::test]
    fn image_scrolls_with_the_pane_and_arrows_follow_the_list(cx: &mut TestAppContext) {
        let (temp, view, cx) = open(cx);
        for name in ["aa.png", "z.png"] {
            image::RgbaImage::new(100, 60)
                .save(temp.path().join(name))
                .unwrap();
        }
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.reload();
                view.select_single_path(&temp.path().join("aa.png"));
                cx.notify();
            })
        });
        cx.run_until_parked();
        let first = editor(&view, cx);
        let footer = cx.debug_bounds("details-apply").unwrap();
        let scroll = cx.read_entity(&first, |editor, _| editor.details_scroll_handle.clone());
        let column = cx.debug_bounds("inline-property-sections").unwrap();
        let wheel = |cx: &mut VisualTestContext, dy: f32| {
            let position = point(column.center().x, column.bottom() - px(95.));
            cx.simulate_mouse_move(position, None, Modifiers::default());
            cx.simulate_event(ScrollWheelEvent {
                position,
                delta: gpui::ScrollDelta::Pixels(point(px(0.), px(dy))),
                ..Default::default()
            });
            cx.run_until_parked();
        };
        wheel(cx, -500.);
        cx.read_entity(&first, |editor, _| assert!(editor.image_viewer.is_some()));
        let bottom = scroll.offset().y;
        assert!(bottom < px(0.));
        wheel(cx, 48.);
        assert!(scroll.offset().y > bottom);
        assert_eq!(cx.debug_bounds("details-apply").unwrap(), footer);
        cx.simulate_click(
            point(column.center().x, column.bottom() - px(100.)),
            Modifiers::default(),
        );
        cx.simulate_keystrokes("right");
        cx.run_until_parked();
        cx.read_entity(&editor(&view, cx), |editor, _| {
            assert_eq!(editor.target.paths[0], temp.path().join("z.png"));
            assert_eq!(editor.details_scroll_handle.offset().y, px(0.));
        });
    }

    #[gpui::test]
    fn delayed_folder_scan_preserves_edited_attributes(cx: &mut TestAppContext) {
        let (_temp, view, cx) = open(cx);
        let folder = editor(&view, cx);
        click(cx, "properties-attribute-readonly");
        cx.executor()
            .advance_clock(SCAN_DELAY - Duration::from_millis(1));
        cx.run_until_parked();
        cx.read_entity(&folder, |editor, _| {
            assert!(editor.ready_snapshot().unwrap().size.is_loading())
        });
        cx.executor().advance_clock(Duration::from_millis(2));
        cx.run_until_parked();
        cx.read_entity(&folder, |editor, _| {
            assert!(editor.has_changes());
            assert_eq!(
                editor.ready_snapshot().unwrap().size,
                PropertyValue::Ready(7)
            );
        });
        let can_close = cx.update(|window, app| may_close_window(window, app));
        assert!(!can_close);
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(folder, editor(&view, cx));
        click(cx, "details-revert");
        assert!(cx.update(|window, app| may_close_window(window, app)));
    }

    #[gpui::test]
    fn resize_and_narrow_window_keep_the_preferred_width(cx: &mut TestAppContext) {
        let (_temp, view, cx) = open(cx);
        let start = cx.debug_bounds("details-resize").unwrap().center();
        let end = point(start.x - px(48.), start.y);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            cx.debug_bounds("details-pane").unwrap().size.width,
            px(408.)
        );
        cx.simulate_resize(size(px(390.), px(600.)));
        cx.run_until_parked();
        cx.read_entity(&view, |view, cx| {
            assert!(view.details_pane.editor.is_none());
            assert_eq!(
                cx.global::<SettingsState>().value.view.details_pane_width,
                408
            );
        });
        let toggle = cx.debug_bounds("utility-details-pane").unwrap();
        assert!((px(390.) - toggle.right()).abs() <= px(16.));
        cx.simulate_resize(size(px(1024.), px(600.)));
        cx.run_until_parked();
        assert_eq!(
            cx.debug_bounds("details-pane").unwrap().size.width,
            px(408.)
        );
    }

    #[gpui::test]
    fn global_hide_checks_edits_in_another_window(cx: &mut TestAppContext) {
        let (temp, view, cx) = open(cx);
        click(cx, "properties-attribute-readonly");
        let path = temp.path().to_owned();
        let (_, other) = cx.add_window_view(move |window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window);
            ExplorerView::new_with_settings_for_test(
                path,
                Some(focus),
                &cx.global::<SettingsState>().value,
            )
        });
        other.run_until_parked();
        click(other, "utility-details-pane");
        assert!(other.has_pending_prompt());
        other.simulate_prompt_answer("Cancel");
        other.run_until_parked();
        other.read_entity(&view, |view, cx| assert!(view.details_pane_enabled(cx)));
        click(other, "utility-details-pane");
        other.simulate_prompt_answer("Discard");
        other.run_until_parked();
        other.read_entity(&view, |view, cx| assert!(!view.details_pane_enabled(cx)));
    }

    #[gpui::test]
    fn details_failed_apply_keeps_original_item_and_draft(cx: &mut TestAppContext) {
        let (temp, view, cx) = open(cx);
        click(cx, "explorer-entry-name-hit-0");
        click(cx, "properties-attribute-readonly");
        fs::remove_file(temp.path().join("a.txt")).unwrap();
        click(cx, "utility-details-pane");
        cx.simulate_prompt_answer("Apply");
        cx.run_until_parked();
        cx.read_entity(&editor(&view, cx), |dialog, _| {
            assert!(dialog.has_changes());
            assert!(dialog.apply_error.is_some());
            assert!(dialog.inline.as_ref().unwrap().after_apply.is_none());
        });
        click(cx, "details-revert");
        cx.read_entity(&editor(&view, cx), |dialog, _| {
            assert!(!dialog.has_changes())
        });
    }
}
