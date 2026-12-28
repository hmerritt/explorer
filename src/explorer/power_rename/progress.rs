use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Stage {
    Checking,
    Preparing,
    Renaming,
    Restoring,
    Finished,
}

#[derive(Clone)]
pub(super) struct Progress {
    pub stage: Stage,
    pub done: usize,
    pub total: usize,
    pub name: String,
    pub started: Instant,
    pub stage_started: Instant,
}

pub(super) struct Operation {
    state: Mutex<Progress>,
    cancel: AtomicBool,
}

impl Operation {
    pub fn new(total: usize) -> Self {
        Self::since(total, Instant::now())
    }

    pub fn since(total: usize, now: Instant) -> Self {
        Self {
            state: Mutex::new(Progress {
                stage: Stage::Checking,
                done: 0,
                total,
                name: String::new(),
                started: now,
                stage_started: now,
            }),
            cancel: AtomicBool::new(false),
        }
    }

    pub fn snapshot(&self) -> Progress {
        self.state.lock().unwrap().clone()
    }

    pub fn update(&self, stage: Stage, done: usize, total: usize, name: &str) {
        let mut state = self.state.lock().unwrap();
        if state.stage != stage {
            state.stage_started = Instant::now();
        }
        state.stage = stage;
        state.done = done;
        state.total = total;
        state.name.clear();
        state.name.push_str(name);
    }

    pub fn cancel(&self) {
        let state = self.state.lock().unwrap();
        if matches!(
            state.stage,
            Stage::Checking | Stage::Preparing | Stage::Renaming
        ) {
            self.cancel.store(true, Ordering::Release);
        }
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    pub fn checkpoint(&self) -> Result<(), String> {
        if self.cancelled() {
            Err("Rename cancelled.".into())
        } else {
            Ok(())
        }
    }

    // Serialize the very last cancellation with the commit decision. No I/O
    // holds this lock and rollback can never be cancelled.
    pub fn complete(&self) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        self.checkpoint()?;
        state.stage = Stage::Finished;
        state.done = state.total;
        Ok(())
    }
}
