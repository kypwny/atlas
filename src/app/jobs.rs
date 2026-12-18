//! App-wide background job tracker feeding the footer status bar.
//!
//! Every background worker (zone reading, folder scanning, asset indexing, texture decoding, export)
//! acquires a [`JobHandle`] from [`JobBoard::start`]. While alive, the job appears in the footer
//! with a spinner, status message, and optional determinate progress bar. Dropping the handle
//! (normal exit, error, or panic unwind) removes the job automatically so a spinner can never get
//! stuck forever.

use eframe::egui;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Snapshot of one running background job for UI rendering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobSnapshot {
    pub id: u64,
    pub label: String,
    pub detail: String,
    pub done: usize,
    pub total: usize,
}

#[derive(Default)]
struct Inner {
    next_id: AtomicU64,
    jobs: Mutex<Vec<JobSnapshot>>,
    ctx: Mutex<Option<egui::Context>>,
}

/// Thread-safe registry of active background jobs owned by [`super::App`].
#[derive(Clone, Default)]
pub struct JobBoard {
    inner: Arc<Inner>,
}

impl JobBoard {
    pub fn new(ctx: egui::Context) -> Self {
        Self {
            inner: Arc::new(Inner {
                next_id: AtomicU64::new(1),
                jobs: Mutex::new(Vec::new()),
                ctx: Mutex::new(Some(ctx)),
            }),
        }
    }

    /// Registers a new background job and returns its RAII handle.
    pub fn start(&self, label: impl Into<String>) -> JobHandle {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let entry = JobSnapshot {
            id,
            label: label.into(),
            detail: String::new(),
            done: 0,
            total: 0,
        };
        self.inner
            .jobs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(entry);
        self.repaint();
        JobHandle { inner: Arc::clone(&self.inner), id }
    }

    /// Returns a snapshot of all currently active jobs (oldest first).
    pub fn snapshot(&self) -> Vec<JobSnapshot> {
        self.inner
            .jobs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Whether any background job is currently running.
    #[cfg(test)]
    pub fn has_active(&self) -> bool {
        !self
            .inner
            .jobs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty()
    }

    fn repaint(&self) {
        if let Some(ctx) = self.inner.ctx.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            ctx.request_repaint();
        }
    }
}

/// RAII handle representing one running background job. Automatically removed when dropped.
pub struct JobHandle {
    inner: Arc<Inner>,
    id: u64,
}

impl JobHandle {
    /// Updates the job's short status detail line.
    #[allow(dead_code)]
    pub fn set_detail(&self, detail: impl Into<String>) {
        let mut jobs = self.inner.jobs.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(j) = jobs.iter_mut().find(|j| j.id == self.id) {
            j.detail = detail.into();
        }
        drop(jobs);
        self.repaint();
    }

    /// Updates determinate progress `(done, total)`.
    pub fn set_progress(&self, done: usize, total: usize) {
        let mut jobs = self.inner.jobs.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(j) = jobs.iter_mut().find(|j| j.id == self.id) {
            j.done = done;
            j.total = total;
        }
        drop(jobs);
        self.repaint();
    }

    /// Increments `done` by 1 and updates `total` if it is larger.
    #[allow(dead_code)]
    pub fn step(&self, total: usize) {
        let mut jobs = self.inner.jobs.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(j) = jobs.iter_mut().find(|j| j.id == self.id) {
            j.done = j.done.saturating_add(1).min(total.max(j.done + 1));
            j.total = total;
        }
        drop(jobs);
        self.repaint();
    }

    fn repaint(&self) {
        if let Some(ctx) = self.inner.ctx.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            ctx.request_repaint();
        }
    }
}

impl Drop for JobHandle {
    fn drop(&mut self) {
        let mut jobs = self.inner.jobs.lock().unwrap_or_else(|p| p.into_inner());
        jobs.retain(|j| j.id != self.id);
        drop(jobs);
        self.repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_lifecycle_tracks_progress_and_cleans_up_on_drop() {
        let board = JobBoard::default();
        assert!(!board.has_active());

        let j1 = board.start("Loading zones");
        j1.set_detail("mp_crash.ff");
        j1.set_progress(2, 10);
        let j2 = board.start("Decoding textures");
        j2.step(4);

        let snap = board.snapshot();
        assert_eq!(snap.len(), 2);
        assert_eq!(snap[0].label, "Loading zones");
        assert_eq!(snap[0].detail, "mp_crash.ff");
        assert_eq!((snap[0].done, snap[0].total), (2, 10));
        assert_eq!(snap[1].label, "Decoding textures");
        assert_eq!((snap[1].done, snap[1].total), (1, 4));

        drop(j1);
        let snap = board.snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].label, "Decoding textures");

        drop(j2);
        assert!(!board.has_active());
    }
}
