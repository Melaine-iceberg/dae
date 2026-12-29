use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::error::FileSystemError;
use crate::fs::vfs::CancellationToken;

use super::*;

static TEST_DIR_SEQ: AtomicU32 = AtomicU32::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "dae-ext-test-{label}-{}-{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct MockPreviewer {
    id: &'static str,
    priority: i32,
    ext: &'static str,
    output: &'static str,
}

impl PreviewExtension for MockPreviewer {
    fn id(&self) -> &str {
        self.id
    }

    fn name(&self) -> &str {
        self.id
    }

    fn priority(&self) -> i32 {
        self.priority
    }

    fn matches(&self, _path: &str, name: &str, _category: &str) -> bool {
        name.ends_with(self.ext)
    }

    fn render(
        &self,
        _req: &PreviewRequest,
        _cancel: &CancellationToken,
    ) -> Result<Option<PreviewOutput>, FileSystemError> {
        Ok(Some(PreviewOutput {
            format: PreviewOutputFormat::PlainText,
            title: None,
            content: self.output.to_owned(),
            truncated: false,
            provider_id: self.id.to_owned(),
            provider_name: self.id.to_owned(),
        }))
    }
}

#[test]
fn manifest_parses_clamps_and_rejects_bad_entries() {
    let dir = temp_dir("manifest");
    let valid_toml = r#"
apiVersion = 1
id = "sample-ext"
name = "Sample Ext"
version = "0.1.0"
description = "Demo"
enabled = true
platforms = ["windows", "linux", "macos", "solaris"]

[[previewers]]
id = "p1"
name = "Text View"
command = "sh"
args = ["-c", "echo hi"]
extensions = [".FOO", "bar", "foo"]
priority = 10
outputFormat = "markdown"
timeoutMs = 5
maxOutputBytes = 10

[[columns]]
id = "lines"
label = "Lines"
width = 999
align = "right"
command = "sh"
protocol = "batch_json"
timeoutMs = 99999
"#;

    let loaded = manifest::parse_manifest(valid_toml, &dir).expect("valid manifest");
    assert_eq!(loaded.manifest.id, "sample-ext");
    assert_eq!(loaded.manifest.platforms, vec!["windows", "linux", "macos"]);
    let p = &loaded.manifest.previewers[0];
    assert_eq!(p.extensions, vec!["foo", "bar"]);
    assert_eq!(p.timeout_ms, 100);
    assert_eq!(p.max_output_bytes, 4096);
    assert_eq!(p.output_format, PreviewOutputFormat::Markdown);
    let c = &loaded.manifest.columns[0];
    assert_eq!(c.width, 420);
    assert_eq!(c.align, ColumnAlign::Right);
    assert_eq!(c.timeout_ms, 15_000);
    assert_eq!(canonical_column_id("sample-ext", "lines"), "ext:sample-ext.lines");

    // Wrong API version.
    assert!(manifest::parse_manifest("apiVersion = 2\nid = \"a\"", &dir).is_err());
    // Invalid slug.
    assert!(manifest::parse_manifest("apiVersion = 1\nid = \"../bad\"", &dir).is_err());
    // Traversal in relative command path.
    let traversal = r#"
apiVersion = 1
id = "bad-cmd"
[[previewers]]
id = "p"
command = "../escape.sh"
"#;
    assert!(manifest::parse_manifest(traversal, &dir).is_err());

    // Discovery skips disabled and wrong-platform manifests.
    let ext_disabled = dir.join("disabled");
    fs::create_dir_all(&ext_disabled).unwrap();
    fs::write(
        ext_disabled.join("extension.toml"),
        "apiVersion = 1\nid = \"dis\"\nenabled = false\n",
    )
    .unwrap();
    let ext_wrong_os = dir.join("wrong-os");
    fs::create_dir_all(&ext_wrong_os).unwrap();
    let other_os = if cfg!(windows) { "linux" } else { "windows" };
    fs::write(
        ext_wrong_os.join("extension.toml"),
        format!("apiVersion = 1\nid = \"other\"\nplatforms = [\"{other_os}\"]\n"),
    )
    .unwrap();
    let ext_ok = dir.join("ok");
    fs::create_dir_all(&ext_ok).unwrap();
    fs::write(
        ext_ok.join("extension.toml"),
        "apiVersion = 1\nid = \"ok-ext\"\nname = \"OK\"\n",
    )
    .unwrap();

    let found = discover_manifests(&dir);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].manifest.id, "ok-ext");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn registry_orders_override_and_fallback_previewers_by_priority() {
    let reg = ExtensionRegistry::empty();
    reg.register_previewer(Arc::new(MockPreviewer {
        id: "override-low",
        priority: 5,
        ext: ".txt",
        output: "low-override",
    }));
    reg.register_previewer(Arc::new(MockPreviewer {
        id: "override-high",
        priority: 20,
        ext: ".txt",
        output: "high-override",
    }));
    reg.register_previewer(Arc::new(MockPreviewer {
        id: "fallback-neg",
        priority: -5,
        ext: ".txt",
        output: "neg-fallback",
    }));
    reg.register_previewer(Arc::new(MockPreviewer {
        id: "fallback-zero",
        priority: 0,
        ext: ".txt",
        output: "zero-fallback",
    }));

    let cancel = CancellationToken::new();
    let req = PreviewRequest {
        path: "/tmp/note.txt".to_owned(),
        name: "note.txt".to_owned(),
        category: "text".to_owned(),
        dark: true,
        width: 300,
        height: 200,
    };

    assert_eq!(
        reg.preview_override(&req, &cancel).unwrap().content,
        "high-override"
    );
    assert_eq!(
        reg.preview_fallback(&req, &cancel).unwrap().content,
        "zero-fallback"
    );

    let miss_req = PreviewRequest {
        name: "photo.png".to_owned(),
        ..req
    };
    assert!(reg.preview_override(&miss_req, &cancel).is_none());
    assert!(reg.preview_fallback(&miss_req, &cancel).is_none());
}

#[test]
fn html_sanitizer_strips_scripts_iframes_handlers_and_unsafe_uris() {
    let dirty = r#"<p onclick="evil()"><b>Hello</b><script>alert(1)</script><iframe src="https://x">bad</iframe><style>body{}</style><a href="javascript:alert(2)" title="ok">link</a><a href="https://example.com">safe</a><img src="data:text/html,<x>" onerror=boom() /></p>"#;
    let clean = sanitize_preview_html(dirty);
    assert!(clean.contains("<b>Hello</b>"));
    assert!(clean.contains("href=\"https://example.com\""));
    assert!(clean.contains("title=\"ok\""));
    assert!(!clean.contains("script"));
    assert!(!clean.contains("alert("));
    assert!(!clean.contains("iframe"));
    assert!(!clean.contains("style"));
    assert!(!clean.contains("onclick"));
    assert!(!clean.contains("onerror"));
    assert!(!clean.contains("javascript:"));
    assert!(!clean.contains("data:text/html"));
}

#[cfg(unix)]
#[test]
fn wlx_subprocess_handles_output_truncation_cancel_and_timeout() {
    let ok_spec = PreviewerSpec {
        id: "echo".to_owned(),
        name: "Echo".to_owned(),
        command: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), "printf '%s|%s|%s' \"$1\" \"$2\" \"$3\"".to_owned(), "_".to_owned(), "%n".to_owned(), "%t".to_owned(), "%w".to_owned()],
        extensions: vec!["demo".to_owned()],
        categories: Vec::new(),
        priority: 10,
        output_format: PreviewOutputFormat::PlainText,
        timeout_ms: 2_000,
        max_output_bytes: 4_096,
    };
    let req = PreviewRequest {
        path: "/tmp/file.demo".to_owned(),
        name: "file.demo".to_owned(),
        category: "file".to_owned(),
        dark: true,
        width: 320,
        height: 240,
    };
    let previewer = ExternalPreviewer::new("ext", ok_spec);
    let out = previewer
        .render(&req, &CancellationToken::new())
        .unwrap()
        .unwrap();
    assert_eq!(out.content, "file.demo|dark|320");
    assert!(!out.truncated);

    // Truncation.
    let trunc_spec = PreviewerSpec {
        id: "trunc".to_owned(),
        name: "Trunc".to_owned(),
        command: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), "head -c 5000 /dev/zero | tr '\\0' 'A'".to_owned()],
        max_output_bytes: 4_096,
        timeout_ms: 2_000,
        ..Default::default()
    };
    let trunc_out = ExternalPreviewer::new("ext", trunc_spec)
        .render(&req, &CancellationToken::new())
        .unwrap()
        .unwrap();
    assert!(trunc_out.truncated);
    assert_eq!(trunc_out.content.len(), 4_096);

    // Cancellation kills subprocess early.
    let cancel_spec = PreviewerSpec {
        id: "slow".to_owned(),
        name: "Slow".to_owned(),
        command: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), "exec sleep 5".to_owned()],
        timeout_ms: 5_000,
        ..Default::default()
    };
    let cancel = CancellationToken::new();
    let cancel_bg = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(80));
        cancel_bg.cancel();
    });
    let start = std::time::Instant::now();
    let cancelled = ExternalPreviewer::new("ext", cancel_spec)
        .render(&req, &cancel)
        .unwrap();
    assert!(cancelled.is_none());
    assert!(start.elapsed() < std::time::Duration::from_secs(2));

    // Timeout kills subprocess and returns error.
    let timeout_spec = PreviewerSpec {
        id: "timeout".to_owned(),
        name: "Timeout".to_owned(),
        command: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), "exec sleep 5".to_owned()],
        timeout_ms: 150,
        ..Default::default()
    };
    let err = ExternalPreviewer::new("ext", timeout_spec).render(&req, &CancellationToken::new());
    assert!(err.is_err());
}

#[cfg(unix)]
#[test]
fn wdx_subprocess_supports_batch_json_per_file_and_revision_cache() {
    let dir = temp_dir("wdx");
    let count_file = dir.join("calls.txt");
    let batch_script = dir.join("batch.py");
    fs::write(
        &batch_script,
        format!(
            "import json, sys\nwith open({:?}, 'a') as f: f.write('x')\ndata = json.load(sys.stdin)\nprint(json.dumps({{'values': {{p: 'len=' + str(len(p)) for p in data['paths']}}}}))\n",
            count_file.to_string_lossy()
        ),
    )
    .unwrap();

    let batch_provider = ExternalColumnProvider::new(
        "demo",
        "Demo",
        ColumnProviderSpec {
            id: "pathlen".to_owned(),
            label: "Path Len".to_owned(),
            command: "python3".to_owned(),
            args: vec![batch_script.to_string_lossy().into_owned()],
            extensions: vec!["rs".to_owned()],
            protocol: WdxProtocol::BatchJson,
            timeout_ms: 3_000,
            ..Default::default()
        },
    );
    let col_id = batch_provider.descriptor().id.clone();

    let reg = ExtensionRegistry::empty();
    reg.register_column(Arc::new(batch_provider));
    let cancel = CancellationToken::new();

    let entries = vec![
        ("/tmp/a.rs".to_owned(), "a.rs".to_owned(), false, "10-1".to_owned()),
        ("/tmp/b.txt".to_owned(), "b.txt".to_owned(), false, "10-2".to_owned()),
    ];
    let first = reg.fetch_column_values(&col_id, &entries, &cancel);
    assert_eq!(first.get("/tmp/a.rs").map(String::as_str), Some("len=9"));
    assert!(!first.contains_key("/tmp/b.txt"));
    assert_eq!(fs::read_to_string(&count_file).unwrap().len(), 1);

    // Same revision hits cache (no second subprocess invocation).
    let second = reg.fetch_column_values(&col_id, &entries, &cancel);
    assert_eq!(second.get("/tmp/a.rs").map(String::as_str), Some("len=9"));
    assert_eq!(fs::read_to_string(&count_file).unwrap().len(), 1);

    // Changed revision misses cache and refreshes.
    let updated_entries = vec![(
        "/tmp/a.rs".to_owned(),
        "a.rs".to_owned(),
        false,
        "20-1".to_owned(),
    )];
    let third = reg.fetch_column_values(&col_id, &updated_entries, &cancel);
    assert_eq!(third.get("/tmp/a.rs").map(String::as_str), Some("len=9"));
    assert_eq!(fs::read_to_string(&count_file).unwrap().len(), 2);

    // Explicit invalidate_path forces re-fetch even with same revision.
    reg.invalidate_path("/tmp/a.rs");
    let _ = reg.fetch_column_values(&col_id, &updated_entries, &cancel);
    assert_eq!(fs::read_to_string(&count_file).unwrap().len(), 3);

    // Per-file stdout protocol.
    let per_file = ExternalColumnProvider::new(
        "demo",
        "Demo",
        ColumnProviderSpec {
            id: "tag".to_owned(),
            label: "Tag".to_owned(),
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "printf 'hi-%s\\nignored\\n' \"$1\"".to_owned(), "_".to_owned(), "%n".to_owned()],
            protocol: WdxProtocol::PerFileStdout,
            timeout_ms: 2_000,
            ..Default::default()
        },
    );
    let per_out: HashMap<String, String> = per_file
        .fetch_batch(&["/tmp/hello.txt".to_owned()], &cancel)
        .unwrap();
    assert_eq!(per_out.get("/tmp/hello.txt").map(String::as_str), Some("hi-hello.txt"));

    let _ = fs::remove_dir_all(&dir);
}
