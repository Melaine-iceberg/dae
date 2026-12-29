use super::*;
use std::collections::HashMap;
use dae_core::fs::archive::ArchiveFormat;
use dae_core::fs::clipboard::{ClipboardEffect, SystemClipboardFiles};
use dae_core::fs::connections::Protocol;
use dae_core::fs::jobs::TransferRequest;
use dae_core::fs::types::{ConflictAction, EntryKind};
use super::clipboard::{ClipboardContents, clipboard_contents, write_clipboard_payload_file};
use super::connections::connection_input;

#[test]
fn typed_paths_expand_home_and_environment_shorthands() {
    use crate::workspace::Workspace;

    // The name is unique to this test; nothing else reads it while
    // tests run in parallel.
    unsafe { std::env::set_var("DAE_QT_TEST_VAR", "K:/expanded") };
    assert_eq!(
        Workspace::expand_shorthand("%DAE_QT_TEST_VAR%\\sub"),
        "K:/expanded\\sub"
    );
    assert_eq!(
        Workspace::expand_shorthand("start $DAE_QT_TEST_VAR"),
        "start K:/expanded"
    );
    assert_eq!(
        Workspace::expand_shorthand("${DAE_QT_TEST_VAR}/x"),
        "K:/expanded/x"
    );
    // Unresolvable shorthands stay exactly as typed.
    assert_eq!(
        Workspace::expand_shorthand("%DAE_QT_MISSING%"),
        "%DAE_QT_MISSING%"
    );
    assert_eq!(Workspace::expand_shorthand("$DAE_QT_MISSING"), "$DAE_QT_MISSING");
    assert_eq!(Workspace::expand_shorthand("50% done"), "50% done");
    assert_eq!(Workspace::expand_shorthand("~notes"), "~notes");
    // `~` alone or before a separator is the home.
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .expect("a test machine has a home");
    let home = home.to_string_lossy().into_owned();
    assert_eq!(Workspace::expand_shorthand("~"), home);
    assert_eq!(Workspace::expand_shorthand("~\\sub"), format!("{home}\\sub"));
}

/// The readout is scanned, not read: one decimal above a megabyte, none
/// below, and never a unit the number does not need.
#[test]
fn a_transfer_rate_prints_in_the_unit_that_scans_best() {
    assert_eq!(format_speed(0.0), "0 B/s");
    assert_eq!(format_speed(940.0), "940 B/s");
    assert_eq!(format_speed(812.0 * 1024.0), "812 KB/s");
    assert_eq!(format_speed(12.44 * 1024.0 * 1024.0), "12.4 MB/s");
    assert_eq!(format_speed(1.5 * 1024.0 * 1024.0 * 1024.0), "1.5 GB/s");
    // A negative sample can only come from a clock that moved backwards;
    // it must not print "-0 B/s".
    assert_eq!(format_speed(-12.0), "0 B/s");
}

/// TeraCopy's other readout: the estimate rides the smoothed rate, so it
/// answers only once two progress events have been seen, and it never
/// divides by a job that has not started.
#[test]
fn an_eta_answers_only_from_two_samples() {
    assert_eq!(transfer_eta(10, 100, 0.0), None, "no rate yet");
    assert_eq!(transfer_eta(100, 100, 2.0), None, "nothing left");
    assert_eq!(transfer_eta(10, 0, 2.0), None, "no total learned");
    // 90 bytes left at 3 B/s is half a minute away.
    assert_eq!(transfer_eta(10, 100, 3.0), Some(30.0));
}

#[test]
fn an_eta_prints_as_a_clock() {
    assert_eq!(format_eta(42.4), "0:42");
    assert_eq!(format_eta(727.0), "12:07");
    assert_eq!(format_eta(3762.0), "1:02:42");
    // A clock that moved backwards, or a rate that went negative, prints
    // nothing rather than a negative time.
    assert_eq!(format_eta(f64::NAN), "");
    assert_eq!(format_eta(-1.0), "");
    // Past a hundred hours the estimate is noise; it saturates the
    // clock rather than growing without bound.
    assert_eq!(format_eta(400_000.0), "99:59:59");
}

/// A transfer conflict for `path`, with both sides looking like plain
/// files: the decision rules do not read the metadata.
#[test]
fn paste_prefers_files_another_app_copied() {
    let external = SystemClipboardFiles {
        paths: vec!["C:/x".to_string()],
        effect: ClipboardEffect::Move,
    };
    match clipboard_contents(
        Some(external),
        &["C:/own".to_string()],
        &["C:/own".to_string()],
        "copy",
        false,
    ) {
        ClipboardContents::Files { paths, effect } => {
            assert_eq!(paths, vec!["C:/x".to_string()]);
            assert_eq!(effect, ClipboardEffect::Move);
        }
        ClipboardContents::Empty => panic!("expected the system files"),
    }
}

#[test]
fn paste_keeps_the_mirror_when_the_system_list_is_ours() {
    let own = vec!["C:/local".to_string()];
    let mirror = vec!["C:/local".to_string(), "smb://host/share/file".to_string()];
    let system = SystemClipboardFiles {
        paths: own.clone(),
        effect: ClipboardEffect::Copy,
    };
    match clipboard_contents(Some(system), &own, &mirror, "copy", false) {
        ClipboardContents::Files { paths, effect } => {
            assert_eq!(paths, mirror);
            assert_eq!(effect, ClipboardEffect::Copy);
        }
        ClipboardContents::Empty => panic!("expected the mirrored list"),
    }
}

#[test]
fn paste_without_any_clipboard_is_empty() {
    assert!(matches!(
        clipboard_contents(None, &[], &[], "", true),
        ClipboardContents::Empty
    ));
}

#[test]
fn an_unchanged_system_list_does_not_override_a_newer_internal_copy() {
    // Copying remote files cannot reach the system clipboard, so it still
    // holds whatever was there before even though the user copied since.
    let stale = SystemClipboardFiles {
        paths: vec!["C:/older".to_string()],
        effect: ClipboardEffect::Copy,
    };
    match clipboard_contents(
        Some(stale),
        &[],
        &["smb://host/share/file".to_string()],
        "copy",
        true,
    ) {
        ClipboardContents::Files { paths, .. } => {
            assert_eq!(paths, vec!["smb://host/share/file".to_string()]);
        }
        ClipboardContents::Empty => panic!("expected the internal list"),
    }
}

#[test]
fn write_clipboard_payload_writes_image_and_avoids_name_collisions() {
    let dir = std::env::temp_dir().join(format!(
        "dae-clipboard-paste-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let first = write_clipboard_payload_file(&dir, 1, "20261207-120000", b"png-1")
        .expect("write png 1");
    assert!(first.ends_with("clipboard-20261207-120000.png"));
    assert_eq!(std::fs::read(&first).expect("read png 1"), b"png-1");

    let second = write_clipboard_payload_file(&dir, 1, "20261207-120000", b"png-2")
        .expect("write png 2");
    assert!(second.ends_with("clipboard-20261207-120000-1.png"));
    assert_eq!(std::fs::read(&second).expect("read png 2"), b"png-2");

    let text = write_clipboard_payload_file(&dir, 2, "20261207-120000", b"hello")
        .expect("write txt");
    assert!(text.ends_with("clipboard-20261207-120000.txt"));
    assert_eq!(std::fs::read(&text).expect("read txt"), b"hello");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_queued_transfer_names_its_operation_and_target() {
    let copy = TransferRequest {
        sources: vec!["C:/a".into(), "C:/b".into()],
        destination: "C:/dst".into(),
        cut: false,
        resume: false,
        spends_clipboard: false,
    };
    assert_eq!(transfer_label(&copy), "Copy 2 items → dst");
    let cut = TransferRequest {
        sources: vec!["C:/a".into()],
        cut: true,
        ..copy
    };
    assert_eq!(transfer_label(&cut), "Move 1 item → dst");
}

#[test]
fn the_dialog_actions_are_the_three_the_core_understands() {
    assert_eq!(conflict_action("replace"), Some(ConflictAction::Replace));
    assert_eq!(conflict_action("skip"), Some(ConflictAction::Skip));
    assert_eq!(conflict_action("keepBoth"), Some(ConflictAction::KeepBoth));
    assert_eq!(
        conflict_action("replaceIfNewer"),
        Some(ConflictAction::ReplaceIfNewer)
    );
    assert_eq!(
        conflict_action("replaceIfDifferentSize"),
        Some(ConflictAction::ReplaceIfDifferentSize)
    );
    // A string the dialog cannot produce must not quietly become a policy:
    // a typo that turned into `replace` would delete the user's file.
    assert_eq!(conflict_action(""), None);
    assert_eq!(conflict_action("keep_both"), None);
}

#[test]
fn the_conflict_card_names_the_kind_the_listing_would() {
    assert_eq!(kind_label(EntryKind::Directory, "docs"), "Folder");
    assert_eq!(kind_label(EntryKind::File, "notes.txt"), "TXT");
    assert_eq!(kind_label(EntryKind::File, "README"), "File");
}

#[test]
fn a_conflict_card_carries_both_caption_lines() {
    let detail = conflict_detail(
        EntryKind::File,
        "a.bin",
        Some(2048),
        Some(1_792_886_400_000),
    );
    let modified = crate::format::timestamp(1_792_886_400_000);
    assert_eq!(detail, format!("BIN · 2.0 KiB\nModified {modified}"));

    // A folder has no size and a remote entry may have no timestamp; both
    // read as an em dash rather than as a zero.
    let detail = conflict_detail(EntryKind::Directory, "docs", None, None);
    assert_eq!(detail, "Folder · —\nModified —");
}

#[test]
fn qml_archive_ids_map_to_core_formats() {
    assert_eq!(archive_format("zip"), Some(ArchiveFormat::Zip));
    assert_eq!(archive_format("tar"), Some(ArchiveFormat::Tar));
    assert_eq!(archive_format("tar.gz"), Some(ArchiveFormat::TarGz));
    assert_eq!(archive_format("tar.zst"), Some(ArchiveFormat::TarZst));
    assert_eq!(archive_format("zst"), Some(ArchiveFormat::Zst));
    assert_eq!(archive_format("tar.xz"), Some(ArchiveFormat::TarXz));
    assert_eq!(archive_format("tar.bz2"), Some(ArchiveFormat::TarBz2));
    assert_eq!(archive_format("7z"), Some(ArchiveFormat::SevenZip));
    assert_eq!(archive_format("rar"), None);
}

#[test]
fn connection_fields_are_trimmed_and_blank_extras_dropped() {
    let input = connection_input(
        "SMB",
        "  nas.local ",
        "",
        " alice ",
        "",
        true,
        "",
        "",
        "",
        true,
        true,
        "",
        false,
    )
    .expect("valid connection input");

    assert_eq!(input.protocol, Protocol::Smb);
    assert_eq!(input.host, "nas.local");
    assert_eq!(input.port, None);
    assert_eq!(input.username.as_deref(), Some("alice"));
    assert_eq!(input.password, None);
    assert!(input.remember_password);

    let sftp = connection_input(
        "sftp",
        "nas.local",
        "2222",
        "",
        "secret",
        false,
        " ~/.ssh/id_ed25519 ",
        "",
        "",
        true,
        true,
        "sftp://old:22",
        true,
    )
    .expect("valid sftp input");
    assert_eq!(sftp.protocol, Protocol::Sftp);
    assert_eq!(sftp.port, Some(2222));
    assert_eq!(sftp.password.as_deref(), Some("secret"));
    assert_eq!(sftp.identity_file.as_deref(), Some("~/.ssh/id_ed25519"));
    assert_eq!(sftp.previous_id.as_deref(), Some("sftp://old:22"));
    assert!(sftp.keep_existing_password);

    let ftps = connection_input(
        "FTPS",
        "ftp.local",
        "2121",
        " alice ",
        "secret",
        false,
        "",
        "",
        "",
        true,
        true,
        "",
        false,
    )
    .expect("valid FTPS input");
    assert_eq!(ftps.protocol, Protocol::Ftps);
    assert_eq!(ftps.host, "ftp.local");
    assert_eq!(ftps.port, Some(2121));
    assert_eq!(ftps.username.as_deref(), Some("alice"));
    assert_eq!(ftps.password.as_deref(), Some("secret"));

    let s3 = connection_input(
        "s3",
        "minio.local",
        "9000",
        "minioadmin",
        "secret",
        true,
        "",
        "us-east-1",
        " /media/ ",
        false,
        true,
        "",
        false,
    )
    .expect("valid S3 input");
    assert_eq!(s3.protocol, Protocol::S3);
    assert_eq!(s3.region.as_deref(), Some("us-east-1"));
    assert_eq!(s3.bucket.as_deref(), Some("media"));
    assert_eq!(s3.use_tls, Some(false));
    assert_eq!(s3.path_style, Some(true));
}
#[test]
fn connection_validation_reports_the_offending_field() {
    let missing_host = connection_input(
        "smb",
        "   ",
        "",
        "",
        "",
        false,
        "",
        "",
        "",
        true,
        true,
        "",
        false,
    )
    .expect_err("host is required");
    assert_eq!(missing_host, "Enter a server address");

    let bad_port = connection_input(
        "smb",
        "nas.local",
        "70000",
        "",
        "",
        false,
        "",
        "",
        "",
        true,
        true,
        "",
        false,
    )
    .expect_err("port is out of range");
    assert_eq!(bad_port, "Port must be between 1 and 65535");

    let unknown = connection_input(
        "gopher",
        "bucket",
        "",
        "",
        "",
        false,
        "",
        "",
        "",
        true,
        true,
        "",
        false,
    )
    .expect_err("unknown protocol");
    assert!(unknown.starts_with("Unsupported connection protocol"));
}

#[test]
fn shortcut_json_is_sorted_and_keeps_empty_bindings() {
    let mut shortcuts = HashMap::new();
    shortcuts.insert("explorer.copy".to_string(), String::new());
    shortcuts.insert("app.openSettings".to_string(), "Mod+,".to_string());
    shortcuts.insert("a.key".to_string(), "Mod+\"x".to_string());

    // Sorted so the QML text is stable, escaped so a recorded key cannot
    // break the JSON, and empty is kept rather than treated as missing.
    assert_eq!(
        shortcuts_json(&shortcuts),
        r#"{"a.key":"Mod+\"x","app.openSettings":"Mod+,","explorer.copy":""}"#
    );
}

#[test]
fn the_default_shortcut_document_round_trips_through_the_qml_json() {
    let defaults = dae_core::settings::default_shortcuts();
    let json = shortcuts_json(&defaults);
    assert!(json.starts_with('{') && json.ends_with('}'));
    for id in defaults.keys() {
        assert!(
            json.contains(&format!("\"{id}\":")),
            "missing {id} in {json}"
        );
    }
    assert!(json.contains("\"app.pathJump\":\"Mod+L\""));
}

#[test]
fn summarize_transfers_deduplicates_targets_and_totals_running_rows() {
    let request = |dest: &str| TransferRequest {
        sources: vec!["src".to_owned()],
        destination: dest.to_owned(),
        cut: false,
        resume: false,
        spends_clipboard: false,
    };

    let mut running_a = TransferRow::new(1, request("D:\\DestA"));
    running_a.running = true;
    running_a.done = 250;
    running_a.total = 1000;
    running_a.speed_bps = 500.0;

    let mut running_dup_paused = TransferRow::new(2, request("D:\\DestA"));
    running_dup_paused.running = true;
    running_dup_paused.paused = true;
    running_dup_paused.done = 100;
    running_dup_paused.total = 500;

    let mut checking_empty = TransferRow::new(3, request(""));
    checking_empty.done = 999;
    checking_empty.total = 999;

    let pending_b = TransferRow::new(4, request("D:\\DestB"));

    let summary = summarize_transfers(&[running_a, running_dup_paused, checking_empty, pending_b]);
    assert_eq!(summary.targets, vec!["D:\\DestA", "D:\\DestB"]);
    assert_eq!(summary.count, 4);
    assert_eq!(summary.running_count, 2);
    assert_eq!(summary.paused_count, 1);
    assert_eq!(summary.done_bytes, 350.0);
    assert_eq!(summary.total_bytes, 1500.0);
    assert_eq!(summary.combined_bps, 500.0);
}

#[test]
fn in_use_payload_extracts_clean_detail_and_holders_json() {
    let msg = "Permission denied: Access is denied (os error 32) (held by: PowerShell (8812), Visual Studio Code (1024))";
    let (detail, json) = in_use_payload(msg).expect("should detect held-by annotation");
    assert_eq!(detail, "Permission denied: Access is denied (os error 32)");
    let parsed: Vec<serde_json::Value> =
        serde_json::from_str(&json).expect("valid holders json");
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0]["pid"], 8812);
    assert_eq!(parsed[0]["name"], "PowerShell");
    assert_eq!(parsed[1]["pid"], 1024);
    assert_eq!(parsed[1]["name"], "Visual Studio Code");

    assert!(in_use_payload("Permission denied: Access is denied").is_none());
}

#[test]
fn retry_support_covers_all_folder_operations_and_skips_gone_entries() {
    for kind in [
        "copy",
        "move",
        "extract",
        "trash",
        "delete",
        "rename",
        "duplicate",
        "compress",
    ] {
        assert!(operation_retryable(kind, "{}"), "{kind} should be retryable");
        assert!(!operation_retryable(kind, ""), "{kind} without payload must not retry");
    }
    assert!(!operation_retryable("undo", "{}"));

    let root = std::env::temp_dir().join(format!("dae-qt-retry-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create test temp dir");
    let existing = root.join("still-here.txt");
    let gone = root.join("already-deleted.txt");
    std::fs::write(&existing, b"x").expect("write existing file");

    let filtered = existing_retry_paths(&[
        existing.to_string_lossy().into_owned(),
        gone.to_string_lossy().into_owned(),
    ]);
    assert_eq!(filtered, vec![existing.to_string_lossy().into_owned()]);
    assert_eq!(in_use_target_summary(&[existing.to_string_lossy().into_owned()]), "still-here.txt");
    assert_eq!(in_use_target_summary(&["C:\\Work".to_owned(), "C:\\Docs".to_owned()]), "Work (+1)");

    let _ = std::fs::remove_dir_all(&root);
}
