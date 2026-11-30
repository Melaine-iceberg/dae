//! The system clipboard's file list on Linux.
//!
//! `dae-core::fs::clipboard` owns the Windows `CF_HDROP`/`Preferred DropEffect`
//! implementation, but a freedesktop clipboard is owned by the process's event
//! loop: X11 hands the selection back through the same connection that wrote
//! it, and Wayland's `wl_data_device` is per seat. The Qt shell already has
//! that loop and a `QClipboard`, so this bridge writes the formats the desktop
//! file managers exchange and reads the same four back.

/// One file list read from the clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemFileClipboard {
    pub paths: Vec<String>,
    /// True when the source asked for a move (`cut`), not a copy.
    pub cut: bool,
}

#[cxx::bridge]
mod ffi {
    /// Mirrors `SystemFileClipboard`. `paths` are local filesystem paths.
    struct FileClipboard {
        paths: Vec<String>,
        cut: bool,
    }

    unsafe extern "C++" {
        include!("file_clipboard.h");

        #[namespace = "dae_qt"]
        #[rust_name = "read_file_clipboard"]
        fn dae_qt_read_file_clipboard_rs() -> FileClipboard;

        #[namespace = "dae_qt"]
        #[rust_name = "write_file_clipboard"]
        fn dae_qt_write_file_clipboard_rs(paths: &[String], cut: bool);

        /// A counter bumped by `QClipboard::dataChanged` and by our own writes.
        #[namespace = "dae_qt"]
        #[rust_name = "clipboard_sequence"]
        fn dae_qt_clipboard_sequence_rs() -> u32;
    }
}

/// Reads the clipboard's file list on the GUI thread.
pub fn read() -> Option<SystemFileClipboard> {
    let files = ffi::read_file_clipboard();
    if files.paths.is_empty() {
        return None;
    }
    Some(SystemFileClipboard {
        paths: files.paths,
        cut: files.cut,
    })
}

/// Publishes `paths` as a copy (`cut = false`) or move list. Must run on the
/// GUI thread: X11 and Wayland both require the clipboard's owner connection.
pub fn write(paths: &[String], cut: bool) {
    ffi::write_file_clipboard(paths, cut);
}

/// The sequence number after the most recent clipboard change.
pub fn sequence() -> u32 {
    ffi::clipboard_sequence()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_list_is_just_paths_and_the_cut_effect() {
        let files = SystemFileClipboard {
            paths: vec!["/tmp/a.txt".to_owned()],
            cut: true,
        };
        assert_eq!(files.paths, ["/tmp/a.txt"]);
        assert!(files.cut);
    }
}
