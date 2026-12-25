use crate::dialog_height::DialogHeight;
use crate::update_check::{UpdateCheckError, UpdateCheckResult, check_latest_release};
use futures::{StreamExt, channel::mpsc, future::Either};
use gpui::{
    App, Bounds, ClickEvent, Context, Global, Render, SharedString, TitlebarOptions, Window,
    WindowBounds, WindowDecorations, WindowHandle, WindowOptions, div, prelude::*, px, rgb, size,
};
use std::{path::Path, time::Duration};

#[cfg(target_os = "windows")]
#[path = "windows_tray.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "tray/macos.rs"]
mod platform;
#[cfg(target_os = "linux")]
#[path = "tray/linux.rs"]
mod platform;

pub(crate) fn initialize(cx: &mut App) -> Result<(), String> {
    platform::initialize(cx)
}

#[cfg(not(target_os = "windows"))]
fn icon_rgba() -> Result<image::RgbaImage, String> {
    let image = image::load_from_memory_with_format(
        include_bytes!("../assets/explorer.png"),
        image::ImageFormat::Png,
    )
    .map_err(|error| format!("Unable to decode Explorer tray icon: {error}"))?;
    Ok(image
        .resize_exact(64, 64, image::imageops::FilterType::Lanczos3)
        .into_rgba8())
}

const MENU_OPEN: u32 = 1;
const MENU_SETTINGS: u32 = 2;
const MENU_CHECK_UPDATES: u32 = 3;
const MENU_EXIT: u32 = 4;
const MENU_VERSION: u32 = 5;
const UPDATE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TrayEvent {
    OpenExplorer,
    About,
    OpenSettings,
    CheckForUpdates,
    Exit,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum TrayMenuItem {
    Command {
        id: u32,
        label: String,
        icon: Option<TrayMenuIcon>,
    },
    Separator,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TrayMenuIcon {
    Explorer,
    Sync,
    Close,
}

fn tray_menu_items() -> Vec<TrayMenuItem> {
    vec![
        TrayMenuItem::Command {
            id: MENU_VERSION,
            label: format!("Explorer [Version {}]", env!("CARGO_PKG_VERSION")),
            icon: None,
        },
        TrayMenuItem::Separator,
        TrayMenuItem::Command {
            id: MENU_OPEN,
            label: "&Open".into(),
            icon: Some(TrayMenuIcon::Explorer),
        },
        TrayMenuItem::Separator,
        TrayMenuItem::Command {
            id: MENU_SETTINGS,
            label: "&Settings".into(),
            icon: None,
        },
        TrayMenuItem::Command {
            id: MENU_CHECK_UPDATES,
            label: "&Check for updates".into(),
            icon: Some(TrayMenuIcon::Sync),
        },
        TrayMenuItem::Separator,
        TrayMenuItem::Command {
            id: MENU_EXIT,
            label: "E&xit".into(),
            icon: Some(TrayMenuIcon::Close),
        },
    ]
}

fn tray_event_for_command(command: u32) -> Option<TrayEvent> {
    match command {
        MENU_VERSION => Some(TrayEvent::About),
        MENU_OPEN => Some(TrayEvent::OpenExplorer),
        MENU_SETTINGS => Some(TrayEvent::OpenSettings),
        MENU_CHECK_UPDATES => Some(TrayEvent::CheckForUpdates),
        MENU_EXIT => Some(TrayEvent::Exit),
        _ => None,
    }
}

#[cfg(any(not(target_os = "windows"), test))]
fn menu_commands() -> impl Iterator<Item = Option<(TrayEvent, String)>> {
    tray_menu_items().into_iter().map(|item| match item {
        TrayMenuItem::Command { id, label, .. } => Some((
            tray_event_for_command(id).expect("known tray command"),
            label.replace('&', ""),
        )),
        TrayMenuItem::Separator => None,
    })
}

#[derive(Default)]
struct AboutWindowRegistry {
    handle: Option<WindowHandle<AboutUpdateWindow>>,
}

impl Global for AboutWindowRegistry {}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn start_event_handler(mut events: mpsc::UnboundedReceiver<TrayEvent>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Some(event) = events.next().await {
            if cx.update(|cx| dispatch(event, None, cx)).is_err() {
                break;
            }
        }
    })
    .detach();
}

fn dispatch(event: TrayEvent, token: Option<String>, cx: &mut App) {
    match event {
        TrayEvent::OpenExplorer => crate::app::open_or_focus_explorer_window(token, cx),
        TrayEvent::About => open_about_window(AboutMode::About, cx),
        TrayEvent::OpenSettings => open_settings(cx),
        TrayEvent::CheckForUpdates => open_about_window(AboutMode::CheckForUpdates, cx),
        TrayEvent::Exit => cx.quit(),
    }
}

fn open_settings(cx: &mut App) {
    let path = cx
        .global::<crate::settings::SettingsState>()
        .settings_path();
    if let Err(error) = open_settings_file_with(path, |path| open::that_detached(path)) {
        show_settings_error(error, cx);
    }
}

pub(crate) fn show_settings_error(error: String, cx: &mut App) {
    // MessageBoxW runs a nested message loop. On the UI thread it can
    // dispatch GPUI work while the settings observer still borrows the app.
    #[cfg(target_os = "windows")]
    cx.background_executor()
        .spawn(async move { platform::show_error_dialog(&error) })
        .detach();
    #[cfg(not(target_os = "windows"))]
    open_about_window(AboutMode::SettingsError(error.into()), cx);
}

fn open_settings_file_with(
    path: Option<&Path>,
    open: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<(), String> {
    let path = path.ok_or_else(|| {
        "Could not open settings.json: settings file path is unavailable".to_owned()
    })?;
    open(Path::new(&crate::os_paths::native_path(path)))
        .map_err(|error| format!("Could not open {}: {error}", path.display()))
}

#[derive(Clone)]
enum AboutMode {
    #[cfg(not(target_os = "windows"))]
    SettingsError(SharedString),
    About,
    CheckForUpdates,
}

#[derive(Clone)]
enum UpdatePanelState {
    Idle,
    Checking,
    Complete(UpdateCheckResult),
    Failed(UpdateCheckError),
}

struct AboutUpdateWindow {
    mode: AboutMode,
    update: UpdatePanelState,
}

impl AboutUpdateWindow {
    fn new(mode: AboutMode, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            mode,
            update: UpdatePanelState::Idle,
        };
        if matches!(this.mode, AboutMode::CheckForUpdates) {
            this.begin_update_check(cx);
        }
        this
    }

    fn show_mode(&mut self, mode: AboutMode, cx: &mut Context<Self>) {
        self.mode = mode;
        if matches!(self.mode, AboutMode::CheckForUpdates)
            && !matches!(self.update, UpdatePanelState::Checking)
        {
            self.begin_update_check(cx);
        }
        cx.notify();
    }

    fn begin_update_check(&mut self, cx: &mut Context<Self>) {
        if matches!(self.update, UpdatePanelState::Checking) {
            return;
        }
        self.update = UpdatePanelState::Checking;
        cx.notify();
        let client = cx.http_client();
        let timeout = cx.background_executor().timer(UPDATE_TIMEOUT);
        cx.spawn(async move |this, cx| {
            let check = check_latest_release(client);
            let result = match futures::future::select(Box::pin(check), Box::pin(timeout)).await {
                Either::Left((result, _)) => result,
                Either::Right((_, _)) => Err(UpdateCheckError::Timeout),
            };
            let _ = this.update(cx, |this, cx| {
                this.update = match result {
                    Ok(result) => UpdatePanelState::Complete(result),
                    Err(error) => UpdatePanelState::Failed(error),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn render_about(&self) -> gpui::AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(div().text_size(px(24.0)).child("Explorer"))
            .child(
                div()
                    .text_color(rgb(0x555555))
                    .child(format!("Version {}", env!("CARGO_PKG_VERSION"))),
            )
            .child("A cross-platform file explorer with the Windows Explorer experience.")
            .into_any_element()
    }

    fn render_update(
        &self,
        cx: &mut Context<Self>,
    ) -> (gpui::AnyElement, Option<gpui::AnyElement>) {
        let (content, action) = match &self.update {
            UpdatePanelState::Idle => (div().child("Ready to check for updates."), None),
            UpdatePanelState::Checking => (div().child("Checking for updates…"), None),
            UpdatePanelState::Complete(UpdateCheckResult::UpdateAvailable {
                current,
                latest,
                release_url,
            }) => {
                let release_url = release_url.clone();
                let content = div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(div().child("An Explorer update is available."))
                    .child(div().child(format!("Installed: {current}    Latest: {latest}")));
                let action = tray_button("open-release-page", "Open release page").on_click(
                    cx.listener(move |_, _: &ClickEvent, _, cx| cx.open_url(&release_url)),
                );
                (content, Some(action))
            }
            UpdatePanelState::Complete(UpdateCheckResult::UpToDate { current, latest }) => (
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(if current > latest {
                        "This Explorer build is newer than the latest published release."
                    } else {
                        "Explorer is up to date."
                    })
                    .child(format!("Installed: {current}    Latest: {latest}")),
                None,
            ),
            UpdatePanelState::Failed(error) => {
                let content = div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child("The update check failed.")
                    .child(div().text_color(rgb(0x9c1c1c)).child(error.to_string()));
                let action = tray_button("retry-update-check", "Try again").on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.begin_update_check(cx)),
                );
                (content, Some(action))
            }
        };
        let body = div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(div().text_size(px(20.0)).child("Explorer update checker"))
            .child(content)
            .into_any_element();
        (
            body,
            action.map(|action| div().mt(px(14.0)).child(action).into_any_element()),
        )
    }
}

impl Render for AboutUpdateWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (body, actions) = match &self.mode {
            #[cfg(not(target_os = "windows"))]
            AboutMode::SettingsError(message) => {
                (div().child(message.clone()).into_any_element(), None)
            }
            AboutMode::About => (self.render_about(), None),
            AboutMode::CheckForUpdates => self.render_update(cx),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0xffffff))
            .text_size(px(13.0))
            .text_color(rgb(0x202020))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .p(px(24.0))
                    .child(DialogHeight::new(window, cx, true, None).layout(body, actions)),
            )
    }
}

fn tray_button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .min_w(px(110.0))
        .h(px(30.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(rgb(0xc7c7c7))
        .bg(rgb(0xf7f7f7))
        .hover(|style| style.bg(rgb(0xe5f3ff)))
        .active(|style| style.bg(rgb(0xcce4f7)))
        .child(label)
}

fn open_about_window(mode: AboutMode, cx: &mut App) {
    if let Some(handle) = cx.default_global::<AboutWindowRegistry>().handle
        && handle
            .update(cx, |view, window, cx| {
                view.show_mode(mode.clone(), cx);
                window.activate_window();
            })
            .is_ok()
    {
        cx.activate(true);
        return;
    }

    let handle = match cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(470.0), px(260.0)),
                cx,
            ))),
            window_min_size: Some(size(px(420.0), px(140.0))),
            titlebar: Some(TitlebarOptions {
                title: Some(SharedString::from("Explorer")),
                ..Default::default()
            }),
            window_decorations: Some(WindowDecorations::Server),
            app_id: Some(crate::settings::APP_ID.to_owned()),
            ..Default::default()
        },
        move |_, cx| cx.new(|cx| AboutUpdateWindow::new(mode, cx)),
    ) {
        Ok(handle) => handle,
        Err(error) => {
            eprintln!("Unable to open Explorer About window: {error}");
            return;
        }
    };
    cx.global_mut::<AboutWindowRegistry>().handle = Some(handle);
    cx.activate(true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[test]
    fn desktop_menu_preserves_actions_without_windows_mnemonics() {
        let entries = menu_commands().flatten().collect::<Vec<_>>();
        assert_eq!(
            entries,
            vec![
                (
                    TrayEvent::About,
                    format!("Explorer [Version {}]", env!("CARGO_PKG_VERSION"))
                ),
                (TrayEvent::OpenExplorer, "Open".into()),
                (TrayEvent::OpenSettings, "Settings".into()),
                (TrayEvent::CheckForUpdates, "Check for updates".into()),
                (TrayEvent::Exit, "Exit".into()),
            ]
        );
    }

    #[test]
    fn tray_menu_starts_with_version_and_has_no_windows_submenu() {
        assert_eq!(
            tray_menu_items(),
            vec![
                TrayMenuItem::Command {
                    id: MENU_VERSION,
                    label: format!("Explorer [Version {}]", env!("CARGO_PKG_VERSION")),
                    icon: None,
                },
                TrayMenuItem::Separator,
                TrayMenuItem::Command {
                    id: MENU_OPEN,
                    label: "&Open".into(),
                    icon: Some(TrayMenuIcon::Explorer),
                },
                TrayMenuItem::Separator,
                TrayMenuItem::Command {
                    id: MENU_SETTINGS,
                    label: "&Settings".into(),
                    icon: None,
                },
                TrayMenuItem::Command {
                    id: MENU_CHECK_UPDATES,
                    label: "&Check for updates".into(),
                    icon: Some(TrayMenuIcon::Sync),
                },
                TrayMenuItem::Separator,
                TrayMenuItem::Command {
                    id: MENU_EXIT,
                    label: "E&xit".into(),
                    icon: Some(TrayMenuIcon::Close),
                },
            ]
        );
    }

    #[test]
    fn version_menu_item_opens_about() {
        assert_eq!(tray_event_for_command(MENU_VERSION), Some(TrayEvent::About));
    }

    #[test]
    fn settings_menu_item_routes_to_settings() {
        assert_eq!(
            tray_event_for_command(MENU_SETTINGS),
            Some(TrayEvent::OpenSettings)
        );
    }

    #[test]
    fn settings_open_uses_the_configured_path() {
        let path = Path::new(r"C:\Users\me\AppData\Roaming\Explorer\settings.json");
        let mut opened = None;

        let result = open_settings_file_with(Some(path), |path| {
            opened = Some(path.to_path_buf());
            Ok(())
        });

        assert_eq!(result, Ok(()));
        assert_eq!(opened.as_deref(), Some(path));
    }

    #[test]
    fn settings_open_reports_unavailable_path() {
        let error = open_settings_file_with(None, |_| Ok(())).expect_err("missing path");

        assert_eq!(
            error,
            "Could not open settings.json: settings file path is unavailable"
        );
    }

    #[test]
    fn settings_open_reports_launcher_failure() {
        let path = Path::new(r"C:\Explorer\settings.json");
        let error = open_settings_file_with(Some(path), |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "access denied",
            ))
        })
        .expect_err("launcher failure");

        assert_eq!(
            error,
            r"Could not open C:\Explorer\settings.json: access denied"
        );
    }

    #[gpui::test]
    fn about_update_window_fits_update_errors_and_keeps_retry_visible(cx: &mut TestAppContext) {
        use crate::dialog_height::settle_dialog_height;

        let dialog = cx.update(|cx| {
            cx.set_global(AboutWindowRegistry { handle: None });
            open_about_window(AboutMode::About, cx);
            cx.global::<AboutWindowRegistry>().handle.unwrap()
        });
        let mut cx = gpui::VisualTestContext::from_window(dialog.into(), cx);
        let about = settle_dialog_height(&mut cx);
        dialog
            .update(&mut cx, |dialog, _, cx| {
                dialog.mode = AboutMode::CheckForUpdates;
                dialog.update = UpdatePanelState::Failed(UpdateCheckError::Network(
                    "The release server did not respond. ".repeat(10),
                ));
                cx.notify();
            })
            .unwrap();
        let failed = settle_dialog_height(&mut cx);
        assert!(failed.height > about.height);
        let retry = cx.debug_bounds("retry-update-check").unwrap();
        assert!((failed.height - retry.bottom() - px(24.0)).abs() <= px(1.0));
    }

    #[gpui::test]
    fn closed_about_window_is_recreated(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(AboutWindowRegistry { handle: None }));
        cx.update(|cx| open_about_window(AboutMode::About, cx));
        let first = cx.update(|cx| {
            cx.global::<AboutWindowRegistry>()
                .handle
                .expect("first About window")
        });
        first
            .update(cx, |_, window, _| window.remove_window())
            .expect("close first About window");

        cx.update(|cx| open_about_window(AboutMode::About, cx));
        let second = cx.update(|cx| {
            cx.global::<AboutWindowRegistry>()
                .handle
                .expect("replacement About window")
        });
        assert_ne!(first, second);
    }
}
