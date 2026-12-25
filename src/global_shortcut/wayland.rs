use super::{Request, Shortcut, report, watch};
use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use futures::{FutureExt, StreamExt, pin_mut, select};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use gpui::{App, AsyncApp, Global, Task};

const ACTION: &str = "open-explorer";

#[derive(Default)]
struct Portal {
    pending: Option<Task<()>>,
    active: Option<Binding>,
}

impl Global for Portal {}

struct Binding {
    shortcut: Shortcut,
    _listener: Task<()>,
}

pub(super) fn initialize(cx: &mut App) {
    cx.set_global(Portal::default());
    watch(cx, apply);
    cx.on_app_quit(|cx| {
        *cx.global_mut::<Portal>() = Portal::default();
        async {}
    })
    .detach();
}

fn failed(error: String, cx: &mut App) {
    let active = cx
        .global::<Portal>()
        .active
        .as_ref()
        .map(|b| b.shortcut.label.clone());
    report(error, active.as_deref(), cx);
}

fn apply(request: Request, cx: &mut App) {
    // Cancel any outstanding chooser, keeping the live listener until the
    // replacement is actually granted by the desktop.
    let state = cx.global_mut::<Portal>();
    state.pending = None;
    match request {
        Ok(None) => state.active = None,
        Err(error) => failed(error, cx),
        Ok(Some(shortcut)) => {
            if state
                .active
                .as_ref()
                .is_some_and(|b| b.shortcut.key == shortcut.key)
            {
                return;
            }
            let Some(trigger) = preferred_trigger(shortcut.key) else {
                return failed("Unsupported Wayland shortcut. Try Ctrl+Alt+E.".into(), cx);
            };
            let task = cx.spawn(async move |cx| {
                if let Err(error) = bind(shortcut, trigger, cx).await {
                    let _ = cx.update(|cx| {
                        failed(
                            format!("The desktop could not bind the shortcut. {error}"),
                            cx,
                        )
                    });
                }
            });
            cx.global_mut::<Portal>().pending = Some(task);
        }
    }
}

async fn bind(
    mut shortcut: Shortcut,
    trigger: String,
    cx: &mut AsyncApp,
) -> Result<(), Box<dyn std::error::Error>> {
    // One private bus connection per attempt. Dropping a pending or active
    // task disconnects its client, closing even a session awaiting consent.
    let connection = ashpd::zbus::Connection::session().await?;
    let portal = GlobalShortcuts::with_connection(connection).await?;
    let session = portal.create_session(Default::default()).await?;
    let pressed = portal.receive_activated().await?;
    let changed = portal.receive_shortcuts_changed().await?;
    let action =
        NewShortcut::new(ACTION, "Open or focus Explorer").preferred_trigger(trigger.as_str());
    let response = portal
        .bind_shortcuts(&session, &[action], None, Default::default())
        .await?
        .response()?;
    shortcut.label = label(response.shortcuts()).ok_or("No keys were assigned.")?;
    let listener = cx.spawn(async move |cx| {
        let closed = async {
            if let Ok(events) = session.receive_closed().await {
                pin_mut!(events);
                events.next().await;
            }
        }.fuse();
        let (pressed, changed) = (pressed.fuse(), changed.fuse());
        pin_mut!(pressed, changed, closed);
        loop {
            select! {
                event = pressed.next() => {
                    let Some(event) = event else { break };
                    if event.shortcut_id() == ACTION {
                        let token = event.options().get("activation_token")
                            .and_then(|value| <&str>::try_from(value).ok()).map(str::to_owned);
                        if cx.update(|cx| crate::app::open_or_focus_explorer_window(token, cx)).is_err() {
                            return;
                        }
                    }
                },
                event = changed.next() => {
                    let Some(name) = event.and_then(|e| label(e.shortcuts())) else { break };
                    let _ = cx.update(|cx| {
                        if let Some(active) = &mut cx.global_mut::<Portal>().active {
                            active.shortcut.label = name;
                        }
                    });
                },
                _ = closed => break,
            }
        }
        let _ = cx.update(|cx| {
            cx.global_mut::<Portal>().active = None;
            failed("The desktop ended the shortcut session.".into(), cx);
        });
    });
    let _ = cx.update(|cx| {
        cx.global_mut::<Portal>().active = Some(Binding {
            shortcut,
            _listener: listener,
        });
    });
    Ok(())
}

fn label(shortcuts: &[ashpd::desktop::global_shortcuts::Shortcut]) -> Option<String> {
    shortcuts
        .iter()
        .find(|s| s.id() == ACTION)
        .map(|s| s.trigger_description().to_owned())
        .filter(|s| !s.is_empty())
}

// The XDG shortcuts specification uses XKB keysyms, not DOM key codes.
fn preferred_trigger(key: HotKey) -> Option<String> {
    let mut trigger = String::new();
    for (modifier, prefix) in [
        (Modifiers::CONTROL, "CTRL+"),
        (Modifiers::ALT, "ALT+"),
        (Modifiers::SHIFT, "SHIFT+"),
        (Modifiers::META, "LOGO+"),
    ] {
        if key.mods.contains(modifier) {
            trigger.push_str(prefix);
        }
    }
    let code = key.key.to_string();
    let symbol = match key.key {
        Code::Enter => "Return",
        Code::Space => "space",
        Code::ArrowUp => "Up",
        Code::ArrowDown => "Down",
        Code::ArrowLeft => "Left",
        Code::ArrowRight => "Right",
        Code::PageUp => "Page_Up",
        Code::PageDown => "Page_Down",
        Code::Backspace => "BackSpace",
        Code::Tab | Code::Escape | Code::Home | Code::End | Code::Insert | Code::Delete => &code,
        Code::Minus => "minus",
        Code::Equal => "equal",
        Code::BracketLeft => "bracketleft",
        Code::BracketRight => "bracketright",
        Code::Backslash => "backslash",
        Code::Semicolon => "semicolon",
        Code::Quote => "apostrophe",
        Code::Backquote => "grave",
        Code::Comma => "comma",
        Code::Period => "period",
        Code::Slash => "slash",
        _ if code.starts_with("Key") => &code[3..].to_ascii_lowercase(),
        _ if code.starts_with("Digit") => &code[5..],
        _ if code
            .strip_prefix('F')
            .is_some_and(|n| n.parse::<u8>().is_ok()) =>
        {
            &code
        }
        _ => return None,
    };
    trigger.push_str(symbol);
    Some(trigger)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_uses_xdg_modifiers_and_keysyms() {
        for (keys, trigger) in [
            ("Ctrl+Alt+E", "CTRL+ALT+e"),
            ("Super+Shift+1", "SHIFT+LOGO+1"),
            ("Alt+Enter", "ALT+Return"),
            ("Ctrl+Space", "CTRL+space"),
            ("Ctrl+F10", "CTRL+F10"),
        ] {
            assert_eq!(
                preferred_trigger(keys.parse().unwrap()).as_deref(),
                Some(trigger)
            );
        }
    }
}
