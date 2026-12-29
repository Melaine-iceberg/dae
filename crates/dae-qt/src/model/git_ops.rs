//! Extracted `DirectoryListModel` methods for `git`.

use std::collections::HashMap;

use dae_core::fs::git::{self, GitBranches, GitDirectoryStatus, GitEntryStatusKind};
use dae_core::fs::url::Scheme;
use dae_core::fs::vfs;
use qtbridge::qtbridge_type_lib::QModelIndex;
use qtbridge::{QAbstractItemModel, QAbstractItemModelBase, QmlObject};

use super::DirectoryListModel;
use super::stream::GitOperation;

impl DirectoryListModel {
    /// Starts the Git read that belongs to the load above. Navigation clears
    /// the previous repository's badges and branch facts synchronously, so a
    /// slow read can never paint them onto the new directory.
    pub(super) fn begin_git_load(&mut self, navigating: bool) {
        let path = self.path.to_string();
        let local = !path.is_empty() && matches!(vfs::scheme_of(&path), Ok(Scheme::Local));
        let generation = self.git_generation.wrapping_add(1);
        self.git_generation = generation;
        if navigating {
            self.clear_git_state();
        }
        if !local || self.closed {
            return;
        }
        self.spawn_git_read(generation, navigating);
    }

    pub(super) fn refresh_git_impl(&mut self) {
        if self.git_busy || self.closed {
            return;
        }
        let path = self.path.to_string();
        let local = !path.is_empty() && matches!(vfs::scheme_of(&path), Ok(Scheme::Local));
        let generation = self.git_generation.wrapping_add(1);
        self.git_generation = generation;
        if !local {
            self.clear_git_state();
            return;
        }
        self.spawn_git_read(generation, true);
    }

    pub(super) fn spawn_git_read(&mut self, generation: u64, with_branches: bool) {
        let path = self.path.to_string();
        let cancel = self.nav_scope.child_token();
        let thread = self.get_thread_handle();
        crate::runtime::spawn_in_lane(
            dae_core::scheduler::TaskLane::Git,
            dae_core::scheduler::Priority::Normal,
            cancel.clone(),
            async move {
                if cancel.is_cancelled() {
                    return;
                }
                let status = git::get_git_status(path.clone()).await;
                if cancel.is_cancelled() {
                    return;
                }
                let branches = if with_branches && matches!(&status, Ok(Some(_))) {
                    git::list_git_branches(path).await.ok().flatten()
                } else {
                    None
                };
                if cancel.is_cancelled() {
                    return;
                }
                thread.invoke_mut(move |model| {
                    model.adopt_git(generation, with_branches, status, branches)
                });
            },
        );
    }

    pub(super) fn adopt_git(
        &mut self,
        generation: u64,
        with_branches: bool,
        status: Result<Option<GitDirectoryStatus>, dae_core::error::FileSystemError>,
        branches: Option<GitBranches>,
    ) {
        if self.closed || self.git_generation != generation {
            return;
        }
        // A failed read leaves the last good state in place; only a
        // successful "not a worktree" answer clears the chip.
        let Ok(status) = status else {
            return;
        };
        let Some(status) = status else {
            self.clear_git_state();
            return;
        };

        let GitDirectoryStatus {
            root,
            branch,
            entries,
            directory_untracked,
        } = status;
        let branch_changed = self.git_branch.to_string() != branch;
        let entries: HashMap<String, GitEntryStatusKind> = entries
            .into_iter()
            .map(|entry| (entry.name, entry.kind))
            .collect();
        // The folded twin `git_badge` falls back to; see the field's doc. First
        // insertion wins a case collision, matching what the scan it replaces
        // could only ever guarantee by accident.
        let folded: HashMap<String, GitEntryStatusKind> = entries
            .iter()
            .map(|(name, kind)| (name.to_ascii_lowercase(), *kind))
            .collect();
        let badges_changed =
            self.git_entries != entries || self.git_directory_untracked != directory_untracked;

        self.set_git_root(root.to_owned());
        self.set_git_branch(branch.to_owned());
        {
            let rust = &mut *self;
            rust.git_entries = entries;
            rust.git_entries_folded = folded;
            rust.git_directory_untracked = directory_untracked;
        }
        if badges_changed {
            self.emit_git_badges_changed();
        }

        if with_branches {
            if let Some(branches) = branches {
                self.adopt_git_branches(branches);
            }
        } else if branch_changed {
            // HEAD moved outside this shell (a terminal checkout). The status
            // scan already knows the new name; fetch the branch lists so the
            // panel and ahead/behind agree with it.
            self.refresh_git_impl();
        }
    }

    pub(super) fn adopt_git_branches(&mut self, branches: GitBranches) {
        let mut local = Vec::new();
        let mut current = String::new();
        for branch in &branches.local {
            if branch.is_current {
                current = branch.name.to_owned();
            }
            local.push(branch.name.to_owned());
        }
        let mut remote = Vec::new();
        for branch in &branches.remote {
            remote.push(branch.name.to_owned());
        }
        let mut remotes = Vec::new();
        for name in &branches.remotes {
            remotes.push(name.to_owned());
        }

        self.set_git_root(branches.root.to_owned());
        self.set_git_branch(branches.branch.to_owned());
        self.set_git_detached(branches.detached);
        self.set_git_has_upstream(branches.has_upstream);
        self.set_git_ahead(branches.ahead.min(i32::MAX as u32) as i32);
        self.set_git_behind(branches.behind.min(i32::MAX as u32) as i32);
        self.set_git_remotes(remotes);
        self.set_git_local_branches(local);
        self.set_git_remote_branches(remote);
        self.set_git_current_branch(current);
    }

    /// Drops the badge map and every branch property. The qproperty setters
    /// are skipped when the value is already empty, because each write emits a
    /// change signal and would rebind the status bar for nothing.
    pub(super) fn clear_git_state(&mut self) {
        let had_badges = !self.git_entries.is_empty() || self.git_directory_untracked;
        {
            let rust = &mut *self;
            rust.git_entries.clear();
            rust.git_entries_folded.clear();
            rust.git_directory_untracked = false;
        }
        if !self.git_root.is_empty() {
            self.set_git_root(String::new());
        }
        if !self.git_branch.is_empty() {
            self.set_git_branch(String::new());
        }
        if self.git_detached {
            self.set_git_detached(false);
        }
        if self.git_has_upstream {
            self.set_git_has_upstream(false);
        }
        if self.git_ahead != 0 {
            self.set_git_ahead(0);
        }
        if self.git_behind != 0 {
            self.set_git_behind(0);
        }
        if self.git_remotes.len() != 0 {
            self.set_git_remotes(Vec::new());
        }
        if self.git_local_branches.len() != 0 {
            self.set_git_local_branches(Vec::new());
        }
        if self.git_remote_branches.len() != 0 {
            self.set_git_remote_branches(Vec::new());
        }
        if !self.git_current_branch.is_empty() {
            self.set_git_current_branch(String::new());
        }
        if had_badges {
            self.emit_git_badges_changed();
        }
    }

    /// Repaints only the Git role for every row. The whole range in one signal
    /// keeps this O(1) in the model; the view only re-reads its visible
    /// delegates.
    pub(super) fn emit_git_badges_changed(&mut self) {
        let count = self.rows.len();
        if count == 0 {
            return;
        }
            let parent = QModelIndex::default();
            let top = self.index(0, 0, &parent);
            let bottom = self.index(count as i32 - 1, 0, &parent);
            self.data_changed(&top, &bottom);

    }

    pub(super) fn git_checkout_branch_impl(&mut self, name: String, remote: bool) {
        if name.trim().is_empty() {
            self.fail_git_operation("checkout", "Branch name cannot be empty");
            return;
        }
        self.start_git_operation(GitOperation::Checkout { name, remote });
    }

    pub(super) fn git_create_branch_impl(&mut self, name: String, checkout: bool) {
        let name = name.trim().to_owned();
        if name.is_empty() {
            self.fail_git_operation("create", "Branch name cannot be empty");
            return;
        }
        self.start_git_operation(GitOperation::Create { name, checkout });
    }

    pub(super) fn git_fetch_impl(&mut self) {
        self.start_git_operation(GitOperation::Fetch);
    }

    pub(super) fn git_pull_impl(&mut self) {
        self.start_git_operation(GitOperation::Pull);
    }

    pub(super) fn git_push_impl(&mut self) {
        self.start_git_operation(GitOperation::Push);
    }

    pub(super) fn git_sync_impl(&mut self) {
        self.start_git_operation(GitOperation::Sync);
    }

    pub(super) fn start_git_operation(&mut self, operation: GitOperation) {
        if self.git_busy || self.closed {
            return;
        }
        let path = self.path.to_string();
        if path.is_empty() || !matches!(vfs::scheme_of(&path), Ok(Scheme::Local)) {
            let kind = operation.kind();
            self.fail_git_operation(kind, "Git operations are not supported in this directory");
            return;
        }

        let kind = operation.kind().to_owned();
        let success = operation.success_message();
        self.set_git_busy(true);
        let thread = self.get_thread_handle();
        crate::runtime::spawn(async move {
            let result = match operation {
                GitOperation::Checkout { name, remote } => {
                    git::git_checkout_branch(path, name, remote).await
                }
                GitOperation::Create { name, checkout } => {
                    git::git_create_branch(path, name, checkout).await
                }
                GitOperation::Fetch => git::git_fetch(path).await,
                GitOperation::Pull => git::git_pull(path).await,
                GitOperation::Push => git::git_push(path).await,
                GitOperation::Sync => git::git_sync(path).await,
            };
            let _ = thread
                .invoke_mut(move |model| model.finish_git_operation(kind, success, result));
        });
    }

    pub(super) fn finish_git_operation(
        &mut self,
        kind: String,
        success: String,
        result: Result<(), dae_core::error::FileSystemError>,
    ) {
        if self.closed {
            return;
        }
        self.set_git_busy(false);
        match result {
            Ok(()) => {
                self.emit_git_operation_finished(
                    String::from(kind.as_str()),
                    String::from(success.as_str()),
                );
                self.refresh_git_impl();
            }
            Err(error) => {
                let message = crate::errors::friendly_error(&error.to_string());
                self.emit_git_operation_failed(
                    String::from(kind.as_str()),
                    String::from(message.as_str()),
                );
            }
        }
    }

    pub(super) fn fail_git_operation(&mut self, kind: &str, message: &str) {
        self.emit_git_operation_failed(String::from(kind), String::from(message));
    }
}
