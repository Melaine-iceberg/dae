//! The directory names every *search* in this backend skips.
//!
//! Name search and content search both fan out over a whole tree, and both
//! would otherwise descend into `.git`, `node_modules` and `target`: on a
//! conventional Node checkout that is 99 % of the entries visited and almost
//! none of the answers. Content search has always applied this list (ripgrep's
//! practical defaults, which its own tests pin); name search walked them,
//! which made a search over a 460-file project visit 72 000 dependency files
//! and let dependency hits fill the result cap. One definition, so the two
//! modes cannot disagree about what "the project" means.
//!
//! The patterns are `ignore`'s exclusion form — `!`-prefixed entries in an
//! `OverrideBuilder`, where a bare pattern would be a whitelist — and they are
//! relative to the walk root. That is deliberate: the rule excludes a
//! *descendant* named `node_modules`, never the root itself, so searching from
//! inside `node_modules/some-package` still finds that package's files.
//!
//! Deliberately not used by `directory_size.rs`: a size report is asked for a
//! number, and a number that silently omits dependency directories is wrong
//! rather than cheap.

use crate::fs::error::FileSystemError;
use ignore::overrides::{Override, OverrideBuilder};
use std::path::Path;

/// Directories skipped wherever they appear below a search root.
///
/// `.snapshots` is the Snapper snapshot tree: read-only duplicates of the live
/// subvolume, excluded from both search and indexing for the same reason as
/// dependency trees.
pub(crate) const ALWAYS_IGNORED: [&str; 5] = [
    "!.git",
    "!**/.git",
    "!**/node_modules",
    "!**/target",
    "!**/.snapshots",
];

/// Whether one entry's raw name is excluded by [`ALWAYS_IGNORED`]. All five
/// patterns resolve to these four basenames at any depth, so a walk that can
/// match on the name directly gets the same answer as `Override::matched`
/// without building a path per entry.
pub(crate) fn is_always_ignored_name(name: &[u8]) -> bool {
    matches!(name, b".git" | b"node_modules" | b"target" | b".snapshots")
}

/// [`ALWAYS_IGNORED`] as a matcher for a walk rooted at `root`.
pub(super) fn default_overrides(root: &Path) -> Result<Override, FileSystemError> {
    build_overrides(root, None, None)
}

/// Splits a user-supplied glob list on `,` or `;`, dropping blanks.
fn split_glob_tokens(raw: Option<&str>) -> Vec<String> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    raw.split([',', ';'])
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Normalizes one include token: bare extensions (`rs`, `.rs`) become `*.rs`,
/// while glob or path patterns stay as entered.
fn normalize_include_glob(token: &str) -> String {
    if token.contains('*') || token.contains('?') || token.contains('/') || token.contains('\\') {
        token.replace('\\', "/")
    } else {
        format!("*.{}", token.trim_start_matches('.'))
    }
}

/// Normalizes one exclude token (without leading `!`). Bare directory names
/// expand to exclude both the directory and its descendants; bare extensions
/// like `.log` expand to `*.log`.
fn push_exclude_patterns(overrides: &mut OverrideBuilder, raw: &str) -> Result<(), FileSystemError> {
    let cleaned = raw.trim().trim_start_matches('!').replace('\\', "/");
    if cleaned.is_empty() {
        return Ok(());
    }
    let patterns: Vec<String> = if cleaned.contains('/') {
        let trimmed = cleaned.trim_end_matches('/');
        if trimmed.contains('*') || trimmed.contains('?') {
            vec![format!("!{trimmed}"), format!("!{trimmed}/**")]
        } else {
            vec![format!("!{trimmed}"), format!("!{trimmed}/**")]
        }
    } else if cleaned.contains('*') || cleaned.contains('?') {
        vec![format!("!{cleaned}"), format!("!**/{cleaned}")]
    } else if cleaned.starts_with('.') && cleaned.len() > 1 && !cleaned[1..].contains('.') {
        vec![format!("!*{cleaned}"), format!("!**/*{cleaned}")]
    } else {
        vec![
            format!("!{cleaned}"),
            format!("!**/{cleaned}"),
            format!("!**/{cleaned}/**"),
        ]
    };
    for pattern in patterns {
        overrides.add(&pattern).map_err(|error| {
            FileSystemError::InvalidInput(format!("fs.invalid_type_filter: {error}"))
        })?;
    }
    Ok(())
}

/// Builds the combined `Override` matcher for a content search: always skips
/// [`ALWAYS_IGNORED`], then applies optional comma/semicolon-separated include
/// and exclude globs.
pub(super) fn build_overrides(
    root: &Path,
    include_globs: Option<&str>,
    exclude_globs: Option<&str>,
) -> Result<Override, FileSystemError> {
    let mut overrides = OverrideBuilder::new(root);
    for token in split_glob_tokens(include_globs) {
        let pattern = normalize_include_glob(&token);
        overrides.add(&pattern).map_err(|error| {
            FileSystemError::InvalidInput(format!("fs.invalid_type_filter: {error}"))
        })?;
    }
    for pattern in ALWAYS_IGNORED {
        overrides.add(pattern).map_err(|error| {
            FileSystemError::Internal(format!("fs.ignore_rule_register_failed: {error}"))
        })?;
    }
    for token in split_glob_tokens(exclude_globs) {
        push_exclude_patterns(&mut overrides, &token)?;
    }

    overrides
        .build()
        .map_err(|error| FileSystemError::Internal(format!("fs.ignore_rule_build_failed: {error}")))
}
