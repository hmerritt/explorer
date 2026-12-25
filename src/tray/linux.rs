use ksni::{Tray, TrayMethods, menu::StandardItem};

use super::{App, Duration, StreamExt, TrayEvent, dispatch, icon_rgba, menu_commands, mpsc};

const PANEL_RESTART_GRACE: Duration = Duration::from_secs(5);

enum Event {
    Command(TrayEvent, Option<String>),
    Available(bool),
}

struct LinuxTray {
    events: mpsc::UnboundedSender<Event>,
    icon: ksni::Icon,
}

impl LinuxTray {
    fn send(&self, action: TrayEvent, token: Option<String>) {
        let _ = self.events.unbounded_send(Event::Command(action, token));
    }
}

impl Tray for LinuxTray {
    fn id(&self) -> String {
        crate::settings::APP_ID.into()
    }

    fn title(&self) -> String {
        "Explorer".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![self.icon.clone()]
    }

    fn activate(&mut self, _: i32, _: i32, token: Option<String>) {
        self.send(TrayEvent::OpenExplorer, token);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        menu_commands()
            .map(|command| match command {
                Some((action, label)) => StandardItem {
                    label,
                    activate: Box::new(move |tray: &mut Self, token| tray.send(action, token)),
                    ..Default::default()
                }
                .into(),
                None => ksni::MenuItem::Separator,
            })
            .collect()
    }

    fn tray_unavailable(&self, _: ksni::Error) -> bool {
        // Keep the service watching for a replacement host while GPUI is running.
        self.events.unbounded_send(Event::Available(false)).is_ok()
    }

    fn tray_available(&self) {
        let _ = self.events.unbounded_send(Event::Available(true));
    }
}

fn tray_icon() -> Result<ksni::Icon, String> {
    let pixels = icon_rgba()?;
    let (width, height) = pixels.dimensions();
    let mut data = pixels.into_raw();
    for pixel in data.chunks_exact_mut(4) {
        pixel.rotate_right(1); // StatusNotifierItem uses network-order ARGB.
    }
    Ok(ksni::Icon {
        width: width as i32,
        height: height as i32,
        data,
    })
}

pub(super) fn initialize(cx: &mut App) -> Result<(), String> {
    let (events, mut rx) = mpsc::unbounded();
    let tray = LinuxTray {
        events,
        icon: tray_icon()?,
    };
    cx.spawn(async move |cx| {
        // By default ksni requires both a watcher and a host before spawn succeeds.
        let handle = match cx
            .background_executor()
            .spawn(async move { tray.spawn().await })
            .await
        {
            Ok(handle) => handle,
            Err(error) => {
                eprintln!("Explorer tray unavailable: {error}");
                return;
            }
        };
        if cx
            .update(move |cx| {
                let _ = crate::app::apply_tray_initialization_result(Ok(()), cx);
                cx.on_app_quit(move |_| handle.shutdown()).detach();
            })
            .is_err()
        {
            return;
        }

        let mut pending_exit = None;
        while let Some(event) = rx.next().await {
            if cx
                .update(|cx| match event {
                    Event::Command(action, token) => dispatch(action, token, cx),
                    Event::Available(available) => {
                        pending_exit = host_changed(available, cx);
                    }
                })
                .is_err()
            {
                return;
            }
        }
        // A stopped D-Bus service cannot deliver a recovery callback.
        let _ = cx.update(|cx| {
            cx.set_quit_on_last_window_closed(true);
            if cx.windows().is_empty() {
                cx.quit();
            }
        });
    })
    .detach();
    Ok(())
}

// Dropping the previous task on recovery cancels the delayed exit.
fn host_changed(available: bool, cx: &mut App) -> Option<gpui::Task<()>> {
    cx.set_quit_on_last_window_closed(!available);
    if available || !cx.windows().is_empty() {
        return None;
    }
    let timer = cx.background_executor().timer(PANEL_RESTART_GRACE);
    Some(cx.spawn(async move |cx| {
        timer.await;
        let _ = cx.update(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        });
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn host_recovery_cancels_exit(cx: &mut gpui::TestAppContext) {
        let pending = cx.update(|cx| host_changed(false, cx));
        assert!(pending.is_some());
        cx.update(|cx| assert!(cx.quit_on_last_window_closed()));
        drop(pending);
        cx.update(|cx| {
            assert!(host_changed(true, cx).is_none());
            assert!(!cx.quit_on_last_window_closed());
        });
        cx.executor().advance_clock(PANEL_RESTART_GRACE);
        cx.update(|cx| assert!(!cx.quit_on_last_window_closed()));
    }

    #[test]
    fn activation_forwards_desktop_token() {
        let (events, mut rx) = mpsc::unbounded();
        let mut tray = LinuxTray {
            events,
            icon: tray_icon().unwrap(),
        };
        tray.activate(0, 0, Some("token".into()));
        assert!(
            matches!(rx.try_recv(), Ok(Event::Command(TrayEvent::OpenExplorer, Some(token))) if token == "token")
        );
    }
}
