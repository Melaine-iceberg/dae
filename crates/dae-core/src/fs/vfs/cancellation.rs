//! Lock-free, hierarchical cancellation token for VFS operations.

use super::error::FileSystemError;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// A cheaply cloneable cancellation signal that supports parent-to-child
/// propagation without locks or drop-time cleanup.
#[derive(Debug, Clone, Default)]
pub struct CancellationToken {
    flag: Arc<AtomicBool>,
    parent: Option<Arc<CancellationToken>>,
}

impl CancellationToken {
    /// Creates an uncancelled root token.
    pub fn new() -> Self {
        Self::default()
    }

    /// Wraps an existing `Arc<AtomicBool>` flag (such as a listing registry
    /// entry or a `TransferControl`'s cancellation flag) as a root token.
    pub fn from_flag(flag: Arc<AtomicBool>) -> Self {
        Self { flag, parent: None }
    }

    /// Creates a child token that observes cancellations on `self` (and any
    /// ancestors of `self`), while allowing independent cancellation of the
    /// child without affecting its parent or siblings.
    pub fn child(&self) -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
            parent: Some(Arc::new(self.clone())),
        }
    }

    /// Marks this token (and all descendants) as cancelled. Idempotent.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
    }

    /// Returns `true` when this token or any ancestor has been cancelled.
    pub fn is_cancelled(&self) -> bool {
        if self.flag.load(Ordering::Acquire) {
            return true;
        }
        let mut cursor = self.parent.as_deref();
        while let Some(node) = cursor {
            if node.flag.load(Ordering::Acquire) {
                return true;
            }
            cursor = node.parent.as_deref();
        }
        false
    }

    /// Returns `Err(FileSystemError::Cancelled(_))` when cancelled.
    pub fn check(&self) -> Result<(), FileSystemError> {
        if self.is_cancelled() {
            return Err(FileSystemError::Cancelled(
                "The operation was cancelled".to_owned(),
            ));
        }
        Ok(())
    }

    /// Adapts this token to the `is_current: &dyn Fn() -> bool` closure shape
    /// used by `FileSystemBackend::search`.
    pub fn as_is_current(&self) -> impl Fn() -> bool + Send + Sync + 'static {
        let token = self.clone();
        move || !token.is_cancelled()
    }
}
