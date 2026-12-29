//! File system domain logic, shared by both shells.
//!
//! The layout mirrors the old `src-tauri/src/file_system/` tree so that each
//! `git mv` in the migration stays reviewable. Modules keep their names.
//!
//! `error` and `types` are re-exported from the crate root: they were the first
//! things to move, and the module-relative spelling (`super::types::…`) that the
//! rest of the tree already uses keeps working.
//!
//! `entry_codec` is a deliberate half-way house: [`entry_codec::ListingRow`],
//! `into_entry` and `base_of` are the enumerator's row model and stay here,
//! while the packet writer (`pack_with_header_flags`, `HEADER_FLAG_FINAL`) only
//! serves the Tauri webview. When the Qt shell lands, the packing half and the
//! shell's `listing_packets` channel target go away together.

pub use crate::{error, types};

pub mod actions;
pub mod archive;
pub mod attributes;
pub mod archive_view;
pub mod atomic;
pub mod bulk_rename;
pub mod checksums;
pub mod clipboard;
pub mod cloud;
pub mod compare;
pub mod connections;
pub mod context_actions;
pub mod diff;
pub mod directory_size;
pub mod discovery;
pub mod document;
pub mod drives;
pub mod duplicates;
pub mod elevated;
pub mod entry_codec;
pub mod file_index;
pub mod flatten;
pub mod font_meta;
pub mod frecency;
pub mod ftp;
pub mod git;
pub mod hashing;
pub mod icons;
pub mod image_tools;
pub mod jobs;
pub mod known_hosts;
pub mod listing;
pub mod local;
#[cfg(target_os = "macos")]
pub mod macos_trash;
pub mod media_meta;
pub mod mount_info;
#[cfg(target_os = "linux")]
pub(crate) mod mounts;
pub mod occupancy;
pub mod office;
pub mod open_with;
pub mod prefetch;
pub mod preview;
pub mod progress;
pub mod rclone;
pub mod recents;
pub mod s3;
pub mod search;
pub mod search_index;
pub mod search_query;
#[cfg(target_os = "linux")]
pub(crate) mod search_roots;
pub mod security;
pub mod service;
pub mod sftp;
pub mod shelf;
pub mod shell_commands;
pub mod shortcuts;
pub mod sidebar;
pub mod smb;
pub mod space_analyzer;
pub mod split_combine;
pub mod structured_preview;
pub mod tags;
pub mod templates;
#[cfg(test)]
pub(crate) mod test_support;
pub mod thumbnails;
pub mod transfer;
pub mod transfer_control;
pub mod trash_view;
#[cfg(target_os = "linux")]
pub mod udisks;
pub mod undo;
pub mod url;
pub mod vfs;
pub mod watch;
pub mod webdav;
pub mod workspaces;
#[cfg(windows)]
pub mod windows_image;
