use std::{
    io,
    path::{Path, PathBuf},
};

use gpui::{Context, Window};

use crate::explorer::{
    context_menu::{ContextMenuCommand, ContextMenuIcon, ContextMenuItem},
    filesystem::format_open_error,
    view::ExplorerView,
};

mod sftp_mpv;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum OpenFileIntent {
    Default,
    ChooseApplication,
    #[cfg(target_os = "macos")]
    SpecificApplication(PathBuf),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum OpenWithOutcome {
    Opened { default_app_may_have_changed: bool },
    Cancelled,
}

impl OpenWithOutcome {
    fn opened(default_app_may_have_changed: bool) -> Self {
        Self::Opened {
            default_app_may_have_changed,
        }
    }

    fn is_opened(self) -> bool {
        matches!(self, Self::Opened { .. })
    }
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MacOpenAction {
    Finished(OpenWithOutcome),
    ChooseApplication,
    OpenEpub { default_app_may_have_changed: bool },
    OpenImage { default_app_may_have_changed: bool },
}

#[cfg(any(target_os = "macos", test))]
fn mac_internal_open_action(
    path: &Path,
    bundle_id: Option<&str>,
    default_app_may_have_changed: bool,
) -> Option<MacOpenAction> {
    if bundle_id != Some(crate::settings::APP_ID) {
        return None;
    }
    if crate::epub_reader::epub_existing_file(path) {
        Some(MacOpenAction::OpenEpub {
            default_app_may_have_changed,
        })
    } else if crate::image_viewer::image_like_existing_file(path) {
        Some(MacOpenAction::OpenImage {
            default_app_may_have_changed,
        })
    } else {
        None
    }
}

#[cfg(any(target_os = "macos", test))]
fn complete_mac_open_action(
    path: &Path,
    action: MacOpenAction,
    cx: &mut gpui::App,
) -> io::Result<OpenWithOutcome> {
    match action {
        MacOpenAction::Finished(outcome) => Ok(outcome),
        MacOpenAction::OpenEpub {
            default_app_may_have_changed,
        } => {
            crate::epub_reader::open_epub_window(path.to_path_buf(), cx)
                .map_err(io::Error::other)?;
            Ok(OpenWithOutcome::opened(default_app_may_have_changed))
        }
        MacOpenAction::OpenImage {
            default_app_may_have_changed,
        } => {
            crate::image_viewer::open_image_window(path.to_path_buf(), cx)
                .map_err(io::Error::other)?;
            cx.activate(true);
            Ok(OpenWithOutcome::opened(default_app_may_have_changed))
        }
        MacOpenAction::ChooseApplication => Err(io::Error::other("no application was selected")),
    }
}

#[cfg(any(target_os = "windows", test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DefaultOpenStep {
    Opened(OpenWithOutcome),
    ChooseApplication,
}

#[cfg(any(target_os = "windows", test))]
#[derive(Debug)]
enum DefaultOpenDispatch {
    Completed(Vec<(PathBuf, io::Result<OpenWithOutcome>)>),
    ChooseApplication {
        path: PathBuf,
        completed: Vec<(PathBuf, io::Result<OpenWithOutcome>)>,
        remaining: Vec<PathBuf>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DefaultAppChangeOutcome {
    Changed,
    Cancelled,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DefaultApplication {
    pub(super) name: String,
    pub(super) path: Option<PathBuf>,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct LinuxDefaultApplicationChoice {
    pub(super) name: String,
    pub(super) desktop_id: String,
    pub(super) compatible: bool,
    pub(super) current_default: bool,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct LinuxDefaultApplicationChoices {
    pub(super) mime_type: String,
    pub(super) choices: Vec<LinuxDefaultApplicationChoice>,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, Eq, PartialEq)]
struct LinuxDesktopEntryInfo {
    name: String,
    desktop_id: String,
    type_name: Option<String>,
    hidden: bool,
    no_display: bool,
    terminal: bool,
    has_exec: bool,
    dbus_activatable: bool,
    mime_types: Vec<String>,
}

#[cfg(target_os = "macos")]
fn mac_menu_item(path: &Path, applications: Vec<MacApplication>) -> ContextMenuItem {
    let mut children = applications
        .into_iter()
        .enumerate()
        .map(|(index, application)| ContextMenuItem::Action {
            id: format!("context-menu-entry-open-with-application-{index}"),
            icon: Some(ContextMenuIcon::NativePathOptional(
                application.path.clone(),
            )),
            label: application.name,
            command: ContextMenuCommand::OpenWithApplication {
                target: path.to_path_buf(),
                application: application.path,
            },
            enabled: true,
        })
        .collect::<Vec<_>>();
    if !children.is_empty() {
        children.push(ContextMenuItem::Separator);
    }
    children.push(ContextMenuItem::Action {
        id: "context-menu-entry-open-with-other".to_owned(),
        icon: None,
        label: "Other...".to_owned(),
        command: ContextMenuCommand::ChooseApplication {
            path: path.to_path_buf(),
        },
        enabled: true,
    });

    ContextMenuItem::Submenu {
        id: "context-menu-entry-open-with".to_owned(),
        icon: Some(ContextMenuIcon::OpenWith),
        label: "Open with".to_owned(),
        children,
    }
}

#[cfg(target_os = "macos")]
fn mac_menu_target(item: &ContextMenuItem) -> Option<&Path> {
    let ContextMenuItem::Submenu { id, children, .. } = item else {
        return None;
    };
    if id != "context-menu-entry-open-with" {
        return None;
    }
    match children.last()? {
        ContextMenuItem::Action {
            command: ContextMenuCommand::ChooseApplication { path },
            ..
        } => Some(path.as_path()),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
impl ExplorerView {
    pub(super) fn resolve_mac_menu_applications(&self, cx: &mut Context<Self>) {
        let Some(path) = self
            .context_menu
            .as_ref()
            .and_then(|m| m.items.iter().find_map(mac_menu_target))
            .map(Path::to_owned)
        else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let source = path.clone();
            let applications = cx
                .background_executor()
                .spawn(async move { mac_compatible_applications(&source) })
                .await;
            if applications.is_empty() {
                return;
            }
            let _ = this.update(cx, |view, cx| {
                let Some(menu) = view.context_menu.as_mut() else {
                    return;
                };
                let Some(index) = menu
                    .items
                    .iter()
                    .position(|item| mac_menu_target(item) == Some(path.as_path()))
                else {
                    return;
                };
                // Never move the command under a pointer already on Other.
                if menu.hovered_path.first() == Some(&index) && menu.hovered_path.len() > 1 {
                    return;
                }
                menu.items[index] = mac_menu_item(&path, applications);
                cx.notify();
            });
        })
        .detach();
    }
}

pub(super) fn context_menu_item(path: &Path) -> ContextMenuItem {
    #[cfg(target_os = "macos")]
    {
        mac_menu_item(path, Vec::new())
    }

    #[cfg(not(target_os = "macos"))]
    {
        ContextMenuItem::Action {
            id: "context-menu-entry-open-with".to_owned(),
            icon: Some(ContextMenuIcon::OpenWith),
            label: "Open with".to_owned(),
            command: ContextMenuCommand::ChooseApplication {
                path: path.to_path_buf(),
            },
            enabled: true,
        }
    }
}

pub(super) fn default_application_for_file(path: &Path) -> Option<DefaultApplication> {
    #[cfg(target_os = "windows")]
    {
        return windows_default_application_for_file(path);
    }

    #[cfg(target_os = "macos")]
    {
        return mac_default_application_for_file(path);
    }

    #[cfg(target_os = "linux")]
    {
        return linux_default_application_for_file(path);
    }

    #[allow(unreachable_code)]
    None
}

#[cfg(target_os = "macos")]
pub(super) async fn change_default_application_for_file(
    path: &Path,
    executor: gpui::BackgroundExecutor,
) -> io::Result<DefaultAppChangeOutcome> {
    mac_change_default_application_for_file(path, executor).await
}

impl ExplorerView {
    #[cfg(any(target_os = "macos", test))]
    fn open_files_with_mac_dispatch<O, C, F>(
        &mut self,
        paths: Vec<PathBuf>,
        mut open_path: O,
        mut choose_application: C,
        cx: &mut Context<Self>,
    ) where
        O: FnMut(&Path) -> io::Result<MacOpenAction> + Send + 'static,
        C: FnMut(PathBuf) -> F + 'static,
        F: std::future::Future<Output = io::Result<MacOpenAction>> + 'static,
    {
        if paths.is_empty() || self.open_with_task.is_some() {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            let mut results = Vec::new();
            for path in paths {
                // Resolve associations and launch external apps off the UI thread.
                // Return the opener so ordered batches can use the same dispatcher.
                let (opener, path, action) = cx
                    .background_executor()
                    .spawn(async move {
                        let action = open_path(&path);
                        (open_path, path, action)
                    })
                    .await;
                open_path = opener;
                let action = match action {
                    Ok(MacOpenAction::ChooseApplication) => choose_application(path.clone()).await,
                    action => action,
                };
                let result = action.and_then(|action| {
                    cx.update(|cx| complete_mac_open_action(&path, action, cx))
                        .map_err(io::Error::other)?
                });
                let completed = result.as_ref().is_ok_and(|outcome| outcome.is_opened());
                results.push((path, result));
                if !completed {
                    break;
                }
            }
            let _ = this.update(cx, |explorer, cx| {
                explorer.open_with_task = None;
                for (path, result) in results {
                    if explorer.handle_open_with_result(&path, result) {
                        refresh_file_type_icons_after_default_app_may_have_changed(&path, cx);
                    }
                }
                cx.notify();
            });
        });
        self.open_with_task = Some(task);
    }

    pub(super) fn open_file_with_default_app(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_files_with_intent(
            vec![path.to_path_buf()],
            OpenFileIntent::Default,
            window,
            cx,
        );
    }

    pub(super) fn choose_application_for_file(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_files_with_intent(vec![path], OpenFileIntent::ChooseApplication, window, cx);
    }

    #[cfg(target_os = "macos")]
    pub(super) fn open_file_with_application(
        &mut self,
        path: PathBuf,
        application: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_files_with_intent(
            vec![path],
            OpenFileIntent::SpecificApplication(application),
            window,
            cx,
        );
    }

    pub(super) fn open_files_with_default_app(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_files_with_intent(paths, OpenFileIntent::Default, window, cx);
    }

    fn open_files_with_intent(
        &mut self,
        paths: Vec<PathBuf>,
        intent: OpenFileIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() || self.open_with_task.is_some() {
            return;
        }
        if paths.iter().any(|p| super::media::is_media(p)) {
            self.open_media_files(paths, window, cx);
            return;
        }
        if paths.iter().any(|path| super::remote_fs::is_remote(path)) {
            self.open_sftp_files(paths, intent, window, cx);
            return;
        }

        if paths.iter().any(|path| {
            super::archive_fs::is_archive_path(path)
                || super::portable_devices::is_portable_path(path)
        }) {
            let revision = self.clipboard_target_revision;
            self.open_with_task = Some(cx.spawn_in(window, async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let mut opened = Vec::with_capacity(paths.len());
                        for path in paths {
                            let local = if super::archive_fs::is_archive_path(&path) {
                                super::archive_fs::materialize_for_open(&path)?
                            } else if super::portable_devices::is_portable_path(&path) {
                                super::portable_devices::run_command(&path.clone(), move || {
                                    super::portable_devices::materialize_for_open(&path)
                                        .map_err(|e| e.to_string())
                                })
                                .await
                                .map_err(io::Error::other)?
                            } else {
                                path
                            };
                            opened.push(local);
                        }
                        Ok::<_, io::Error>(opened)
                    })
                    .await;
                let _ = this.update_in(cx, |view, window, cx| {
                    view.open_with_task = None;
                    if revision != view.clipboard_target_revision {
                        return;
                    }
                    match result {
                        Ok(paths) => view.open_files_with_intent(paths, intent, window, cx),
                        Err(error) => view
                            .set_error_notice(format!("Could not open the selected file: {error}")),
                    }
                    cx.notify();
                });
            }));
            return;
        }

        #[cfg(target_os = "linux")]
        {
            let _ = window;
            let task = cx.spawn(async move |this, cx| {
                let mut result = Ok(OpenWithOutcome::opened(false));
                let mut result_path = paths.first().cloned();
                for path in paths {
                    if intent == OpenFileIntent::Default {
                        let candidate = path.clone();
                        if let Some(url) = cx
                            .background_executor()
                            .spawn(async move { super::url_shortcut::desktop_link_url(&candidate) })
                            .await
                        {
                            let _ = cx.update(|cx| cx.open_url(&url));
                            continue;
                        }
                    }
                    result_path = Some(path.clone());
                    let intent = intent.clone();
                    result = cx
                        .background_executor()
                        .spawn(async move { linux_open_file(&path, &intent, false).await })
                        .await;
                    if !result.as_ref().is_ok_and(|outcome| outcome.is_opened()) {
                        break;
                    }
                }
                let result = (result_path, result);

                let _ = this.update(cx, |explorer, cx| {
                    explorer.open_with_task = None;
                    if let (Some(path), result) = result {
                        if explorer.handle_open_with_result(&path, result) {
                            refresh_file_type_icons_after_default_app_may_have_changed(&path, cx);
                        }
                    }
                    cx.notify();
                });
            });
            self.open_with_task = Some(task);
        }

        #[cfg(target_os = "windows")]
        {
            let parent =
                crate::explorer::windows_shell::parent_hwnd(window).map(|parent| parent.0 as usize);
            match intent {
                OpenFileIntent::Default => {
                    let task = cx.spawn(async move |this, cx| {
                        let mut pending_paths = paths;
                        let mut results = Vec::new();
                        loop {
                            let dispatch = cx
                                .background_executor()
                                .spawn(async move { windows_default_open_dispatch(pending_paths) })
                                .await;
                            match dispatch {
                                DefaultOpenDispatch::Completed(batch) => {
                                    results.extend(batch);
                                    break;
                                }
                                DefaultOpenDispatch::ChooseApplication {
                                    path,
                                    completed,
                                    remaining,
                                } => {
                                    results.extend(completed);
                                    let picker_path = path.clone();
                                    let result = cx
                                        .background_executor()
                                        .spawn(async move {
                                            windows_choose_application(
                                                &picker_path,
                                                windows_parent_hwnd(parent),
                                            )
                                        })
                                        .await;
                                    let completed =
                                        result.as_ref().is_ok_and(|outcome| outcome.is_opened());
                                    results.push((path, result));
                                    if !completed || remaining.is_empty() {
                                        break;
                                    }
                                    pending_paths = remaining;
                                }
                            }
                        }

                        let _ = this.update(cx, |explorer, cx| {
                            explorer.open_with_task = None;
                            for (path, result) in results {
                                if explorer.handle_open_with_result(&path, result) {
                                    refresh_file_type_icons_after_default_app_may_have_changed(
                                        &path, cx,
                                    );
                                }
                            }
                            cx.notify();
                        });
                    });
                    self.open_with_task = Some(task);
                }
                OpenFileIntent::ChooseApplication => {
                    let task = cx.spawn(async move |this, cx| {
                        let results = cx
                            .background_executor()
                            .spawn(async move {
                                open_paths_until_not_opened(paths, |path| {
                                    windows_choose_application(path, windows_parent_hwnd(parent))
                                })
                            })
                            .await;

                        let _ = this.update(cx, |explorer, cx| {
                            explorer.open_with_task = None;
                            for (path, result) in results {
                                if explorer.handle_open_with_result(&path, result) {
                                    refresh_file_type_icons_after_default_app_may_have_changed(
                                        &path, cx,
                                    );
                                }
                            }
                            cx.notify();
                        });
                    });
                    self.open_with_task = Some(task);
                }
            }
        }

        #[cfg(target_os = "macos")]
        {
            let _ = window;
            let executor = cx.background_executor().clone();
            let choose = move |path| mac_choose_application_and_open(path, executor.clone());
            match &intent {
                OpenFileIntent::Default => {
                    self.open_files_with_mac_dispatch(paths, mac_open_default_file, choose, cx);
                }
                OpenFileIntent::ChooseApplication => {
                    self.open_files_with_mac_dispatch(
                        paths,
                        |_| Ok(MacOpenAction::ChooseApplication),
                        choose,
                        cx,
                    );
                }
                OpenFileIntent::SpecificApplication(application) => {
                    let application = application.clone();
                    self.open_files_with_mac_dispatch(
                        paths,
                        move |path| mac_open_with_application(path, &application, false),
                        choose,
                        cx,
                    );
                }
            }
        }
    }

    fn open_sftp_files(
        &mut self,
        paths: Vec<PathBuf>,
        intent: OpenFileIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(target_os = "windows")]
        let parent = super::windows_shell::parent_hwnd(window).map(|parent| parent.0 as usize);
        #[cfg(not(target_os = "windows"))]
        let _ = window;
        let pipeline = cx
            .try_global::<crate::settings::SettingsState>()
            .map(|s| s.value.sftp)
            .unwrap_or_default();
        self.open_with_task = Some(cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            let result = async {
                if intent == OpenFileIntent::Default {
                    let videos = paths.clone();
                    if let Some(playback) = executor.spawn(async move { sftp_mpv::launch(&videos) }).await? {
                        return Ok::<_, io::Error>(Some(playback));
                    }
                }
                for path in paths {
                    let prepared = executor.spawn(super::remote_transfer::edit::prepare(path, pipeline)).await?;
                    let file = prepared.path.clone();
                    let action = sftp_open_intent(&file, intent.clone())?;

                    #[cfg(target_os = "windows")]
                    let outcome = executor.spawn(async move {
                        if action == OpenFileIntent::Default
                            && let DefaultOpenStep::Opened(opened) = windows_open_default_file(&file)?
                        {
                            return Ok(opened);
                        }
                        windows_choose_application(&file, windows_parent_hwnd(parent))
                    }).await?;
                    #[cfg(target_os = "linux")]
                    let outcome = executor.spawn(async move {
                        linux_open_file(&file, &action, true).await
                    }).await?;
                    #[cfg(target_os = "macos")]
                    let outcome = {
                        let mut result = executor.spawn(async move {
                            match action {
                                OpenFileIntent::Default => mac_open_default_file(&file),
                                OpenFileIntent::ChooseApplication => Ok(MacOpenAction::ChooseApplication),
                                OpenFileIntent::SpecificApplication(app) => mac_open_with_application(&file, &app, false),
                            }
                        }).await?;
                        if result == MacOpenAction::ChooseApplication {
                            result = mac_choose_application_and_open(prepared.path.clone(), executor.clone()).await?;
                        }
                        cx.update(|cx| complete_mac_open_action(&prepared.path, result, cx)).map_err(io::Error::other)??
                    };
                    let OpenWithOutcome::Opened { default_app_may_have_changed } = outcome else { break };
                    if default_app_may_have_changed {
                        let _ = cx.update(|cx| refresh_file_type_icons_after_default_app_may_have_changed(&prepared.path, cx));
                    }
                    prepared.opened();
                }
                Ok(None)
            }.await;
            let _ = this.update(cx, |explorer, cx| {
                explorer.open_with_task = None;
                match &result {
                    Ok(_) => explorer.clear_operation_notice(),
                    Err(error) => explorer.set_error_notice(format!("Could not open the SFTP file. {error}")),
                }
                cx.notify();
            });

            if let Ok(Some(playback)) = result {
                cx.spawn(async move |cx| {
                    if !matches!(playback.exit.await, Ok(Ok(status)) if status.success()) {
                        let _ = this.update(cx, |explorer, cx| {
                            explorer.set_error_notice(format!(
                                "mpv could not play {} over SFTP. Check that mpv can connect to the server and open the video.",
                                playback.label,
                            ));
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
        }));
    }

    pub(super) fn handle_open_with_result(
        &mut self,
        path: &Path,
        result: io::Result<OpenWithOutcome>,
    ) -> bool {
        match result {
            Ok(OpenWithOutcome::Opened {
                default_app_may_have_changed,
            }) => {
                self.clear_operation_notice();
                default_app_may_have_changed
            }
            Ok(OpenWithOutcome::Cancelled) => false,
            Err(error) => {
                self.set_error_notice(format_open_error(path, &error));
                false
            }
        }
    }
}

// Opening a downloaded shortcut or program through the system shell can run
// it immediately. Scripts must go through an explicit application choice.
fn sftp_open_intent(path: &Path, intent: OpenFileIntent) -> io::Result<OpenFileIntent> {
    let extension = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    match extension.as_str() {
        "exe" | "com" | "msi" | "msp" | "scr" | "cpl" | "lnk" | "url" | "scf" | "app"
        | "webloc" | "desktop" | "pif" | "appref-ms" | "application" | "pkg" | "appinstaller"
        | "msix" | "hta" | "msc" | "reg" | "jar" => Err(io::Error::other(
            "Download programs and shortcuts manually before opening them.",
        )),
        "cmd" | "bat" | "command" | "ps1" | "vbs" | "vbe" | "js" | "jse" | "wsf" | "wsh" | "sh"
        | "bash" | "zsh" | "py" | "rb" | "pl" | "scpt" | "applescript"
            if intent == OpenFileIntent::Default =>
        {
            Ok(OpenFileIntent::ChooseApplication)
        }
        _ => Ok(intent),
    }
}

fn refresh_file_type_icons_after_default_app_may_have_changed(
    path: &Path,
    cx: &mut impl gpui::BorrowAppContext,
) {
    #[cfg(target_os = "windows")]
    windows_notify_association_changed();

    super::app_icons::invalidate_native_file_type_icons_for_path(path, cx);
}

#[cfg(any(target_os = "windows", test))]
fn open_paths_until_not_opened(
    paths: Vec<PathBuf>,
    mut open_path: impl FnMut(&Path) -> io::Result<OpenWithOutcome>,
) -> Vec<(PathBuf, io::Result<OpenWithOutcome>)> {
    let mut results = Vec::new();
    for path in paths {
        let result = open_path(&path);
        let completed = result.as_ref().is_ok_and(|outcome| outcome.is_opened());
        results.push((path, result));
        if !completed {
            break;
        }
    }
    results
}

#[cfg(any(target_os = "windows", test))]
fn default_open_dispatch_until_picker(
    paths: Vec<PathBuf>,
    mut open_path: impl FnMut(&Path) -> io::Result<DefaultOpenStep>,
) -> DefaultOpenDispatch {
    let mut completed = Vec::new();
    let mut paths = paths.into_iter();
    while let Some(path) = paths.next() {
        match open_path(&path) {
            Ok(DefaultOpenStep::Opened(outcome)) => {
                let opened = outcome.is_opened();
                completed.push((path, Ok(outcome)));
                if !opened {
                    break;
                }
            }
            Ok(DefaultOpenStep::ChooseApplication) => {
                return DefaultOpenDispatch::ChooseApplication {
                    path,
                    completed,
                    remaining: paths.collect(),
                };
            }
            Err(error) => {
                completed.push((path, Err(error)));
                break;
            }
        }
    }
    DefaultOpenDispatch::Completed(completed)
}

#[cfg(target_os = "windows")]
fn windows_default_open_dispatch(paths: Vec<PathBuf>) -> DefaultOpenDispatch {
    default_open_dispatch_until_picker(paths, windows_open_default_file)
}

#[cfg(target_os = "windows")]
fn windows_open_default_file(path: &Path) -> io::Result<DefaultOpenStep> {
    windows_open_default_file_with(path, |path| open::that_detached(path))
}

#[cfg(any(target_os = "windows", test))]
fn windows_open_default_file_with(
    path: &Path,
    open: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<DefaultOpenStep> {
    match open(Path::new(&crate::os_paths::native_path(path))) {
        Ok(()) => Ok(DefaultOpenStep::Opened(OpenWithOutcome::opened(false))),
        Err(error) if windows_error_is_no_association(&error) => {
            Ok(DefaultOpenStep::ChooseApplication)
        }
        Err(error) => Err(error),
    }
}

#[cfg(any(target_os = "windows", test))]
fn windows_error_is_no_association(error: &io::Error) -> bool {
    error.raw_os_error() == Some(1155)
}

#[cfg(target_os = "windows")]
const WINDOWS_OPEN_WITH_VERB: &str = "openas";
#[cfg(target_os = "windows")]
const WINDOWS_SET_DEFAULT_VERB: &str = "OpenWithSetDefaultOn";

#[cfg(target_os = "windows")]
#[derive(Clone, Copy)]
enum WindowsPickerVerb {
    OpenWith,
    SetDefault,
}

#[cfg(target_os = "windows")]
impl WindowsPickerVerb {
    fn as_os_str(self) -> &'static std::ffi::OsStr {
        match self {
            Self::OpenWith => std::ffi::OsStr::new(WINDOWS_OPEN_WITH_VERB),
            Self::SetDefault => std::ffi::OsStr::new(WINDOWS_SET_DEFAULT_VERB),
        }
    }
}

#[cfg(target_os = "windows")]
fn windows_parent_hwnd(value: Option<usize>) -> Option<windows::Win32::Foundation::HWND> {
    value.map(|value| windows::Win32::Foundation::HWND(value as *mut _))
}

#[cfg(target_os = "windows")]
fn windows_unknown_class_execute_request(
    path: &Path,
    verb: WindowsPickerVerb,
    class_key: windows::Win32::System::Registry::HKEY,
    parent: Option<windows::Win32::Foundation::HWND>,
) -> crate::explorer::windows_shell::ShellExecuteRequest {
    crate::explorer::windows_shell::shell_execute_file_with_class_key_request(
        path,
        verb.as_os_str(),
        class_key,
        false,
        true,
        parent,
    )
}

#[cfg(target_os = "windows")]
fn windows_run_unknown_class_picker(
    path: &Path,
    verb: WindowsPickerVerb,
    parent: Option<windows::Win32::Foundation::HWND>,
) -> io::Result<bool> {
    use windows::{
        Win32::System::Registry::{HKEY, HKEY_CLASSES_ROOT, KEY_READ, RegCloseKey, RegOpenKeyExW},
        core::w,
    };

    let mut class_key = HKEY::default();
    windows_registry_status(unsafe {
        RegOpenKeyExW(
            HKEY_CLASSES_ROOT,
            w!("Unknown"),
            None,
            KEY_READ,
            &mut class_key,
        )
    })?;

    let mut request = windows_unknown_class_execute_request(path, verb, class_key, parent);
    let picker_result =
        crate::explorer::windows_shell::execute_shell_request_with_com(&mut request);
    let close_result = windows_registry_status(unsafe { RegCloseKey(class_key) });

    match picker_result {
        Err(error) => Err(error),
        Ok(completed) => {
            close_result?;
            Ok(completed)
        }
    }
}

#[cfg(any(target_os = "windows", test))]
fn windows_open_with_outcome_after_picker<T: PartialEq>(
    before: &Option<T>,
    picker_result: io::Result<bool>,
    after: &Option<T>,
) -> io::Result<OpenWithOutcome> {
    if !picker_result? {
        return Ok(OpenWithOutcome::Cancelled);
    }

    Ok(OpenWithOutcome::opened(before != after))
}

#[cfg(target_os = "windows")]
fn windows_notify_association_changed() {
    use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};

    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
}

#[cfg(target_os = "windows")]
fn windows_choose_application(
    path: &Path,
    parent: Option<windows::Win32::Foundation::HWND>,
) -> io::Result<OpenWithOutcome> {
    let before = windows_default_application_for_file(path);
    let picker_result = windows_run_unknown_class_picker(path, WindowsPickerVerb::OpenWith, parent);
    let after = windows_default_application_for_file(path);
    windows_open_with_outcome_after_picker(&before, picker_result, &after)
}

#[cfg(target_os = "windows")]
pub(super) fn windows_run_default_application_picker(
    path: &Path,
    parent: Option<windows::Win32::Foundation::HWND>,
) -> io::Result<bool> {
    windows_run_unknown_class_picker(path, WindowsPickerVerb::SetDefault, parent)
}

#[cfg(target_os = "windows")]
fn windows_registry_status(status: windows::Win32::Foundation::WIN32_ERROR) -> io::Result<()> {
    use windows::Win32::Foundation::ERROR_SUCCESS;

    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status.0 as i32))
    }
}

#[cfg(target_os = "windows")]
fn windows_default_application_for_file(path: &Path) -> Option<DefaultApplication> {
    let association = windows_file_association_query(path)?;
    let name = windows_assoc_query_string(&association, windows_assoc_friendly_app_name())
        .or_else(|| {
            windows_assoc_query_string(&association, windows_assoc_executable())
                .and_then(|path| windows_executable_display_name(Path::new(&path)))
        })?;
    let path =
        windows_assoc_query_string(&association, windows_assoc_executable()).map(PathBuf::from);

    Some(DefaultApplication { name, path })
}

#[cfg(any(target_os = "windows", test))]
fn windows_file_association_query(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_string_lossy();
    if name.starts_with('.') && !name[1..].contains('.') {
        return Some(name.into_owned());
    }

    path.extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| !extension.is_empty())
        .map(|extension| format!(".{extension}"))
}

#[cfg(target_os = "windows")]
fn windows_assoc_friendly_app_name() -> windows::Win32::UI::Shell::ASSOCSTR {
    windows::Win32::UI::Shell::ASSOCSTR_FRIENDLYAPPNAME
}

#[cfg(target_os = "windows")]
fn windows_assoc_executable() -> windows::Win32::UI::Shell::ASSOCSTR {
    windows::Win32::UI::Shell::ASSOCSTR_EXECUTABLE
}

#[cfg(target_os = "windows")]
fn windows_assoc_query_string(
    association: &str,
    query: windows::Win32::UI::Shell::ASSOCSTR,
) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        Win32::UI::Shell::{ASSOCF_INIT_IGNOREUNKNOWN, AssocQueryStringW},
        core::{PCWSTR, PWSTR},
    };

    let association = std::ffi::OsStr::new(association)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let mut len = 0u32;
    unsafe {
        let _ = AssocQueryStringW(
            ASSOCF_INIT_IGNOREUNKNOWN,
            query,
            PCWSTR::from_raw(association.as_ptr()),
            PCWSTR::null(),
            None,
            &mut len,
        );
    }
    if len == 0 {
        return None;
    }

    let mut output = vec![0u16; len as usize];
    let result = unsafe {
        AssocQueryStringW(
            ASSOCF_INIT_IGNOREUNKNOWN,
            query,
            PCWSTR::from_raw(association.as_ptr()),
            PCWSTR::null(),
            Some(PWSTR::from_raw(output.as_mut_ptr())),
            &mut len,
        )
    };
    if result.is_err() {
        return None;
    }

    output.truncate(
        output
            .iter()
            .position(|ch| *ch == 0)
            .unwrap_or(output.len()),
    );
    String::from_utf16(&output)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

#[cfg(target_os = "windows")]
fn windows_executable_display_name(path: &Path) -> Option<String> {
    path.file_stem()
        .or_else(|| path.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
}

#[cfg(target_os = "linux")]
async fn linux_open_file(
    path: &Path,
    intent: &OpenFileIntent,
    writable: bool,
) -> io::Result<OpenWithOutcome> {
    match intent {
        OpenFileIntent::Default => match linux_default_open_policy_for_path(path) {
            LinuxDefaultOpenPolicy::SystemLauncher => linux_open_file_with_system_launcher(path),
            LinuxDefaultOpenPolicy::ChooseApplication => {
                linux_choose_application_for_file(path, writable).await
            }
        },
        OpenFileIntent::ChooseApplication => {
            linux_choose_application_for_file(path, writable).await
        }
    }
}

#[cfg(target_os = "linux")]
async fn linux_choose_application_for_file(
    path: &Path,
    writable: bool,
) -> io::Result<OpenWithOutcome> {
    use ashpd::{
        Error,
        desktop::{ResponseError, open_uri::OpenFileRequest},
    };
    use std::fs::File;

    let file = File::options().read(true).write(writable).open(path)?;
    let result = OpenFileRequest::default()
        .writable(writable)
        .ask(true)
        .send_file(&file)
        .await
        .and_then(|request| request.response());

    match result {
        Ok(()) => Ok(OpenWithOutcome::opened(false)),
        Err(Error::Response(ResponseError::Cancelled)) => Ok(OpenWithOutcome::Cancelled),
        Err(error) => Err(io::Error::other(format!(
            "desktop Open With picker is unavailable: {error}"
        ))),
    }
}

#[cfg(target_os = "linux")]
fn linux_default_open_policy_for_path(path: &Path) -> LinuxDefaultOpenPolicy {
    let Some(mime_type) = linux_file_mime_type(path) else {
        return linux_default_open_policy(None);
    };

    match linux_default_desktop_id_query_for_mime(&mime_type) {
        Some(Some(desktop_id)) => linux_default_open_policy(Some(Some(desktop_id.as_str()))),
        Some(None) => linux_default_open_policy(Some(None)),
        None => linux_default_open_policy(None),
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LinuxDefaultOpenPolicy {
    SystemLauncher,
    ChooseApplication,
}

#[cfg(any(target_os = "linux", test))]
fn linux_default_open_policy(default_query: Option<Option<&str>>) -> LinuxDefaultOpenPolicy {
    match default_query {
        Some(Some(desktop_id)) if linux_is_explorer_desktop_id(desktop_id) => {
            LinuxDefaultOpenPolicy::ChooseApplication
        }
        Some(Some(_)) => LinuxDefaultOpenPolicy::SystemLauncher,
        Some(None) => LinuxDefaultOpenPolicy::ChooseApplication,
        None => LinuxDefaultOpenPolicy::SystemLauncher,
    }
}

#[cfg(any(target_os = "linux", test))]
fn linux_is_explorer_desktop_id(desktop_id: &str) -> bool {
    linux_default_desktop_ids_match(desktop_id, crate::settings::APP_ID)
}

#[cfg(target_os = "linux")]
fn linux_open_file_with_system_launcher(path: &Path) -> io::Result<OpenWithOutcome> {
    let attempts = open::commands(path).into_iter().map(|mut command| {
        let command_label = linux_launcher_command_label(&command);
        linux_launcher_attempt_result(command_label, command.output())
    });

    linux_checked_launcher_outcome(attempts)
}

#[cfg(target_os = "linux")]
fn linux_launcher_attempt_result(
    command: String,
    output: io::Result<std::process::Output>,
) -> Result<(), LinuxLauncherFailure> {
    match output {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            let detail = if stderr.is_empty() {
                format!("exited with {}", output.status)
            } else {
                format!("exited with {}: {stderr}", output.status)
            };
            Err(LinuxLauncherFailure { command, detail })
        }
        Err(error) => Err(LinuxLauncherFailure {
            command,
            detail: format!("could not start: {error}"),
        }),
    }
}

#[cfg(target_os = "linux")]
fn linux_launcher_command_label(command: &std::process::Command) -> String {
    std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(linux_launcher_command_part)
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(target_os = "linux")]
fn linux_launcher_command_part(part: &std::ffi::OsStr) -> String {
    let text = part.to_string_lossy();
    if text.chars().any(char::is_whitespace) {
        format!("{text:?}")
    } else {
        text.into_owned()
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, Eq, PartialEq)]
struct LinuxLauncherFailure {
    command: String,
    detail: String,
}

#[cfg(any(target_os = "linux", test))]
fn linux_checked_launcher_outcome(
    attempts: impl IntoIterator<Item = Result<(), LinuxLauncherFailure>>,
) -> io::Result<OpenWithOutcome> {
    let mut failures = Vec::new();
    for attempt in attempts {
        match attempt {
            Ok(()) => return Ok(OpenWithOutcome::opened(false)),
            Err(failure) => failures.push(failure),
        }
    }

    Err(io::Error::other(linux_launcher_failures_message(failures)))
}

#[cfg(any(target_os = "linux", test))]
fn linux_launcher_failures_message(failures: Vec<LinuxLauncherFailure>) -> String {
    if failures.is_empty() {
        return "no system launchers are available".to_owned();
    }

    let details = failures
        .into_iter()
        .map(|failure| format!("{} ({})", failure.command, failure.detail))
        .collect::<Vec<_>>()
        .join("; ");
    format!("system launchers failed: {details}")
}

#[cfg(target_os = "linux")]
fn linux_default_application_for_file(path: &Path) -> Option<DefaultApplication> {
    let mime = linux_file_mime_type(path)?;
    let default_id = linux_default_desktop_id_for_mime(&mime)?;
    let entries = freedesktop_desktop_entry::desktop_entries(&[]);
    let app_id = default_id.strip_suffix(".desktop").unwrap_or(&default_id);
    let entry = entries
        .iter()
        .find(|entry| entry.id() == app_id || format!("{}.desktop", entry.id()) == default_id);
    let name = entry
        .and_then(|entry| entry.full_name::<&str>(&[]))
        .or_else(|| entry.and_then(|entry| entry.name::<&str>(&[])))
        .map(|name| name.into_owned())
        .unwrap_or_else(|| default_id.clone());

    Some(DefaultApplication { name, path: None })
}

#[cfg(target_os = "linux")]
fn linux_file_mime_type(path: &Path) -> Option<String> {
    use std::process::Command;

    let output = Command::new("xdg-mime")
        .args(["query", "filetype"])
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let value = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!value.is_empty()).then_some(value)
}

#[cfg(target_os = "linux")]
pub(super) fn linux_default_desktop_id_for_mime(mime: &str) -> Option<String> {
    linux_default_desktop_id_query_for_mime(mime).flatten()
}

#[cfg(target_os = "linux")]
fn linux_default_desktop_id_query_for_mime(mime: &str) -> Option<Option<String>> {
    use std::process::Command;

    let output = Command::new("xdg-mime")
        .args(["query", "default", mime])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let value = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    Some((!value.is_empty()).then_some(value))
}

#[cfg(target_os = "linux")]
pub(super) fn linux_default_app_choices_for_file(
    path: &Path,
) -> io::Result<LinuxDefaultApplicationChoices> {
    let mime_type = linux_file_mime_type(path).ok_or_else(|| {
        io::Error::other(format!(
            "could not determine file type for {}",
            path.display()
        ))
    })?;
    let current_default = linux_default_desktop_id_for_mime(&mime_type);
    let entries = freedesktop_desktop_entry::desktop_entries(&[])
        .into_iter()
        .map(linux_desktop_entry_info)
        .collect::<Vec<_>>();
    let choices =
        linux_default_app_choices_from_entries(&mime_type, current_default.as_deref(), entries);

    Ok(LinuxDefaultApplicationChoices { mime_type, choices })
}

#[cfg(target_os = "linux")]
fn linux_desktop_entry_info(
    entry: freedesktop_desktop_entry::DesktopEntry,
) -> LinuxDesktopEntryInfo {
    let desktop_id = linux_desktop_id_with_suffix(entry.id());
    let name = entry
        .full_name::<&str>(&[])
        .or_else(|| entry.name::<&str>(&[]))
        .map(|name| name.into_owned())
        .unwrap_or_else(|| desktop_id.clone());
    let type_name = entry.desktop_entry("Type").map(str::to_owned);
    let has_exec = entry.exec().is_some() || entry.try_exec().is_some();
    let mime_types = entry
        .mime_type()
        .unwrap_or_default()
        .into_iter()
        .filter(|mime| !mime.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();

    LinuxDesktopEntryInfo {
        name,
        desktop_id,
        type_name,
        hidden: entry.hidden(),
        no_display: entry.no_display(),
        terminal: entry.terminal(),
        has_exec,
        dbus_activatable: entry.dbus_activatable(),
        mime_types,
    }
}

#[cfg(any(target_os = "linux", test))]
fn linux_desktop_id_with_suffix(desktop_id: &str) -> String {
    if desktop_id.ends_with(".desktop") {
        desktop_id.to_owned()
    } else {
        format!("{desktop_id}.desktop")
    }
}

#[cfg(any(target_os = "linux", test))]
fn linux_default_desktop_ids_match(left: &str, right: &str) -> bool {
    left.strip_suffix(".desktop").unwrap_or(left) == right.strip_suffix(".desktop").unwrap_or(right)
}

#[cfg(any(target_os = "linux", test))]
fn linux_default_app_choices_from_entries(
    mime_type: &str,
    current_default: Option<&str>,
    entries: Vec<LinuxDesktopEntryInfo>,
) -> Vec<LinuxDefaultApplicationChoice> {
    let mut seen = std::collections::HashSet::new();
    let mut choices = entries
        .into_iter()
        .filter(linux_desktop_entry_is_default_app_candidate)
        .filter(|entry| seen.insert(entry.desktop_id.clone()))
        .map(|entry| {
            let compatible = entry.mime_types.iter().any(|mime| mime == mime_type);
            let current_default = current_default
                .is_some_and(|default| linux_default_desktop_ids_match(default, &entry.desktop_id));
            LinuxDefaultApplicationChoice {
                name: entry.name,
                desktop_id: entry.desktop_id,
                compatible,
                current_default,
            }
        })
        .collect::<Vec<_>>();

    choices.sort_by(|left, right| {
        right
            .compatible
            .cmp(&left.compatible)
            .then_with(|| right.current_default.cmp(&left.current_default))
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
            .then_with(|| left.desktop_id.cmp(&right.desktop_id))
    });
    choices
}

#[cfg(any(target_os = "linux", test))]
fn linux_desktop_entry_is_default_app_candidate(entry: &LinuxDesktopEntryInfo) -> bool {
    entry.type_name.as_deref() == Some("Application")
        && !entry.hidden
        && !entry.no_display
        && !entry.terminal
        && (entry.has_exec || entry.dbus_activatable)
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn linux_default_app_initial_selection(
    choices: &[LinuxDefaultApplicationChoice],
) -> Option<usize> {
    choices
        .iter()
        .position(|choice| choice.current_default)
        .or_else(|| choices.iter().position(|choice| choice.compatible))
        .or_else(|| (!choices.is_empty()).then_some(0))
}

#[cfg(any(target_os = "linux", test))]
fn linux_xdg_mime_default_args(desktop_id: &str, mime_type: &str) -> [String; 3] {
    [
        "default".to_owned(),
        linux_desktop_id_with_suffix(desktop_id),
        mime_type.to_owned(),
    ]
}

#[cfg(target_os = "linux")]
pub(super) fn linux_change_default_application(
    mime_type: &str,
    desktop_id: &str,
) -> io::Result<DefaultAppChangeOutcome> {
    use std::process::Command;

    let args = linux_xdg_mime_default_args(desktop_id, mime_type);
    let output = Command::new("xdg-mime").args(args.iter()).output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(io::Error::other(if stderr.is_empty() {
            format!("xdg-mime failed to set {desktop_id} as the default for {mime_type}")
        } else {
            stderr
        }));
    }

    let verified = linux_default_desktop_id_for_mime(mime_type).ok_or_else(|| {
        io::Error::other(format!(
            "could not verify the default application for {mime_type}"
        ))
    })?;
    if !linux_default_desktop_ids_match(&verified, desktop_id) {
        return Err(io::Error::other(format!(
            "the default application for {mime_type} is still {verified}"
        )));
    }

    Ok(DefaultAppChangeOutcome::Changed)
}

#[cfg(target_os = "macos")]
#[derive(Clone, Debug, Eq, PartialEq)]
struct MacApplication {
    name: String,
    path: PathBuf,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct MacApplicationPickerOptions {
    show_always_open_with: bool,
    always_open_with_checked: bool,
    always_open_with_enabled: bool,
}

#[cfg(any(target_os = "macos", test))]
impl MacApplicationPickerOptions {
    fn open_with() -> Self {
        Self {
            show_always_open_with: true,
            always_open_with_checked: false,
            always_open_with_enabled: true,
        }
    }

    fn change_default() -> Self {
        Self {
            show_always_open_with: true,
            always_open_with_checked: true,
            always_open_with_enabled: false,
        }
    }
}

#[cfg(target_os = "macos")]
#[derive(Clone, Debug, Eq, PartialEq)]
struct MacApplicationSelection {
    application: PathBuf,
    always_open_with: bool,
}

#[cfg(target_os = "macos")]
async fn mac_change_default_application_for_file(
    path: &Path,
    executor: gpui::BackgroundExecutor,
) -> io::Result<DefaultAppChangeOutcome> {
    let Some(selection) =
        mac_choose_application(MacApplicationPickerOptions::change_default()).await?
    else {
        return Ok(DefaultAppChangeOutcome::Cancelled);
    };
    let path = path.to_owned();
    executor
        .spawn(async move {
            validate_mac_application(&selection.application)?;
            mac_set_default_application_for_file_type(&path, &selection.application)?;
            Ok(DefaultAppChangeOutcome::Changed)
        })
        .await
}

#[cfg(target_os = "macos")]
fn mac_open_default_file(path: &Path) -> io::Result<MacOpenAction> {
    if !mac_is_application_bundle(path) {
        let Some(application) = mac_default_application_path(path) else {
            return Ok(MacOpenAction::ChooseApplication);
        };
        if let Some(action) = mac_internal_open_action(
            path,
            mac_application_bundle_id(&application).as_deref(),
            false,
        ) {
            return Ok(action);
        }
    }
    open::that_detached(path).map(|_| MacOpenAction::Finished(OpenWithOutcome::opened(false)))
}

#[cfg(target_os = "macos")]
async fn mac_choose_application_and_open(
    path: PathBuf,
    executor: gpui::BackgroundExecutor,
) -> io::Result<MacOpenAction> {
    let Some(selection) = mac_choose_application(MacApplicationPickerOptions::open_with()).await?
    else {
        return Ok(MacOpenAction::Finished(OpenWithOutcome::Cancelled));
    };
    executor
        .spawn(async move {
            validate_mac_application(&selection.application)?;
            if selection.always_open_with {
                mac_set_default_application_for_file_type(&path, &selection.application)?;
            }
            mac_open_with_application(&path, &selection.application, selection.always_open_with)
        })
        .await
}

#[cfg(target_os = "macos")]
const MAC_LS_ROLES_ALL: u32 = u32::MAX;

#[cfg(target_os = "macos")]
#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSSetDefaultRoleHandlerForContentType(
        in_content_type: cocoa::base::id,
        in_role: u32,
        in_handler_bundle_id: cocoa::base::id,
    ) -> i32;
}

#[cfg(target_os = "macos")]
fn mac_set_default_application_for_file_type(path: &Path, application: &Path) -> io::Result<()> {
    use cocoa::base::{id, nil};
    use objc::{class, msg_send, sel, sel_impl};

    unsafe {
        let pool: id = msg_send![class!(NSAutoreleasePool), new];
        let result = (|| {
            let content_type = mac_content_type_for_file(path)?;
            let application_url = mac_file_url(application)
                .ok_or_else(|| io::Error::other("could not create application URL"))?;
            let bundle: id = msg_send![class!(NSBundle), bundleWithURL: application_url];
            if bundle == nil {
                return Err(io::Error::other("selected application has no bundle"));
            }
            let bundle_id: id = msg_send![bundle, bundleIdentifier];
            if bundle_id == nil {
                return Err(io::Error::other(
                    "selected application has no bundle identifier",
                ));
            }

            let status =
                LSSetDefaultRoleHandlerForContentType(content_type, MAC_LS_ROLES_ALL, bundle_id);
            if status == 0 {
                Ok(())
            } else {
                Err(io::Error::other(format!(
                    "LaunchServices failed with status {status}"
                )))
            }
        })();
        let _: () = msg_send![pool, drain];
        result
    }
}

#[cfg(target_os = "macos")]
unsafe fn mac_content_type_for_file(path: &Path) -> io::Result<cocoa::base::id> {
    use cocoa::{
        base::{id, nil},
        foundation::NSString,
    };
    use objc::{class, msg_send, sel, sel_impl};

    let path = path
        .to_str()
        .ok_or_else(|| io::Error::other("file path is not valid UTF-8"))?;
    let ns_path = NSString::alloc(nil).init_str(path);
    let _: id = msg_send![ns_path, autorelease];
    let workspace: id = msg_send![class!(NSWorkspace), sharedWorkspace];
    let content_type: id = msg_send![workspace, typeOfFile: ns_path error: nil];
    if content_type == nil {
        Err(io::Error::other(
            "could not determine the file content type",
        ))
    } else {
        Ok(content_type)
    }
}

#[cfg(target_os = "macos")]
fn mac_open_with_application(
    path: &Path,
    application: &Path,
    default_app_may_have_changed: bool,
) -> io::Result<MacOpenAction> {
    if let Some(action) = mac_internal_open_action(
        path,
        mac_application_bundle_id(application).as_deref(),
        default_app_may_have_changed,
    ) {
        return Ok(action);
    }
    use cocoa::{
        base::{id, nil},
        foundation::NSArray,
    };
    use objc::{class, msg_send, sel, sel_impl};

    unsafe {
        let pool: id = msg_send![class!(NSAutoreleasePool), new];
        let result = (|| {
            let file_url =
                mac_file_url(path).ok_or_else(|| io::Error::other("could not create file URL"))?;
            let application_url = mac_file_url(application)
                .ok_or_else(|| io::Error::other("could not create application URL"))?;
            let urls = NSArray::arrayWithObject(nil, file_url);
            let workspace: id = msg_send![class!(NSWorkspace), sharedWorkspace];
            let configuration: id = msg_send![class!(NSWorkspaceOpenConfiguration), configuration];
            if workspace == nil || configuration == nil {
                return Err(io::Error::other("NSWorkspace is unavailable"));
            }

            let _: () = msg_send![
                workspace,
                openURLs: urls
                withApplicationAtURL: application_url
                configuration: configuration
                completionHandler: nil
            ];
            Ok(MacOpenAction::Finished(OpenWithOutcome::opened(
                default_app_may_have_changed,
            )))
        })();
        let _: () = msg_send![pool, drain];
        result
    }
}

#[cfg(target_os = "macos")]
fn validate_mac_application(application: &Path) -> io::Result<()> {
    if mac_is_application_bundle(application) {
        Ok(())
    } else {
        Err(io::Error::other("selected item is not an application"))
    }
}

#[cfg(target_os = "macos")]
fn mac_is_application_bundle(path: &Path) -> bool {
    path.is_dir()
        && path
            .extension()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
}

#[cfg(target_os = "macos")]
fn mac_application_bundle_id(application: &Path) -> Option<String> {
    use cocoa::base::{id, nil};
    use objc::{class, msg_send, sel, sel_impl};
    use std::ffi::CStr;

    unsafe {
        let pool: id = msg_send![class!(NSAutoreleasePool), new];
        let bundle_id = (|| {
            let url = mac_file_url(application)?;
            let bundle: id = msg_send![class!(NSBundle), bundleWithURL: url];
            if bundle == nil {
                return None;
            }
            let identifier: id = msg_send![bundle, bundleIdentifier];
            if identifier == nil {
                return None;
            }
            let bytes: *const std::os::raw::c_char = msg_send![identifier, UTF8String];
            if bytes.is_null() {
                return None;
            }
            CStr::from_ptr(bytes).to_str().ok().map(str::to_owned)
        })();
        let _: () = msg_send![pool, drain];
        bundle_id
    }
}

#[cfg(target_os = "macos")]
fn mac_default_application_path(path: &Path) -> Option<PathBuf> {
    use cocoa::base::{id, nil};
    use objc::{class, msg_send, sel, sel_impl};

    unsafe {
        let pool: id = msg_send![class!(NSAutoreleasePool), new];
        let application = mac_file_url(path).and_then(|url| {
            let workspace: id = msg_send![class!(NSWorkspace), sharedWorkspace];
            if workspace == nil {
                return None;
            }
            let application: id = msg_send![workspace, URLForApplicationToOpenURL: url];
            mac_path_from_url(application)
        });
        let _: () = msg_send![pool, drain];
        application
    }
}

#[cfg(target_os = "macos")]
fn mac_default_application_for_file(path: &Path) -> Option<DefaultApplication> {
    let path = mac_default_application_path(path)?;
    let name = path
        .file_stem()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned();
    Some(DefaultApplication {
        name,
        path: Some(path),
    })
}

#[cfg(target_os = "macos")]
fn mac_compatible_applications(path: &Path) -> Vec<MacApplication> {
    use cocoa::{
        base::{id, nil},
        foundation::NSArray,
    };
    use objc::{class, msg_send, sel, sel_impl};

    unsafe {
        let pool: id = msg_send![class!(NSAutoreleasePool), new];
        let applications = (|| {
            let url = mac_file_url(path)?;
            let workspace: id = msg_send![class!(NSWorkspace), sharedWorkspace];
            let urls: id = msg_send![workspace, URLsForApplicationsToOpenURL: url];
            if urls == nil {
                return None;
            }

            let mut applications = Vec::new();
            for index in 0..urls.count() {
                let url = urls.objectAtIndex(index);
                let Some(path) = mac_path_from_url(url) else {
                    continue;
                };
                let name = path
                    .file_stem()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned();
                applications.push(MacApplication { name, path });
            }
            Some(deduplicate_mac_applications(applications))
        })()
        .unwrap_or_default();
        let _: () = msg_send![pool, drain];
        applications
    }
}

#[cfg(target_os = "macos")]
fn deduplicate_mac_applications(applications: Vec<MacApplication>) -> Vec<MacApplication> {
    let mut seen = std::collections::HashSet::new();
    applications
        .into_iter()
        .filter(|application| seen.insert(application.path.clone()))
        .collect()
}

#[cfg(target_os = "macos")]
const MAC_NS_BUTTON_TYPE_SWITCH: usize = 3;
#[cfg(any(target_os = "macos", test))]
const MAC_NS_CONTROL_STATE_VALUE_OFF: isize = 0;
#[cfg(any(target_os = "macos", test))]
const MAC_NS_CONTROL_STATE_VALUE_ON: isize = 1;

#[cfg(any(target_os = "macos", test))]
fn mac_control_state_for_checked(checked: bool) -> isize {
    if checked {
        MAC_NS_CONTROL_STATE_VALUE_ON
    } else {
        MAC_NS_CONTROL_STATE_VALUE_OFF
    }
}

#[cfg(any(target_os = "macos", test))]
fn mac_control_state_is_checked(state: isize) -> bool {
    state == MAC_NS_CONTROL_STATE_VALUE_ON
}

#[cfg(target_os = "macos")]
async fn mac_choose_application(
    options: MacApplicationPickerOptions,
) -> io::Result<Option<MacApplicationSelection>> {
    let result = mac_begin_choose_application(options)?;
    result
        .await
        .map_err(|_| io::Error::other("application picker closed without a result"))?
}

#[cfg(target_os = "macos")]
fn mac_begin_choose_application(
    options: MacApplicationPickerOptions,
) -> io::Result<futures::channel::oneshot::Receiver<io::Result<Option<MacApplicationSelection>>>> {
    use block::ConcreteBlock;
    use cocoa::{
        appkit::{NSModalResponse, NSOpenPanel, NSSavePanel},
        base::{NO, YES, id, nil},
        foundation::{NSArray, NSString},
    };
    use objc::{class, msg_send, sel, sel_impl};
    use std::cell::Cell;

    let (sender, receiver) = futures::channel::oneshot::channel();

    unsafe {
        let pool: id = msg_send![class!(NSAutoreleasePool), new];
        let result: io::Result<()> = (|| {
            let panel = NSOpenPanel::openPanel(nil);
            panel.setCanChooseFiles_(YES);
            panel.setCanChooseDirectories_(NO);
            panel.setAllowsMultipleSelection_(NO);
            panel.setResolvesAliases_(YES);
            let _: () = msg_send![panel, setTreatsFilePackagesAsDirectories: NO];

            let applications_url = mac_file_url(Path::new("/Applications"))
                .ok_or_else(|| io::Error::other("could not create Applications URL"))?;
            panel.setDirectoryURL(applications_url);

            let app_type = NSString::alloc(nil).init_str("com.apple.application-bundle");
            let _: id = msg_send![app_type, autorelease];
            let allowed_types = NSArray::arrayWithObject(nil, app_type);
            let _: () = msg_send![panel, setAllowedFileTypes: allowed_types];

            let always_open_with_checkbox = options.show_always_open_with.then(|| {
                mac_add_always_open_with_accessory(
                    panel,
                    options.always_open_with_checked,
                    options.always_open_with_enabled,
                )
            });

            // The completion block only holds raw pointers, so keep the panel alive until it fires.
            let _: id = msg_send![panel, retain];
            let sender = Cell::new(Some(sender));
            let block = ConcreteBlock::new(move |response: NSModalResponse| {
                let pool: id = msg_send![class!(NSAutoreleasePool), new];
                let result = if response == NSModalResponse::NSModalResponseOk {
                    mac_path_from_url(panel.URL())
                        .ok_or_else(|| io::Error::other("selected application path is unavailable"))
                        .and_then(|application| {
                            Ok(Some(MacApplicationSelection {
                                application,
                                always_open_with: always_open_with_checkbox
                                    .is_some_and(mac_always_open_with_checkbox_is_checked),
                            }))
                        })
                } else {
                    Ok(None)
                };
                if let Some(sender) = sender.take() {
                    let _ = sender.send(result);
                }
                let _: () = msg_send![panel, release];
                let _: () = msg_send![pool, drain];
            });
            let block = block.copy();
            let _: () = msg_send![panel, beginWithCompletionHandler: block];
            Ok(())
        })();
        let _: () = msg_send![pool, drain];
        result?;
    }
    Ok(receiver)
}

#[cfg(target_os = "macos")]
unsafe fn mac_add_always_open_with_accessory(
    panel: cocoa::base::id,
    checked: bool,
    enabled: bool,
) -> cocoa::base::id {
    use cocoa::{
        base::{BOOL, NO, YES, id, nil},
        foundation::{NSPoint, NSRect, NSSize, NSString},
    };
    use objc::{class, msg_send, sel, sel_impl};

    let accessory_frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(240.0, 24.0));
    let checkbox_frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(240.0, 24.0));

    let accessory_view: id = msg_send![class!(NSView), alloc];
    let accessory_view: id = msg_send![accessory_view, initWithFrame: accessory_frame];
    let _: id = msg_send![accessory_view, autorelease];

    let checkbox: id = msg_send![class!(NSButton), alloc];
    let checkbox: id = msg_send![checkbox, initWithFrame: checkbox_frame];
    let _: id = msg_send![checkbox, autorelease];
    let _: () = msg_send![checkbox, setButtonType: MAC_NS_BUTTON_TYPE_SWITCH];
    let title = NSString::alloc(nil).init_str("Always Open With");
    let _: id = msg_send![title, autorelease];
    let _: () = msg_send![checkbox, setTitle: title];
    let _: () = msg_send![checkbox, setState: mac_control_state_for_checked(checked)];
    let enabled: BOOL = if enabled { YES } else { NO };
    let _: () = msg_send![checkbox, setEnabled: enabled];

    let _: () = msg_send![accessory_view, addSubview: checkbox];
    let _: () = msg_send![panel, setAccessoryView: accessory_view];
    let _: () = msg_send![panel, setAccessoryViewDisclosed: YES];
    checkbox
}

#[cfg(target_os = "macos")]
fn mac_always_open_with_checkbox_is_checked(checkbox: cocoa::base::id) -> bool {
    use objc::{msg_send, sel, sel_impl};

    unsafe {
        let state: isize = msg_send![checkbox, state];
        mac_control_state_is_checked(state)
    }
}

#[cfg(target_os = "macos")]
unsafe fn mac_file_url(path: &Path) -> Option<cocoa::base::id> {
    use cocoa::{
        base::{id, nil},
        foundation::{NSString, NSURL},
    };
    use objc::{class, msg_send, sel, sel_impl};

    let path = path.to_str()?;
    let ns_path = NSString::alloc(nil).init_str(path);
    let _: id = msg_send![ns_path, autorelease];
    Some(NSURL::fileURLWithPath_(nil, ns_path))
}

#[cfg(target_os = "macos")]
unsafe fn mac_path_from_url(url: cocoa::base::id) -> Option<PathBuf> {
    use objc::{msg_send, sel, sel_impl};
    use std::{ffi::CStr, os::unix::ffi::OsStrExt};

    if url == cocoa::base::nil {
        return None;
    }
    let path: *const std::ffi::c_char = msg_send![url, fileSystemRepresentation];
    (!path.is_null())
        .then(|| PathBuf::from(std::ffi::OsStr::from_bytes(CStr::from_ptr(path).to_bytes())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext;

    #[test]
    fn sftp_opens_keep_the_requested_app_and_do_not_run_downloads() {
        use OpenFileIntent::*;
        for intent in [Default, ChooseApplication] {
            for name in ["readme.txt", "photo.png", "movie.mp4", ".env"] {
                assert_eq!(
                    sftp_open_intent(Path::new(name), intent.clone()).unwrap(),
                    intent
                );
            }
            for name in ["app.EXE", "link.desktop", "link.LNK", "page.url"] {
                assert!(sftp_open_intent(Path::new(name), intent.clone()).is_err());
            }
        }
        assert_eq!(
            sftp_open_intent(Path::new("start.CMD"), Default).unwrap(),
            ChooseApplication
        );
    }

    fn write_test_image(path: &Path, format: image::ImageFormat) {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut bytes, format)
            .unwrap();
        std::fs::write(path, bytes.into_inner()).unwrap();
    }

    #[test]
    fn mac_image_routing_requires_explorer_bundle_id_and_existing_image() {
        let dir = tempfile::tempdir().unwrap();
        for (name, format) in [
            ("café photo.png", image::ImageFormat::Png),
            ("PHOTO.JPG", image::ImageFormat::Jpeg),
            ("extensionless", image::ImageFormat::Png),
        ] {
            let path = dir.path().join(name);
            write_test_image(&path, format);
            for changed in [false, true] {
                assert_eq!(
                    mac_internal_open_action(&path, Some(crate::settings::APP_ID), changed),
                    Some(MacOpenAction::OpenImage {
                        default_app_may_have_changed: changed,
                    })
                );
            }
            for bundle_id in [
                None,
                Some("com.apple.Preview"),
                Some("com.other.Explorer"),
                Some("Explorer"),
            ] {
                assert_eq!(mac_internal_open_action(&path, bundle_id, false), None);
            }
        }
        let directory = dir.path().join("folder.png");
        std::fs::create_dir(&directory).unwrap();
        let text = dir.path().join("not-an-image");
        std::fs::write(&text, b"text").unwrap();
        for path in [directory, text, dir.path().join("missing.jpg")] {
            assert_eq!(
                mac_internal_open_action(&path, Some(crate::settings::APP_ID), false),
                None
            );
        }
    }

    #[test]
    fn mac_internal_routing_checks_epubs_before_image_signatures() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.epub");
        write_test_image(&path, image::ImageFormat::Png);
        assert!(crate::image_viewer::image_like_existing_file(&path));
        assert_eq!(
            mac_internal_open_action(&path, Some(crate::settings::APP_ID), false),
            Some(MacOpenAction::OpenEpub {
                default_app_may_have_changed: false,
            })
        );
    }

    #[gpui::test]
    fn mac_image_dispatch_keeps_browser_and_opens_mixed_batch_when_focus_configured(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::settings::{ExplorerSettings, NewWindowBehaviour, SettingsState};
        use std::sync::{Arc, Mutex};

        let dir = tempfile::tempdir().unwrap();
        let paths = [
            "café photo.PNG",
            "book.epub",
            "external.jpg",
            "extensionless",
        ]
        .map(|name| dir.path().join(name));
        write_test_image(&paths[0], image::ImageFormat::Png);
        crate::explorer::epub_hover_preview::test_support::write_epub(&paths[1], "3.0", None, None);
        write_test_image(&paths[2], image::ImageFormat::Jpeg);
        write_test_image(&paths[3], image::ImageFormat::Png);
        let mut settings = ExplorerSettings::default();
        settings.app.new_window_behaviour = NewWindowBehaviour::Focus;
        cx.update(|cx| cx.set_global(SettingsState::for_test(settings)));
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(dir.path().to_path_buf(), focus_handle)
        });
        let browser_window = cx.windows()[0];
        let attempted = Arc::new(Mutex::new(Vec::new()));
        view.update(cx, |view, cx| {
            let attempted = attempted.clone();
            view.open_files_with_mac_dispatch(
                paths.to_vec(),
                move |path| {
                    attempted.lock().unwrap().push(path.to_path_buf());
                    let bundle_id =
                        if path.file_name() == Some(std::ffi::OsStr::new("external.jpg")) {
                            "com.apple.Preview"
                        } else {
                            crate::settings::APP_ID
                        };
                    Ok(mac_internal_open_action(path, Some(bundle_id), false)
                        .unwrap_or(MacOpenAction::Finished(OpenWithOutcome::opened(false))))
                },
                |_| async { panic!("default application is already known") },
                cx,
            );
            assert!(view.open_with_task.is_some());
        });
        cx.run_until_parked();
        let windows = cx.windows();
        assert_eq!(
            windows.len(),
            4,
            "browser, two image viewers, and EPUB reader"
        );
        assert!(windows.contains(&browser_window));
        assert_eq!(*attempted.lock().unwrap(), paths);
        cx.read_entity(&view, |view, _| {
            assert!(view.open_with_task.is_none());
            assert!(view.operation_notice.is_none());
        });
    }

    #[gpui::test]
    fn mac_picker_image_action_preserves_association_change(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.png");
        write_test_image(&path, image::ImageFormat::Png);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(dir.path().to_path_buf(), focus_handle)
        });
        cx.update(|_, cx| crate::explorer::initialize_native_icon_cache(cx));
        view.update(cx, |view, cx| {
            view.set_error_notice("old error");
            view.open_files_with_mac_dispatch(
                vec![path.clone()],
                |_| Ok(MacOpenAction::ChooseApplication),
                |path| async move {
                    Ok(
                        mac_internal_open_action(&path, Some(crate::settings::APP_ID), true)
                            .expect("selected Explorer for an image"),
                    )
                },
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 2);
        cx.read_entity(&view, |view, _| {
            assert!(view.open_with_task.is_none());
            assert!(view.operation_notice.is_none());
        });
        let outcome = cx
            .update(|_, cx| {
                complete_mac_open_action(
                    &path,
                    mac_internal_open_action(&path, Some(crate::settings::APP_ID), true).unwrap(),
                    cx,
                )
            })
            .unwrap();
        assert_eq!(outcome, OpenWithOutcome::opened(true));
    }

    #[test]
    fn mac_epub_routing_requires_explorer_bundle_id_and_existing_epub() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["café book.epub", "BOOK.EPUB"] {
            let path = dir.path().join(name);
            std::fs::write(&path, b"routed by extension").unwrap();
            assert_eq!(
                mac_internal_open_action(&path, Some(crate::settings::APP_ID), false),
                Some(MacOpenAction::OpenEpub {
                    default_app_may_have_changed: false,
                })
            );
            for bundle_id in [
                None,
                Some("com.apple.iBooksX"),
                Some("com.other.Explorer"),
                Some("Explorer"),
            ] {
                assert_eq!(mac_internal_open_action(&path, bundle_id, false), None);
            }
        }
        let directory = dir.path().join("folder.epub");
        std::fs::create_dir(&directory).unwrap();
        let text = dir.path().join("book.txt");
        std::fs::write(&text, b"text").unwrap();
        for path in [directory, text, dir.path().join("missing.epub")] {
            assert_eq!(
                mac_internal_open_action(&path, Some(crate::settings::APP_ID), false),
                None
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_application_identity_uses_bundle_metadata_not_app_name() {
        let dir = tempfile::tempdir().unwrap();
        for (name, bundle_id) in [
            ("Renamed reader.app", crate::settings::APP_ID),
            ("Explorer.app", "com.other.Explorer"),
        ] {
            let app = dir.path().join(name);
            std::fs::create_dir_all(app.join("Contents")).unwrap();
            std::fs::write(app.join("Contents/Info.plist"), format!(
                r#"<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>{bundle_id}</string><key>CFBundleName</key><string>Explorer</string><key>CFBundlePackageType</key><string>APPL</string></dict></plist>"#
            )).unwrap();
            assert_eq!(mac_application_bundle_id(&app).as_deref(), Some(bundle_id));
        }
        assert_eq!(
            mac_application_bundle_id(&dir.path().join("missing.app")),
            None
        );
    }

    #[gpui::test]
    fn mac_default_epub_dispatch_keeps_browser_and_opens_ordered_batch_when_focus_configured(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::settings::{ExplorerSettings, NewWindowBehaviour, SettingsState};
        use std::sync::{Arc, Mutex};

        let dir = tempfile::tempdir().unwrap();
        let paths =
            ["café book.epub", "external.txt", "BOOK.EPUB"].map(|name| dir.path().join(name));
        for path in [&paths[0], &paths[2]] {
            crate::explorer::epub_hover_preview::test_support::write_epub(path, "3.0", None, None);
        }
        std::fs::write(&paths[1], b"external file").unwrap();
        let mut settings = ExplorerSettings::default();
        settings.app.new_window_behaviour = NewWindowBehaviour::Focus;
        cx.update(|cx| cx.set_global(SettingsState::for_test(settings)));
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(dir.path().to_path_buf(), focus_handle)
        });
        let attempted = Arc::new(Mutex::new(Vec::new()));
        view.update(cx, |view, cx| {
            let attempted = attempted.clone();
            view.open_files_with_mac_dispatch(
                paths.to_vec(),
                move |path| {
                    attempted.lock().unwrap().push(path.to_path_buf());
                    Ok(
                        mac_internal_open_action(path, Some(crate::settings::APP_ID), false)
                            .unwrap_or(MacOpenAction::Finished(OpenWithOutcome::opened(false))),
                    )
                },
                |_| async { panic!("default application is already known") },
                cx,
            );
            assert!(view.open_with_task.is_some());
        });
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 3, "browser plus two reader windows");
        assert_eq!(*attempted.lock().unwrap(), paths);
        cx.read_entity(&view, |view, _| {
            assert!(view.open_with_task.is_none());
            assert!(view.operation_notice.is_none());
        });
    }

    #[gpui::test]
    fn mac_picker_epub_action_preserves_association_change(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.epub");
        crate::explorer::epub_hover_preview::test_support::write_epub(&path, "3.0", None, None);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(dir.path().to_path_buf(), focus_handle)
        });
        cx.update(|_, cx| crate::explorer::initialize_native_icon_cache(cx));
        view.update(cx, |view, cx| {
            view.set_error_notice("old error");
            view.open_files_with_mac_dispatch(
                vec![path],
                |_| Ok(MacOpenAction::ChooseApplication),
                |_| async {
                    Ok(MacOpenAction::OpenEpub {
                        default_app_may_have_changed: true,
                    })
                },
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 2);
        cx.read_entity(&view, |view, _| {
            assert!(view.open_with_task.is_none());
            assert!(view.operation_notice.is_none());
        });
        let outcome = cx
            .update(|_, cx| {
                complete_mac_open_action(
                    &dir.path().join("book.epub"),
                    MacOpenAction::OpenEpub {
                        default_app_may_have_changed: true,
                    },
                    cx,
                )
            })
            .unwrap();
        assert_eq!(outcome, OpenWithOutcome::opened(true));
    }

    #[gpui::test]
    fn mac_picker_cancellation_stops_batch_and_keeps_existing_error(cx: &mut gpui::TestAppContext) {
        use std::sync::{Arc, Mutex};
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(PathBuf::from("."), focus_handle)
        });
        let attempted = Arc::new(Mutex::new(Vec::new()));
        view.update(cx, |view, cx| {
            view.set_error_notice("old error");
            let attempted = attempted.clone();
            view.open_files_with_mac_dispatch(
                vec![PathBuf::from("first.epub"), PathBuf::from("second.epub")],
                move |path| {
                    attempted.lock().unwrap().push(path.to_path_buf());
                    Ok(MacOpenAction::ChooseApplication)
                },
                |_| async { Ok(MacOpenAction::Finished(OpenWithOutcome::Cancelled)) },
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(
            *attempted.lock().unwrap(),
            vec![PathBuf::from("first.epub")]
        );
        assert_eq!(cx.windows().len(), 1);
        cx.read_entity(&view, |view, _| {
            assert!(view.open_with_task.is_none());
            assert_eq!(view.operation_notice.as_ref().unwrap().text, "old error");
        });
    }

    #[gpui::test]
    fn mac_dispatch_error_stops_batch_and_reports_notice(cx: &mut gpui::TestAppContext) {
        use std::sync::{Arc, Mutex};
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(PathBuf::from("."), focus_handle)
        });
        let attempted = Arc::new(Mutex::new(Vec::new()));
        view.update(cx, |view, cx| {
            let attempted = attempted.clone();
            view.open_files_with_mac_dispatch(
                ["first.epub", "denied.epub", "last.epub"]
                    .map(PathBuf::from)
                    .to_vec(),
                move |path| {
                    attempted.lock().unwrap().push(path.to_path_buf());
                    if path == Path::new("denied.epub") {
                        Err(io::Error::other(
                            "Could not open EPUB reader window: denied",
                        ))
                    } else {
                        Ok(MacOpenAction::Finished(OpenWithOutcome::opened(false)))
                    }
                },
                |_| async { panic!("no picker expected") },
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(
            *attempted.lock().unwrap(),
            ["first.epub", "denied.epub"].map(PathBuf::from)
        );
        cx.read_entity(&view, |view, _| {
            assert!(view.open_with_task.is_none());
            let notice = &view.operation_notice.as_ref().unwrap().text;
            assert!(notice.contains("denied.epub"), "{notice}");
            assert!(
                notice.contains("Could not open EPUB reader window: denied"),
                "{notice}"
            );
        });
    }

    impl ExplorerView {
        fn open_files_with_default_app_using_launcher_for_test(
            &mut self,
            paths: Vec<PathBuf>,
            mut open_path: impl FnMut(&Path) -> io::Result<OpenWithOutcome> + Send + 'static,
            cx: &mut Context<Self>,
        ) {
            if paths.is_empty() || self.open_with_task.is_some() {
                return;
            }

            let task = cx.spawn(async move |this, cx| {
                let results = cx
                    .background_executor()
                    .spawn(async move {
                        open_paths_until_not_opened(paths, move |path| open_path(path))
                    })
                    .await;

                let _ = this.update(cx, |explorer, cx| {
                    explorer.open_with_task = None;
                    for (path, result) in results {
                        if explorer.handle_open_with_result(&path, result) {
                            refresh_file_type_icons_after_default_app_may_have_changed(&path, cx);
                        }
                    }
                    cx.notify();
                });
            });
            self.open_with_task = Some(task);
        }
    }

    fn open_result_name(result: &io::Result<OpenWithOutcome>) -> &'static str {
        match result {
            Ok(OpenWithOutcome::Opened { .. }) => "opened",
            Ok(OpenWithOutcome::Cancelled) => "cancelled",
            Err(_) => "error",
        }
    }

    fn attempted_path_names(results: &[(PathBuf, io::Result<OpenWithOutcome>)]) -> Vec<String> {
        results
            .iter()
            .map(|(path, _)| path.to_string_lossy().into_owned())
            .collect()
    }

    fn open_result_names(results: &[(PathBuf, io::Result<OpenWithOutcome>)]) -> Vec<&'static str> {
        results
            .iter()
            .map(|(_, result)| open_result_name(result))
            .collect()
    }

    fn completed_dispatch_results(
        dispatch: DefaultOpenDispatch,
    ) -> Vec<(PathBuf, io::Result<OpenWithOutcome>)> {
        match dispatch {
            DefaultOpenDispatch::Completed(results) => results,
            DefaultOpenDispatch::ChooseApplication { .. } => {
                panic!("expected completed default open dispatch")
            }
        }
    }

    #[cfg(any(target_os = "linux", test))]
    fn linux_entry(name: &str, desktop_id: &str, mime_types: &[&str]) -> LinuxDesktopEntryInfo {
        LinuxDesktopEntryInfo {
            name: name.to_owned(),
            desktop_id: linux_desktop_id_with_suffix(desktop_id),
            type_name: Some("Application".to_owned()),
            hidden: false,
            no_display: false,
            terminal: false,
            has_exec: true,
            dbus_activatable: false,
            mime_types: mime_types.iter().map(|mime| (*mime).to_owned()).collect(),
        }
    }

    #[test]
    fn open_paths_until_not_opened_records_all_successful_attempts() {
        let results = open_paths_until_not_opened(
            vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")],
            |_| Ok(OpenWithOutcome::opened(false)),
        );

        assert_eq!(attempted_path_names(&results), vec!["a.txt", "b.txt"]);
        assert_eq!(open_result_names(&results), vec!["opened", "opened"]);
    }

    #[test]
    fn open_paths_until_not_opened_stops_after_first_error() {
        let results = open_paths_until_not_opened(
            vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")],
            |path| {
                if path == Path::new("a.txt") {
                    Err(io::Error::new(io::ErrorKind::NotFound, "missing"))
                } else {
                    Ok(OpenWithOutcome::opened(false))
                }
            },
        );

        assert_eq!(attempted_path_names(&results), vec!["a.txt"]);
        assert_eq!(open_result_names(&results), vec!["error"]);
    }

    #[test]
    fn open_paths_until_not_opened_stops_after_later_error() {
        let results = open_paths_until_not_opened(
            vec![
                PathBuf::from("a.txt"),
                PathBuf::from("b.txt"),
                PathBuf::from("c.txt"),
            ],
            |path| {
                if path == Path::new("b.txt") {
                    Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"))
                } else {
                    Ok(OpenWithOutcome::opened(false))
                }
            },
        );

        assert_eq!(attempted_path_names(&results), vec!["a.txt", "b.txt"]);
        assert_eq!(open_result_names(&results), vec!["opened", "error"]);
    }

    #[test]
    fn open_paths_until_not_opened_stops_after_cancelled_result() {
        let results = open_paths_until_not_opened(
            vec![
                PathBuf::from("a.txt"),
                PathBuf::from("b.txt"),
                PathBuf::from("c.txt"),
            ],
            |path| {
                if path == Path::new("b.txt") {
                    Ok(OpenWithOutcome::Cancelled)
                } else {
                    Ok(OpenWithOutcome::opened(false))
                }
            },
        );

        assert_eq!(attempted_path_names(&results), vec!["a.txt", "b.txt"]);
        assert_eq!(open_result_names(&results), vec!["opened", "cancelled"]);
    }

    #[test]
    fn default_open_dispatch_records_successes_until_picker_continuation() {
        let dispatch = default_open_dispatch_until_picker(
            vec![
                PathBuf::from("a.txt"),
                PathBuf::from("b.unknown"),
                PathBuf::from("c.txt"),
            ],
            |path| {
                if path == Path::new("b.unknown") {
                    Ok(DefaultOpenStep::ChooseApplication)
                } else {
                    Ok(DefaultOpenStep::Opened(OpenWithOutcome::opened(false)))
                }
            },
        );

        match dispatch {
            DefaultOpenDispatch::ChooseApplication {
                path,
                completed,
                remaining,
            } => {
                assert_eq!(path, PathBuf::from("b.unknown"));
                assert_eq!(attempted_path_names(&completed), vec!["a.txt"]);
                assert_eq!(open_result_names(&completed), vec!["opened"]);
                assert_eq!(remaining, vec![PathBuf::from("c.txt")]);
            }
            DefaultOpenDispatch::Completed(_) => panic!("expected picker continuation"),
        }
    }

    #[test]
    fn default_open_dispatch_stops_after_first_error() {
        let results = completed_dispatch_results(default_open_dispatch_until_picker(
            vec![
                PathBuf::from("a.txt"),
                PathBuf::from("b.txt"),
                PathBuf::from("c.txt"),
            ],
            |path| {
                if path == Path::new("b.txt") {
                    Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"))
                } else {
                    Ok(DefaultOpenStep::Opened(OpenWithOutcome::opened(false)))
                }
            },
        ));

        assert_eq!(attempted_path_names(&results), vec!["a.txt", "b.txt"]);
        assert_eq!(open_result_names(&results), vec!["opened", "error"]);
    }

    #[test]
    fn default_open_dispatch_stops_after_cancelled_result() {
        let results = completed_dispatch_results(default_open_dispatch_until_picker(
            vec![
                PathBuf::from("a.txt"),
                PathBuf::from("b.txt"),
                PathBuf::from("c.txt"),
            ],
            |path| {
                if path == Path::new("b.txt") {
                    Ok(DefaultOpenStep::Opened(OpenWithOutcome::Cancelled))
                } else {
                    Ok(DefaultOpenStep::Opened(OpenWithOutcome::opened(false)))
                }
            },
        ));

        assert_eq!(attempted_path_names(&results), vec!["a.txt", "b.txt"]);
        assert_eq!(open_result_names(&results), vec!["opened", "cancelled"]);
    }

    #[gpui::test]
    fn default_open_sets_task_before_blocking_launcher_runs(cx: &mut gpui::TestAppContext) {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };

        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(PathBuf::from("."), focus_handle)
        });
        let launcher_started = Arc::new(AtomicBool::new(false));
        let (release_tx, release_rx) = mpsc::channel();

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                let launcher_started_for_task = launcher_started.clone();
                view.open_files_with_default_app_using_launcher_for_test(
                    vec![PathBuf::from("large.bin")],
                    move |_| {
                        launcher_started_for_task.store(true, Ordering::SeqCst);
                        release_rx.recv().expect("release launcher");
                        Ok(OpenWithOutcome::opened(false))
                    },
                    cx,
                );

                assert!(view.open_with_task.is_some());
                assert!(!launcher_started.load(Ordering::SeqCst));
            });
        });

        release_tx.send(()).expect("send launcher release");
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert!(launcher_started.load(Ordering::SeqCst));
            assert!(view.open_with_task.is_none());
            assert_eq!(view.operation_notice, None);
        });
    }

    #[test]
    fn cancelled_open_does_not_replace_existing_error() {
        let mut view = ExplorerView::new(PathBuf::from("."));
        view.set_error_notice("existing".to_owned());

        assert!(
            !view.handle_open_with_result(Path::new("file.txt"), Ok(OpenWithOutcome::Cancelled))
        );

        assert_eq!(
            view.operation_notice
                .as_ref()
                .map(|notice| notice.text.as_str()),
            Some("existing")
        );
    }

    #[test]
    fn successful_open_clears_existing_error() {
        let mut view = ExplorerView::new(PathBuf::from("."));
        view.set_error_notice("existing".to_owned());

        assert!(
            !view
                .handle_open_with_result(Path::new("file.txt"), Ok(OpenWithOutcome::opened(false)))
        );

        assert_eq!(view.operation_notice, None);
    }

    #[test]
    fn successful_picker_open_requests_file_type_icon_refresh() {
        let mut view = ExplorerView::new(PathBuf::from("."));

        assert!(
            view.handle_open_with_result(Path::new("file.txt"), Ok(OpenWithOutcome::opened(true)))
        );

        assert_eq!(view.operation_notice, None);
    }

    #[test]
    fn failed_open_sets_existing_error_message() {
        let mut view = ExplorerView::new(PathBuf::from("."));

        assert!(!view.handle_open_with_result(
            Path::new("file.txt"),
            Err(io::Error::new(io::ErrorKind::NotFound, "missing")),
        ));

        assert_eq!(
            view.operation_notice
                .as_ref()
                .map(|notice| notice.text.as_str()),
            Some("Could not open file.txt: missing")
        );
    }

    #[test]
    fn mac_control_state_checked_matches_only_on_state() {
        assert!(!mac_control_state_is_checked(0));
        assert!(mac_control_state_is_checked(1));
        assert!(!mac_control_state_is_checked(-1));
    }

    #[test]
    fn mac_control_state_for_checked_matches_appkit_states() {
        assert_eq!(
            mac_control_state_for_checked(false),
            MAC_NS_CONTROL_STATE_VALUE_OFF
        );
        assert_eq!(
            mac_control_state_for_checked(true),
            MAC_NS_CONTROL_STATE_VALUE_ON
        );
    }

    #[test]
    fn mac_application_picker_options_match_entry_points() {
        let open_with = MacApplicationPickerOptions::open_with();
        assert!(open_with.show_always_open_with);
        assert!(!open_with.always_open_with_checked);
        assert!(open_with.always_open_with_enabled);

        let change_default = MacApplicationPickerOptions::change_default();
        assert!(change_default.show_always_open_with);
        assert!(change_default.always_open_with_checked);
        assert!(!change_default.always_open_with_enabled);
    }

    #[test]
    fn windows_no_association_error_matches_only_platform_code() {
        assert!(windows_error_is_no_association(
            &io::Error::from_raw_os_error(1155)
        ));
        assert!(!windows_error_is_no_association(
            &io::Error::from_raw_os_error(2)
        ));
    }

    #[test]
    fn windows_association_query_treats_leading_dot_names_as_extensions() {
        assert_eq!(
            windows_file_association_query(Path::new(".gitignore")).as_deref(),
            Some(".gitignore")
        );
        assert_eq!(
            windows_file_association_query(Path::new("notes.txt")).as_deref(),
            Some(".txt")
        );
        assert_eq!(windows_file_association_query(Path::new("Makefile")), None);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_open_with_picker_reports_association_changes() {
        let before = Some("Old Editor".to_owned());
        let after = Some("New Editor".to_owned());

        assert_eq!(
            windows_open_with_outcome_after_picker(&before, Ok(true), &after).unwrap(),
            OpenWithOutcome::opened(true)
        );
        assert_eq!(
            windows_open_with_outcome_after_picker(&before, Ok(true), &before).unwrap(),
            OpenWithOutcome::opened(false)
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_open_with_picker_maps_cancelled_and_error_results() {
        let association = Some("Editor".to_owned());
        let result =
            windows_open_with_outcome_after_picker(&association, Ok(false), &association).unwrap();

        assert_eq!(result, OpenWithOutcome::Cancelled);

        let error = windows_open_with_outcome_after_picker(
            &association,
            Err(io::Error::other("shell failed")),
            &association,
        )
        .unwrap_err();

        assert_eq!(error.to_string(), "shell failed");
    }

    #[test]
    fn default_open_keeps_association_fallback_and_other_errors() {
        let path = Path::new("file.txt");
        assert_eq!(
            windows_open_default_file_with(path, |_| Err(io::Error::from_raw_os_error(1155)))
                .unwrap(),
            DefaultOpenStep::ChooseApplication
        );
        let error = windows_open_default_file_with(path, |_| {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_default_open_receives_native_path_without_losing_utf16() {
        use std::{
            ffi::OsString,
            os::windows::ffi::{OsStrExt, OsStringExt},
        };

        let input = OsString::from_wide(&[0x43, 0x3a, 0x2f, 0xd800, 0x2f, 0x78]);
        let result = windows_open_default_file_with(Path::new(&input), |path| {
            assert_eq!(
                path.as_os_str().encode_wide().collect::<Vec<_>>(),
                [0x43, 0x3a, 0x5c, 0xd800, 0x5c, 0x78]
            );
            Ok(())
        })
        .unwrap();
        assert_eq!(
            result,
            DefaultOpenStep::Opened(OpenWithOutcome::opened(false))
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_open_with_execute_request_uses_unknown_class_and_normalized_path() {
        use windows::Win32::{
            Foundation::HWND,
            System::Registry::HKEY,
            UI::Shell::{SEE_MASK_CLASSKEY, SEE_MASK_NOASYNC},
        };

        let parent = HWND(0x1234usize as *mut _);
        let class_key = HKEY(0x5678usize as *mut _);
        let request = windows_unknown_class_execute_request(
            Path::new(r"C:/Users/hrmer/Downloads\archives/résumé plan.md"),
            WindowsPickerVerb::OpenWith,
            class_key,
            Some(parent),
        );
        let info = request.execute_info();

        assert_eq!(
            unsafe { windows_pcwstr_to_string(info.lpVerb) },
            WINDOWS_OPEN_WITH_VERB
        );
        assert_eq!(
            unsafe { windows_pcwstr_to_string(info.lpFile) },
            r"C:\Users\hrmer\Downloads\archives\résumé plan.md"
        );
        assert_eq!(info.hwnd, parent);
        assert!(info.lpClass.is_null());
        assert_eq!(info.hkeyClass, class_key);
        assert_eq!(info.fMask & SEE_MASK_CLASSKEY, SEE_MASK_CLASSKEY);
        assert_ne!(info.fMask & SEE_MASK_NOASYNC, 0);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_default_app_request_uses_unknown_class_key_and_programmatic_verb() {
        use windows::Win32::{
            Foundation::HWND,
            System::Registry::HKEY,
            UI::Shell::{SEE_MASK_CLASSKEY, SEE_MASK_NOASYNC},
        };

        let parent = HWND(0x1234usize as *mut _);
        let class_key = HKEY(0x5678usize as *mut _);
        let request = windows_unknown_class_execute_request(
            Path::new(r"C:/Users/hrmer/Downloads\archives/mpv.conf"),
            WindowsPickerVerb::SetDefault,
            class_key,
            Some(parent),
        );
        let info = request.execute_info();

        assert_eq!(
            unsafe { windows_pcwstr_to_string(info.lpVerb) },
            WINDOWS_SET_DEFAULT_VERB
        );
        assert_eq!(
            unsafe { windows_pcwstr_to_string(info.lpFile) },
            r"C:\Users\hrmer\Downloads\archives\mpv.conf"
        );
        assert_eq!(info.hwnd, parent);
        assert!(info.lpClass.is_null());
        assert_eq!(info.hkeyClass, class_key);
        assert_eq!(info.fMask & SEE_MASK_CLASSKEY, SEE_MASK_CLASSKEY);
        assert_ne!(info.fMask & SEE_MASK_NOASYNC, 0);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_shell_requests_normalize_disk_unc_and_verbatim_path_separators() {
        use std::ffi::OsStr;

        let cases = [
            (
                r"C:/Users/hrmer/Downloads\archives/résumé plan.md",
                r"C:\Users\hrmer\Downloads\archives\résumé plan.md",
            ),
            (
                r"//server/share\folder/archive.conf",
                r"\\server\share\folder\archive.conf",
            ),
            (
                r"\\?\C:\very\long/path/file.conf",
                r"\\?\C:\very\long\path\file.conf",
            ),
            (
                r"C:\Users\hrmer\Downloads\already-normal.conf",
                r"C:\Users\hrmer\Downloads\already-normal.conf",
            ),
        ];

        for (path, expected) in cases {
            let request = crate::explorer::windows_shell::shell_execute_file_request(
                Path::new(path),
                OsStr::new(WINDOWS_OPEN_WITH_VERB),
                None,
                false,
                true,
                None,
            );

            assert_eq!(
                unsafe { windows_pcwstr_to_string(request.execute_info().lpFile) },
                expected
            );
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_registry_status_maps_open_failure() {
        use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;

        let error = windows_registry_status(ERROR_FILE_NOT_FOUND).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_shell_execute_cancelled_maps_to_false() {
        let result = crate::explorer::windows_shell::shell_execute_result(Err(
            windows::core::Error::from_hresult(
                windows::Win32::Foundation::ERROR_CANCELLED.to_hresult(),
            ),
        ))
        .unwrap();

        assert!(!result);
    }

    #[cfg(target_os = "windows")]
    unsafe fn windows_pcwstr_to_string(value: windows::core::PCWSTR) -> String {
        use std::{ffi::OsString, os::windows::ffi::OsStringExt, slice};

        let mut len = 0;
        while unsafe { *value.0.add(len) } != 0 {
            len += 1;
        }
        OsString::from_wide(unsafe { slice::from_raw_parts(value.0, len) })
            .to_string_lossy()
            .into_owned()
    }

    #[test]
    fn linux_default_app_choices_include_visible_apps_and_sort_compatible_first() {
        let mut hidden = linux_entry("Hidden App", "hidden", &["text/plain"]);
        hidden.hidden = true;
        let mut no_display = linux_entry("No Display", "no-display", &["text/plain"]);
        no_display.no_display = true;
        let mut terminal = linux_entry("Terminal App", "terminal", &["text/plain"]);
        terminal.terminal = true;
        let mut not_app = linux_entry("Link", "link", &["text/plain"]);
        not_app.type_name = Some("Link".to_owned());
        let mut unavailable = linux_entry("Unavailable", "unavailable", &["text/plain"]);
        unavailable.has_exec = false;
        unavailable.dbus_activatable = false;

        let choices = linux_default_app_choices_from_entries(
            "text/plain",
            Some("org.other.desktop"),
            vec![
                linux_entry("Other App", "org.other", &["image/png"]),
                hidden,
                no_display,
                terminal,
                not_app,
                unavailable,
                linux_entry("Text Editor", "org.editor", &["text/plain"]),
                linux_entry("Archive Manager", "org.archive", &[]),
            ],
        );

        assert_eq!(
            choices
                .iter()
                .map(|choice| choice.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Text Editor", "Other App", "Archive Manager"]
        );
        assert!(choices[0].compatible);
        assert!(choices[1].current_default);
        assert_eq!(linux_default_app_initial_selection(&choices), Some(1));
    }

    #[test]
    fn linux_xdg_mime_default_args_include_desktop_suffix_and_mime_type() {
        assert_eq!(
            linux_xdg_mime_default_args("org.editor", "text/plain"),
            [
                "default".to_owned(),
                "org.editor.desktop".to_owned(),
                "text/plain".to_owned()
            ]
        );
    }

    #[test]
    fn linux_default_open_policy_uses_launcher_for_external_default() {
        assert_eq!(
            linux_default_open_policy(Some(Some("org.gnome.TextEditor.desktop"))),
            LinuxDefaultOpenPolicy::SystemLauncher
        );
    }

    #[test]
    fn linux_default_open_policy_asks_when_default_is_known_missing() {
        assert_eq!(
            linux_default_open_policy(Some(None)),
            LinuxDefaultOpenPolicy::ChooseApplication
        );
    }

    #[test]
    fn linux_default_open_policy_asks_when_default_is_explorer() {
        assert_eq!(
            linux_default_open_policy(Some(Some(crate::settings::APP_ID))),
            LinuxDefaultOpenPolicy::ChooseApplication
        );
        assert_eq!(
            linux_default_open_policy(Some(Some("com.hmerritt.explorer.desktop"))),
            LinuxDefaultOpenPolicy::ChooseApplication
        );
    }

    #[test]
    fn linux_default_open_policy_uses_launcher_when_default_lookup_is_unknown() {
        assert_eq!(
            linux_default_open_policy(None),
            LinuxDefaultOpenPolicy::SystemLauncher
        );
    }

    fn linux_launcher_failure(command: &str, detail: &str) -> LinuxLauncherFailure {
        LinuxLauncherFailure {
            command: command.to_owned(),
            detail: detail.to_owned(),
        }
    }

    #[test]
    fn linux_checked_launcher_outcome_opens_on_first_success() {
        assert_eq!(
            linux_checked_launcher_outcome([Ok(())]).unwrap(),
            OpenWithOutcome::opened(false)
        );
    }

    #[test]
    fn linux_checked_launcher_outcome_tries_later_launchers_after_failures() {
        let attempts = vec![
            Err(linux_launcher_failure("xdg-open", "exited with status 3")),
            Err(linux_launcher_failure(
                "gio open",
                "could not start: missing",
            )),
            Ok(()),
        ];

        assert_eq!(
            linux_checked_launcher_outcome(attempts).unwrap(),
            OpenWithOutcome::opened(false)
        );
    }

    #[test]
    fn linux_checked_launcher_outcome_reports_all_failures() {
        let error = linux_checked_launcher_outcome([
            Err(linux_launcher_failure(
                "xdg-open",
                "exited with status 3: no app",
            )),
            Err(linux_launcher_failure(
                "gio open",
                "could not start: missing",
            )),
        ])
        .unwrap_err();
        let message = error.to_string();

        assert!(message.contains("system launchers failed"));
        assert!(message.contains("xdg-open (exited with status 3: no app)"));
        assert!(message.contains("gio open (could not start: missing)"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_application_deduplication_preserves_first_seen_order() {
        let applications = vec![
            MacApplication {
                name: "First".to_owned(),
                path: PathBuf::from("/Applications/First.app"),
            },
            MacApplication {
                name: "Duplicate".to_owned(),
                path: PathBuf::from("/Applications/First.app"),
            },
            MacApplication {
                name: "Second".to_owned(),
                path: PathBuf::from("/Applications/Second.app"),
            },
        ];

        assert_eq!(
            deduplicate_mac_applications(applications)
                .into_iter()
                .map(|application| application.name)
                .collect::<Vec<_>>(),
            vec!["First", "Second"]
        );
    }
}
