//! Windows file-attribute bits the enumeration already carries.
//!
//! `FindFirstFileExW` and `GetFileInformationByHandleEx` report the DOS
//! attribute mask in the same structure as the name and the timestamps, so a
//! directory listing can hand Cloud Files state, compression and the SYSTEM
//! bit to the UI without a second `CreateFileW` per row. Every other backend
//! leaves [`crate::types::DirectoryEntry::attributes`] at zero, which is also
//! the neutral answer for "the platform has no such bits".
//!
//! Only the bits the shell consumes are named here. The raw mask stays on the
//! row so a future feature does not need another field on the wire.

/// `FILE_ATTRIBUTE_SYSTEM`.
pub const SYSTEM: u32 = 0x0000_0004;
/// `FILE_ATTRIBUTE_SPARSE_FILE`.
pub const SPARSE_FILE: u32 = 0x0000_0200;
/// `FILE_ATTRIBUTE_COMPRESSED`.
pub const COMPRESSED: u32 = 0x0000_0800;
/// `FILE_ATTRIBUTE_OFFLINE`: the data is not local (an HSM or a dehydrated
/// Cloud Files placeholder).
pub const OFFLINE: u32 = 0x0000_1000;
/// `FILE_ATTRIBUTE_RECALL_ON_OPEN`: opening the file recalls it. Older Cloud
/// Files providers report this instead of `RECALL_ON_DATA_ACCESS`.
pub const RECALL_ON_OPEN: u32 = 0x0004_0000;
/// `FILE_ATTRIBUTE_PINNED`: the provider always keeps the file on this device.
pub const PINNED: u32 = 0x0008_0000;
/// `FILE_ATTRIBUTE_UNPINNED`: the provider may dehydrate the file to free
/// space. A fully local file can still carry this policy bit.
pub const UNPINNED: u32 = 0x0010_0000;
/// `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`: the data is a placeholder and the
/// provider hydrates it when something reads the contents.
pub const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

/// Whether reading this file's bytes may make the Cloud Files filter driver
/// download it. The thumbnail path must not hydrate: it asks the shell for an
/// already-cached image instead of opening the original.
pub fn is_cloud_placeholder(attributes: u32) -> bool {
    attributes & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

/// The Files On-Demand state as one token for the row badge, or `""` when the
/// file is an ordinary local file.
///
/// The policy bits (`PINNED`/`UNPINNED`) are answered before the hydration
/// bits because they are what the user chose for the file; a pinned file that
/// is still a placeholder is more usefully labelled "pinned" than "online".
pub fn cloud_state(attributes: u32) -> &'static str {
    if attributes & PINNED != 0 {
        "pinned"
    } else if attributes & UNPINNED != 0 {
        "unpinned"
    } else if attributes & (OFFLINE | RECALL_ON_OPEN) != 0 {
        "offline"
    } else if attributes & RECALL_ON_DATA_ACCESS != 0 {
        "online"
    } else {
        ""
    }
}

/// Whether this directory may draw a `desktop.ini` icon. Explorer only reads
/// the customisation for `SYSTEM` or `READONLY` directories; every other
/// folder draws the generic glyph.
pub fn has_custom_folder_icon(attributes: u32, read_only: bool) -> bool {
    read_only || attributes & SYSTEM != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_states_follow_the_policy_bits_before_the_hydration_bits() {
        assert_eq!(cloud_state(0), "");
        assert_eq!(cloud_state(PINNED | RECALL_ON_DATA_ACCESS), "pinned");
        assert_eq!(cloud_state(UNPINNED | OFFLINE), "unpinned");
        assert_eq!(cloud_state(OFFLINE), "offline");
        assert_eq!(cloud_state(RECALL_ON_OPEN), "offline");
        assert_eq!(cloud_state(RECALL_ON_DATA_ACCESS), "online");
    }

    #[test]
    fn placeholders_are_the_states_that_recall_data() {
        assert!(!is_cloud_placeholder(PINNED));
        assert!(is_cloud_placeholder(RECALL_ON_DATA_ACCESS));
        assert!(is_cloud_placeholder(OFFLINE));
        assert!(is_cloud_placeholder(RECALL_ON_OPEN));
    }

    #[test]
    fn only_system_or_read_only_folders_can_draw_a_custom_icon() {
        assert!(has_custom_folder_icon(SYSTEM, false));
        assert!(has_custom_folder_icon(0, true));
        assert!(!has_custom_folder_icon(0x10, false));
    }
}
