//! Hierarchical cancellation scopes bound to a [`TaskScheduler`].

use std::sync::{Arc, Mutex};

pub use crate::fs::vfs::CancellationToken;

use super::TaskScheduler;

/// Owns a replaceable [`CancellationToken`] for a logical lifecycle such as a
/// tab navigation, tag refresh, preview selection, or folder size calculation.
///
/// Calling [`TaskScope::reset`] or [`TaskScope::cancel`] (or dropping the
/// scope) cancels every child token issued under the previous generation and
/// wakes any blocking waiters on the associated scheduler.
pub struct TaskScope {
    scheduler: Arc<TaskScheduler>,
    token: Mutex<CancellationToken>,
}

impl TaskScope {
    /// Creates a fresh scope bound to `scheduler`.
    pub fn new(scheduler: Arc<TaskScheduler>) -> Self {
        Self {
            scheduler,
            token: Mutex::new(CancellationToken::new()),
        }
    }

    /// Returns a clone of the scope's current token.
    pub fn token(&self) -> CancellationToken {
        self.token
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns a child token whose cancellation tracks the scope's current
    /// token while allowing independent cancellation of the child.
    pub fn child_token(&self) -> CancellationToken {
        self.token
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .child()
    }

    /// Cancels the previous generation and installs a fresh root token,
    /// returning the new token.
    pub fn reset(&self) -> CancellationToken {
        let next = CancellationToken::new();
        let prev = {
            let mut guard = self.token.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *guard, next.clone())
        };
        prev.cancel();
        self.scheduler.notify_cancellation();
        next
    }

    /// Cancels the previous generation and installs a fresh child token under
    /// `parent`, so cancelling either `parent` or this scope cancels children.
    pub fn reset_under(&self, parent: &CancellationToken) -> CancellationToken {
        let next = parent.child();
        let prev = {
            let mut guard = self.token.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *guard, next.clone())
        };
        prev.cancel();
        self.scheduler.notify_cancellation();
        next
    }

    /// Cancels the current token and wakes blocked scheduler waiters.
    pub fn cancel(&self) {
        let current = self.token();
        current.cancel();
        self.scheduler.notify_cancellation();
    }
}

impl Default for TaskScope {
    fn default() -> Self {
        Self::new(Arc::clone(TaskScheduler::global()))
    }
}

impl Drop for TaskScope {
    fn drop(&mut self) {
        self.cancel();
    }
}
