//! The properties dialog's state.
//!
//! One controller per window, created by `PropertiesDialog.qml`. It reads one
//! entry's metadata through `dae_core::fs::service`, exposes the platform's
//! editable half (POSIX mode and owner, DOS attributes), and owns the two
//! streaming runs the dialog can start: a folder-size scan and a checksum pass.
//!
//! Both runs report through `dae_core::host::Host`, implemented here so their
//! progress lands on this object rather than on `Workspace`: the dialog is the
//! only consumer, and an operation id is all it takes to keep a stale run from
//! writing over a newer one.
//!
//! Every finish path clears `loading` last, so a binding that reads both sees a
//! complete snapshot instead of an intermediate state — the same ordering
//! `PreviewController` uses.

use std::sync::Arc;

use qtbridge::{QmlElement, QmlObject, QThreadHandle, qobject};
use dae_core::fs::service;
use dae_core::fs::vfs;
use dae_core::fs::{directory_size, hashing, security};
use dae_core::host::{Event, Host};
use dae_core::types::{
    EntryKind, FileProperties, OwnerChange, PlatformProperties, PropertyChanges,
};

use crate::errors::friendly_error;
use crate::format;
use crate::model::category_of;
use crate::runtime;

/// The platform's permission editor is only meaningful for local paths.
fn platform_kind(properties: &FileProperties, remote: bool) -> &'static str {
    if remote {
        return "basic";
    }
    match properties.platform {
        PlatformProperties::Unix(_) => "unix",
        PlatformProperties::Windows(_) => "windows",
        PlatformProperties::Basic => "basic",
    }
}

fn parent_of(path: &str) -> String {
    let index = path.rfind(['/', '\\']).unwrap_or(0);
    if index == 0 {
        return path.to_owned();
    }
    path[..index].to_owned()
}

/// Snapshot numbers cross from QML as doubles (JSON numbers); only a
/// positive integral value is a snapshot — 0 is the running system.
fn snapshot_number(value: f64) -> Option<u64> {
    if value.is_finite() && value.fract() == 0.0 && (1.0..=(u64::MAX as f64)).contains(&value) {
        Some(value as u64)
    } else {
        None
    }
}

fn kind_label(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::Directory => "Folder",
        EntryKind::File => "File",
        EntryKind::Symlink => "Symbolic link",
        EntryKind::Other => "Other",
    }
}

macro_rules! notifying_setters {
    ($($setter:ident($ty:ty) => $field:ident, $notify:ident;)*) => {
        $(fn $setter(&mut self, value: $ty) {
            self.$field = value;
            self.$notify();
        })*
    };
}

#[qobject(NoQmlElement, ConvertToCamelCase)]
mod properties_impl {
    use super::*;

    #[derive(Default)]
    pub struct PropertiesController {
        path: String,
        name: String,
        location: String,
        kind_text: String,
        category: String,
        target_text: String,
        size_text: String,
        created_text: String,
        modified_text: String,
        accessed_text: String,
        created_ms: f64,
        modified_ms: f64,
        accessed_ms: f64,
        save_notice: String,
        is_directory: bool,
        is_symlink: bool,
        remote: bool,
        editable: bool,
        platform_kind: String,
        mode: i32,
        user_name: String,
        group_name: String,
        unix_immutable: bool,
        unix_append_only: bool,
        unix_has_extended_acl: bool,
        unix_acl_summary: String,
        unix_selinux_context: String,
        read_only: bool,
        hidden: bool,
        archive: bool,
        system: bool,
        loading: bool,
        error: String,
        saving: bool,
        save_error: String,
        size_scanning: bool,
        size_scan_text: String,
        size_scan_bytes: f64,
        size_scan_allocated_text: String,
        size_scan_allocated_bytes: f64,
        size_scan_done: bool,
        hashing: bool,
        hash_progress: f64,
        hash_md5: String,
        hash_sha1: String,
        hash_sha256: String,
        hash_error: String,
        hash_done: bool,
        signature_status: String,
        signature_signer: String,
        signature_issuer: String,
        signature_detail: String,
        signature_supported: bool,
        acl_owner: String,
        acl_group: String,
        acl_entries_json: String,
        acl_inheritance: bool,
        acl_editable: bool,
        acl_supported: bool,
        /// Linux mount facts for `path` (round 3 step 3): shown on the
        /// dialog's filesystem tab. Empty/`false` wherever no mount owns
        /// the path (remote, non-Linux), which hides the tab.
        fs_available: bool,
        fs_mount_point: String,
        fs_type: String,
        fs_source: String,
        fs_read_only: bool,
        fs_subvolume: String,
        fs_total_bytes: f64,
        fs_available_bytes: f64,
        fs_files_total: f64,
        fs_files_free: f64,
        fs_has_inodes: bool,
        fs_reflink: String,
        fs_snapshots_json: String,
        fs_in_snapshot: bool,
        /// Snapper config governing this mount (empty when none does):
        /// gates the filesystem tab's create/delete/rollback actions.
        fs_snapper_config: String,
        /// A Snapper write is running (polkit may be prompting); the tab's
        /// snapshot actions disable while this is set.
        snapshot_busy: bool,
        snapshot_error: String,
        snapshot_notice: String,
        /// The snapshot the edits are compared against, so a field the user did
        /// not touch never reaches `chmod`/`chown`/`SetFileAttributesW`.
        loaded: Option<FileProperties>,
        /// Bumped by every `open()`, so a slow read cannot paint over a newer one.
        generation: u64,
        size_operation: String,
        hash_operation: String,
        next_operation: u64,
    }

    /// Turns core events into queued Qt updates for one controller.

    impl PropertiesController {
        qproperty!("path", Member = path, Notify = path_changed);
        qproperty!("name", Member = name, Notify = name_changed);
        qproperty!("location", Member = location, Notify = location_changed);
        qproperty!("kindText", Member = kind_text, Notify = kind_text_changed);
        qproperty!("category", Member = category, Notify = category_changed);
        qproperty!("targetText", Member = target_text, Notify = target_text_changed);
        qproperty!("sizeText", Member = size_text, Notify = size_text_changed);
        qproperty!("createdText", Member = created_text, Notify = created_text_changed);
        qproperty!("modifiedText", Member = modified_text, Notify = modified_text_changed);
        qproperty!("accessedText", Member = accessed_text, Notify = accessed_text_changed);
        qproperty!("createdMs", Member = created_ms, Notify = created_ms_changed);
        qproperty!("modifiedMs", Member = modified_ms, Notify = modified_ms_changed);
        qproperty!("accessedMs", Member = accessed_ms, Notify = accessed_ms_changed);
        qproperty!("saveNotice", Member = save_notice, Notify = save_notice_changed);
        qproperty!("isDirectory", Member = is_directory, Notify = is_directory_changed);
        qproperty!("isSymlink", Member = is_symlink, Notify = is_symlink_changed);
        qproperty!("remote", Member = remote, Notify = remote_changed);
        qproperty!("editable", Member = editable, Notify = editable_changed);
        qproperty!("platformKind", Member = platform_kind, Notify = platform_kind_changed);
        qproperty!("mode", Member = mode, Notify = mode_changed);
        qproperty!("userName", Member = user_name, Notify = user_name_changed);
        qproperty!("groupName", Member = group_name, Notify = group_name_changed);
        qproperty!("unixImmutable", Member = unix_immutable, Notify = unix_immutable_changed);
        qproperty!("unixAppendOnly", Member = unix_append_only, Notify = unix_append_only_changed);
        qproperty!("unixHasExtendedAcl", Member = unix_has_extended_acl, Notify = unix_has_extended_acl_changed);
        qproperty!("unixAclSummary", Member = unix_acl_summary, Notify = unix_acl_summary_changed);
        qproperty!("unixSelinuxContext", Member = unix_selinux_context, Notify = unix_selinux_context_changed);
        qproperty!("readOnly", Member = read_only, Notify = read_only_changed);
        qproperty!("hidden", Member = hidden, Notify = hidden_changed);
        qproperty!("archive", Member = archive, Notify = archive_changed);
        qproperty!("system", Member = system, Notify = system_changed);
        qproperty!("loading", Member = loading, Notify = loading_changed);
        qproperty!("error", Member = error, Notify = error_changed);
        qproperty!("saving", Member = saving, Notify = saving_changed);
        qproperty!("saveError", Member = save_error, Notify = save_error_changed);
        qproperty!("sizeScanning", Member = size_scanning, Notify = size_scanning_changed);
        qproperty!("sizeScanText", Member = size_scan_text, Notify = size_scan_text_changed);
        qproperty!("sizeScanBytes", Member = size_scan_bytes, Notify = size_scan_bytes_changed);
        qproperty!("sizeScanAllocatedText", Member = size_scan_allocated_text, Notify = size_scan_allocated_text_changed);
        qproperty!("sizeScanAllocatedBytes", Member = size_scan_allocated_bytes, Notify = size_scan_allocated_bytes_changed);
        qproperty!("sizeScanDone", Member = size_scan_done, Notify = size_scan_done_changed);
        qproperty!("hashing", Member = hashing, Notify = hashing_changed);
        qproperty!("hashProgress", Member = hash_progress, Notify = hash_progress_changed);
        qproperty!("hashMd5", Member = hash_md5, Notify = hash_md5_changed);
        qproperty!("hashSha1", Member = hash_sha1, Notify = hash_sha1_changed);
        qproperty!("hashSha256", Member = hash_sha256, Notify = hash_sha256_changed);
        qproperty!("hashError", Member = hash_error, Notify = hash_error_changed);
        qproperty!("hashDone", Member = hash_done, Notify = hash_done_changed);
        qproperty!("signatureStatus", Member = signature_status, Notify = signature_status_changed);
        qproperty!("signatureSigner", Member = signature_signer, Notify = signature_signer_changed);
        qproperty!("signatureIssuer", Member = signature_issuer, Notify = signature_issuer_changed);
        qproperty!("signatureDetail", Member = signature_detail, Notify = signature_detail_changed);
        qproperty!("signatureSupported", Member = signature_supported, Notify = signature_supported_changed);
        qproperty!("aclOwner", Member = acl_owner, Notify = acl_owner_changed);
        qproperty!("aclGroup", Member = acl_group, Notify = acl_group_changed);
        qproperty!("aclEntriesJson", Member = acl_entries_json, Notify = acl_entries_json_changed);
        qproperty!("aclInheritance", Member = acl_inheritance, Notify = acl_inheritance_changed);
        qproperty!("aclEditable", Member = acl_editable, Notify = acl_editable_changed);
        qproperty!("aclSupported", Member = acl_supported, Notify = acl_supported_changed);
        qproperty!("fsAvailable", Member = fs_available, Notify = fs_available_changed);
        qproperty!("fsMountPoint", Member = fs_mount_point, Notify = fs_mount_point_changed);
        qproperty!("fsType", Member = fs_type, Notify = fs_type_changed);
        qproperty!("fsSource", Member = fs_source, Notify = fs_source_changed);
        qproperty!("fsReadOnly", Member = fs_read_only, Notify = fs_read_only_changed);
        qproperty!("fsSubvolume", Member = fs_subvolume, Notify = fs_subvolume_changed);
        qproperty!("fsTotalBytes", Member = fs_total_bytes, Notify = fs_total_bytes_changed);
        qproperty!("fsAvailableBytes", Member = fs_available_bytes, Notify = fs_available_bytes_changed);
        qproperty!("fsFilesTotal", Member = fs_files_total, Notify = fs_files_total_changed);
        qproperty!("fsFilesFree", Member = fs_files_free, Notify = fs_files_free_changed);
        qproperty!("fsHasInodes", Member = fs_has_inodes, Notify = fs_has_inodes_changed);
        qproperty!("fsReflink", Member = fs_reflink, Notify = fs_reflink_changed);
        qproperty!("fsSnapshotsJson", Member = fs_snapshots_json, Notify = fs_snapshots_json_changed);
        qproperty!("fsInSnapshot", Member = fs_in_snapshot, Notify = fs_in_snapshot_changed);
        qproperty!("fsSnapperConfig", Member = fs_snapper_config, Notify = fs_snapper_config_changed);
        qproperty!("snapshotBusy", Member = snapshot_busy, Notify = snapshot_busy_changed);
        qproperty!("snapshotError", Member = snapshot_error, Notify = snapshot_error_changed);
        qproperty!("snapshotNotice", Member = snapshot_notice, Notify = snapshot_notice_changed);

        #[qsignal]
        fn path_changed(&mut self);
        #[qsignal]
        fn name_changed(&mut self);
        #[qsignal]
        fn location_changed(&mut self);
        #[qsignal]
        fn kind_text_changed(&mut self);
        #[qsignal]
        fn category_changed(&mut self);
        #[qsignal]
        fn target_text_changed(&mut self);
        #[qsignal]
        fn size_text_changed(&mut self);
        #[qsignal]
        fn created_text_changed(&mut self);
        #[qsignal]
        fn modified_text_changed(&mut self);
        #[qsignal]
        fn accessed_text_changed(&mut self);
        #[qsignal]
        fn created_ms_changed(&mut self);
        #[qsignal]
        fn modified_ms_changed(&mut self);
        #[qsignal]
        fn accessed_ms_changed(&mut self);
        #[qsignal]
        fn save_notice_changed(&mut self);
        #[qsignal]
        fn is_directory_changed(&mut self);
        #[qsignal]
        fn is_symlink_changed(&mut self);
        #[qsignal]
        fn remote_changed(&mut self);
        #[qsignal]
        fn editable_changed(&mut self);
        #[qsignal]
        fn platform_kind_changed(&mut self);
        #[qsignal]
        fn mode_changed(&mut self);
        #[qsignal]
        fn user_name_changed(&mut self);
        #[qsignal]
        fn group_name_changed(&mut self);
        #[qsignal]
        fn unix_immutable_changed(&mut self);
        #[qsignal]
        fn unix_append_only_changed(&mut self);
        #[qsignal]
        fn unix_has_extended_acl_changed(&mut self);
        #[qsignal]
        fn unix_acl_summary_changed(&mut self);
        #[qsignal]
        fn unix_selinux_context_changed(&mut self);
        #[qsignal]
        fn read_only_changed(&mut self);
        #[qsignal]
        fn hidden_changed(&mut self);
        #[qsignal]
        fn archive_changed(&mut self);
        #[qsignal]
        fn system_changed(&mut self);
        #[qsignal]
        fn loading_changed(&mut self);
        #[qsignal]
        fn error_changed(&mut self);
        #[qsignal]
        fn saving_changed(&mut self);
        #[qsignal]
        fn save_error_changed(&mut self);
        #[qsignal]
        fn size_scanning_changed(&mut self);
        #[qsignal]
        fn size_scan_text_changed(&mut self);
        #[qsignal]
        fn size_scan_bytes_changed(&mut self);
        #[qsignal]
        fn size_scan_allocated_text_changed(&mut self);
        #[qsignal]
        fn size_scan_allocated_bytes_changed(&mut self);
        #[qsignal]
        fn size_scan_done_changed(&mut self);
        #[qsignal]
        fn hashing_changed(&mut self);
        #[qsignal]
        fn hash_progress_changed(&mut self);
        #[qsignal]
        fn hash_md5_changed(&mut self);
        #[qsignal]
        fn hash_sha1_changed(&mut self);
        #[qsignal]
        fn hash_sha256_changed(&mut self);
        #[qsignal]
        fn hash_error_changed(&mut self);
        #[qsignal]
        fn hash_done_changed(&mut self);
        #[qsignal]
        fn signature_status_changed(&mut self);
        #[qsignal]
        fn signature_signer_changed(&mut self);
        #[qsignal]
        fn signature_issuer_changed(&mut self);
        #[qsignal]
        fn signature_detail_changed(&mut self);
        #[qsignal]
        fn signature_supported_changed(&mut self);
        #[qsignal]
        fn acl_owner_changed(&mut self);
        #[qsignal]
        fn acl_group_changed(&mut self);
        #[qsignal]
        fn acl_entries_json_changed(&mut self);
        #[qsignal]
        fn acl_inheritance_changed(&mut self);
        #[qsignal]
        fn acl_editable_changed(&mut self);
        #[qsignal]
        fn acl_supported_changed(&mut self);
        #[qsignal]
        fn fs_available_changed(&mut self);
        #[qsignal]
        fn fs_mount_point_changed(&mut self);
        #[qsignal]
        fn fs_type_changed(&mut self);
        #[qsignal]
        fn fs_source_changed(&mut self);
        #[qsignal]
        fn fs_read_only_changed(&mut self);
        #[qsignal]
        fn fs_subvolume_changed(&mut self);
        #[qsignal]
        fn fs_total_bytes_changed(&mut self);
        #[qsignal]
        fn fs_available_bytes_changed(&mut self);
        #[qsignal]
        fn fs_files_total_changed(&mut self);
        #[qsignal]
        fn fs_files_free_changed(&mut self);
        #[qsignal]
        fn fs_has_inodes_changed(&mut self);
        #[qsignal]
        fn fs_reflink_changed(&mut self);
        #[qsignal]
        fn fs_snapshots_json_changed(&mut self);
        #[qsignal]
        fn fs_in_snapshot_changed(&mut self);
        #[qsignal]
        fn fs_snapper_config_changed(&mut self);
        #[qsignal]
        fn snapshot_busy_changed(&mut self);
        #[qsignal]
        fn snapshot_error_changed(&mut self);
        #[qsignal]
        fn snapshot_notice_changed(&mut self);

        notifying_setters! {
            set_path(String) => path, path_changed;
            set_name(String) => name, name_changed;
            set_location(String) => location, location_changed;
            set_kind_text(String) => kind_text, kind_text_changed;
            set_category(String) => category, category_changed;
            set_target_text(String) => target_text, target_text_changed;
            set_size_text(String) => size_text, size_text_changed;
            set_created_text(String) => created_text, created_text_changed;
            set_modified_text(String) => modified_text, modified_text_changed;
            set_accessed_text(String) => accessed_text, accessed_text_changed;
            set_created_ms(f64) => created_ms, created_ms_changed;
            set_modified_ms(f64) => modified_ms, modified_ms_changed;
            set_accessed_ms(f64) => accessed_ms, accessed_ms_changed;
            set_save_notice(String) => save_notice, save_notice_changed;
            set_is_directory(bool) => is_directory, is_directory_changed;
            set_is_symlink(bool) => is_symlink, is_symlink_changed;
            set_remote(bool) => remote, remote_changed;
            set_editable(bool) => editable, editable_changed;
            set_platform_kind(String) => platform_kind, platform_kind_changed;
            set_mode(i32) => mode, mode_changed;
            set_user_name(String) => user_name, user_name_changed;
            set_group_name(String) => group_name, group_name_changed;
            set_unix_immutable(bool) => unix_immutable, unix_immutable_changed;
            set_unix_append_only(bool) => unix_append_only, unix_append_only_changed;
            set_unix_has_extended_acl(bool) => unix_has_extended_acl, unix_has_extended_acl_changed;
            set_unix_acl_summary(String) => unix_acl_summary, unix_acl_summary_changed;
            set_unix_selinux_context(String) => unix_selinux_context, unix_selinux_context_changed;
            set_read_only(bool) => read_only, read_only_changed;
            set_hidden(bool) => hidden, hidden_changed;
            set_archive(bool) => archive, archive_changed;
            set_system(bool) => system, system_changed;
            set_loading(bool) => loading, loading_changed;
            set_error(String) => error, error_changed;
            set_saving(bool) => saving, saving_changed;
            set_save_error(String) => save_error, save_error_changed;
            set_size_scanning(bool) => size_scanning, size_scanning_changed;
            set_size_scan_text(String) => size_scan_text, size_scan_text_changed;
            set_size_scan_bytes(f64) => size_scan_bytes, size_scan_bytes_changed;
            set_size_scan_allocated_text(String) => size_scan_allocated_text, size_scan_allocated_text_changed;
            set_size_scan_allocated_bytes(f64) => size_scan_allocated_bytes, size_scan_allocated_bytes_changed;
            set_size_scan_done(bool) => size_scan_done, size_scan_done_changed;
            set_hashing(bool) => hashing, hashing_changed;
            set_hash_progress(f64) => hash_progress, hash_progress_changed;
            set_hash_md5(String) => hash_md5, hash_md5_changed;
            set_hash_sha1(String) => hash_sha1, hash_sha1_changed;
            set_hash_sha256(String) => hash_sha256, hash_sha256_changed;
            set_hash_error(String) => hash_error, hash_error_changed;
            set_hash_done(bool) => hash_done, hash_done_changed;
            set_signature_status(String) => signature_status, signature_status_changed;
            set_signature_signer(String) => signature_signer, signature_signer_changed;
            set_signature_issuer(String) => signature_issuer, signature_issuer_changed;
            set_signature_detail(String) => signature_detail, signature_detail_changed;
            set_signature_supported(bool) => signature_supported, signature_supported_changed;
            set_acl_owner(String) => acl_owner, acl_owner_changed;
            set_acl_group(String) => acl_group, acl_group_changed;
            set_acl_entries_json(String) => acl_entries_json, acl_entries_json_changed;
            set_acl_inheritance(bool) => acl_inheritance, acl_inheritance_changed;
            set_acl_editable(bool) => acl_editable, acl_editable_changed;
            set_acl_supported(bool) => acl_supported, acl_supported_changed;
            set_fs_available(bool) => fs_available, fs_available_changed;
            set_fs_mount_point(String) => fs_mount_point, fs_mount_point_changed;
            set_fs_type(String) => fs_type, fs_type_changed;
            set_fs_source(String) => fs_source, fs_source_changed;
            set_fs_read_only(bool) => fs_read_only, fs_read_only_changed;
            set_fs_subvolume(String) => fs_subvolume, fs_subvolume_changed;
            set_fs_total_bytes(f64) => fs_total_bytes, fs_total_bytes_changed;
            set_fs_available_bytes(f64) => fs_available_bytes, fs_available_bytes_changed;
            set_fs_files_total(f64) => fs_files_total, fs_files_total_changed;
            set_fs_files_free(f64) => fs_files_free, fs_files_free_changed;
            set_fs_has_inodes(bool) => fs_has_inodes, fs_has_inodes_changed;
            set_fs_reflink(String) => fs_reflink, fs_reflink_changed;
            set_fs_snapshots_json(String) => fs_snapshots_json, fs_snapshots_json_changed;
            set_fs_in_snapshot(bool) => fs_in_snapshot, fs_in_snapshot_changed;
            set_fs_snapper_config(String) => fs_snapper_config, fs_snapper_config_changed;
            set_snapshot_busy(bool) => snapshot_busy, snapshot_busy_changed;
            set_snapshot_error(String) => snapshot_error, snapshot_error_changed;
            set_snapshot_notice(String) => snapshot_notice, snapshot_notice_changed;
        }

        #[qsignal]
        fn saved(&mut self);
        #[qsignal]
        fn save_failed(&mut self, message: String);


        /// A fresh id per run: the dialog may start a scan, close it and start
        /// another before the first one's final event arrives.
        fn next_operation_id(&mut self, prefix: &str) -> String {
            self.next_operation = self.next_operation.wrapping_add(1);
            format!("qt-{prefix}-{}", self.next_operation)
        }

        #[qslot]

        fn open(&mut self, path: String) {
                    let generation = self.generation.wrapping_add(1);
            self.generation = generation;
            self.loaded = None;

            self.stop_runs();
            self.set_path(path.to_owned());
            self.set_error(String::new());
            self.set_save_error(String::new());
            self.set_save_notice(String::new());
            self.set_created_ms(-1.0);
            self.set_modified_ms(-1.0);
            self.set_accessed_ms(-1.0);
            self.set_unix_immutable(false);
            self.set_unix_append_only(false);
            self.set_unix_has_extended_acl(false);
            self.set_unix_acl_summary(String::new());
            self.set_unix_selinux_context(String::new());
            self.set_saving(false);
            self.set_loading(true);
            self.set_remote(!vfs::is_local_path(&path));
            self.reset_size_scan();
            self.reset_hash();
            self.reset_security();
            self.reset_filesystem();

            let thread = self.get_thread_handle();
            let security_path = path.clone();
            let filesystem_path = path.clone();
            runtime::spawn(async move {
                let result = service::get_file_properties(path).await;
                // Signature and ACL are blocking platform reads; they run beside
                // the metadata read rather than after it, so a slow WinVerifyTrust
                // cannot hold the whole dialog.
                let security = if vfs::is_local_path(&security_path) {
                    tokio::task::spawn_blocking(move || {
                        (
                            security::signature(&security_path),
                            security::acl(&security_path),
                        )
                    })
                    .await
                    .ok()
                } else {
                    None
                };
                // Mount facts are a mount-table read plus one `statvfs`, on
                // the blocking pool beside signature/ACL: they must never
                // hold the dialog's first paint (§6.4).
                let filesystem = if vfs::is_local_path(&filesystem_path) {
                    tokio::task::spawn_blocking(move || {
                        dae_core::fs::mount_info::for_path(std::path::Path::new(
                            &filesystem_path,
                        ))
                    })
                    .await
                    .ok()
                    .flatten()
                } else {
                    None
                };
                thread.invoke_mut(move |controller| {
                    controller.apply_properties(generation, result);
                    controller.apply_security(generation, security);
                    controller.apply_filesystem(generation, filesystem);
                });
            });
        }

        #[qslot]

        fn close(&mut self) {
            let generation = self.generation.wrapping_add(1);
            self.generation = generation;
            self.stop_runs();
            self.loaded = None;
        }

        fn apply_properties(
            &mut self,
            generation: u64,
            result: Result<FileProperties, dae_core::error::FileSystemError>,
        ) {
            if self.generation != generation {
                return;
            }

            match result {
                Ok(properties) => {
                    let remote = !vfs::is_local_path(&properties.path);
                    self.set_path(properties.path.to_owned());
                    self.set_name(properties.name.to_owned());
                    self.set_location(parent_of(&properties.path).to_owned());
                    self.set_kind_text(kind_label(properties.kind).to_owned());
                    self.set_category(
                        category_of(properties.kind, &properties.name).to_owned(),
                    );
                    self.set_target_text(properties.target.as_deref().unwrap_or("").to_owned());
                    self.set_size_text(
                        properties
                            .size
                            .map(format::size)
                            .unwrap_or_else(|| "—".to_owned()),
                    );
                    self.set_created_text(
                        properties
                            .created_at
                            .map(format::timestamp)
                            .unwrap_or_else(|| "—".to_owned()),
                    );
                    self.set_modified_text(
                        properties
                            .modified_at
                            .map(format::timestamp)
                            .unwrap_or_else(|| "—".to_owned()),
                    );
                    self.set_accessed_text(
                        properties
                            .accessed_at
                            .map(format::timestamp)
                            .unwrap_or_else(|| "—".to_owned()),
                    );
                    self.set_created_ms(properties.created_at.map(|v| v as f64).unwrap_or(-1.0));
                    self.set_modified_ms(properties.modified_at.map(|v| v as f64).unwrap_or(-1.0));
                    self.set_accessed_ms(properties.accessed_at.map(|v| v as f64).unwrap_or(-1.0));
                    self.set_is_directory(properties.kind == EntryKind::Directory);
                    self.set_is_symlink(properties.kind == EntryKind::Symlink);
                    self.set_remote(remote);

                    let kind = platform_kind(&properties, remote);
                    self.set_platform_kind(kind.to_owned());
                    self.set_editable(!remote && kind != "basic");

                    match &properties.platform {
                        PlatformProperties::Unix(unix) => {
                            self.set_mode((unix.mode & 0o7777) as i32);
                            self.set_user_name(
                                unix.user_name
                                    .clone()
                                    .unwrap_or_else(|| unix.uid.to_string()),
                            );
                            self.set_group_name(
                                unix.group_name
                                    .clone()
                                    .unwrap_or_else(|| unix.gid.to_string()),
                            );
                            self.set_unix_immutable(unix.immutable);
                            self.set_unix_append_only(unix.append_only);
                            self.set_unix_has_extended_acl(unix.has_extended_acl);
                            self.set_unix_acl_summary(unix.acl_summary.join("\n"));
                            self.set_unix_selinux_context(
                                unix.selinux_context.clone().unwrap_or_default(),
                            );
                        }
                        PlatformProperties::Windows(windows) => {
                            self.set_read_only(windows.read_only);
                            self.set_hidden(windows.hidden);
                            self.set_archive(windows.archive);
                            self.set_system(windows.system);
                            self.set_unix_immutable(false);
                            self.set_unix_append_only(false);
                            self.set_unix_has_extended_acl(false);
                            self.set_unix_acl_summary(String::new());
                            self.set_unix_selinux_context(String::new());
                        }
                        PlatformProperties::Basic => {
                            self.set_unix_immutable(false);
                            self.set_unix_append_only(false);
                            self.set_unix_has_extended_acl(false);
                            self.set_unix_acl_summary(String::new());
                            self.set_unix_selinux_context(String::new());
                        }
                    }

                    self.loaded = Some(properties);
                    self.set_error(String::new());
                }
                Err(error) => {
                    self.set_error(friendly_error(&error.to_string()).to_owned());
                }
            }
            self.set_loading(false);
        }

        /// `open` on a new entry or `close` on the old one: both runs are about to
        /// become meaningless, and their ids are what cancels them.
        fn stop_runs(&mut self) {
            self.cancel_size_scan();
            self.cancel_hashing();
        }

        /// Builds the change set from the dialog's draft and the loaded snapshot.
        /// Empty owner fields are "leave alone" rather than an attempt to clear
        /// the account name.
        fn build_changes(
            &self,
            mode: i32,
            user: &str,
            group: &str,
            read_only: bool,
            hidden: bool,
            archive: bool,
            system: bool,
        ) -> PropertyChanges {
            let mut changes = PropertyChanges::default();
            let Some(properties) = self.loaded.as_ref() else {
                return changes;
            };

            match &properties.platform {
                PlatformProperties::Unix(unix) => {
                    let wanted = (mode as u32) & 0o7777;
                    if wanted != (unix.mode & 0o7777) {
                        changes.mode = Some(wanted);
                    }

                    let initial_user = unix
                        .user_name
                        .clone()
                        .unwrap_or_else(|| unix.uid.to_string());
                    let initial_group = unix
                        .group_name
                        .clone()
                        .unwrap_or_else(|| unix.gid.to_string());
                    let wanted_user = user.trim();
                    let wanted_group = group.trim();
                    let mut owner = OwnerChange {
                        user: None,
                        group: None,
                    };
                    if !wanted_user.is_empty() && wanted_user != initial_user {
                        owner.user = Some(wanted_user.to_owned());
                    }
                    if !wanted_group.is_empty() && wanted_group != initial_group {
                        owner.group = Some(wanted_group.to_owned());
                    }
                    if owner.user.is_some() || owner.group.is_some() {
                        changes.owner = Some(owner);
                    }
                }
                PlatformProperties::Windows(windows) => {
                    if read_only != windows.read_only {
                        changes.read_only = Some(read_only);
                    }
                    if hidden != windows.hidden {
                        changes.hidden = Some(hidden);
                    }
                    if archive != windows.archive {
                        changes.archive = Some(archive);
                    }
                    if system != windows.system {
                        changes.system = Some(system);
                    }
                }
                PlatformProperties::Basic => {}
            }

            changes
        }

        #[allow(clippy::too_many_arguments)]
        #[qslot]
        fn save(
            &mut self,
            mode: i32,
            user: String,
            group: String,
            read_only: bool,
            hidden: bool,
            archive: bool,
            system: bool,
            recursive: bool,
        ) {
            self.save_with_extras(
                mode,
                user,
                group,
                read_only,
                hidden,
                archive,
                system,
                recursive,
                -1.0,
                -1.0,
                -1.0,
                String::new(),
            );
        }

        #[allow(clippy::too_many_arguments)]
        #[qslot]
        fn save_with_extras(
            &mut self,
            mode: i32,
            user: String,
            group: String,
            read_only: bool,
            hidden: bool,
            archive: bool,
            system: bool,
            recursive: bool,
            created_ms: f64,
            modified_ms: f64,
            accessed_ms: f64,
            symlink_target: String,
        ) {
            if self.loading || self.saving {
                return;
            }
            let path = self.path.to_string();
            if path.is_empty() {
                return;
            }

            let mut changes = self.build_changes(
                mode,
                &user,
                &group,
                read_only,
                hidden,
                archive,
                system,
            );
            let ts_changed = |new_val: f64, orig: Option<u64>| -> Option<u64> {
                if !new_val.is_finite() || new_val < 0.0 {
                    return None;
                }
                let ms = new_val as u64;
                match orig {
                    Some(o) if ms.abs_diff(o) < 1_000 => None,
                    _ => Some(ms),
                }
            };
            let orig_created = self.loaded.as_ref().and_then(|p| p.created_at);
            let orig_modified = self.loaded.as_ref().and_then(|p| p.modified_at);
            let orig_accessed = self.loaded.as_ref().and_then(|p| p.accessed_at);
            changes.created_at = ts_changed(created_ms, orig_created);
            changes.modified_at = ts_changed(modified_ms, orig_modified);
            changes.accessed_at = ts_changed(accessed_ms, orig_accessed);

            let new_target = symlink_target.trim().to_owned();
            let orig_target = self
                .loaded
                .as_ref()
                .and_then(|p| p.target.as_deref())
                .unwrap_or("");
            let retarget = self.is_symlink
                && !self.remote
                && !new_target.is_empty()
                && new_target != orig_target;

            // A dialog that changed nothing closes quietly instead of writing the
            // same attributes back.
            let has_changes = changes.mode.is_some()
                || changes.owner.is_some()
                || changes.read_only.is_some()
                || changes.hidden.is_some()
                || changes.archive.is_some()
                || changes.system.is_some()
                || changes.created_at.is_some()
                || changes.modified_at.is_some()
                || changes.accessed_at.is_some();

            if !has_changes && !retarget {
                self.saved();
                return;
            }

            self.set_saving(true);
            self.set_save_error(String::new());
            self.set_save_notice(String::new());

            let operation = self.next_operation_id("props");
            let generation = self.generation;
            let thread = self.get_thread_handle();
            let host = Arc::new(PropertiesHost {
                thread: self.get_thread_handle(),
            }) as Arc<dyn Host>;
            runtime::spawn(async move {
                let mut notice = String::new();
                let mut result: Result<(), dae_core::error::FileSystemError> = Ok(());
                if retarget {
                    result = service::retarget_symlink(path.clone(), new_target).await;
                }
                if result.is_ok() && has_changes {
                    if recursive {
                        match service::update_file_properties_recursive(
                            operation,
                            path.clone(),
                            changes,
                            host,
                        )
                        .await
                        {
                            Ok(outcome) => {
                                notice = if outcome.failed > 0 {
                                    format!(
                                        "Updated {} item(s) ({} failed)",
                                        outcome.updated, outcome.failed
                                    )
                                } else {
                                    format!("Updated {} item(s)", outcome.updated)
                                };
                            }
                            Err(err) => result = Err(err),
                        }
                    } else {
                        result = service::update_file_properties(path.clone(), changes).await;
                    }
                }
                // Re-read on success: the platform may normalize what it stored
                // (a `chmod` through a umask, an archive bit Windows adds on its
                // own), and the dialog should show what is there, not what was
                // asked for.
                let refreshed = match &result {
                    Ok(()) => service::get_file_properties(path).await.ok(),
                    Err(_) => None,
                };
                thread.invoke_mut(move |controller| {
                    controller.apply_save_with_notice(generation, result, refreshed, notice)
                });
            });
        }

        fn apply_save_with_notice(
            &mut self,
            generation: u64,
            result: Result<(), dae_core::error::FileSystemError>,
            refreshed: Option<FileProperties>,
            notice: String,
        ) {
            if self.generation != generation {
                return;
            }
            self.set_saving(false);
            match result {
                Ok(()) => {
                    self.set_save_notice(notice);
                    if let Some(properties) = refreshed {
                        self.apply_refreshed(properties);
                    }
                    self.saved();
                }
                Err(error) => {
                    let message = friendly_error(&error.to_string());
                    self.set_save_error(message.clone());
                    self.save_failed(String::from(message.as_str()));
                }
            }
        }

        /// Applies a post-save re-read without touching the run state: a size scan
        /// or checksum pass may be in flight and must not be reset by a save.
        fn apply_refreshed(&mut self, properties: FileProperties) {
            let remote = !vfs::is_local_path(&properties.path);
            self.set_remote(remote);
            self.set_target_text(properties.target.as_deref().unwrap_or("").to_owned());
            self.set_created_text(
                properties
                    .created_at
                    .map(format::timestamp)
                    .unwrap_or_else(|| "—".to_owned()),
            );
            self.set_modified_text(
                properties
                    .modified_at
                    .map(format::timestamp)
                    .unwrap_or_else(|| "—".to_owned()),
            );
            self.set_accessed_text(
                properties
                    .accessed_at
                    .map(format::timestamp)
                    .unwrap_or_else(|| "—".to_owned()),
            );
            self.set_created_ms(properties.created_at.map(|v| v as f64).unwrap_or(-1.0));
            self.set_modified_ms(properties.modified_at.map(|v| v as f64).unwrap_or(-1.0));
            self.set_accessed_ms(properties.accessed_at.map(|v| v as f64).unwrap_or(-1.0));
            match &properties.platform {
                PlatformProperties::Unix(unix) => {
                    self.set_mode((unix.mode & 0o7777) as i32);
                    self.set_user_name(
                        unix.user_name
                            .clone()
                            .unwrap_or_else(|| unix.uid.to_string()),
                    );
                    self.set_group_name(
                        unix.group_name
                            .clone()
                            .unwrap_or_else(|| unix.gid.to_string()),
                    );
                    self.set_unix_immutable(unix.immutable);
                    self.set_unix_append_only(unix.append_only);
                    self.set_unix_has_extended_acl(unix.has_extended_acl);
                    self.set_unix_acl_summary(unix.acl_summary.join("\n"));
                    self.set_unix_selinux_context(
                        unix.selinux_context.clone().unwrap_or_default(),
                    );
                }
                PlatformProperties::Windows(windows) => {
                    self.set_read_only(windows.read_only);
                    self.set_hidden(windows.hidden);
                    self.set_archive(windows.archive);
                    self.set_system(windows.system);
                    self.set_unix_immutable(false);
                    self.set_unix_append_only(false);
                    self.set_unix_has_extended_acl(false);
                    self.set_unix_acl_summary(String::new());
                    self.set_unix_selinux_context(String::new());
                }
                PlatformProperties::Basic => {
                    self.set_unix_immutable(false);
                    self.set_unix_append_only(false);
                    self.set_unix_has_extended_acl(false);
                    self.set_unix_acl_summary(String::new());
                    self.set_unix_selinux_context(String::new());
                }
            }
            self.loaded = Some(properties);
        }

        fn reset_size_scan(&mut self) {
            self.set_size_scanning(false);
            self.set_size_scan_text(String::new());
            self.set_size_scan_bytes(0.0);
            self.set_size_scan_allocated_text(String::new());
            self.set_size_scan_allocated_bytes(0.0);
            self.set_size_scan_done(false);
        }

        #[qslot]

        fn start_size_scan(&mut self) {
            if !self.is_directory || self.remote || self.size_scanning {
                return;
            }
            let path = self.path.to_string();
            if path.is_empty() {
                return;
            }

            self.reset_size_scan();
            self.set_size_scanning(true);
            let operation = self.next_operation_id("size");
            self.size_operation = operation.clone();

            let host = Arc::new(PropertiesHost {
                thread: self.get_thread_handle(),
            }) as Arc<dyn Host>;
            match directory_size::start_directory_size_calculation(operation.clone(), vec![path], host)
            {
                Ok(()) => {}
                Err(error) => {
                    self.size_operation.clear();
                    self.set_size_scanning(false);
                    self.set_size_scan_text(friendly_error(&error.to_string()).to_owned());
                }
            }
        }

        #[qslot]

        fn cancel_size_scan(&mut self) {
            let operation = std::mem::take(&mut self.size_operation);
            if operation.is_empty() {
                return;
            }
            directory_size::cancel_directory_size_calculation(operation);
            self.set_size_scanning(false);
        }

        fn reset_hash(&mut self) {
            self.set_hashing(false);
            self.set_hash_progress(0.0);
            self.set_hash_md5(String::new());
            self.set_hash_sha1(String::new());
            self.set_hash_sha256(String::new());
            self.set_hash_error(String::new());
            self.set_hash_done(false);
        }

        fn reset_security(&mut self) {
            self.set_signature_supported(security::signature_supported());
            self.set_acl_supported(security::acl_supported());
            self.set_signature_status(String::new());
            self.set_signature_signer(String::new());
            self.set_signature_issuer(String::new());
            self.set_signature_detail(String::new());
            self.set_acl_owner(String::new());
            self.set_acl_group(String::new());
            self.set_acl_entries_json(String::new());
            self.set_acl_inheritance(false);
            self.set_acl_editable(false);
        }

        fn reset_filesystem(&mut self) {
            self.set_fs_available(false);
            self.set_fs_mount_point(String::new());
            self.set_fs_type(String::new());
            self.set_fs_source(String::new());
            self.set_fs_read_only(false);
            self.set_fs_subvolume(String::new());
            self.set_fs_total_bytes(0.0);
            self.set_fs_available_bytes(0.0);
            self.set_fs_files_total(0.0);
            self.set_fs_files_free(0.0);
            self.set_fs_has_inodes(false);
            self.set_fs_reflink(String::new());
            self.set_fs_snapshots_json(String::new());
            self.set_fs_in_snapshot(false);
            self.set_fs_snapper_config(String::new());
            self.set_snapshot_busy(false);
            self.set_snapshot_error(String::new());
            self.set_snapshot_notice(String::new());
        }

        fn apply_filesystem(
            &mut self,
            generation: u64,
            result: Option<dae_core::fs::mount_info::FsInfo>,
        ) {
            if self.generation != generation {
                return;
            }
            let Some(info) = result else {
                return;
            };
            self.set_fs_available(true);
            self.set_fs_mount_point(info.mount_point.to_string_lossy().into_owned());
            self.set_fs_type(info.file_system);
            self.set_fs_source(info.source);
            self.set_fs_read_only(info.read_only);
            self.set_fs_subvolume(info.subvolume.unwrap_or_default());
            if let Some(space) = info.space {
                self.set_fs_total_bytes(space.total_bytes as f64);
                self.set_fs_available_bytes(space.available_bytes as f64);
                self.set_fs_files_total(space.files_total.unwrap_or_default() as f64);
                self.set_fs_files_free(space.files_free.unwrap_or_default() as f64);
                self.set_fs_has_inodes(space.files_total.is_some());
            }
            self.set_fs_reflink(info.reflink.as_str().to_owned());
            self.set_fs_in_snapshot(info.in_snapshot);
            self.set_fs_snapper_config(info.snapper_config.unwrap_or_default());
            // JSON last, like the ACL entries: the tab's snapshot rows are
            // built from it, so every scalar above must already be final.
            let json =
                serde_json::to_string(&info.snapshots).unwrap_or_else(|_| "[]".to_owned());
            self.set_fs_snapshots_json(json);
        }

        fn apply_security(
            &mut self,
            generation: u64,
            result: Option<(
                Result<security::FileSignature, dae_core::error::FileSystemError>,
                Result<security::FileAcl, dae_core::error::FileSystemError>,
            )>,
        ) {
            if self.generation != generation {
                return;
            }
            let Some((signature, acl)) = result else {
                return;
            };

            if let Ok(signature) = signature {
                self.set_signature_status(signature.status.to_owned());
                self.set_signature_signer(signature.signer.as_deref().unwrap_or("").to_owned());
                self.set_signature_issuer(signature.issuer.as_deref().unwrap_or("").to_owned());
                self.set_signature_detail(signature.detail.as_deref().unwrap_or("").to_owned());
            }

            if let Ok(acl) = acl {
                self.apply_acl(acl);
            }
        }

        /// Publishes one ACL snapshot. The JSON goes last so the dialog's
        /// `onAclEntriesJsonChanged` handler sees the final inheritance and
        /// editable flags when it re-syncs its draft.
        fn apply_acl(&mut self, acl: security::FileAcl) {
            self.set_acl_owner(acl.owner.as_deref().unwrap_or("").to_owned());
            self.set_acl_group(acl.group.as_deref().unwrap_or("").to_owned());
            self.set_acl_inheritance(acl.inheritance);
            self.set_acl_editable(acl.editable);
            let json = serde_json::to_string(&acl.entries).unwrap_or_else(|_| "[]".to_owned());
            self.set_acl_entries_json(json.to_owned());
        }

        #[qslot]

        fn save_acl(&mut self, entries_json: String, inheritance: bool) {
            if self.loading || self.saving {
                return;
            }
            let path = self.path.to_string();
            if path.is_empty() {
                return;
            }

            let entries: Vec<security::AclEntrySpec> =
                match serde_json::from_str(&entries_json) {
                    Ok(entries) => entries,
                    Err(error) => {
                        let message = friendly_error(&format!("Invalid ACL entries: {error}"));
                        self.set_save_error(message.clone());
                        self.save_failed(String::from(message.as_str()));
                        return;
                    }
                };
            let changes = security::AclChanges { entries, inheritance };

            self.set_saving(true);
            self.set_save_error(String::new());

            let generation = self.generation;
            let thread = self.get_thread_handle();
            runtime::spawn(async move {
                let write_path = path.clone();
                let result = tokio::task::spawn_blocking(move || security::set_acl(&write_path, &changes))
                    .await
                    .unwrap_or_else(|_| {
                        Err(dae_core::error::FileSystemError::Internal(
                            "The ACL write was interrupted".into(),
                        ))
                    });
                // Re-read on success: the platform normalizes what it stored (the
                // propagated inherited ACEs, the recomputed POSIX mask), and the
                // dialog should show what is there, not what was asked for.
                let refreshed = if result.is_ok() {
                    tokio::task::spawn_blocking(move || security::acl(&path))
                        .await
                        .ok()
                        .and_then(|result| result.ok())
                } else {
                    None
                };
                thread.invoke_mut(move |controller| {
                    controller
                        .apply_acl_save(generation, result, refreshed)
                });
            });
        }

        fn apply_acl_save(
            &mut self,
            generation: u64,
            result: Result<(), dae_core::error::FileSystemError>,
            refreshed: Option<security::FileAcl>,
        ) {
            if self.generation != generation {
                return;
            }
            self.set_saving(false);
            match result {
                Ok(()) => {
                    if let Some(acl) = refreshed {
                        self.apply_acl(acl);
                    }
                    self.saved();
                }
                Err(error) => {
                    let message = friendly_error(&error.to_string());
                    self.set_save_error(message.clone());
                    self.save_failed(String::from(message.as_str()));
                }
            }
        }

        /// Create a read-only Snapper snapshot of this path's mount. The
        /// description is optional; core validation trims and bounds it.
        #[qslot]
        fn create_snapshot(&mut self, description: String) {
            self.run_snapshot_op("create", 0, description);
        }

        #[qslot]
        fn delete_snapshot(&mut self, number: f64) {
            if let Some(number) = snapshot_number(number) {
                self.run_snapshot_op("delete", number, String::new());
            }
        }

        /// Restore `number` as the default snapshot (next-boot semantics,
        /// see `mount_info::rollback_snapshot`).
        #[qslot]
        fn rollback_snapshot(&mut self, number: f64) {
            if let Some(number) = snapshot_number(number) {
                self.run_snapshot_op("rollback", number, String::new());
            }
        }

        fn run_snapshot_op(&mut self, kind: &'static str, number: u64, description: String) {
            if self.snapshot_busy {
                return;
            }
            let path = self.path.to_string();
            if path.is_empty() {
                return;
            }
            self.set_snapshot_busy(true);
            self.set_snapshot_error(String::new());
            self.set_snapshot_notice(String::new());
            let generation = self.generation;
            let thread = self.get_thread_handle();
            runtime::spawn(async move {
                let write_path = path.clone();
                let result = tokio::task::spawn_blocking(move || {
                    let path = std::path::Path::new(&write_path);
                    match kind {
                        "create" => {
                            dae_core::fs::mount_info::create_snapshot(path, &description)
                        }
                        "delete" => {
                            dae_core::fs::mount_info::delete_snapshot(path, number).map(|()| 0)
                        }
                        _ => dae_core::fs::mount_info::rollback_snapshot(path, number),
                    }
                })
                .await
                .unwrap_or_else(|_| {
                    Err(dae_core::error::FileSystemError::Internal(
                        "The snapshot operation was interrupted".into(),
                    ))
                });
                thread.invoke_mut(move |controller| {
                    controller.apply_snapshot_result(generation, kind, number, result)
                });
            });
        }

        fn apply_snapshot_result(
            &mut self,
            generation: u64,
            kind: &str,
            number: u64,
            result: Result<u64, dae_core::error::FileSystemError>,
        ) {
            if self.generation != generation {
                return;
            }
            self.set_snapshot_busy(false);
            match result {
                Ok(new_number) => {
                    let notice = match kind {
                        "create" => format!("Snapshot #{new_number} created."),
                        "delete" => format!("Snapshot #{number} deleted."),
                        _ => format!(
                            "Snapshot #{number} restored as the default; it takes effect after reboot (new writable snapshot #{new_number})."
                        ),
                    };
                    self.set_snapshot_notice(notice);
                    // Re-read the mount facts so the rows match what Snapper
                    // actually did, on this same generation.
                    let info = dae_core::fs::mount_info::for_path(std::path::Path::new(
                        &self.path.to_string(),
                    ));
                    self.apply_filesystem(generation, info);
                }
                Err(error) => {
                    let message = friendly_error(&error.to_string());
                    self.set_snapshot_error(message.to_owned());
                }
            }
        }

        #[qslot]

        fn start_hashing(&mut self) {
            if self.is_directory || self.remote || self.hashing {
                return;
            }
            let path = self.path.to_string();
            if path.is_empty() {
                return;
            }

            self.reset_hash();
            self.set_hashing(true);
            let operation = self.next_operation_id("hash");
            self.hash_operation = operation.clone();

            let host = Arc::new(PropertiesHost {
                thread: self.get_thread_handle(),
            }) as Arc<dyn Host>;
            match hashing::start_file_hash_calculation(operation.clone(), path, host) {
                Ok(()) => {}
                Err(error) => {
                    self.hash_operation.clear();
                    self.set_hashing(false);
                    let message = friendly_error(&error.to_string());
                    self.set_hash_error(message.to_owned());
                    self.set_hash_done(true);
                }
            }
        }

        #[qslot]

        fn cancel_hashing(&mut self) {
            let operation = std::mem::take(&mut self.hash_operation);
            if operation.is_empty() {
                return;
            }
            hashing::cancel_file_hash_calculation(operation);
            self.set_hashing(false);
        }

        pub(super) fn apply_event(&mut self, event: Event) {
            match event {
                Event::DirectorySizeProgress {
                    operation_id,
                    size,
                    allocated_size,
                    completed,
                    ..
                } => {
                    if operation_id.is_empty() || operation_id != self.size_operation {
                        return;
                    }
                    self.set_size_scan_bytes(size as f64);
                    self.set_size_scan_text(format::size(size).to_owned());
                    if let Some(allocated) = allocated_size {
                        self.set_size_scan_allocated_bytes(allocated as f64);
                        self.set_size_scan_allocated_text(format::size(allocated).to_owned());
                    }
                    if completed {
                        self.size_operation.clear();
                        self.set_size_scanning(false);
                        self.set_size_scan_done(true);
                    }
                }
                Event::FileHashProgress {
                    operation_id,
                    bytes_read,
                    total_bytes,
                    completed,
                    digests,
                    error,
                    ..
                } => {
                    if operation_id.is_empty() || operation_id != self.hash_operation {
                        return;
                    }
                    let fraction = if total_bytes == 0 {
                        0.0
                    } else {
                        (bytes_read as f64 / total_bytes as f64).clamp(0.0, 1.0)
                    };
                    self.set_hash_progress(fraction);
                    if completed {
                        self.hash_operation.clear();
                        self.set_hashing(false);
                        self.set_hash_done(true);
                        if let Some(digests) = digests {
                            self.set_hash_md5(digests.md5.to_owned());
                            self.set_hash_sha1(digests.sha1.to_owned());
                            self.set_hash_sha256(digests.sha256.to_owned());
                        }
                        if let Some(error) = error {
                            let message = friendly_error(&error);
                            self.set_hash_error(message.to_owned());
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

pub use properties_impl::PropertiesController;

impl QmlElement for PropertiesController {
    const URI: &str = "dae";
    const ELEMENT_NAME: &str = "PropertiesController";
    const MINOR_VERSION: u8 = 0;
    const MAJOR_VERSION: u8 = 1;
    const IS_SINGLETON: bool = false;
}

struct PropertiesHost {
    thread: QThreadHandle<PropertiesController>,
}

impl Host for PropertiesHost {
    fn emit(&self, event: Event) {
        let _ = self
            .thread
            .invoke_mut(move |controller| controller.apply_event(event));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_parent_keeps_the_separator_style_of_the_path() {
        assert_eq!(parent_of("C:\\Users\\me\\file.txt"), "C:\\Users\\me");
        assert_eq!(parent_of("/home/me/file.txt"), "/home/me");
        assert_eq!(parent_of("file.txt"), "file.txt");
    }

    #[test]
    fn snapshot_numbers_accept_only_positive_integers() {
        assert_eq!(snapshot_number(3.0), Some(3));
        assert_eq!(snapshot_number(0.0), None, "0 is the running system");
        assert_eq!(snapshot_number(-1.0), None);
        assert_eq!(snapshot_number(2.5), None);
        assert_eq!(snapshot_number(f64::NAN), None);
        assert_eq!(snapshot_number(f64::INFINITY), None);
    }
}
