//! Messages that reach a job while it runs. The loop drops what it is doing,
//! reads them and goes on in the same run, so the job never looks finished to
//! whoever is waiting for it.
use std::sync::Mutex;

use tokio::sync::Notify;

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub text: String,
    /// Who sent it: `dashboard`, `mcp`, `cli`...
    pub from: Option<String>,
}

#[derive(Default)]
struct Queue {
    notes: Vec<Note>,
    closed: bool,
}

#[derive(Default)]
pub struct Inbox {
    queue: Mutex<Queue>,
    arrived: Notify,
}

impl Inbox {
    fn lock(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// False when the run has already ended: nothing will read the note.
    pub fn push(&self, note: Note) -> bool {
        let mut queue = self.lock();
        if queue.closed {
            return false;
        }
        queue.notes.push(note);
        self.arrived.notify_one();
        true
    }

    pub fn is_empty(&self) -> bool {
        self.lock().notes.is_empty()
    }

    pub fn take(&self) -> Vec<Note> {
        std::mem::take(&mut self.lock().notes)
    }

    /// End the run unless a note is waiting. One step, so a note is either
    /// read by this run or refused, never lost in between.
    pub fn close_if_empty(&self) -> bool {
        let mut queue = self.lock();
        queue.closed = queue.notes.is_empty();
        queue.closed
    }

    /// End the run whatever is waiting, and hand back what was not read.
    pub fn close(&self) -> Vec<Note> {
        let mut queue = self.lock();
        queue.closed = true;
        std::mem::take(&mut queue.notes)
    }

    /// Resolves as soon as a note is waiting.
    pub async fn arrived(&self) {
        while self.is_empty() {
            self.arrived.notified().await;
        }
    }
}
