//! One application-wide shortcut, independent of the tray and GPUI's window keymaps.
use crate::settings::SettingsState;
use futures::{StreamExt, channel::mpsc};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
use gpui::{App, Global};
use serde_json::Value;

#[cfg(target_os = "linux")]
mod wayland;

#[derive(Debug, PartialEq)]
struct Shortcut {
    key: HotKey,
    label: String,
}

fn parse(value: &Value) -> Result<Shortcut, String> {
    let invalid = || "Use a key combination such as Ctrl+Alt+E in app.global_shortcut.".to_owned();
    let label = value.as_str().ok_or_else(invalid)?.trim();
    let key = label.parse::<HotKey>().map_err(|_| invalid())?;
    Ok(Shortcut {
        key,
        label: label.to_owned(),
    })
}

fn report(error: String, active: Option<&str>, cx: &mut App) {
    let status = match active {
        Some(label) => format!("{label} is still active."),
        None => "No global shortcut is active.".into(),
    };
    let message = format!("Explorer global shortcut: {error} {status}");
    eprintln!("{message}");
    crate::tray::show_settings_error(message, cx);
}

type Request = Result<Option<Shortcut>, String>;

pub(crate) fn initialize(cx: &mut App) {
    #[cfg(target_os = "linux")]
    if cx.compositor_name() == "Wayland" {
        wayland::initialize(cx);
        return;
    }

    cx.set_global(Native::default());
    let (tx, mut rx) = mpsc::unbounded();
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        if event.state == HotKeyState::Pressed {
            let _ = tx.unbounded_send(event.id);
        }
    }));
    cx.spawn(async move |cx| {
        while let Some(id) = rx.next().await {
            if cx
                .update(|cx| {
                    // A press may have been queued just before a rebind or disable.
                    if cx
                        .global::<Native>()
                        .active
                        .as_ref()
                        .is_some_and(|s| s.key.id() == id)
                    {
                        crate::app::open_or_focus_explorer_window(None, cx);
                    }
                })
                .is_err()
            {
                break;
            }
        }
    })
    .detach();
    watch(cx, |request, cx| {
        let native = cx.global_mut::<Native>();
        if let Err(error) = request.and_then(|next| native.apply(next)) {
            let active = native.active.as_ref().map(|s| s.label.clone());
            report(error, active.as_deref(), cx);
        }
    });
    cx.on_app_quit(|cx| {
        let _ = cx.global_mut::<Native>().apply(None);
        async {}
    })
    .detach();
}

fn watch(cx: &mut App, mut apply: impl FnMut(Request, &mut App) + 'static) {
    // Compare the requested value, not the successful registration. A failed
    // binding must not prompt again on every unrelated settings mutation.
    let mut last = None;
    let mut refresh = move |cx: &mut App| {
        let value = &cx.global::<SettingsState>().value.app.global_shortcut;
        if last != *value {
            last = value.clone();
            apply(last.as_ref().map(parse).transpose(), cx);
        }
    };
    refresh(cx);
    cx.observe_global::<SettingsState>(refresh).detach();
}

#[derive(Default)]
struct Native {
    manager: Option<GlobalHotKeyManager>,
    active: Option<Shortcut>,
}

impl Global for Native {}

impl Native {
    fn apply(&mut self, next: Option<Shortcut>) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        if self.active.as_ref().map(|s| s.key) != next.as_ref().map(|s| s.key) {
            // global-hotkey 0.11 queues XUngrabKey without flushing it. A
            // separate connection per binding releases all old grabs when
            // dropped, even if we never register another shortcut.
            let replacement = if let Some(shortcut) = &next {
                let manager = GlobalHotKeyManager::new().map_err(|e| e.to_string())?;
                register(&manager, shortcut.key)
                    .map_err(|e| format!("Could not register {}. {e}", shortcut.label))?;
                Some(manager)
            } else {
                None
            };
            self.manager = replacement;
            self.active = next;
            return Ok(());
        }
        if self.manager.is_none() && next.is_some() {
            self.manager = Some(GlobalHotKeyManager::new().map_err(|e| e.to_string())?);
        }
        if let Some(manager) = &self.manager {
            replace(
                &mut self.active,
                next,
                |key| register(manager, key),
                |key| {
                    manager
                        .unregister(key)
                        .map_err(|_| "Could not release the previous shortcut.".into())
                },
            )?;
        }
        Ok(())
    }
}

fn register(manager: &GlobalHotKeyManager, key: HotKey) -> Result<(), String> {
    manager.register(key).map_err(|e| match e {
        global_hotkey::Error::AlreadyRegistered(_) => "Those keys are already in use.".into(),
        error => error.to_string(),
    })
}

fn replace(
    active: &mut Option<Shortcut>,
    next: Option<Shortcut>,
    register: impl Fn(HotKey) -> Result<(), String>,
    unregister: impl Fn(HotKey) -> Result<(), String>,
) -> Result<(), String> {
    if active.as_ref().map(|s| s.key) != next.as_ref().map(|s| s.key) {
        if let Some(new) = &next {
            register(new.key).map_err(|e| format!("Could not register {}. {e}", new.label))?;
        }
        if let Some(old) = active.as_ref()
            && let Err(error) = unregister(old.key)
        {
            if let Some(new) = &next {
                let _ = unregister(new.key);
            }
            return Err(error);
        }
    }
    *active = next;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use serde_json::json;
    use std::{cell::RefCell, rc::Rc};

    #[gpui::test]
    fn watch_applies_startup_changes_and_removal_only_once(cx: &mut TestAppContext) {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let results = seen.clone();
        let mut settings = SettingsState::for_test(Default::default());
        settings.value.app.global_shortcut = Some(json!("Ctrl+Alt+E"));
        cx.set_global(settings);
        cx.update(|cx| watch(cx, move |request, _| results.borrow_mut().push(request)));
        for value in [
            Some(json!("Ctrl+Alt+F")),
            Some(json!("Ctrl+")),
            Some(json!("Ctrl+")),
            None,
        ] {
            cx.update(|cx| cx.global_mut::<SettingsState>().value.app.global_shortcut = value);
        }
        let requests = seen.borrow();
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[0], parse(&json!("Ctrl+Alt+E")).map(Some));
        assert_eq!(requests[1], parse(&json!("Ctrl+Alt+F")).map(Some));
        assert!(requests[2].is_err());
        assert_eq!(requests[3], Ok(None));
        assert!(parse(&json!(false)).is_err());
    }

    #[test]
    fn conflict_and_equivalent_edit_leave_the_old_binding_registered() {
        let mut active = Some(parse(&json!("Ctrl+Alt+E")).unwrap());
        let conflict = parse(&json!("Ctrl+Alt+F")).unwrap();
        let error = replace(
            &mut active,
            Some(conflict),
            |_| Err("taken".into()),
            |_| panic!(),
        );
        assert!(error.unwrap_err().contains("taken"));
        assert_eq!(active.as_ref().unwrap().label, "Ctrl+Alt+E");
        let alias = parse(&json!("alt + control + KeyE")).unwrap();
        replace(&mut active, Some(alias), |_| panic!(), |_| panic!()).unwrap();
        assert_eq!(active.unwrap().label, "alt + control + KeyE");
    }

    #[test]
    fn register_first_then_release_and_clear() {
        let old = parse(&json!("Ctrl+Alt+E")).unwrap();
        let new = parse(&json!("Ctrl+Alt+F")).unwrap();
        let expected = [(true, new.key), (false, old.key), (false, new.key)];
        let calls = RefCell::new(Vec::new());
        let mut active = Some(old);
        for next in [Some(new), None] {
            replace(
                &mut active,
                next,
                |key| {
                    calls.borrow_mut().push((true, key));
                    Ok(())
                },
                |key| {
                    calls.borrow_mut().push((false, key));
                    Ok(())
                },
            )
            .unwrap();
        }
        assert!(active.is_none());
        assert_eq!(calls.into_inner(), expected);
    }
}
