//! Shared native adapter. Each GPUI window owns its tree and dispatches
//! assistive technology requests on its own UI thread.
use accesskit::{ActionHandler, ActionRequest, ActivationHandler, TreeUpdate};
use futures::channel::mpsc;
use gpui::Window;
use std::sync::Arc;
use std::sync::Mutex;

#[cfg(target_os = "macos")]
use accesskit_macos::SubclassingAdapter as Adapter;
#[cfg(target_os = "linux")]
use accesskit_unix::Adapter;
#[cfg(target_os = "windows")]
use accesskit_windows::SubclassingAdapter as Adapter;

struct Initial(Arc<Mutex<TreeUpdate>>);
impl ActivationHandler for Initial {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        self.0.lock().ok().map(|tree| tree.clone())
    }
}
struct Actions(mpsc::UnboundedSender<ActionRequest>);
impl ActionHandler for Actions {
    fn do_action(&mut self, request: ActionRequest) {
        let _ = self.0.unbounded_send(request);
    }
}
#[cfg(target_os = "linux")]
struct Deactivate;
#[cfg(target_os = "linux")]
impl accesskit::DeactivationHandler for Deactivate {
    fn deactivate_accessibility(&mut self) {}
}

pub(crate) struct NativeTree {
    adapter: Adapter,
    snapshot: Arc<Mutex<TreeUpdate>>,
}
impl NativeTree {
    pub fn install(
        window: &Window,
        tree: TreeUpdate,
    ) -> Option<(Self, mpsc::UnboundedReceiver<ActionRequest>)> {
        let snapshot = Arc::new(Mutex::new(tree));
        #[cfg(target_os = "linux")]
        let _ = window;
        let initial = Initial(snapshot.clone());
        let (send, receive) = mpsc::unbounded();
        let actions = Actions(send);
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let handle = raw_window_handle::HasWindowHandle::window_handle(window)
            .ok()?
            .as_raw();
        #[cfg(target_os = "windows")]
        let adapter = {
            let raw_window_handle::RawWindowHandle::Win32(raw) = handle else {
                return None;
            };
            let hwnd = accesskit_winapi::Win32::Foundation::HWND(raw.hwnd.get() as *mut _);
            // Windows are created hidden and activated after installation.
            Adapter::new(hwnd, initial, actions)
        };
        #[cfg(target_os = "macos")]
        let adapter = {
            let raw_window_handle::RawWindowHandle::AppKit(raw) = handle else {
                return None;
            };
            // SAFETY: GPUI owns the live, hidden NSView on the main thread.
            // The adapter retains the view for its lifetime.
            unsafe { Adapter::new(raw.ns_view.as_ptr(), initial, actions) }
        };
        #[cfg(target_os = "linux")]
        let adapter = Adapter::new(initial, actions, Deactivate);

        Some((Self { adapter, snapshot }, receive))
    }

    pub fn update(&mut self, tree: TreeUpdate, window: &Window) {
        #[cfg(windows)]
        let _ = window;
        #[cfg(target_os = "linux")]
        self.adapter
            .update_window_focus_state(window.is_window_active());
        #[cfg(target_os = "macos")]
        if let Some(events) = self
            .adapter
            .update_view_focus_state(window.is_window_active())
        {
            events.raise();
        }
        if let Ok(mut previous) = self.snapshot.lock() {
            if previous.nodes == tree.nodes && previous.focus == tree.focus {
                return;
            }
            *previous = tree.clone();
        }
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(events) = self.adapter.update_if_active(|| tree) {
            events.raise();
        }
        #[cfg(target_os = "linux")]
        self.adapter.update_if_active(|| tree);
    }
}
