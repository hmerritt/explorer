//! Power Rename's native accessibility tree. Reuse the exact actions rendered
//! by the dialog, including their availability and modal scope.
use super::*;
use accesskit::{
    Action, ActionData, ActionRequest, Live, Node, NodeId, Rect, Role, Toggled, TreeId, TreeInfo,
    TreeUpdate,
};
use std::rc::Rc;

const ROOT: NodeId = NodeId(1);
const STATUS: NodeId = NodeId(2);
const MENU: u64 = 50_000;
const ROW: u64 = 100_000;

pub(super) type Activate = Rc<dyn Fn(&mut PowerRename, &mut Window, &mut Context<PowerRename>)>;
#[derive(Clone, Copy, Default)]
pub(super) enum State {
    #[default]
    Button,
    Check(Option<bool>),
    Expand(bool),
    Choice(bool),
}

struct Widget {
    id: NodeId,
    key: &'static str,
    label: String,
    state: State,
    focus: FocusHandle,
    activate: Option<Activate>,
    input: Option<Entity<DialogTextInput>>,
}

#[derive(Default)]
pub(super) struct Access {
    #[cfg(not(test))]
    native: Option<crate::accessibility::NativeTree>,
    #[cfg(not(test))]
    task: Option<Task<()>>,
    ids: HashMap<&'static str, NodeId>,
    widgets: Vec<Widget>,
    labels: HashMap<&'static str, (String, State)>,
    pub edit_status: Option<String>,
    pub help: bool,
    #[cfg(test)]
    pub tree: Option<TreeUpdate>,
}

fn label(id: &str) -> String {
    match id {
        "power-apply" => "Rename included items, Ctrl+Enter",
        "power-cancel" => "Cancel",
        "power-folder" => "Copy folder path",
        "preview-actions" => "Inclusion and preview options",
        "preview-filter" => "Filter preview",
        "power-toggle-all" => "Include all shown items",
        "power-message" => "Review issues",
        "extension-notice" => "Review file extension changes",
        "clear-search" => "Clear search",
        "undo-rule" => "Undo rule edit",
        "redo-rule" => "Redo rule edit",
        "resolve" => "Number conflicts, F8 goes to the next conflict",
        "edit-save" => "Use proposed name",
        "edit-reset" => "Reset to generated name",
        "edit-cancel" => "Cancel manual edit",
        "refresh-clock" => "Refresh current time",
        "use-preview" => "Use preview order for numbering",
        "fold-rules" => "Expand or collapse all rules",
        _ => return id.replace('-', " "),
    }
    .to_owned()
}

fn tree(message: String, urgent: bool) -> TreeUpdate {
    let mut root = Node::new(Role::Window);
    root.set_label("Power Rename");
    let mut status = Node::new(Role::Status);
    status.set_live(if urgent {
        Live::Assertive
    } else {
        Live::Polite
    });
    status.set_label(message);
    root.push_child(STATUS);
    TreeUpdate {
        tree: Some(TreeInfo::new(ROOT)),
        tree_id: TreeId::ROOT,
        nodes: vec![(ROOT, root), (STATUS, status)],
        focus: ROOT,
    }
}

fn append(tree: &mut TreeUpdate, id: NodeId, node: Node, focus: bool) {
    if focus {
        tree.focus = id;
    }
    tree.nodes[0].1.push_child(id);
    tree.nodes.push((id, node));
}

impl Access {
    pub fn begin(&mut self) {
        self.widgets.clear();
        self.labels.clear();
        self.edit_status = None;
    }

    pub fn describe(&mut self, key: &'static str, name: impl Into<String>, state: State) {
        self.labels.insert(key, (name.into(), state));
    }

    pub fn register(
        &mut self,
        key: &'static str,
        focus: FocusHandle,
        activate: Option<Activate>,
        input: Option<Entity<DialogTextInput>>,
    ) {
        let next = NodeId(self.ids.len() as u64 + 3);
        let id = *self.ids.entry(key).or_insert(next);
        let (label, state) = self
            .labels
            .remove(key)
            .unwrap_or_else(|| (label(key), State::Button));
        self.widgets.push(Widget {
            id,
            key,
            focus,
            label,
            state,
            activate,
            input,
        });
    }

    pub fn help_text(&self, w: &Window) -> String {
        self.widgets
            .iter()
            .find(|item| item.focus.is_focused(w))
            .map(|item| {
                let hint = match item.key {
                    "pattern" | "find" => "Enter moves to the replacement field.",
                    "replacement" => "Use $1 or $name for captures, $$ for a dollar sign.",
                    "prefix" | "suffix" | "insert" => {
                        "Insert a token at the caret. Type {{ for a literal brace."
                    }
                    "preview-filter" | "preview-actions" => {
                        "Use arrow keys to choose and Escape to return."
                    }
                    "power-apply" => "Check all changes before submitting.",
                    "power-toggle-all" => "Only items in the current view are affected.",
                    _ => match item.state {
                        State::Check(_) => "Space toggles this option.",
                        State::Expand(_) => "Enter expands or collapses this section.",
                        State::Choice(_) => "Use arrow keys to select an option.",
                        _ if item.input.is_some() => "Ctrl+Enter applies all included changes.",
                        _ => "Enter activates this command.",
                    },
                };
                format!("{} · {hint}", item.label)
            })
            .unwrap_or_else(|| {
                "F2 edits a name · F8 finds conflicts · Shift+F10 opens the row menu".into()
            })
    }

    fn publish(&mut self, tree: TreeUpdate, _w: &Window) {
        #[cfg(not(test))]
        if let Some(native) = &mut self.native {
            native.update(tree, _w);
        }
        #[cfg(test)]
        {
            self.tree = Some(tree);
        }
    }

    pub fn completed(&mut self, count: usize, w: &Window) {
        self.publish(tree(format!("Renamed {count} items."), false), w);
    }
}

impl PowerRename {
    #[cfg(not(test))]
    pub fn connect_access(&mut self, w: &Window, cx: &mut Context<Self>) {
        use futures::StreamExt;
        let Some((native, mut receive)) =
            crate::accessibility::NativeTree::install(w, tree("Preparing preview".into(), false))
        else {
            return;
        };
        self.access.native = Some(native);
        self.access.task = Some(cx.spawn_in(w, async move |this, cx| {
            while let Some(request) = receive.next().await {
                if this
                    .update_in(cx, |this, w, cx| this.access_action(request, w, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn accessible(&self, key: &str) -> bool {
        if self.operation.is_some() {
            return key == "cancel-operation";
        }
        if self.table.menu.is_some() {
            return false;
        }
        key.starts_with("edit-") == self.table.editing.is_some()
    }

    pub fn access_action(
        &mut self,
        request: ActionRequest,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = request.target_node;
        self.keyboard_focus = true;
        if let Some(widget) = self
            .access
            .widgets
            .iter()
            .find(|v| v.id == id && self.accessible(v.key))
        {
            widget.focus.focus(w);
            self.reveal_field = Some(false);
            match request.action {
                Action::Click => {
                    if let Some(activate) = widget.activate.clone() {
                        activate(self, w, cx);
                    }
                }
                Action::SetValue => {
                    if let (Some(input), Some(ActionData::Value(text))) =
                        (&widget.input, request.data)
                    {
                        input.update(cx, |input, cx| {
                            input.set_content(text.into(), false);
                            cx.notify();
                        });
                    }
                }
                _ => {}
            }
        } else if let Some(menu) = self.table.menu.as_mut()
            && id.0 >= MENU
            && id.0 < ROW
        {
            let i = (id.0 - MENU) as usize;
            if let Some(&(_, cmd)) = menu.entries.get(i) {
                menu.index = i;
                if request.action == Action::Click {
                    self.command(cmd, w, cx);
                }
            }
        } else if id.0 >= ROW && self.accessible("row") {
            let row = (id.0 - ROW) as usize;
            if self.table.visible.contains(&row) {
                self.table.focus.focus(w);
                self.table.cursor = row;
                self.table.reveal();
                if request.action == Action::Click {
                    self.select_row(row, false, cx);
                }
            }
        }
        cx.notify();
    }

    fn status_text(&self) -> (String, bool) {
        if let Some(op) = &self.operation {
            let state = op.snapshot();
            let stage = if op.cancelled() && state.stage != progress::Stage::Restoring {
                "Cancelling".into()
            } else {
                format!("{:?}", state.stage)
            };
            return (format!("{stage}, {} of {}", state.done, state.total), false);
        }
        if let Some(status) = &self.access.edit_status {
            return (status.clone(), false);
        }
        if let Some(e) = &self.error {
            return (e.clone(), true);
        }
        if let Some(report) = &self.failure {
            return (report.summary.clone(), true);
        }
        if self.preview_progress.is_some() {
            return (self.loading_message(), false);
        }
        let issues = self.table.totals[table::Filter::Issues as usize];
        let mut status = format!(
            "{} included, {} changes, {issues} issues",
            self.table.checked_count, self.last_change_count
        );
        if let Some(note) = &self.last_extension_notice {
            status.push_str(&format!(". {note}"));
        }
        (status, issues > 0)
    }

    pub fn publish_access(&mut self, w: &Window, cx: &App) {
        #[cfg(not(test))]
        if self.access.native.is_none() {
            return;
        }
        let (message, urgent) = self.status_text();
        let mut update = tree(message, urgent);
        let scale = w.scale_factor() as f64;
        let rect = |b: gpui::Bounds<gpui::Pixels>| {
            Rect::new(
                f32::from(b.left()) as f64 * scale,
                f32::from(b.top()) as f64 * scale,
                f32::from(b.right()) as f64 * scale,
                f32::from(b.bottom()) as f64 * scale,
            )
        };
        for item in &self.access.widgets {
            if !self.accessible(item.key) {
                continue;
            }
            let mut node = Node::new(if item.input.is_some() {
                Role::TextInput
            } else {
                match item.state {
                    State::Check(_) => Role::CheckBox,
                    State::Choice(_) => Role::RadioButton,
                    _ => Role::Button,
                }
            });
            node.set_label(item.label.as_str());
            if let Some(b) = self.tab_stops.bounds(&item.focus) {
                node.set_bounds(rect(b));
            }
            node.add_action(Action::Focus);
            if let Some(input) = &item.input {
                node.set_value(input.read(cx).content());
                node.add_action(Action::SetValue);
                if let Some(issue) = &self.issue
                    && issue.field == item.key
                {
                    node.set_description(issue.message.as_str());
                    node.set_invalid(accesskit::Invalid::True);
                }
            } else {
                node.add_action(Action::Click);
            }
            match item.state {
                State::Check(value) => {
                    node.set_toggled(value.map_or(Toggled::Mixed, Toggled::from))
                }
                State::Choice(value) => node.set_toggled(Toggled::from(value)),
                State::Expand(expanded) => node.set_expanded(expanded),
                State::Button => {}
            }
            append(&mut update, item.id, node, item.focus.is_focused(w));
        }
        if let Some(menu) = &self.table.menu {
            for (i, (label, _)) in menu.entries.iter().enumerate() {
                let mut node = Node::new(Role::MenuItem);
                node.set_label(label.as_str());
                node.add_action(Action::Focus);
                node.add_action(Action::Click);
                append(&mut update, NodeId(MENU + i as u64), node, i == menu.index);
            }
        } else if self.accessible("row") {
            let handle = &self.table.scroll.0.borrow().base_handle;
            let bounds = handle.bounds();
            let h = px(self.table.row_height(self.multiple_folders));
            for pos in self.table.viewport.clone() {
                let Some(&i) = self.table.visible.get(pos) else {
                    break;
                };
                let mut node = Node::new(Role::CheckBox);
                let mut label = format!("{} → {}", self.items[i].entry.name, self.after(i));
                if let Some(row) = self.displayed_rows().get(i) {
                    if let Some(e) = &row.error {
                        label.push_str(&format!(". {e}"));
                    }
                    if row.name.is_empty() {
                        label.push_str(". Empty name");
                    }
                }
                node.set_label(label);
                node.set_toggled(Toggled::from(self.checked[i]));
                node.add_action(Action::Focus);
                node.add_action(Action::Click);
                node.set_bounds(rect(gpui::Bounds::new(
                    gpui::point(
                        bounds.left(),
                        bounds.top() + handle.offset().y + h * pos as f32,
                    ),
                    size(bounds.size.width, h),
                )));
                append(
                    &mut update,
                    NodeId(ROW + i as u64),
                    node,
                    self.table.focus.is_focused(w) && self.table.cursor == i,
                );
            }
        }
        self.access.publish(update, w);
    }
}
