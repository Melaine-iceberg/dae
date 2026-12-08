//! Parser, AST, and matcher for dae's advanced search query syntax.
//!
//! Supported forms (all terms outside `|` / `OR` combine with implicit AND;
//! parentheses `(...)` group sub-expressions):
//!
//! - **Wildcards**: `*.rs`, `foo-?.txt`, `*report*` (full filename match when `*`
//!   or `?` is present; relative-path match when `/` or `\` is present).
//! - **Substrings**: `invoice`, `"exact phrase"` (case-insensitive substring).
//! - **Extensions**: `ext:pdf;docx`, `ext:jpg,png` (files only, case-insensitive).
//! - **Size ranges**: `size:>50mb`, `size:>=100kb`, `size:<10mb`, `size:<=1gib`,
//!   `size:=0`, `size:100kb..2mb`, `size:..500kb`, `size:10mb..`, `size:empty`.
//! - **Date modified**: `dm:today`, `dm:yesterday`, `dm:week`/`dm:thisweek`,
//!   `dm:month`/`dm:thismonth`, `dm:year`/`dm:thisyear`, `dm:7d`, `dm:24h`, `dm:2w`,
//!   `dm:3mo`, `dm:1y`, `dm:<7d`, `dm:>7d`, `dm:>2026-01-01`, `dm:>=2026-01-01`,
//!   `dm:<2026-01-01`, `dm:<=2026-01-01`, `dm:2026-01-01`, `dm:2026-01`, `dm:2026`,
//!   `dm:2026-01-01..2026-02-01` (alias `modified:`).
//! - **Tags**: `tag:work` (matches entries tagged with any listed tag name).
//! - **Negations**: prefix any predicate with `-` (`-node_modules`, `-*.tmp`,
//!   `-ext:log`, `-size:>10mb`, `-dm:7d`, `-tag:draft`). Negated bare names also
//!   exclude descendants whose relative path contains a matching directory name.
//! - **Logical OR**: `foo | bar`, `*.png|*.jpg`, `*.rs OR *.toml`.

use std::collections::HashSet;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const MILLIS_PER_SECOND: u64 = 1_000;
const MILLIS_PER_MINUTE: u64 = 60 * MILLIS_PER_SECOND;
const MILLIS_PER_HOUR: u64 = 60 * MILLIS_PER_MINUTE;
const MILLIS_PER_DAY: u64 = 24 * MILLIS_PER_HOUR;

/// Runtime wall-clock anchor used when resolving relative/date `dm:` predicates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueryClock {
    /// Current Unix timestamp in milliseconds.
    pub now_ms: u64,
    /// Local timezone UTC offset in milliseconds (`local - utc`, e.g. `+28_800_000` for UTC+8).
    pub utc_offset_ms: i64,
}

impl QueryClock {
    /// Captures the current system time and local timezone UTC offset.
    pub fn now() -> Self {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        Self {
            now_ms,
            utc_offset_ms: local_utc_offset_ms(),
        }
    }

    fn local_midnight_ms(&self, day_delta: i64) -> u64 {
        let local_secs = (self.now_ms as i128 / 1_000) + (self.utc_offset_ms as i128 / 1_000);
        let local_days = local_secs.div_euclid(86_400) + day_delta as i128;
        let target_local_secs = local_days * 86_400;
        let target_utc_secs = target_local_secs - (self.utc_offset_ms as i128 / 1_000);
        (target_utc_secs.max(0) as u64).saturating_mul(1_000)
    }

    fn local_civil_now(&self) -> (i32, u32, u32) {
        let local_secs = (self.now_ms as i128 / 1_000) + (self.utc_offset_ms as i128 / 1_000);
        let days = local_secs.div_euclid(86_400) as i64;
        civil_from_days(days)
    }

    fn civil_start_utc_ms(&self, year: i32, month: u32, day: u32) -> Option<u64> {
        if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
            return None;
        }
        let days = days_from_civil(year, month, day) as i128;
        let local_secs = days * 86_400;
        let utc_secs = local_secs - (self.utc_offset_ms as i128 / 1_000);
        Some((utc_secs.max(0) as u64).saturating_mul(1_000))
    }
}

/// Candidate entry metadata supplied to [`SearchQuery::matches`].
#[derive(Debug, Clone, Copy)]
pub struct SearchCandidate<'a> {
    pub name: &'a str,
    pub path: &'a str,
    pub relative_path: &'a str,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub modified_at: Option<u64>,
}

/// Optional external context needed when a query includes `tag:` predicates.
#[derive(Debug, Default)]
pub struct QueryEvalContext {
    pub tagged_paths: HashSet<String>,
    /// Case-folded per-tag path sets `(lowercase_tag, set_of_canonical_paths)`.
    pub per_tag_paths: Vec<(String, HashSet<String>)>,
}

impl QueryEvalContext {
    pub fn has_tag(&self, tag_lower: &str, path: &str) -> bool {
        let key = normalized_path_key(path);
        for (tag, set) in &self.per_tag_paths {
            if tag == tag_lower {
                return set.contains(&key) || set.contains(path);
            }
        }
        self.tagged_paths.contains(&key) || self.tagged_paths.contains(path)
    }
}

pub fn normalized_path_key(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    #[cfg(windows)]
    {
        trimmed.replace('\\', "/").to_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_string()
    }
}

/// Inclusive byte range (`min..=max`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SizeRange {
    pub min: Option<u64>,
    pub max: Option<u64>,
}

impl SizeRange {
    pub fn matches(&self, size: u64) -> bool {
        if let Some(min) = self.min {
            if size < min {
                return false;
            }
        }
        if let Some(max) = self.max {
            if size > max {
                return false;
            }
        }
        true
    }
}

/// Timestamp range in Unix milliseconds `[start_inclusive, end_exclusive)`.
/// If `inclusive_end` is true (e.g. `<=` explicit timestamp), `end` is inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeRange {
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
    pub inclusive_end: bool,
}

impl TimeRange {
    pub fn matches(&self, mtime_ms: u64) -> bool {
        if let Some(start) = self.start_ms {
            if mtime_ms < start {
                return false;
            }
        }
        if let Some(end) = self.end_ms {
            if self.inclusive_end {
                if mtime_ms > end {
                    return false;
                }
            } else if mtime_ms >= end {
                return false;
            }
        }
        true
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NamePattern {
    /// Lowercased substring pattern.
    Substring(String),
    /// Lowercased glob pattern with `*` / `?` matching full basename.
    Glob(String),
    /// Lowercased relative-path glob or substring containing `/`.
    PathPattern { pattern: String, is_glob: bool },
}

impl NamePattern {
    fn from_raw(raw: &str) -> Self {
        let normalized = raw.replace('\\', "/").to_lowercase();
        let is_glob = normalized.contains('*') || normalized.contains('?');
        if normalized.contains('/') {
            let trimmed = normalized.trim_matches('/').to_string();
            Self::PathPattern {
                pattern: trimmed,
                is_glob,
            }
        } else if is_glob {
            Self::Glob(normalized)
        } else {
            Self::Substring(normalized)
        }
    }

    pub fn matches(&self, name_lower: &str, rel_lower_opt: Option<&str>, is_negated: bool) -> bool {
        match self {
            NamePattern::Substring(sub) => {
                if name_lower.contains(sub.as_str()) {
                    return true;
                }
                if is_negated {
                    if let Some(rel) = rel_lower_opt {
                        // `-node_modules` should also match any entry living inside `node_modules/...`
                        return rel.split('/').any(|seg| !seg.is_empty() && seg == sub.as_str());
                    }
                }
                false
            }
            NamePattern::Glob(pat) => {
                if glob_match(pat, name_lower) {
                    return true;
                }
                if is_negated {
                    if let Some(rel) = rel_lower_opt {
                        return rel.split('/').any(|seg| !seg.is_empty() && glob_match(pat, seg));
                    }
                }
                false
            }
            NamePattern::PathPattern { pattern, is_glob } => {
                let rel = rel_lower_opt.unwrap_or(name_lower);
                let rel_trimmed = rel.trim_matches('/');
                if *is_glob {
                    glob_match(pattern, rel_trimmed)
                        || rel_trimmed.ends_with(&format!("/{pattern}"))
                        || glob_match(&format!("*/{pattern}"), rel_trimmed)
                } else {
                    rel_trimmed.contains(pattern.as_str())
                }
            }
        }
    }

    /// Plain search needle text for highlighting/ranking when applicable.
    pub fn highlight_needle(&self) -> Option<&str> {
        match self {
            NamePattern::Substring(s) if !s.is_empty() => Some(s.as_str()),
            NamePattern::Glob(g) => {
                let trimmed = g.trim_matches('*').trim_matches('?');
                if trimmed.is_empty() || trimmed.contains('*') || trimmed.contains('?') {
                    None
                } else {
                    Some(trimmed)
                }
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Predicate {
    Name(NamePattern),
    Extensions(Vec<String>),
    Size(SizeRange),
    Modified(TimeRange),
    Tag(String),
    MatchNothing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryExpr {
    Atom { negated: bool, predicate: Predicate },
    And(Vec<QueryExpr>),
    Or(Vec<QueryExpr>),
}

/// Compiled search query built from user input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub raw: String,
    pub root: Option<QueryExpr>,
    /// True if any syntax operator/prefix (`*`, `?`, `|`, `OR`, `ext:`, `size:`, `dm:`, `tag:`, `-`, quotes, `(`) was used.
    pub has_syntax: bool,
    /// Lowercased unique tag names referenced anywhere in `tag:` predicates.
    pub referenced_tags: Vec<String>,
}

/// Coarse SQLite filter hint for narrowing rows inside `file_index` before disk `stat()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexNameClause {
    /// Positive SQLite `LOWER(name) LIKE ?` pattern (`%` and `_`).
    PositiveLike(String),
    /// Negative SQLite `LOWER(name) NOT LIKE ? AND LOWER(path) NOT LIKE ?` constraint.
    ExcludeLike(String),
}

impl SearchQuery {
    /// Parses `raw` using the current wall clock.
    pub fn parse(raw: &str) -> Self {
        Self::parse_with_clock(raw, QueryClock::now())
    }

    /// Parses `raw` with an explicit clock (deterministic for unit tests).
    pub fn parse_with_clock(raw: &str, clock: QueryClock) -> Self {
        let tokens = tokenize(raw);
        let mut has_syntax = false;
        let mut tags = Vec::new();
        for tok in &tokens {
            if matches!(
                tok,
                Token::Or | Token::LParen | Token::RParen
            ) {
                has_syntax = true;
            } else if let Token::Term {
                text,
                quoted,
                negated,
            } = tok
            {
                if *negated || *quoted || text.contains('*') || text.contains('?') || has_keyword_prefix(text) {
                    has_syntax = true;
                }
            }
        }

        let mut parser = Parser {
            tokens: &tokens,
            pos: 0,
            clock,
            tags: &mut tags,
        };
        let root = parser.parse_or();
        Self {
            raw: raw.to_string(),
            root,
            has_syntax,
            referenced_tags: tags,
        }
    }

    /// Returns true if the query has no executable predicates at all.
    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    /// Returns true if the query contains `size:` or `dm:` predicates that require metadata `stat()`.
    pub fn requires_metadata(&self) -> bool {
        self.root
            .as_ref()
            .is_some_and(expr_requires_metadata)
    }

    /// Evaluates whether `candidate` satisfies the query.
    pub fn matches(&self, candidate: &SearchCandidate<'_>, ctx: Option<&QueryEvalContext>) -> bool {
        let Some(root) = &self.root else {
            return true;
        };
        let name_lower = candidate.name.to_lowercase();
        let rel_lower = if candidate.relative_path.is_empty() {
            None
        } else {
            Some(candidate.relative_path.replace('\\', "/").to_lowercase())
        };
        eval_expr(root, candidate, &name_lower, rel_lower.as_deref(), ctx)
    }

    /// Returns true if a directory subtree can be pruned unconditionally (e.g. top-level `-node_modules`).
    /// Only prunes when EVERY OR-branch requires excluding that directory name!
    pub fn should_prune_dir(&self, dir_name: &str, rel_path: &str) -> bool {
        let Some(root) = &self.root else {
            return false;
        };
        let dir_lower = dir_name.to_lowercase();
        let rel_lower = rel_path.replace('\\', "/").to_lowercase();
        expr_prunes_dir(root, &dir_lower, &rel_lower)
    }

    /// Positive filename ranking needles derived from the query (for sorting best matches first).
    pub fn ranking_needles(&self) -> Vec<String> {
        let Some(root) = &self.root else {
            return Vec::new();
        };
        let mut out = Vec::new();
        collect_needles(root, &mut out);
        out
    }

    /// Extracts disjunctive SQLite `name LIKE` candidate groups so `file_index::store`
    /// can narrow rows inside SQLite when possible.
    ///
    /// Returns `None` if at least one OR-branch has no positive SQLite filename/extension
    /// constraint (e.g., `size:>50mb` or `-*.tmp`), meaning all indexed rows under `root`
    /// must be iterated (filtered only by shared exclusions if any).
    pub fn index_candidate_branches(&self) -> Option<Vec<Vec<IndexNameClause>>> {
        let root = self.root.as_ref()?;
        let dnf = to_dnf(root, 32)?;
        if dnf.is_empty() {
            return None;
        }
        let mut branches = Vec::with_capacity(dnf.len());
        for conj in dnf {
            let mut positives = Vec::new();
            let mut excludes = Vec::new();
            for (negated, pred) in conj {
                match (negated, pred) {
                    (false, Predicate::Name(pat)) => match pat {
                        NamePattern::Substring(sub) if !sub.is_empty() => {
                            positives.push(IndexNameClause::PositiveLike(format!(
                                "%{}%",
                                escape_sqlite_like(sub)
                            )));
                        }
                        NamePattern::Glob(glob) => {
                            positives.push(IndexNameClause::PositiveLike(glob_to_sqlite_like(glob)));
                        }
                        NamePattern::PathPattern { pattern, is_glob } => {
                            if let Some(last) = pattern.rsplit('/').next().filter(|s| !s.is_empty()) {
                                let like = if *is_glob {
                                    glob_to_sqlite_like(last)
                                } else {
                                    format!("%{}%", escape_sqlite_like(last))
                                };
                                positives.push(IndexNameClause::PositiveLike(like));
                            }
                        }
                        _ => {}
                    },
                    (false, Predicate::Extensions(exts)) if exts.len() == 1 => {
                        positives.push(IndexNameClause::PositiveLike(format!(
                            "%.{}",
                            escape_sqlite_like(&exts[0])
                        )));
                    }
                    (true, Predicate::Name(NamePattern::Substring(sub))) if !sub.is_empty() => {
                        excludes.push(IndexNameClause::ExcludeLike(format!(
                            "%{}%",
                            escape_sqlite_like(sub)
                        )));
                    }
                    (true, Predicate::Name(NamePattern::Glob(glob))) => {
                        excludes.push(IndexNameClause::ExcludeLike(glob_to_sqlite_like(glob)));
                    }
                    _ => {}
                }
            }
            if positives.is_empty() {
                // This OR branch relies purely on metadata/tags/exclusions, so index narrowing
                // by name cannot skip rows for this branch; caller should scan rows.
                return None;
            }
            let mut combined = positives;
            combined.extend(excludes);
            branches.push(combined);
        }
        Some(branches)
    }

    /// Plain substrings/globs to pass as fast hints to OS search index (Windows Search / Tracker / Baloo).
    pub fn os_index_hints(&self) -> Vec<String> {
        self.ranking_needles()
    }

    /// AQS property conditions the OS index can apply before answering.
    ///
    /// `windows_search` appends this text to the query it hands
    /// `ISearchQueryHelper`, so extension, size and date predicates narrow the
    /// candidate set inside the catalog instead of after the merge. Only a
    /// top-level conjunction qualifies: under `|` one branch's predicate says
    /// nothing about the other branch's hits, and negations (`-ext:log`) are
    /// left to the post-filter. Date bounds are widened to whole days —
    /// `System.DateModified` is compared as a date, and the index's local
    /// interpretation must not clip the UTC range the AST built. The exact
    /// predicate still runs on every candidate, so a widening cannot change
    /// which entries match.
    pub fn os_index_conditions(&self) -> String {
        let Some(root) = self.root.as_ref() else {
            return String::new();
        };
        let mut conditions = Vec::new();
        collect_index_conditions(root, &mut conditions);
        conditions.join(" ")
    }
}

fn collect_index_conditions(expr: &QueryExpr, out: &mut Vec<String>) {
    match expr {
        QueryExpr::And(children) => {
            for child in children {
                collect_index_conditions(child, out);
            }
        }
        QueryExpr::Atom {
            negated: false,
            predicate,
        } => match predicate {
            Predicate::Extensions(extensions) if !extensions.is_empty() => {
                let clauses: Vec<String> = extensions
                    .iter()
                    .map(|extension| format!("System.FileExtension:{extension}"))
                    .collect();
                out.push(if clauses.len() == 1 {
                    clauses[0].clone()
                } else {
                    format!("({})", clauses.join(" OR "))
                });
            }
            Predicate::Size(range) => {
                if let Some(min) = range.min.filter(|min| *min > 0) {
                    out.push(format!("System.Size:>={min}"));
                }
                if let Some(max) = range.max {
                    out.push(format!("System.Size:<={max}"));
                }
            }
            Predicate::Modified(range) => {
                // One day of slack on each side covers the UTC/local date
                // boundary; the AST's exact range still filters afterwards.
                if let Some(start) = range.start_ms {
                    let day = (start / MILLIS_PER_DAY) as i64 - 1;
                    out.push(format!("System.DateModified:>={}", aqs_date(day)));
                }
                if let Some(end) = range.end_ms {
                    let day = (end / MILLIS_PER_DAY) as i64 + 1;
                    out.push(format!("System.DateModified:<={}", aqs_date(day)));
                }
            }
            _ => {}
        },
        _ => {}
    }
}

fn aqs_date(days_since_epoch: i64) -> String {
    let (year, month, day) = civil_from_days(days_since_epoch);
    format!("{year:04}-{month:02}-{day:02}")
}

fn has_keyword_prefix(text: &str) -> bool {
    let norm = normalize_keyword_colon(text);
    let lower = norm.to_ascii_lowercase();
    lower.starts_with("ext:")
        || lower.starts_with("size:")
        || lower.starts_with("dm:")
        || lower.starts_with("modified:")
        || lower.starts_with("tag:")
}

fn normalize_keyword_colon(text: &str) -> String {
    if let Some((prefix, rest)) = text.split_once('：') {
        if matches!(
            prefix.to_ascii_lowercase().as_str(),
            "ext" | "size" | "dm" | "modified" | "tag"
        ) {
            return format!("{prefix}:{rest}");
        }
    }
    text.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Or,
    LParen,
    RParen,
    Term {
        text: String,
        quoted: bool,
        negated: bool,
    },
}

fn tokenize(raw: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = raw.chars().collect();
    let len = chars.len();
    let mut i = 0;

    while i < len {
        while i < len && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }

        match chars[i] {
            '|' => {
                tokens.push(Token::Or);
                i += 1;
                continue;
            }
            '(' => {
                tokens.push(Token::LParen);
                i += 1;
                continue;
            }
            ')' => {
                tokens.push(Token::RParen);
                i += 1;
                continue;
            }
            _ => {}
        }

        let mut negated = false;
        let mut quoted = false;

        if chars[i] == '-' && i + 1 < len && !chars[i + 1].is_whitespace() && chars[i + 1] != '|' {
            // Standalone `-` before `)` or end is skipped; otherwise marks negation unless followed immediately by empty.
            if chars[i + 1] != ')' {
                negated = true;
                i += 1;
            }
        }

        if i < len && (chars[i] == '"' || chars[i] == '\'') {
            let quote = chars[i];
            quoted = true;
            i += 1;
            let mut buf = String::new();
            while i < len && chars[i] != quote {
                if chars[i] == '\\' && i + 1 < len && chars[i + 1] == quote {
                    i += 1;
                }
                buf.push(chars[i]);
                i += 1;
            }
            if i < len && chars[i] == quote {
                i += 1;
            }
            if !buf.is_empty() {
                tokens.push(Token::Term {
                    text: buf,
                    quoted,
                    negated,
                });
            }
            continue;
        }

        let mut buf = String::new();
        while i < len {
            let ch = chars[i];
            if ch.is_whitespace() || ch == '|' || ch == '(' || ch == ')' {
                break;
            }
            if ch == '"' || ch == '\'' {
                let quote = ch;
                i += 1;
                while i < len && chars[i] != quote {
                    buf.push(chars[i]);
                    i += 1;
                }
                if i < len && chars[i] == quote {
                    i += 1;
                }
                quoted = true;
                continue;
            }
            buf.push(ch);
            i += 1;
        }

        if !quoted && !negated && buf == "OR" {
            tokens.push(Token::Or);
        } else if buf == "-" && !negated && !quoted {
            // Incomplete lone `-`: ignore so live typing doesn't reject every file.
            continue;
        } else if !buf.is_empty() {
            tokens.push(Token::Term {
                text: buf,
                quoted,
                negated,
            });
        }
    }

    tokens
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    clock: QueryClock,
    tags: &'a mut Vec<String>,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn parse_or(&mut self) -> Option<QueryExpr> {
        let first = self.parse_and()?;
        let mut branches = vec![first];
        while matches!(self.peek(), Some(Token::Or)) {
            self.pos += 1;
            if let Some(next) = self.parse_and() {
                branches.push(next);
            }
        }
        if branches.len() == 1 {
            branches.pop()
        } else {
            Some(QueryExpr::Or(branches))
        }
    }

    fn parse_and(&mut self) -> Option<QueryExpr> {
        let mut items = Vec::new();
        while let Some(tok) = self.peek() {
            match tok {
                Token::Or | Token::RParen => break,
                _ => {
                    if let Some(atom) = self.parse_primary() {
                        items.push(atom);
                    }
                }
            }
        }
        if items.is_empty() {
            None
        } else if items.len() == 1 {
            items.pop()
        } else {
            Some(QueryExpr::And(items))
        }
    }

    fn parse_primary(&mut self) -> Option<QueryExpr> {
        match self.peek()?.clone() {
            Token::LParen => {
                self.pos += 1;
                let inner = self.parse_or();
                if matches!(self.peek(), Some(Token::RParen)) {
                    self.pos += 1;
                }
                inner
            }
            Token::RParen | Token::Or => None,
            Token::Term {
                text,
                quoted,
                negated,
            } => {
                self.pos += 1;
                if quoted {
                    return Some(QueryExpr::Atom {
                        negated,
                        predicate: Predicate::Name(NamePattern::from_raw(&text)),
                    });
                }
                let pred = parse_term_predicate(&text, self.clock, self.tags);
                Some(QueryExpr::Atom {
                    negated,
                    predicate: pred,
                })
            }
        }
    }
}

fn parse_term_predicate(raw: &str, clock: QueryClock, tags: &mut Vec<String>) -> Predicate {
    let normalized = normalize_keyword_colon(raw);
    if let Some((key, val)) = normalized.split_once(':') {
        match key.to_ascii_lowercase().as_str() {
            "ext" => {
                let mut exts = Vec::new();
                for part in val.split([';', ',']) {
                    let clean = part.trim().trim_start_matches('.').to_lowercase();
                    if !clean.is_empty() && !exts.contains(&clean) {
                        exts.push(clean);
                    }
                }
                if exts.is_empty() {
                    return Predicate::MatchNothing;
                }
                return Predicate::Extensions(exts);
            }
            "size" => {
                return parse_size_predicate(val)
                    .map(Predicate::Size)
                    .unwrap_or(Predicate::MatchNothing);
            }
            "dm" | "modified" => {
                return parse_dm_predicate(val, clock)
                    .map(Predicate::Modified)
                    .unwrap_or(Predicate::MatchNothing);
            }
            "tag" => {
                let clean = val.trim().to_lowercase();
                if clean.is_empty() {
                    return Predicate::MatchNothing;
                }
                if !tags.contains(&clean) {
                    tags.push(clean.clone());
                }
                return Predicate::Tag(clean);
            }
            _ => {}
        }
    }
    Predicate::Name(NamePattern::from_raw(raw))
}

/// Parses `size:` values such as `>50mb`, `100kb..2mb`, `..500k`, `10m..`, `=0`, `empty`.
pub fn parse_size_predicate(raw: &str) -> Option<SizeRange> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if s == "empty" {
        return Some(SizeRange {
            min: Some(0),
            max: Some(0),
        });
    }
    if let Some((left, right)) = s.split_once("..") {
        let min = if left.trim().is_empty() {
            None
        } else {
            Some(parse_byte_size(left)?)
        };
        let max = if right.trim().is_empty() {
            None
        } else {
            Some(parse_byte_size(right)?)
        };
        if min.is_none() && max.is_none() {
            return None;
        }
        return Some(SizeRange { min, max });
    }
    if let Some(rest) = s.strip_prefix(">=") {
        return Some(SizeRange {
            min: Some(parse_byte_size(rest)?),
            max: None,
        });
    }
    if let Some(rest) = s.strip_prefix("<=") {
        return Some(SizeRange {
            min: None,
            max: Some(parse_byte_size(rest)?),
        });
    }
    if let Some(rest) = s.strip_prefix('>') {
        let val = parse_byte_size(rest)?;
        return Some(SizeRange {
            min: Some(val.saturating_add(1)),
            max: None,
        });
    }
    if let Some(rest) = s.strip_prefix('<') {
        let val = parse_byte_size(rest)?;
        if val == 0 {
            return Some(SizeRange {
                min: Some(1),
                max: Some(0),
            });
        }
        return Some(SizeRange {
            min: None,
            max: Some(val - 1),
        });
    }
    let val = s.strip_prefix('=').unwrap_or(&s);
    let exact = parse_byte_size(val)?;
    Some(SizeRange {
        min: Some(exact),
        max: Some(exact),
    })
}

fn parse_byte_size(raw: &str) -> Option<u64> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    let split_idx = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let num_part = &s[..split_idx];
    let unit_part = s[split_idx..].trim();
    let value: f64 = num_part.parse().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let mult: f64 = match unit_part {
        "" | "b" | "byte" | "bytes" => 1.0,
        "k" | "kb" | "kib" => 1024.0,
        "m" | "mb" | "mib" => 1024.0 * 1024.0,
        "g" | "gb" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" | "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    let bytes = value * mult;
    if bytes > u64::MAX as f64 {
        Some(u64::MAX)
    } else {
        Some(bytes.round() as u64)
    }
}

/// Parses `dm:` expressions (`today`, `yesterday`, `7d`, `>2026-01-01`, `2026-01-01..2026-02-01`, etc.).
pub fn parse_dm_predicate(raw: &str, clock: QueryClock) -> Option<TimeRange> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }

    if let Some((left, right)) = s.split_once("..") {
        let start_ms = if left.trim().is_empty() {
            None
        } else {
            let (start, _) = parse_date_span(left.trim(), clock)?;
            Some(start)
        };
        let end_ms = if right.trim().is_empty() {
            None
        } else {
            let (_, end) = parse_date_span(right.trim(), clock)?;
            Some(end)
        };
        if start_ms.is_none() && end_ms.is_none() {
            return None;
        }
        return Some(TimeRange {
            start_ms,
            end_ms,
            inclusive_end: false,
        });
    }

    match s.as_str() {
        "today" => {
            return Some(TimeRange {
                start_ms: Some(clock.local_midnight_ms(0)),
                end_ms: Some(clock.local_midnight_ms(1)),
                inclusive_end: false,
            });
        }
        "yesterday" => {
            return Some(TimeRange {
                start_ms: Some(clock.local_midnight_ms(-1)),
                end_ms: Some(clock.local_midnight_ms(0)),
                inclusive_end: false,
            });
        }
        "thisweek" | "week" => {
            return Some(TimeRange {
                start_ms: Some(clock.local_midnight_ms(-6)),
                end_ms: Some(clock.local_midnight_ms(1)),
                inclusive_end: false,
            });
        }
        "thismonth" | "month" => {
            let (y, m, _) = clock.local_civil_now();
            let start = clock.civil_start_utc_ms(y, m, 1)?;
            let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
            let end = clock.civil_start_utc_ms(ny, nm, 1)?;
            return Some(TimeRange {
                start_ms: Some(start),
                end_ms: Some(end),
                inclusive_end: false,
            });
        }
        "thisyear" | "year" => {
            let (y, _, _) = clock.local_civil_now();
            return Some(TimeRange {
                start_ms: clock.civil_start_utc_ms(y, 1, 1),
                end_ms: clock.civil_start_utc_ms(y + 1, 1, 1),
                inclusive_end: false,
            });
        }
        _ => {}
    }

    // Relative duration (`7d`, `<7d`, `<=24h`, `>7d`, `>=2w`, `3mo`, `1y`).
    let (op, body) = if let Some(r) = s.strip_prefix(">=") {
        (">=", r.trim())
    } else if let Some(r) = s.strip_prefix("<=") {
        ("<=", r.trim())
    } else if let Some(r) = s.strip_prefix('>') {
        (">", r.trim())
    } else if let Some(r) = s.strip_prefix('<') {
        ("<", r.trim())
    } else if let Some(r) = s.strip_prefix('=') {
        ("=", r.trim())
    } else {
        ("", s.as_str())
    };

    if let Some(dur_ms) = parse_relative_duration_ms(body) {
        let cutoff = clock.now_ms.saturating_sub(dur_ms);
        return match op {
            "" | "<" | "<=" => Some(TimeRange {
                start_ms: Some(cutoff),
                end_ms: None,
                inclusive_end: false,
            }),
            ">" | ">=" => Some(TimeRange {
                start_ms: None,
                end_ms: Some(cutoff),
                inclusive_end: op == ">=",
            }),
            _ => None,
        };
    }

    // Absolute date (`2026-01-01`, `2026-01`, `2026`, optional operator).
    let (span_start, span_end) = parse_date_span(body, clock)?;
    match op {
        "" | "=" => Some(TimeRange {
            start_ms: Some(span_start),
            end_ms: Some(span_end),
            inclusive_end: false,
        }),
        ">" => Some(TimeRange {
            start_ms: Some(span_end),
            end_ms: None,
            inclusive_end: false,
        }),
        ">=" => Some(TimeRange {
            start_ms: Some(span_start),
            end_ms: None,
            inclusive_end: false,
        }),
        "<" => Some(TimeRange {
            start_ms: None,
            end_ms: Some(span_start),
            inclusive_end: false,
        }),
        "<=" => Some(TimeRange {
            start_ms: None,
            end_ms: Some(span_end),
            inclusive_end: false,
        }),
        _ => None,
    }
}

fn parse_relative_duration_ms(raw: &str) -> Option<u64> {
    if raw.is_empty() {
        return None;
    }
    let split = raw
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(raw.len());
    if split == 0 || split == raw.len() {
        return None;
    }
    let count: u64 = raw[..split].parse().ok()?;
    let unit = raw[split..].trim();
    let unit_ms = match unit {
        "s" | "sec" | "secs" | "second" | "seconds" => MILLIS_PER_SECOND,
        "m" | "min" | "mins" | "minute" | "minutes" => MILLIS_PER_MINUTE,
        "h" | "hr" | "hrs" | "hour" | "hours" => MILLIS_PER_HOUR,
        "d" | "day" | "days" => MILLIS_PER_DAY,
        "w" | "wk" | "wks" | "week" | "weeks" => 7 * MILLIS_PER_DAY,
        "mo" | "mon" | "month" | "months" => 30 * MILLIS_PER_DAY,
        "y" | "yr" | "yrs" | "year" | "years" => 365 * MILLIS_PER_DAY,
        _ => return None,
    };
    Some(count.saturating_mul(unit_ms))
}

fn parse_date_span(raw: &str, clock: QueryClock) -> Option<(u64, u64)> {
    match raw {
        "today" => {
            return Some((clock.local_midnight_ms(0), clock.local_midnight_ms(1)));
        }
        "yesterday" => {
            return Some((clock.local_midnight_ms(-1), clock.local_midnight_ms(0)));
        }
        _ => {}
    }

    let normalized = raw.replace('/', "-");
    let parts: Vec<&str> = normalized.split('-').collect();
    match parts.as_slice() {
        [y] if y.len() == 4 => {
            let year: i32 = y.parse().ok()?;
            let start = clock.civil_start_utc_ms(year, 1, 1)?;
            let end = clock.civil_start_utc_ms(year + 1, 1, 1)?;
            Some((start, end))
        }
        [y, m] => {
            let year: i32 = y.parse().ok()?;
            let month: u32 = m.parse().ok()?;
            let start = clock.civil_start_utc_ms(year, month, 1)?;
            let (ny, nm) = if month == 12 {
                (year + 1, 1)
            } else {
                (year, month + 1)
            };
            let end = clock.civil_start_utc_ms(ny, nm, 1)?;
            Some((start, end))
        }
        [y, m, d] => {
            let year: i32 = y.parse().ok()?;
            let month: u32 = m.parse().ok()?;
            let day: u32 = d.parse().ok()?;
            let start = clock.civil_start_utc_ms(year, month, day)?;
            let end = start.saturating_add(MILLIS_PER_DAY);
            Some((start, end))
        }
        _ => None,
    }
}

fn eval_expr(
    expr: &QueryExpr,
    candidate: &SearchCandidate<'_>,
    name_lower: &str,
    rel_lower: Option<&str>,
    ctx: Option<&QueryEvalContext>,
) -> bool {
    match expr {
        QueryExpr::Atom { negated, predicate } => {
            let matched = eval_predicate(predicate, candidate, name_lower, rel_lower, *negated, ctx);
            if *negated { !matched } else { matched }
        }
        QueryExpr::And(items) => items
            .iter()
            .all(|e| eval_expr(e, candidate, name_lower, rel_lower, ctx)),
        QueryExpr::Or(branches) => branches
            .iter()
            .any(|e| eval_expr(e, candidate, name_lower, rel_lower, ctx)),
    }
}

fn eval_predicate(
    predicate: &Predicate,
    candidate: &SearchCandidate<'_>,
    name_lower: &str,
    rel_lower: Option<&str>,
    negated: bool,
    ctx: Option<&QueryEvalContext>,
) -> bool {
    match predicate {
        Predicate::Name(pat) => pat.matches(name_lower, rel_lower, negated),
        Predicate::Extensions(exts) => {
            if candidate.is_dir {
                return false;
            }
            let Some(ext) = Path::new(candidate.name)
                .extension()
                .and_then(|s| s.to_str())
            else {
                return false;
            };
            let ext_lower = ext.to_lowercase();
            exts.iter().any(|candidate_ext| candidate_ext == &ext_lower)
        }
        Predicate::Size(range) => {
            if candidate.is_dir {
                return false;
            }
            candidate.size.is_some_and(|s| range.matches(s))
        }
        Predicate::Modified(range) => candidate.modified_at.is_some_and(|m| range.matches(m)),
        Predicate::Tag(tag) => ctx.is_some_and(|c| c.has_tag(tag, candidate.path)),
        Predicate::MatchNothing => false,
    }
}

fn expr_requires_metadata(expr: &QueryExpr) -> bool {
    match expr {
        QueryExpr::Atom { predicate, .. } => matches!(
            predicate,
            Predicate::Size(_) | Predicate::Modified(_) | Predicate::Extensions(_)
        ),
        QueryExpr::And(items) | QueryExpr::Or(items) => items.iter().any(expr_requires_metadata),
    }
}

fn expr_prunes_dir(expr: &QueryExpr, dir_lower: &str, rel_lower: &str) -> bool {
    match expr {
        QueryExpr::Atom {
            negated: true,
            predicate: Predicate::Name(pat),
        } => match pat {
            NamePattern::Substring(sub) => dir_lower == sub.as_str(),
            NamePattern::Glob(g) => glob_match(g, dir_lower),
            NamePattern::PathPattern { pattern, is_glob } => {
                let rel = rel_lower.trim_matches('/');
                if *is_glob {
                    glob_match(pattern, rel)
                } else {
                    rel == pattern
                }
            }
        },
        QueryExpr::Atom { .. } => false,
        QueryExpr::And(items) => items.iter().any(|e| expr_prunes_dir(e, dir_lower, rel_lower)),
        QueryExpr::Or(branches) => {
            !branches.is_empty()
                && branches
                    .iter()
                    .all(|e| expr_prunes_dir(e, dir_lower, rel_lower))
        }
    }
}

fn collect_needles(expr: &QueryExpr, out: &mut Vec<String>) {
    match expr {
        QueryExpr::Atom {
            negated: false,
            predicate: Predicate::Name(pat),
        } => {
            if let Some(needle) = pat.highlight_needle() {
                if !out.iter().any(|n| n == needle) {
                    out.push(needle.to_string());
                }
            }
        }
        QueryExpr::Atom { .. } => {}
        QueryExpr::And(items) | QueryExpr::Or(items) => {
            for item in items {
                collect_needles(item, out);
            }
        }
    }
}

type DnfClause<'a> = Vec<(bool, &'a Predicate)>;

fn to_dnf<'a>(expr: &'a QueryExpr, limit: usize) -> Option<Vec<DnfClause<'a>>> {
    match expr {
        QueryExpr::Atom { negated, predicate } => Some(vec![vec![(*negated, predicate)]]),
        QueryExpr::Or(branches) => {
            let mut out = Vec::new();
            for b in branches {
                let sub = to_dnf(b, limit)?;
                out.extend(sub);
                if out.len() > limit {
                    return None;
                }
            }
            Some(out)
        }
        QueryExpr::And(items) => {
            let mut acc: Vec<DnfClause<'a>> = vec![Vec::new()];
            for item in items {
                let sub = to_dnf(item, limit)?;
                let mut next = Vec::new();
                for base in &acc {
                    for branch in &sub {
                        let mut merged = base.clone();
                        merged.extend(branch.iter().copied());
                        next.push(merged);
                        if next.len() > limit {
                            return None;
                        }
                    }
                }
                acc = next;
            }
            Some(acc)
        }
    }
}

/// Case-sensitive glob matcher (callers lowercase both pattern and text first).
/// Supports `*` (0+ chars) and `?` (single char).
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub fn escape_sqlite_like(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

pub fn glob_to_sqlite_like(glob: &str) -> String {
    let mut out = String::with_capacity(glob.len() + 2);
    for ch in glob.chars() {
        match ch {
            '*' => out.push('%'),
            '?' => out.push('_'),
            '%' | '_' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

fn local_utc_offset_ms() -> i64 {
    static OFFSET_MS: OnceLock<i64> = OnceLock::new();
    *OFFSET_MS.get_or_init(|| {
        let Ok(conn) = rusqlite::Connection::open_in_memory() else {
            return 0;
        };
        let secs: i64 = conn
            .query_row(
                "SELECT CAST(strftime('%s', 'now', 'localtime') AS INTEGER) - CAST(strftime('%s', 'now') AS INTEGER)",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);
        secs.saturating_mul(1_000)
    })
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64 - if m <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = m as i64;
    let d = d as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Howard Hinnant's days-to-civil algorithm (days since 1970-01-01).
fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year as i32, m as u32, d as u32)
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_clock() -> QueryClock {
        // 2026-06-15 14:00:00 UTC (UTC+0 for clean test numbers)
        let days = days_from_civil(2026, 6, 15) as u64;
        QueryClock {
            now_ms: days * MILLIS_PER_DAY + 14 * MILLIS_PER_HOUR,
            utc_offset_ms: 0,
        }
    }

    fn file<'a>(
        name: &'a str,
        rel: &'a str,
        size: u64,
        mtime: u64,
    ) -> SearchCandidate<'a> {
        SearchCandidate {
            name,
            path: rel,
            relative_path: rel,
            is_dir: false,
            size: Some(size),
            modified_at: Some(mtime),
        }
    }

    #[test]
    fn matches_wildcards_extensions_and_negations() {
        let clock = test_clock();
        let q = SearchQuery::parse_with_clock("*.rs -*test* -node_modules", clock);
        assert!(q.matches(&file("main.rs", "src/main.rs", 512, clock.now_ms), None));
        assert!(!q.matches(&file("main.rs.bak", "src/main.rs.bak", 512, clock.now_ms), None));
        assert!(!q.matches(&file("unit_test.rs", "src/unit_test.rs", 512, clock.now_ms), None));
        assert!(!q.matches(&file("lib.rs", "node_modules/pkg/lib.rs", 512, clock.now_ms), None));

        let q_single = SearchQuery::parse_with_clock("foo-?.txt", clock);
        assert!(q_single.matches(&file("foo-1.txt", "foo-1.txt", 10, clock.now_ms), None));
        assert!(!q_single.matches(&file("foo-12.txt", "foo-12.txt", 10, clock.now_ms), None));

        let q_ext = SearchQuery::parse_with_clock("ext:pdf;docx -ext:pdf", clock);
        assert!(q_ext.matches(&file("spec.docx", "spec.docx", 10, clock.now_ms), None));
        assert!(!q_ext.matches(&file("spec.pdf", "spec.pdf", 10, clock.now_ms), None));
    }

    #[test]
    fn matches_size_ranges_and_comparators() {
        let clock = test_clock();
        let q = SearchQuery::parse_with_clock("size:>50mb", clock);
        assert!(q.matches(&file("big.iso", "big.iso", 60 * 1024 * 1024, clock.now_ms), None));
        assert!(!q.matches(&file("small.txt", "small.txt", 50 * 1024 * 1024, clock.now_ms), None));

        let q_range = SearchQuery::parse_with_clock("size:100kb..2mb", clock);
        assert!(!q_range.matches(&file("tiny.txt", "tiny.txt", 50 * 1024, clock.now_ms), None));
        assert!(q_range.matches(&file("mid.bin", "mid.bin", 512 * 1024, clock.now_ms), None));
        assert!(!q_range.matches(&file("huge.bin", "huge.bin", 3 * 1024 * 1024, clock.now_ms), None));
    }

    #[test]
    fn matches_date_expressions_and_or() {
        let clock = test_clock();
        let today_morning = clock.local_midnight_ms(0) + MILLIS_PER_HOUR;
        let five_days_ago = clock.now_ms - 5 * MILLIS_PER_DAY;
        let twenty_days_ago = clock.now_ms - 20 * MILLIS_PER_DAY;
        let jan_2026_15 = clock.civil_start_utc_ms(2026, 1, 15).unwrap();
        let dec_2025 = clock.civil_start_utc_ms(2025, 12, 20).unwrap();

        let q_today = SearchQuery::parse_with_clock("dm:today", clock);
        assert!(q_today.matches(&file("a.txt", "a.txt", 10, today_morning), None));
        assert!(!q_today.matches(&file("b.txt", "b.txt", 10, five_days_ago), None));

        let q_7d = SearchQuery::parse_with_clock("dm:7d", clock);
        assert!(q_7d.matches(&file("a.txt", "a.txt", 10, five_days_ago), None));
        assert!(!q_7d.matches(&file("b.txt", "b.txt", 10, twenty_days_ago), None));

        let q_after = SearchQuery::parse_with_clock("dm:>2026-01-01", clock);
        assert!(q_after.matches(&file("a.txt", "a.txt", 10, jan_2026_15), None));
        assert!(!q_after.matches(&file("b.txt", "b.txt", 10, dec_2025), None));

        let q_or = SearchQuery::parse_with_clock("foo | bar", clock);
        assert!(q_or.matches(&file("foo_v1.txt", "foo_v1.txt", 1, today_morning), None));
        assert!(q_or.matches(&file("my_bar.log", "my_bar.log", 1, today_morning), None));
        assert!(!q_or.matches(&file("baz.txt", "baz.txt", 1, today_morning), None));
    }

    #[test]
    fn pushes_and_only_structured_predicates_to_the_os_index() {
        let conjunctive = SearchQuery::parse("report ext:pdf;docx size:>1kb");
        let conditions = conjunctive.os_index_conditions();
        assert!(
            conditions.contains("(System.FileExtension:pdf OR System.FileExtension:docx)"),
            "{conditions}"
        );
        assert!(conditions.contains("System.Size:>=1025"), "{conditions}");

        // The widened day bounds depend on the machine's UTC offset, so the
        // test only holds that both ends are pushed down.
        let dated = SearchQuery::parse("dm:2026-01-15");
        let conditions = dated.os_index_conditions();
        assert!(
            conditions.contains("System.DateModified:>="),
            "{conditions}"
        );
        assert!(
            conditions.contains("System.DateModified:<="),
            "{conditions}"
        );

        // An OR branch's predicate says nothing about the other branch's hits,
        // and a negated predicate cannot narrow the candidate set.
        assert!(
            SearchQuery::parse("*.png | *.jpg")
                .os_index_conditions()
                .is_empty()
        );
        assert!(
            SearchQuery::parse("-ext:log")
                .os_index_conditions()
                .is_empty()
        );
    }

    #[test]
    fn parses_parentheses_and_sqlite_dnf_hints() {
        let clock = test_clock();
        let q = SearchQuery::parse_with_clock("(*.png | *.jpg) -thumb*", clock);
        let dnf = q.index_candidate_branches().expect("two wildcard OR branches");
        assert_eq!(dnf.len(), 2);
        assert!(q.matches(&file("hero.PNG", "hero.PNG", 10, clock.now_ms), None));
        assert!(!q.matches(&file("thumb_01.jpg", "thumb_01.jpg", 10, clock.now_ms), None));

        let q_size_only = SearchQuery::parse_with_clock("size:>50mb", clock);
        assert!(q_size_only.requires_metadata());
        assert!(q_size_only.index_candidate_branches().is_none());
    }
}
