use super::*;

// Store rule configuration only. File operations stay in Explorer's undo
// stack. Large manual orders and overrides are shared between snapshots.
#[derive(Clone, PartialEq, Eq)]
struct Edit {
    form: Form,
    overrides: Arc<HashMap<usize, String>>,
}

pub(super) struct History {
    current: Edit,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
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
        if self.current.form == *form && self.current.overrides == *overrides {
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
            self.undo.push(previous);
        }
        self.redo.clear();
    }
}

impl PowerRename {
    pub fn restore(&mut self, redo: bool, cx: &mut Context<Self>) {
        let history = &mut self.history;
        let (from, to) = if redo {
            (&mut history.redo, &mut history.undo)
        } else {
            (&mut history.undo, &mut history.redo)
        };
        if let Some(next) = from.pop() {
            history.typing = None;
            self.form = next.form.clone();
            self.overrides = next.overrides.clone();
            to.push(std::mem::replace(&mut history.current, next));
            self.sync_inputs(cx);
        }
    }
}
