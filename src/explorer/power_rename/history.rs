use super::*;

// Store rule configuration only. File operations stay in Explorer's undo
// stack. Large manual orders and overrides are shared between snapshots.
#[derive(Clone, PartialEq, Eq)]
struct Edit {
    form: Form,
    overrides: Arc<HashMap<usize, String>>,
}

struct Step {
    edit: Edit,
    // Only inclusion caused by saving a manual name belongs to rule undo.
    inclusion: Option<(usize, bool)>,
}

pub(super) struct History {
    current: Edit,
    undo: Vec<Step>,
    redo: Vec<Step>,
    typing: Option<(&'static str, Instant)>,
}

impl History {
    pub fn new(form: &Form) -> Self {
        Self {
            current: Edit {
                form: form.clone(),
                overrides: Arc::default(),
            },
            undo: Vec::new(),
            redo: Vec::new(),
            typing: None,
        }
    }

    pub fn can_restore(&self, redo: bool) -> bool {
        if redo {
            !self.redo.is_empty()
        } else {
            !self.undo.is_empty()
        }
    }

    pub fn record(
        &mut self,
        form: &Form,
        overrides: &Arc<HashMap<usize, String>>,
        field: Option<&'static str>,
        now: Instant,
    ) {
        self.record_edit(form, overrides, field, now, None);
    }

    pub fn record_edit(
        &mut self,
        form: &Form,
        overrides: &Arc<HashMap<usize, String>>,
        field: Option<&'static str>,
        now: Instant,
        included: Option<usize>,
    ) {
        if included.is_none() && self.current.form == *form && self.current.overrides == *overrides
        {
            return;
        }
        let coalesce = self.typing.is_some_and(|(id, when)| {
            Some(id) == field && now.duration_since(when) < Duration::from_millis(750)
        });
        self.typing = field.map(|id| (id, now));
        let previous = std::mem::replace(
            &mut self.current,
            Edit {
                form: form.clone(),
                overrides: overrides.clone(),
            },
        );
        if !coalesce {
            if self.undo.len() == 64 {
                self.undo.remove(0);
            }
            self.undo.push(Step {
                edit: previous,
                inclusion: included.map(|i| (i, false)),
            });
        }
        self.redo.clear();
    }
}

impl PowerRename {
    pub fn restore(&mut self, redo: bool, w: &mut Window, cx: &mut Context<Self>) {
        let history = &mut self.history;
        let (from, to) = if redo {
            (&mut history.redo, &mut history.undo)
        } else {
            (&mut history.undo, &mut history.redo)
        };
        if let Some(Step {
            edit: next,
            inclusion,
        }) = from.pop()
        {
            history.typing = None;
            self.form = next.form.clone();
            self.overrides = next.overrides.clone();
            let inclusion =
                inclusion.map(|(i, value)| (i, std::mem::replace(&mut self.checked[i], value)));
            to.push(Step {
                edit: std::mem::replace(&mut history.current, next),
                inclusion,
            });
            self.selection_changed |= inclusion.is_some();
            self.table.reset_range();
            self.sync_inputs(cx);
            for (is_redo, id, other) in [
                (false, "undo-rule", "redo-rule"),
                (true, "redo-rule", "undo-rule"),
            ] {
                if self.controls.get(id).is_some_and(|f| f.is_focused(w))
                    && !self.history.can_restore(is_redo)
                {
                    self.controls[other].focus(w);
                    break;
                }
            }
        }
    }
}
