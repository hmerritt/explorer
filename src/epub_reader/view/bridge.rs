//! Native assistive technology adapters for the reader's otherwise opaque canvas.
use super::*;
use accesskit::{
    Action, ActionHandler, ActionRequest, ActivationHandler, Node, NodeId, Rect, Role, TreeId,
    TreeInfo, TreeUpdate,
};
use futures::{StreamExt, channel::mpsc};
use std::sync::Mutex;

#[cfg(target_os = "macos")]
use accesskit_macos::SubclassingAdapter as Adapter;
#[cfg(target_os = "linux")]
use accesskit_unix::Adapter;
#[cfg(target_os = "windows")]
use accesskit_windows::SubclassingAdapter as Adapter;

const ROOT: NodeId = NodeId(1);
const DOC: NodeId = NodeId(2);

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

pub(super) struct Bridge {
    adapter: Adapter,
    snapshot: Arc<Mutex<TreeUpdate>>,
    links: HashMap<NodeId, (String, bool)>,
    _actions: Task<()>,
}

fn root(title: &str) -> TreeUpdate {
    let mut window = Node::new(Role::Window);
    window.set_label(title);
    window.set_children([DOC]);
    let mut document = Node::new(Role::Document);
    document.set_label(title);
    document.add_action(Action::ScrollDown);
    document.add_action(Action::ScrollUp);
    TreeUpdate {
        tree: Some(TreeInfo::new(ROOT)),
        tree_id: TreeId::ROOT,
        nodes: vec![(ROOT, window), (DOC, document)],
        focus: DOC,
    }
}

impl Bridge {
    pub(super) fn new(window: &Window, cx: &mut Context<Reader>) -> Option<Self> {
        let snapshot = Arc::new(Mutex::new(root("Loading book")));
        let initial = Initial(snapshot.clone());
        let (send, mut receive) = mpsc::unbounded();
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
            // Reader windows are created hidden and activated after installation.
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
        let task = cx.spawn_in(window, async move |this, cx| {
            while let Some(req) = receive.next().await {
                if this
                    .update_in(cx, |reader, w, cx| match req.action {
                        Action::ScrollDown => reader.turn(1, cx),
                        Action::ScrollUp => reader.turn(-1, cx),
                        Action::Click => match req.target_node.0 {
                            3 => reader.turn(-1, cx),
                            4 => reader.turn(1, cx),
                            5 => reader.toggle_contents(w, cx),
                            6 => reader.toggle_search(w, cx),
                            7 => reader.dismiss(w, cx),
                            _ => {
                                if let Some((target, note)) = reader
                                    .bridge
                                    .as_ref()
                                    .and_then(|b| b.links.get(&req.target_node))
                                    .cloned()
                                {
                                    if note {
                                        reader.open_note(target, cx);
                                    } else {
                                        reader.follow_link(target, cx);
                                    }
                                }
                            }
                        },
                        _ => {}
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Some(Self {
            adapter,
            snapshot,
            links: HashMap::new(),
            _actions: task,
        })
    }

    pub(super) fn update(
        &mut self,
        r: &Reader,
        page: Option<&Page>,
        bounds: Bounds<Pixels>,
        window: &Window,
    ) {
        let mut tree = root(&r.title);
        let mut children = Vec::new();
        let scale = window.scale_factor() as f64;
        let (g, _) = r.geometry(bounds);
        self.links.clear();
        if let Some(page) = page {
            let mut parts = Vec::new();
            for (href, page) in r.surfaces(page) {
                let Some(chapter) = r.chapters.get(href) else {
                    continue;
                };
                let mut spoken = HashSet::new();
                for item in &page.items {
                    let (mut x, mut y, mut width, mut height) = page.item_bounds(item);
                    if y + height + g.margin_y <= 0. || y >= g.height + g.margin_y {
                        continue;
                    }
                    let mut node = match item {
                        PageItem::Rule { .. } => continue,
                        PageItem::Image { block, .. } => {
                            let mut node = Node::new(Role::Image);
                            if let Some(Block::Image { alt, .. }) = chapter.blocks.get(*block) {
                                node.set_label(if alt.is_empty() {
                                    "Image"
                                } else {
                                    alt.as_str()
                                });
                            }
                            node
                        }
                        PageItem::Text { block, range, .. } => {
                            let Block::Text { text, spans, kind } = &chapter.blocks[*block] else {
                                continue;
                            };
                            let role = if kind.heading > 0 {
                                Role::Heading
                            } else if kind.table_row.is_some() {
                                Role::Cell
                            } else {
                                Role::Paragraph
                            };
                            let mut node = Node::new(role);
                            if kind.heading > 0 {
                                node.set_level(kind.heading as usize);
                            }
                            let range = if let Some(formula) = kind.math.iter().find(|e| {
                                e.range.contains(&range.start) && e.range.end >= range.end
                            }) {
                                if !spoken.insert((*block, formula.range.start)) {
                                    continue;
                                }
                                node.set_label(formula.description(text));
                                // A formula can contain many separately shaped tokens.
                                for part in &page.items {
                                    if let PageItem::Text {
                                        block: b, range: r, ..
                                    } = part
                                        && b == block
                                        && formula.range.contains(&r.start)
                                    {
                                        let (u, v, w, h) = page.item_bounds(part);
                                        let right = (x + width).max(u + w);
                                        let bottom = (y + height).max(v + h);
                                        x = x.min(u);
                                        y = y.min(v);
                                        width = right - x;
                                        height = bottom - y;
                                    }
                                }
                                &formula.range
                            } else {
                                node.set_label(&text[range.clone()]);
                                range
                            };
                            for span in spans
                                .iter()
                                .filter(|s| s.range.start < range.end && s.range.end > range.start)
                            {
                                let Some(target) = &span.style.link else {
                                    continue;
                                };
                                let mut link = Node::new(Role::Link);
                                link.set_label(
                                    &text[range.start.max(span.range.start)
                                        ..range.end.min(span.range.end)],
                                );
                                link.add_action(Action::Click);
                                let id = NodeId(100 + tree.nodes.len() as u64);
                                self.links.insert(id, (target.clone(), span.style.noteref));
                                node.push_child(id);
                                tree.nodes.push((id, link));
                            }
                            node
                        }
                    };
                    let x = f32::from(bounds.left()) + g.margin_x + x;
                    let y = f32::from(bounds.top()) + g.margin_y + y;
                    node.set_bounds(Rect::new(
                        x as f64 * scale,
                        y as f64 * scale,
                        (x + width) as f64 * scale,
                        (y + height) as f64 * scale,
                    ));
                    let id = NodeId(100 + tree.nodes.len() as u64);
                    children.push(id);
                    tree.nodes.push((id, node));
                }
                if let Some((a, b)) = r.selected_range(href) {
                    parts.push(selected_text(chapter, a, b));
                }
            }
            if !parts.is_empty() {
                tree.nodes[1].1.set_description(parts.join("\n\n"));
            }
        } else if let Some(error) = &r.error {
            tree.nodes[1].1.set_label(error.as_str());
        }
        if let Some((title, text)) = &r.note {
            let mut note = Node::new(Role::Note);
            note.set_label(format!("{title}. {text}"));
            tree.nodes.push((NodeId(8), note));
            children.push(NodeId(8));
            tree.focus = NodeId(8);
        }
        for (id, name) in [
            (3, "Previous page"),
            (4, "Next page"),
            (5, "Contents"),
            (6, "Search"),
            (7, "Dismiss"),
        ] {
            let mut node = Node::new(Role::Button);
            node.set_label(name);
            node.add_action(Action::Click);
            children.push(NodeId(id));
            tree.nodes.push((NodeId(id), node));
        }
        tree.nodes[1].1.set_children(children);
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
