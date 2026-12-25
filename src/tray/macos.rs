use std::sync::Arc;

use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

use super::{App, TrayEvent, icon_rgba, menu_commands, mpsc, start_event_handler};

pub(super) fn initialize(cx: &mut App) -> Result<(), String> {
    // AppKit owns the status item on the main thread, alongside GPUI's event loop.
    let menu = Menu::new();
    let mut commands = Vec::new();
    for command in menu_commands() {
        match command {
            Some((action, label)) => {
                let item = MenuItem::new(label, true, None);
                commands.push((item.id().clone(), action));
                menu.append(&item)
            }
            None => menu.append(&PredefinedMenuItem::separator()),
        }
        .map_err(|error| error.to_string())?;
    }
    let pixels = icon_rgba()?;
    let (width, height) = pixels.dimensions();
    let icon =
        Icon::from_rgba(pixels.into_raw(), width, height).map_err(|error| error.to_string())?;
    let tray = TrayIconBuilder::new()
        .with_icon(icon)
        .with_tooltip("Explorer")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_menu_on_right_click(true)
        .build()
        .map_err(|error| error.to_string())?;

    let (tx, rx) = mpsc::unbounded();
    let menu_tx = tx.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event| {
        if let Some((_, action)) = commands.iter().find(|(id, _)| id == event.id()) {
            let _ = menu_tx.unbounded_send(*action);
        }
    })));
    // Use only mouse-up. AppKit handles the context menu during mouse-down.
    TrayIconEvent::set_event_handler(Some(move |event| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            let _ = tx.unbounded_send(TrayEvent::OpenExplorer);
        }
    }));
    start_event_handler(rx, cx);
    let mut tray = Some(tray);
    cx.on_app_quit(move |_| {
        MenuEvent::set_event_handler(None);
        drop(tray.take());
        async {}
    })
    .detach();
    Ok(())
}
