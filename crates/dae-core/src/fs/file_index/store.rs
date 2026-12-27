//! SQLite persistence for the filename index.
//!
//! Everything-style name search needs one thing from storage: answer "which
//! paths under these roots have a name containing this text" without walking
//! the disk. The store keeps a flat `entries` table (path, name, parent,
//! is_dir) with folded copies (`name_folded`, `path_folded`) for exact
//! comparison on every platform, and answers name queries with an FTS5
//! `trigram` index on the folded name. Substrings of three or more characters
//! go through the trigram index; shorter queries fall back to a scan of
//! `name_folded`. The search module ranks candidates, so the store only needs
//! to find them, not order them.
//!
//! The writer connection is the only one that mutates, in single transactions:
//! a crawl batch of thousands of entries either lands whole or not at all, so
//! a killed dae never leaves a half-populated index. On a WAL database a
//! separate read-only connection answers queries, so a long scan or an open
//! streaming cursor does not hold the writer lock. Queries run on the caller's
//! blocking thread; nothing here spawns one.
//!
//! Paths are the canonical form pinned by the module contract: absolute,
//! native-separator, no trailing separator on folders (volume roots keep
//! theirs: `C:\`, `/`). Comparison case follows the platform's file system —
//! folded on Windows and macOS, verbatim on Linux — via [`fold`], so the
//! behaviour is identical whether a match is made in SQL or in [`is_under`].
//!
//! Two more columns/tables carry the Windows journal across restarts. Rows
//! store the file reference number (`frn`) when the producer knows it, so a
//! journal record can name a path directly; the `volumes` table stores the
//! journal id and the position already applied, which is what lets a restart
//! resume the journal instead of re-sweeping the MFT. Both are optional: the
//! crawl-based feeder leaves `frn` NULL, and a store without a `volumes` row
//! simply sweeps again.

use crate::fs::search_query::{IndexNameClause, SearchQuery};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params, params_from_iter, types::Value};
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Smallest substring length the FTS5 trigram tokenizer can index.
const FTS_MIN_CHARS: usize = 3;

/// Read-only database pages are mapped instead of copied through SQLite's
/// small page cache. Short name queries (<3 characters, no trigram) and
/// advanced queries without a long literal scan the whole table; a mapped
/// file halves those scans and costs virtual address space, not heap.
const MMAP_BYTES: i64 = 1024 * 1024 * 1024;

/// One indexed filesystem object.
///
/// `name` is the last path component; `parent` is the directory containing
/// it, `""` for a volume-root entry. Callers build these from a canonicalized
/// path — the store stores what it is given verbatim and never re-derives
/// the components.
///
/// `frn` is the volume-local file reference number when the producer knows
/// it (the USN sweep and journal do; the directory crawl does not). It is
/// what lets a later journal record name a path without re-walking the tree,
/// so a row written without one is still valid — merely slower to resolve.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub name: String,
    pub parent: String,
    pub is_dir: bool,
    pub frn: Option<u128>,
}

/// Where a volume's journal reader left off, as persisted by the USN watcher.
///
/// `root_frn` is the volume root's 128-bit file ID, needed to resolve records
/// whose parent is the root when a rooted row is not (yet) in `entries`.
/// `next_usn` is the USN of the first record not yet applied: replaying from
/// there after a restart repeats nothing and misses nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VolumeCursor {
    pub journal_id: u64,
    pub next_usn: i64,
    pub root_frn: u128,
}

/// Which pass of a staged MFT sweep is in progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SweepPhase {
    /// Pass 1: enumerate directory records into `sweep_dirs`, then resolve
    /// and upsert the directory entries.
    Dirs = 0,
    /// Pass 2: stream file records and upsert them straight into `entries`.
    Files = 1,
}

impl SweepPhase {
    fn from_i64(value: i64) -> Option<Self> {
        match value {
            0 => Some(Self::Dirs),
            1 => Some(Self::Files),
            _ => None,
        }
    }
}

/// Persistent progress of an interrupted MFT sweep.
///
/// `max_usn` and `next_usn` are the journal bounds captured **before** the
/// sweep started: the enumerator only returns records at or below `max_usn`,
/// and the watcher replays the journal from `next_usn` once the sweep ends,
/// so changes made during a multi-run scan are never lost. `next_frn` is the
/// `StartFileReferenceNumber` continuation saved after the last completed
/// page. `root_frn` is filled when pass 1 completes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SweepScan {
    pub journal_id: u64,
    pub max_usn: i64,
    pub next_usn: i64,
    pub phase: SweepPhase,
    pub next_frn: u64,
    pub root_frn: Option<u128>,
}

/// One directory record staged during pass 1 of a sweep.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SweepDir {
    pub frn: u128,
    pub parent: u128,
    pub name: String,
}

/// The persistent index. Cheap to clone: every clone shares the writer and
/// reader connections.
#[derive(Clone)]
pub struct Store {
    /// The only connection that mutates; every mutation is one transaction.
    conn: Arc<Mutex<Connection>>,
    /// Queries use this connection. On a WAL database it is a separate
    /// read-only connection so scanning does not block the writer; where WAL
    /// is unavailable it is a clone of `conn` and serializes as before.
    reader: Arc<Mutex<Connection>>,
}

impl Store {
    /// Opens/creates `<dir>/file-index.db`, migrating older schemas and
    /// enabling WAL. The directory is created if it does not exist yet.
    pub fn open(dir: &Path) -> rusqlite::Result<Store> {
        // Connection::open reports the failure itself if creating the
        // directory did not succeed.
        let _ = std::fs::create_dir_all(dir);
        let database = dir.join("file-index.db");
        let mut conn = Connection::open(&database)?;
        // The pragma returns the mode it selected; anything but "wal" means
        // the volume cannot use it (a network share), in which case queries
        // share the writer connection below.
        let journal_mode: String =
            conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // Both folded columns are compared byte-for-byte. SQLite's LIKE folds
        // ASCII case by default, which would both hide index use on the path
        // range and diverge from `fold()` on Linux.
        conn.pragma_update(None, "case_sensitive_like", true)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        migrate(&mut conn)?;
        // The staging table is bounded by one upsert batch; keeping it in
        // memory avoids disk temporaries during a full crawl.
        conn.execute_batch("PRAGMA temp_store = MEMORY;")?;
        enable_mmap(&conn);
        // Per-writer staging table for batch upserts: the FTS index is
        // maintained set-wise from it instead of through per-row triggers.
        // WITHOUT ROWID avoids a second B-tree keyed by an integer rowid.
        conn.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS entries_stage(
                 path        TEXT PRIMARY KEY,
                 name        TEXT NOT NULL,
                 name_folded TEXT NOT NULL,
                 parent      TEXT NOT NULL,
                 path_folded TEXT NOT NULL,
                 is_dir      INTEGER NOT NULL,
                 frn         BLOB,
                 old_rowid   INTEGER,
                 old_folded  TEXT
             ) WITHOUT ROWID;",
        )?;
        let wal = journal_mode.eq_ignore_ascii_case("wal");
        let conn = Arc::new(Mutex::new(conn));
        let reader = if wal {
            match open_reader(&database) {
                Ok(reader) => Arc::new(Mutex::new(reader)),
                Err(error) => {
                    log::warn!(
                        "file index reader connection unavailable, sharing the writer: {error}"
                    );
                    Arc::clone(&conn)
                }
            }
        } else {
            Arc::clone(&conn)
        };
        Ok(Store { conn, reader })
    }

    /// Atomic batch upsert. An empty batch commits nothing and succeeds.
    pub fn upsert(&self, batch: &[Entry]) -> rusqlite::Result<()> {
        if batch.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        upsert_rows(&tx, batch)?;
        tx.commit()
    }

    /// Atomic batch delete by exact path. Paths that are not indexed are
    /// skipped, not an error — a watcher may report a removal for something
    /// the crawl never reached.
    pub fn remove(&self, paths: &[String]) -> rusqlite::Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        {
            let mut find = tx.prepare("SELECT rowid, name_folded FROM entries WHERE path = ?1")?;
            let mut fts_delete = tx.prepare(
                "INSERT INTO entries_name_fts(entries_name_fts, rowid, name_folded)
                 VALUES('delete', ?1, ?2)",
            )?;
            let mut delete = tx.prepare("DELETE FROM entries WHERE path = ?1")?;
            for path in paths {
                let found = find
                    .query_row(params![path], |row| {
                        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                    })
                    .optional()?;
                if let Some((rowid, name_folded)) = found {
                    fts_delete.execute(params![rowid, name_folded])?;
                    delete.execute(params![path])?;
                }
            }
        }
        tx.commit()
    }

    /// Moves a subtree: `from` itself and everything under it is re-pathed to
    /// `to`. The moved entry's own `name`/`parent` are fixed up, direct
    /// children get `parent = to`, and deeper descendants keep their relative
    /// shape. Renaming to itself is a no-op. Entries not under `from` are
    /// left alone.
    pub fn rename(&self, from: &str, to: &str) -> rusqlite::Result<()> {
        if fold(from) == fold(to) {
            return Ok(());
        }
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let mut args: Vec<Value> = Vec::new();
        let pred = subtree_predicate(from, "path_folded", &mut args);
        let rows: Vec<(String, String, bool, Option<u128>)> = {
            let mut stmt = tx.prepare(&format!(
                "SELECT path, parent, is_dir, frn FROM entries WHERE {pred}"
            ))?;
            let found = stmt
                .query_map(params_from_iter(args.iter()), |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)? != 0,
                        frn_from_blob(row.get::<_, Option<Vec<u8>>>(3)?),
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            found
        };
        if rows.is_empty() {
            return tx.commit();
        }
        // The moved entry's own name and parent come from the destination,
        // not from the source spelling.
        let (to_parent, to_name) = split_last(to);
        let mut updates: Vec<Entry> = Vec::with_capacity(rows.len());
        // Descendants are stripped against `from` plus its separator, so a
        // suffix never starts with one and [`join_under` glues exactly one.
        let from_sep = if from.ends_with(|c| is_sep(c)) {
            from.to_owned()
        } else {
            format!("{from}{}", std::path::MAIN_SEPARATOR)
        };
        let from_folded = fold(from);
        for (path, parent, is_dir, frn) in rows {
            let suffix = match strip_prefix_folded(&path, &from_sep) {
                Some(suffix) => suffix,
                // The moved entry itself: `from` verbatim, no separator.
                None if fold(&path) == from_folded => "",
                // Matched the subtree predicate but not the prefix strip:
                // only possible if the caller passed a non-canonical `from`.
                None => continue,
            };
            if suffix.is_empty() {
                updates.push(Entry {
                    path: to.to_owned(),
                    name: to_name.clone(),
                    parent: to_parent.clone(),
                    is_dir,
                    frn,
                });
                continue;
            }
            updates.push(Entry {
                path: join_under(to, suffix),
                name: path
                    .rsplit(|c| is_sep(c))
                    .next()
                    .unwrap_or_default()
                    .to_owned(),
                parent: if fold(&parent) == from_folded {
                    // A direct child's parent is the destination itself.
                    to.to_owned()
                } else {
                    match strip_prefix_folded(&parent, &from_sep) {
                        Some(parent_suffix) => join_under(to, parent_suffix),
                        // Parent outside the subtree cannot happen for a
                        // path inside it; keep the row's shape untouched.
                        None => continue,
                    }
                },
                is_dir,
                frn,
            });
        }
        {
            delete_fts_for_predicate(&tx, &pred, &args)?;
            let mut stmt = tx.prepare(&format!("DELETE FROM entries WHERE {pred}"))?;
            stmt.execute(params_from_iter(args.iter()))?;
        }
        upsert_rows(&tx, &updates)?;
        tx.commit()
    }

    /// Paths whose *name* contains `text` (case per platform), under one of
    /// `roots`, at most `limit` of them.
    ///
    /// Three or more characters are answered by the trigram index (the LIKE
    /// still proves the match exactly, so escaping and case rules stay those
    /// of the folded column); shorter queries cannot form a trigram and scan
    /// `name_folded` directly. Both forms push the root condition into SQL and
    /// stop at `limit`. Errors are logged, never propagated into the search
    /// hot path; a failing query answers with whatever it collected.
    pub fn query(&self, text: &str, roots: &[String], limit: usize) -> Vec<String> {
        self.query_with_kind(text, roots, limit)
            .into_iter()
            .map(|(path, _)| path)
            .collect()
    }

    /// [`Self::query`] with each row's directory bit, so a caller that ranks
    /// candidates before statting them can still order directories ahead of
    /// files.
    pub fn query_with_kind(
        &self,
        text: &str,
        roots: &[String],
        limit: usize,
    ) -> Vec<(String, bool)> {
        if limit == 0 || roots.is_empty() || text.is_empty() {
            return Vec::new();
        }
        let folded = fold(text);
        let pattern = format!("%{}%", escape_like(&folded));
        let mut args: Vec<Value> = Vec::new();
        let roots_sql = roots_predicate(roots, "entries.path_folded", &mut args);
        let sql = if folded.chars().count() >= FTS_MIN_CHARS {
            let match_arg = bind_text(&mut args, fts_trigram_query(&folded));
            // The LIKE stays after MATCH: it proves the literal substring
            // (and its escaping) on the rows the index nominated.
            let like_arg = bind_text(&mut args, pattern);
            args.push(Value::Integer(limit as i64));
            let limit_arg = format!("?{}", args.len());
            format!(
                "SELECT entries.path, entries.is_dir FROM entries_name_fts \
                 JOIN entries ON entries.rowid = entries_name_fts.rowid \
                 WHERE entries_name_fts MATCH {match_arg} \
                   AND entries.name_folded LIKE {like_arg} ESCAPE '\\' \
                   AND {roots_sql} LIMIT {limit_arg}"
            )
        } else {
            let like_arg = bind_text(&mut args, pattern);
            args.push(Value::Integer(limit as i64));
            let limit_arg = format!("?{}", args.len());
            format!(
                "SELECT entries.path, entries.is_dir FROM entries NOT INDEXED \
                 WHERE entries.name_folded LIKE {like_arg} ESCAPE '\\' \
                   AND {roots_sql} LIMIT {limit_arg}"
            )
        };
        let conn = self.read();
        let mut out = Vec::new();
        let mut stmt = match conn.prepare(&sql) {
            Ok(stmt) => stmt,
            Err(error) => {
                log::warn!("file index query prepare failed: {error}");
                return out;
            }
        };
        let rows = match stmt.query_map(params_from_iter(args.iter()), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? != 0))
        }) {
            Ok(rows) => rows,
            Err(error) => {
                log::warn!("file index query failed: {error}");
                return out;
            }
        };
        for row in rows {
            match row {
                Ok(entry) => {
                    out.push(entry);
                    if out.len() >= limit {
                        break;
                    }
                }
                Err(error) => {
                    log::warn!("file index row read failed: {error}");
                    break;
                }
            }
        }
        out
    }

    /// Streams indexed paths under `roots` matching the coarse SQLite filename/extension
    /// plan derived from `query` until `accept` returns [`ControlFlow::Break(())`].
    ///
    /// Every branch is narrowed with an FTS5 phrase built from its longest
    /// literal LIKE run when one exists (three or more characters); the LIKE
    /// clauses stay in the SQL and decide the exact answer. Branches made only
    /// of short literals fall back to scanning the folded column.
    pub fn query_advanced(
        &self,
        query: &SearchQuery,
        roots: &[String],
        mut accept: impl FnMut(&str) -> ControlFlow<()>,
    ) {
        if roots.is_empty() || query.is_empty() {
            return;
        }
        let mut args: Vec<Value> = Vec::new();
        let roots_sql = roots_predicate(roots, "entries.path_folded", &mut args);
        let mut branch_sql: Option<String> = None;
        let mut fts_match: Option<String> = None;
        if let Some(branches) = query.index_candidate_branches() {
            let mut rendered = Vec::with_capacity(branches.len());
            let mut phrases = Vec::with_capacity(branches.len());
            let mut every_branch_has_phrase = true;
            for branch in &branches {
                let mut parts = Vec::with_capacity(branch.len());
                let mut longest_literal: Option<String> = None;
                for clause in branch {
                    match clause {
                        IndexNameClause::PositiveLike(pattern) => {
                            let arg = bind_text(&mut args, pattern.clone());
                            parts.push(format!("entries.name_folded LIKE {arg} ESCAPE '\\'"));
                            if let Some(run) = longest_like_literal_run(pattern) {
                                if longest_literal
                                    .as_ref()
                                    .map_or(true, |best| run.chars().count() > best.chars().count())
                                {
                                    longest_literal = Some(run);
                                }
                            }
                        }
                        IndexNameClause::ExcludeLike(pattern) => {
                            let arg = bind_text(&mut args, pattern.clone());
                            parts.push(format!("entries.name_folded NOT LIKE {arg} ESCAPE '\\'"));
                        }
                    }
                }
                if !parts.is_empty() {
                    rendered.push(format!("({})", parts.join(" AND ")));
                }
                match longest_literal {
                    Some(run) => phrases.push(fts_trigram_query(&run)),
                    None => every_branch_has_phrase = false,
                }
            }
            if !rendered.is_empty() {
                branch_sql = Some(format!("({})", rendered.join(" OR ")));
            }
            if every_branch_has_phrase && !phrases.is_empty() {
                fts_match = Some(phrases.join(" OR "));
            }
        }
        let sql = match fts_match {
            Some(expression) => {
                let match_arg = bind_text(&mut args, expression);
                let mut sql = format!(
                    "SELECT entries.path FROM entries_name_fts \
                     JOIN entries ON entries.rowid = entries_name_fts.rowid \
                     WHERE entries_name_fts MATCH {match_arg} AND {roots_sql}"
                );
                if let Some(branch) = &branch_sql {
                    sql.push_str(&format!(" AND {branch}"));
                }
                sql
            }
            None => {
                let mut sql =
                    format!("SELECT entries.path FROM entries NOT INDEXED WHERE {roots_sql}");
                if let Some(branch) = &branch_sql {
                    sql.push_str(&format!(" AND {branch}"));
                }
                sql
            }
        };
        let conn = self.read();
        let mut stmt = match conn.prepare(&sql) {
            Ok(stmt) => stmt,
            Err(error) => {
                log::warn!("file index advanced query prepare failed: {error}");
                return;
            }
        };
        let rows =
            match stmt.query_map(params_from_iter(args.iter()), |row| row.get::<_, String>(0)) {
                Ok(rows) => rows,
                Err(error) => {
                    log::warn!("file index advanced query failed: {error}");
                    return;
                }
            };
        for row in rows {
            let Ok(path) = row else {
                break;
            };
            if accept(&path).is_break() {
                break;
            }
        }
    }

    /// Records whether a root's initial population finished. Uncovering does
    /// not delete entries — the re-crawl's upserts replace them.
    pub fn mark_root(&self, root: &str, covered: bool) -> rusqlite::Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO roots(root, covered, touched) VALUES(?1, ?2, ?3)
             ON CONFLICT(root) DO UPDATE
                 SET covered = excluded.covered, touched = excluded.touched",
            params![root, i64::from(covered), now_millis()],
        )?;
        Ok(())
    }

    /// Every covered root. Whether a root is *usable* for a query path is
    /// the caller's call — that is exactly what [`is_under`] answers.
    pub fn covered_roots(&self) -> Vec<String> {
        let conn = self.read();
        match conn
            .prepare("SELECT root FROM roots WHERE covered != 0 ORDER BY root")
            .and_then(|mut stmt| {
                stmt.query_map([], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            }) {
            Ok(roots) => roots,
            Err(error) => {
                log::warn!("file index root read failed: {error}");
                Vec::new()
            }
        }
    }

    /// Deletes a root's flag *and* every entry under it. The next crawl
    /// starts from a blank slate for that root.
    pub fn forget_root(&self, root: &str) -> rusqlite::Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        forget_subtree(&tx, root)?;
        tx.commit()
    }

    /// Deletes every named path's subtree in one transaction.
    ///
    /// A watcher burst reports many removed children at once; committing each
    /// path separately turned a delete burst into one SQLite transaction per
    /// entry. The per-path statements are the same [`forget_root`] runs.
    pub fn forget_paths(&self, paths: &[String]) -> rusqlite::Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        for path in paths {
            forget_subtree(&tx, path)?;
        }
        tx.commit()
    }

    /// Persists where a volume's journal reader stands.
    ///
    /// Writing the position *after* applying the records it covers (and
    /// before the reader blocks for more) is what makes the next start
    /// incremental: the restart replays from `next_usn`, so the window
    /// between an applied record and a commit can only repeat work, never
    /// lose it. `root_frn` is stored as lowercase hex because SQLite's
    /// INTEGER is signed 64-bit and a ReFS ID needs all 128.
    pub fn set_volume_cursor(
        &self,
        root: &str,
        journal_id: u64,
        next_usn: i64,
        root_frn: u128,
    ) -> rusqlite::Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO volumes(root, journal_id, next_usn, root_frn, indexed_at)
             VALUES(?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(root) DO UPDATE
                 SET journal_id = excluded.journal_id,
                     next_usn   = excluded.next_usn,
                     root_frn   = excluded.root_frn,
                     indexed_at = excluded.indexed_at",
            params![
                root,
                // Bit-reinterpreted, not range-checked: journal ids are
                // opaque 64-bit values and may carry the high bit.
                journal_id as i64,
                next_usn,
                format!("{root_frn:032x}"),
                now_millis()
            ],
        )?;
        Ok(())
    }

    /// The persisted progress of an unfinished MFT sweep for `root`.
    /// Corrupt rows answer `None`, which discards the staging and starts over.
    pub fn sweep_scan(&self, root: &str) -> Option<SweepScan> {
        let conn = self.read();
        let row = conn.query_row(
            "SELECT journal_id, max_usn, next_usn, phase, next_frn, root_frn
             FROM sweep_scans WHERE root = ?1",
            params![root],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, String>(5)?,
                ))
            },
        );
        match row {
            Ok((journal_id, max_usn, next_usn, phase, next_frn, root_frn)) => {
                let phase = SweepPhase::from_i64(phase)?;
                let root_frn = if root_frn.is_empty() {
                    None
                } else {
                    Some(u128::from_str_radix(&root_frn, 16).ok()?)
                };
                Some(SweepScan {
                    journal_id: journal_id as u64,
                    max_usn,
                    next_usn,
                    phase,
                    next_frn: next_frn as u64,
                    root_frn,
                })
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(error) => {
                log::warn!("file index sweep progress read failed: {error}");
                None
            }
        }
    }

    /// Writes (or replaces) the progress of a staged sweep.
    pub fn set_sweep_scan(&self, root: &str, scan: &SweepScan) -> rusqlite::Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO sweep_scans(
                 root, journal_id, max_usn, next_usn, phase, next_frn, root_frn, updated_at
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(root) DO UPDATE SET
                 journal_id = excluded.journal_id,
                 max_usn    = excluded.max_usn,
                 next_usn   = excluded.next_usn,
                 phase      = excluded.phase,
                 next_frn   = excluded.next_frn,
                 root_frn   = excluded.root_frn,
                 updated_at = excluded.updated_at",
            params![
                root,
                scan.journal_id as i64,
                scan.max_usn,
                scan.next_usn,
                scan.phase as i64,
                scan.next_frn as i64,
                scan.root_frn
                    .map(|frn| format!("{frn:032x}"))
                    .unwrap_or_default(),
                now_millis()
            ],
        )?;
        Ok(())
    }

    /// Stages one page of directory records and advances the sweep cursor in
    /// the same transaction, so an interruption can only replay the page,
    /// never skip it.
    pub fn append_sweep_dirs(
        &self,
        root: &str,
        dirs: &[SweepDir],
        next_frn: u64,
    ) -> rusqlite::Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        {
            let mut insert = tx.prepare(
                "INSERT OR REPLACE INTO sweep_dirs(root, frn, parent, name)
                 VALUES(?1, ?2, ?3, ?4)",
            )?;
            for dir in dirs {
                let frn = dir.frn.to_le_bytes();
                let parent = dir.parent.to_le_bytes();
                insert.execute(params![root, &frn[..], &parent[..], dir.name])?;
            }
            tx.execute(
                "UPDATE sweep_scans SET next_frn = ?2, updated_at = ?3 WHERE root = ?1",
                params![root, next_frn as i64, now_millis()],
            )?;
        }
        tx.commit()
    }

    /// Loads every staged directory record for `root`.
    pub fn load_sweep_dirs(&self, root: &str) -> rusqlite::Result<Vec<SweepDir>> {
        let conn = self.read();
        let mut stmt = conn.prepare("SELECT frn, parent, name FROM sweep_dirs WHERE root = ?1")?;
        let found = stmt.query_map(params![root], |row| {
            let frn: Vec<u8> = row.get(0)?;
            let parent: Vec<u8> = row.get(1)?;
            let name: String = row.get(2)?;
            let frn = frn_from_blob(Some(frn)).ok_or(rusqlite::Error::InvalidQuery)?;
            let parent = frn_from_blob(Some(parent)).ok_or(rusqlite::Error::InvalidQuery)?;
            Ok(SweepDir { frn, parent, name })
        })?;
        found.collect()
    }

    /// Advances pass 2's file continuation after its page's rows committed.
    pub fn advance_sweep(&self, root: &str, next_frn: u64) -> rusqlite::Result<()> {
        let conn = self.lock();
        conn.execute(
            "UPDATE sweep_scans SET next_frn = ?2, updated_at = ?3 WHERE root = ?1",
            params![root, next_frn as i64, now_millis()],
        )?;
        Ok(())
    }

    /// Drops the staging rows and progress for `root`.
    pub fn clear_sweep(&self, root: &str) -> rusqlite::Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM sweep_dirs WHERE root = ?1", params![root])?;
        tx.execute("DELETE FROM sweep_scans WHERE root = ?1", params![root])?;
        tx.commit()
    }

    /// The persisted journal position for `root`, when one was written and
    /// still parses. A corrupt row answers `None`, which costs one re-sweep
    /// and never a wrong index.
    pub fn volume_cursor(&self, root: &str) -> Option<VolumeCursor> {
        let conn = self.read();
        let row = conn.query_row(
            "SELECT journal_id, next_usn, root_frn FROM volumes WHERE root = ?1",
            params![root],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        );
        match row {
            Ok((journal_id, next_usn, root_frn)) => {
                let root_frn = u128::from_str_radix(&root_frn, 16).ok()?;
                Some(VolumeCursor {
                    journal_id: journal_id as u64,
                    next_usn,
                    root_frn,
                })
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(error) => {
                log::warn!("file index volume cursor read failed: {error}");
                None
            }
        }
    }

    /// Drops a volume's persisted position. Called when a warm resume is
    /// impossible and the fresh sweep fails too, so the next start does not
    /// try to resume from a position whose rows are gone.
    pub fn clear_volume_cursor(&self, root: &str) {
        let conn = self.lock();
        if let Err(error) = conn.execute("DELETE FROM volumes WHERE root = ?1", params![root]) {
            log::warn!("file index volume cursor delete failed: {error}");
        }
    }

    /// The path indexed for `frn`, if any row carries that file reference
    /// number. The journal watcher asks this first for every record; a miss
    /// falls back to opening the file by ID.
    pub fn path_of_frn(&self, frn: u128) -> Option<String> {
        let conn = self.read();
        let bytes = frn.to_le_bytes();
        match conn.query_row(
            "SELECT path FROM entries WHERE frn = ?1 LIMIT 1",
            params![&bytes[..]],
            |row| row.get::<_, String>(0),
        ) {
            Ok(path) => Some(path),
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(error) => {
                log::warn!("file index FRN lookup failed: {error}");
                None
            }
        }
    }

    /// Removes `path` itself and, for a directory, every row beneath it.
    ///
    /// A journal delete reports only the top of a directory tree, so the
    /// subtree sweep is the caller's intention, not a convenience. One
    /// transaction, like every other mutation: a crash cannot leave a
    /// directory's children behind a deleted parent.
    pub fn remove_path(&self, path: &str, is_dir: bool) -> rusqlite::Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        if is_dir {
            let mut args = Vec::new();
            let pred = subtree_predicate(path, "path_folded", &mut args);
            delete_fts_for_predicate(&tx, &pred, &args)?;
            tx.execute(
                &format!("DELETE FROM entries WHERE {pred}"),
                params_from_iter(args.iter()),
            )?;
        } else {
            let found = tx
                .query_row(
                    "SELECT rowid, name_folded FROM entries WHERE path = ?1",
                    params![path],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
                )
                .optional()?;
            if let Some((rowid, name_folded)) = found {
                tx.execute(
                    "INSERT INTO entries_name_fts(entries_name_fts, rowid, name_folded)
                     VALUES('delete', ?1, ?2)",
                    params![rowid, name_folded],
                )?;
                tx.execute("DELETE FROM entries WHERE path = ?1", params![path])?;
            }
        }
        tx.commit()
    }

    /// Test-only row count for the real-machine probes.
    #[cfg(test)]
    pub fn count_entries(&self) -> i64 {
        self.read()
            .query_row("SELECT COUNT(*) FROM entries", [], |row| row.get(0))
            .unwrap_or(0)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        // A panic while holding the connection would poison it for every
        // clone; rusqlite errors are values, so the only realistic poison
        // is a bug, and carrying on beats refusing every future query.
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn read(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.reader
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Whether `path` is `root` itself or something inside it: `root` followed by
/// a separator, then the rest. Volume roots (`C:\`, `/`) keep their trailing
/// separator, so "under the root" is the plain prefix test there. Comparison
/// follows the platform's case rules, because the file system's do.
pub(crate) fn is_under(path: &str, root: &str) -> bool {
    let path = fold(path);
    let root = fold(root);
    let root = root.trim_end_matches(|c| is_sep(c));
    if root.is_empty() {
        // Root is a bare separator: every absolute path is under it.
        return path.starts_with(|c: char| is_sep(c));
    }
    if path == root {
        return true;
    }
    match path.get(..root.len()) {
        Some(prefix) if prefix == root => path[root.len()..].starts_with(|c: char| is_sep(c)),
        _ => false,
    }
}

/// Folds `text` for comparison: case-insensitive on the platforms whose file
/// systems are (Windows, macOS), verbatim elsewhere. `#[cfg]`-selected so
/// the behaviour is pinned per platform rather than by a runtime check.
#[cfg(any(windows, target_os = "macos"))]
fn fold(text: &str) -> String {
    text.to_lowercase()
}

#[cfg(not(any(windows, target_os = "macos")))]
fn fold(text: &str) -> String {
    text.to_owned()
}

/// Whether `c` is a path separator. Native-separator canonical paths never
/// mix separators, but the incoming query side (roots, `from`/`to`) is
/// user-adjacent, and on Windows accepting both spellings costs nothing.
fn is_sep(c: char) -> bool {
    if cfg!(windows) {
        c == '\\' || c == '/'
    } else {
        c == '/'
    }
}

/// Splits a canonical path into its containing directory and last component.
/// A volume root (`C:\`, `/`) has no parent: the answer is `("", path)`.
fn split_last(path: &str) -> (String, String) {
    match path.rfind(|c| is_sep(c)) {
        None => (String::new(), path.to_owned()),
        Some(idx) => {
            let name = &path[idx + 1..];
            if name.is_empty() {
                return (String::new(), path.to_owned());
            }
            let before = &path[..idx];
            let parent = if before.is_empty() || is_drive_prefix(before) {
                // The separator belongs to the parent: `/a` sits in `/`,
                // `C:\Users` sits in `C:\`.
                path[..idx + 1].to_owned()
            } else {
                before.to_owned()
            };
            (parent, name.to_owned())
        }
    }
}

/// `C:` — the tail of a Windows volume root, whose separator is part of it.
fn is_drive_prefix(text: &str) -> bool {
    cfg!(windows) && text.len() == 2 && text.ends_with(':')
}

/// Glues `suffix` (no leading separator) onto `to` exactly once.
fn join_under(to: &str, suffix: &str) -> String {
    if to.ends_with(|c: char| is_sep(c)) {
        format!("{to}{suffix}")
    } else {
        format!("{to}{}{suffix}", std::path::MAIN_SEPARATOR)
    }
}

/// `path` minus the `prefix` characters, compared folded; `None` when `path`
/// does not start with `prefix`. Only used by [`Store::rename`], where the
/// source spelling of a path can differ in case from what the watcher
/// reported.
fn strip_prefix_folded<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    let mut end = 0usize;
    for want in prefix.chars() {
        let got = path[end..].chars().next()?;
        end += got.len_utf8();
        if fold(&path[end - got.len_utf8()..end]) != fold(&want.to_string()) {
            return None;
        }
    }
    Some(&path[end..])
}

/// Creates or upgrades the schema: folded columns, the folded path index, the
/// FTS5 trigram table and its maintenance triggers. Everything runs in one
/// transaction, so an interrupted upgrade leaves the previous schema whole.
fn migrate(conn: &mut Connection) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS entries(
             path        TEXT PRIMARY KEY,
             name        TEXT NOT NULL,
             name_folded TEXT NOT NULL DEFAULT '',
             parent      TEXT NOT NULL,
             path_folded TEXT NOT NULL DEFAULT '',
             is_dir      INTEGER NOT NULL,
             frn         BLOB
         );
         CREATE TABLE IF NOT EXISTS roots(
             root    TEXT PRIMARY KEY,
             covered INTEGER NOT NULL,
             touched INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS volumes(
             root       TEXT PRIMARY KEY,
             journal_id INTEGER NOT NULL,
             next_usn   INTEGER NOT NULL,
             root_frn   TEXT NOT NULL,
             indexed_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS sweep_scans(
             root       TEXT PRIMARY KEY,
             journal_id INTEGER NOT NULL,
             max_usn    INTEGER NOT NULL,
             next_usn   INTEGER NOT NULL,
             phase      INTEGER NOT NULL,
             next_frn   INTEGER NOT NULL,
             root_frn   TEXT NOT NULL DEFAULT '',
             updated_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS sweep_dirs(
             root   TEXT NOT NULL,
             frn    BLOB NOT NULL,
             parent BLOB NOT NULL,
             name   TEXT NOT NULL,
             PRIMARY KEY(root, frn)
         ) WITHOUT ROWID;",
    )?;
    // A database created before `frn` existed keeps its `entries` table;
    // `CREATE TABLE IF NOT EXISTS` cannot add the column. `PRAGMA table_info`
    // is the portable way to tell the two apart.
    if !has_column(&tx, "entries", "frn")? {
        tx.execute("ALTER TABLE entries ADD COLUMN frn BLOB", [])?;
    }
    let mut needs_rebuild = false;
    if !has_column(&tx, "entries", "name_folded")? {
        tx.execute(
            "ALTER TABLE entries ADD COLUMN name_folded TEXT NOT NULL DEFAULT ''",
            [],
        )?;
        needs_rebuild = true;
    }
    if !has_column(&tx, "entries", "path_folded")? {
        tx.execute(
            "ALTER TABLE entries ADD COLUMN path_folded TEXT NOT NULL DEFAULT ''",
            [],
        )?;
        needs_rebuild = true;
    }
    tx.execute_batch("CREATE INDEX IF NOT EXISTS entries_frn ON entries(frn);")?;
    let missing_folded: i64 = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM entries WHERE name_folded = '' OR path_folded = '')",
        [],
        |row| row.get(0),
    )?;
    if missing_folded != 0 {
        needs_rebuild = true;
        backfill_folded(&tx)?;
    }
    let fts_existed: i64 = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master \
         WHERE type = 'table' AND name = 'entries_name_fts')",
        [],
        |row| row.get(0),
    )?;
    // `detail = 'none'` drops position lists: queries only need to know the
    // document holds every trigram, and the SQL LIKE clause proves adjacency.
    tx.execute_batch(
        "CREATE VIRTUAL TABLE IF NOT EXISTS entries_name_fts USING fts5(
             name_folded,
             content = 'entries',
             content_rowid = 'rowid',
             detail = 'none',
             tokenize = 'trigram case_sensitive 1'
         );",
    )?;
    if needs_rebuild || fts_existed == 0 {
        tx.execute(
            "INSERT INTO entries_name_fts(entries_name_fts) VALUES('rebuild')",
            [],
        )?;
    }
    tx.commit()
}

/// Fills the folded columns of rows written before they existed.
#[cfg(not(any(windows, target_os = "macos")))]
fn backfill_folded(conn: &Connection) -> rusqlite::Result<()> {
    // `fold` is the identity there, so the backfill is one SQL statement.
    conn.execute(
        "UPDATE entries SET name_folded = name, path_folded = path
         WHERE name_folded = '' OR path_folded = ''",
        [],
    )?;
    Ok(())
}

/// Fills the folded columns of rows written before they existed.
#[cfg(any(windows, target_os = "macos"))]
fn backfill_folded(conn: &Connection) -> rusqlite::Result<()> {
    let mut last_rowid = i64::MIN;
    loop {
        let batch: Vec<(i64, String, String)> = {
            let mut stmt = conn.prepare(
                "SELECT rowid, name, path FROM entries
                 WHERE rowid > ?1 AND (name_folded = '' OR path_folded = '')
                 ORDER BY rowid LIMIT 5000",
            )?;
            stmt.query_map(params![last_rowid], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        if batch.is_empty() {
            break;
        }
        last_rowid = batch.last().map(|row| row.0).unwrap_or(last_rowid);
        let mut stmt =
            conn.prepare("UPDATE entries SET name_folded = ?1, path_folded = ?2 WHERE rowid = ?3")?;
        for (rowid, name, path) in batch {
            stmt.execute(params![fold(&name), fold(&path), rowid])?;
        }
    }
    Ok(())
}

fn open_reader(database: &Path) -> rusqlite::Result<Connection> {
    let reader = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    reader.pragma_update(None, "case_sensitive_like", true)?;
    reader.busy_timeout(Duration::from_secs(5))?;
    enable_mmap(&reader);
    Ok(reader)
}

/// Maps up to [`MMAP_BYTES`] of the database for reads. A filesystem or
/// build without mmap support keeps the pager path; the pragma is only a
/// read-side hint, so its failure must not stop the index from opening.
fn enable_mmap(conn: &Connection) {
    if let Err(error) = conn.pragma_update(None, "mmap_size", MMAP_BYTES) {
        log::debug!("SQLite mmap unavailable: {error}");
    }
}

/// Inserts/replaces `batch` inside the caller's transaction and keeps the
/// trigram index in step: rows whose folded name changes lose their old index
/// entry, every new or renamed row is indexed once, and metadata-only updates
/// leave the index untouched. The staging table deduplicates repeated paths
/// (the last row wins, as a sequential upsert would).
fn upsert_rows(tx: &rusqlite::Transaction<'_>, batch: &[Entry]) -> rusqlite::Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    tx.execute("DELETE FROM entries_stage", [])?;
    {
        let mut stage = tx.prepare(
            "INSERT OR REPLACE INTO entries_stage(
                 path, name, name_folded, parent, path_folded, is_dir, frn
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for entry in batch {
            // `as_ref` hands rusqlite a borrowed 16-byte slice, so a
            // populated FRN costs no allocation per row.
            let frn = entry.frn.map(u128::to_le_bytes);
            // Where folding is the identity (Linux) the folded columns bind
            // the row's own strings; only Windows/macOS lower-case-allocate.
            #[cfg(any(windows, target_os = "macos"))]
            let (name_folded, path_folded) = (fold(&entry.name), fold(&entry.path));
            #[cfg(not(any(windows, target_os = "macos")))]
            let (name_folded, path_folded) = (&entry.name, &entry.path);
            stage.execute(params![
                entry.path,
                entry.name,
                name_folded,
                entry.parent,
                path_folded,
                i64::from(entry.is_dir),
                frn.as_ref().map(|bytes| &bytes[..])
            ])?;
        }
    }
    tx.execute(
        "UPDATE entries_stage
         SET (old_rowid, old_folded) = (
             SELECT rowid, name_folded FROM entries
             WHERE entries.path = entries_stage.path
         )",
        [],
    )?;
    tx.execute(
        "INSERT INTO entries_name_fts(entries_name_fts, rowid, name_folded)
         SELECT 'delete', old_rowid, old_folded FROM entries_stage
         WHERE old_rowid IS NOT NULL AND old_folded IS NOT name_folded",
        [],
    )?;
    tx.execute(
        "INSERT INTO entries(path, name, name_folded, parent, path_folded, is_dir, frn)
         SELECT path, name, name_folded, parent, path_folded, is_dir, frn
         FROM entries_stage WHERE true
         ON CONFLICT(path) DO UPDATE SET
             name        = excluded.name,
             name_folded = excluded.name_folded,
             parent      = excluded.parent,
             path_folded = excluded.path_folded,
             is_dir      = excluded.is_dir,
             frn         = excluded.frn",
        [],
    )?;
    tx.execute(
        "INSERT INTO entries_name_fts(rowid, name_folded)
         SELECT entries.rowid, entries_stage.name_folded
         FROM entries_stage CROSS JOIN entries ON entries.path = entries_stage.path
         WHERE entries_stage.old_rowid IS NULL
            OR entries_stage.old_folded IS NOT entries_stage.name_folded",
        [],
    )?;
    Ok(())
}

/// Deletes one path's subtree, its FTS rows and any roots/volumes rows named
/// after it, inside the caller's transaction.
fn forget_subtree(tx: &rusqlite::Transaction<'_>, path: &str) -> rusqlite::Result<()> {
    let mut args = Vec::new();
    let pred = subtree_predicate(path, "path_folded", &mut args);
    delete_fts_for_predicate(tx, &pred, &args)?;
    tx.execute(
        &format!("DELETE FROM entries WHERE {pred}"),
        params_from_iter(args.iter()),
    )?;
    tx.execute("DELETE FROM roots WHERE root = ?1", params![path])?;
    tx.execute("DELETE FROM volumes WHERE root = ?1", params![path])?;
    Ok(())
}

/// Deletes the trigram index entries for every row matching `predicate`.
fn delete_fts_for_predicate(
    tx: &rusqlite::Transaction<'_>,
    predicate: &str,
    args: &[Value],
) -> rusqlite::Result<()> {
    tx.execute(
        &format!(
            "INSERT INTO entries_name_fts(entries_name_fts, rowid, name_folded)
             SELECT 'delete', rowid, name_folded FROM entries WHERE {predicate}"
        ),
        params_from_iter(args.iter()),
    )?;
    Ok(())
}

/// SQL predicate matching any of `roots` or anything under them, against a
/// folded path column. Bindings are appended to `args`.
fn roots_predicate(roots: &[String], column: &str, args: &mut Vec<Value>) -> String {
    let joined = roots
        .iter()
        .map(|root| subtree_predicate(root, column, args))
        .collect::<Vec<_>>()
        .join(" OR ");
    format!("({joined})")
}

/// Predicate matching `root` itself and everything under it, comparing
/// `column` (a column of folded paths) with prefix range bounds, mirroring
/// [`is_under`]. The prefix ends in a path separator, so its last byte can be
/// incremented to form the exclusive upper bound.
fn subtree_predicate(root: &str, column: &str, args: &mut Vec<Value>) -> String {
    let folded = fold(root);
    let trimmed = folded.trim_end_matches(|c: char| is_sep(c));
    let sep = if cfg!(windows) { '\\' } else { '/' };
    let prefix = format!("{trimmed}{sep}");
    let upper = prefix_upper_bound(&prefix);
    let lower_arg = bind_text(args, prefix);
    let upper_arg = bind_text(args, upper);
    let range = format!("({column} >= {lower_arg} AND {column} < {upper_arg})");
    if trimmed.is_empty() {
        range
    } else {
        let exact_arg = bind_text(args, trimmed);
        format!("({column} = {exact_arg} OR {range})")
    }
}

fn prefix_upper_bound(prefix: &str) -> String {
    let mut bytes = prefix.as_bytes().to_vec();
    if let Some(last) = bytes.last_mut() {
        debug_assert!(*last < 0x7f);
        *last += 1;
    }
    String::from_utf8(bytes).expect("an incremented ASCII separator is UTF-8")
}

fn bind_text(args: &mut Vec<Value>, value: impl Into<String>) -> String {
    args.push(Value::Text(value.into()));
    format!("?{}", args.len())
}

/// The FTS5 MATCH expression for a literal string: every trigram of `text`
/// quoted and joined with AND. With `detail=none` a document matching the
/// expression contains all trigrams but not necessarily next to each other;
/// the caller's SQL LIKE clause re-checks the exact substring and escaping.
fn fts_trigram_query(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut terms: Vec<String> = Vec::new();
    for window in chars.windows(3) {
        let trigram: String = window.iter().collect();
        let quoted = format!("\"{}\"", trigram.replace('"', "\"\""));
        if !terms.contains(&quoted) {
            terms.push(quoted);
        }
    }
    terms.join(" AND ")
}

/// The longest literal run in a SQLite LIKE pattern using backslash as the
/// escape. `%` and `_` end a run; escaped characters are literal. Runs shorter
/// than [`FTS_MIN_CHARS`] are ignored.
fn longest_like_literal_run(pattern: &str) -> Option<String> {
    fn consider(best: &mut Option<String>, run: String) {
        if run.chars().count() >= FTS_MIN_CHARS
            && best.as_ref().map_or(true, |current| {
                run.chars().count() > current.chars().count()
            })
        {
            *best = Some(run);
        }
    }

    let mut best = None;
    let mut current = String::new();
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                if let Some(escaped) = chars.next() {
                    current.push(escaped);
                }
            }
            '%' | '_' => consider(&mut best, std::mem::take(&mut current)),
            _ => current.push(ch),
        }
    }
    consider(&mut best, current);
    best
}

/// Escapes LIKE's wildcard and escape characters so user text matches
/// literally. `%`, `_` and the escape character `\` itself.
fn escape_like(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '%' || c == '_' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// Whether `table` already carries `column` — the migration probe for a
/// database written before `frn` existed.
fn has_column(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The 128-bit FRN from its 16-byte little-endian column value. Anything
/// else is treated as absent: a malformed row only costs the fallback path.
fn frn_from_blob(bytes: Option<Vec<u8>>) -> Option<u128> {
    let bytes: [u8; 16] = bytes?.try_into().ok()?;
    Some(u128::from_le_bytes(bytes))
}

/// Whether two spellings denote the same path under the platform's case
/// rules. The journal watcher uses it to skip a rename that only re-cases a
/// name, where the row must be replaced rather than moved.
#[cfg(windows)]
pub(crate) fn same_path(a: &str, b: &str) -> bool {
    fold(a) == fold(b)
}

#[cfg(test)]
mod tests {
    use super::{Entry, Store, SweepDir, SweepPhase, SweepScan, fold, is_under, split_last};

    /// Case rules are a platform property, so the expectations are selected
    /// the same way the code is.
    fn folds_case() -> bool {
        cfg!(any(windows, target_os = "macos"))
    }

    fn sep() -> char {
        if cfg!(windows) { '\\' } else { '/' }
    }

    /// A volume root in canonical form, per platform.
    fn root() -> String {
        if cfg!(windows) {
            "C:\\".to_owned()
        } else {
            "/".to_owned()
        }
    }

    /// `root()` + components, native separators: the canonical form of the
    /// paths every caller stores.
    fn path(parts: &[&str]) -> String {
        let mut path = root();
        for part in parts {
            path.push_str(part);
            path.push(sep());
        }
        path.trim_end_matches(sep()).to_owned()
    }

    /// An entry for `path`, with the components derived the way the feeder
    /// derives them.
    fn entry(parts: &[&str], is_dir: bool) -> Entry {
        let path = path(parts);
        let (parent, name) = split_last(&path);
        Entry {
            path,
            name,
            parent,
            is_dir,
            frn: None,
        }
    }

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::TempDir::new().expect("create a temp dir");
        let store = Store::open(dir.path()).expect("open the store");
        (dir, store)
    }

    #[test]
    fn upsert_then_query_round_trips() {
        let (_dir, store) = store();
        store
            .upsert(&[
                entry(&["proj"], true),
                entry(&["proj", "readme.md"], false),
                entry(&["proj", "src"], true),
                entry(&["proj", "src", "main.rs"], false),
            ])
            .expect("upsert the batch");
        let found = store.query("readme", &[root()], 100);
        assert_eq!(found, vec![path(&["proj", "readme.md"])]);
        // The query is on the *name*, not the whole path: only the
        // directory itself is called "proj".
        assert_eq!(store.query("proj", &[root()], 100).len(), 1);
        // A re-upsert replaces rather than duplicates.
        let mut file = entry(&["proj", "readme.md"], false);
        file.name = "Readme.md".to_owned();
        store.upsert(&[file]).expect("re-upsert");
        assert_eq!(
            store.query("readme", &[root()], 100).len(),
            usize::from(folds_case())
        );
        assert_eq!(store.query("Readme", &[root()], 100).len(), 1);
    }

    #[test]
    fn empty_batches_are_ok() {
        let (_dir, store) = store();
        store.upsert(&[]).expect("an empty upsert commits nothing");
        store.remove(&[]).expect("an empty removal commits nothing");
        assert!(store.query("anything", &[root()], 10).is_empty());
    }

    #[test]
    fn batch_atomicity_lands_whole() {
        let (_dir, store) = store();
        let batch: Vec<Entry> = (0..50)
            .map(|i| {
                let mut path = root();
                path.push_str(&format!("dir-{i}.txt"));
                let (parent, name) = split_last(&path);
                Entry {
                    path,
                    name,
                    parent,
                    is_dir: false,
                    frn: None,
                }
            })
            .collect();
        store.upsert(&batch).expect("commit the batch");
        // Every row of the batch is visible after the single call.
        for entry in &batch {
            let found = store.query(&entry.name, &[root()], 100);
            assert_eq!(found, vec![entry.path.clone()], "batch row landed");
        }
    }

    #[test]
    fn remove_deletes_exact_paths_only() {
        let (_dir, store) = store();
        store
            .upsert(&[entry(&["a.txt"], false), entry(&["b.txt"], false)])
            .expect("upsert");
        store.remove(&[path(&["a.txt"])]).expect("remove one path");
        assert!(store.query("a.txt", &[root()], 10).is_empty());
        assert_eq!(store.query("b.txt", &[root()], 10).len(), 1);
        // Removing an unknown path is not an error.
        store.remove(&[path(&["nope.txt"])]).expect("remove a miss");
    }

    #[test]
    fn opens_a_database_written_before_frn_and_migrates_it() {
        let dir = tempfile::TempDir::new().expect("create a temp dir");
        let database = dir.path().join("file-index.db");
        {
            let conn = rusqlite::Connection::open(&database).expect("create the old schema");
            conn.execute(
                "CREATE TABLE entries(
                     path   TEXT PRIMARY KEY,
                     name   TEXT NOT NULL,
                     parent TEXT NOT NULL,
                     is_dir INTEGER NOT NULL
                 )",
                [],
            )
            .expect("old entries table");
            conn.execute(
                "INSERT INTO entries VALUES(?1, ?2, ?3, 0)",
                rusqlite::params![path(&["old.txt"]), "old.txt", root()],
            )
            .expect("seed the old row");
        }

        let store = Store::open(dir.path()).expect("migrate the old database");
        // The existing row is still answerable, so the `ALTER` did not
        // rebuild or drop the table.
        assert_eq!(store.query("old", &[root()], 10), vec![path(&["old.txt"])]);
        // And the added column is usable: an upsert can store an FRN.
        let mut row = entry(&["new.txt"], false);
        row.frn = Some(42);
        store.upsert(&[row]).expect("upsert after the migration");
        assert_eq!(store.path_of_frn(42), Some(path(&["new.txt"])));
        // The `volumes` table is part of the same schema batch.
        store
            .set_volume_cursor(&root(), 9, 100, 42)
            .expect("persist a cursor into the migrated database");
        assert_eq!(store.volume_cursor(&root()).map(|c| c.next_usn), Some(100));
    }

    #[test]
    fn open_creates_the_database_file() {
        let dir = tempfile::TempDir::new().expect("create a temp dir");
        let nested = dir.path().join("deep");
        let store = Store::open(&nested).expect("open in a missing directory");
        assert!(nested.join("file-index.db").exists());
        // And it is usable immediately.
        store
            .upsert(&[entry(&["x.txt"], false)])
            .expect("upsert into the fresh store");
        assert_eq!(store.query("x.txt", &[root()], 10).len(), 1);
    }

    #[test]
    fn rename_reparents_the_subtree() {
        let (_dir, store) = store();
        let (from, to) = (path(&["from"]), path(&["to"]));
        store
            .upsert(&[
                entry(&["from"], true),
                entry(&["from", "child.txt"], false),
                entry(&["from", "sub"], true),
                entry(&["from", "sub", "grand.txt"], false),
                entry(&["outside.txt"], false),
            ])
            .expect("upsert the tree");
        store.rename(&from, &to).expect("rename the subtree");

        let moved = store.query("child", &[root()], 100);
        assert_eq!(moved, vec![path(&["to", "child.txt"])]);
        let grand = store.query("grand", &[root()], 100);
        assert_eq!(grand, vec![path(&["to", "sub", "grand.txt"])]);
        // Nothing under the old name is left, and the untouched row stays.
        assert!(store.query("child", &[from], 100).is_empty());
        assert_eq!(store.query("outside", &[root()], 100).len(), 1);

        // The moved directory's own row carries the destination's name and
        // parent; the direct child's parent is the destination itself.
        let (parent_of_to, name_of_to) = split_last(&to);
        let conn = store.lock();
        let row: (String, String, i64) = conn
            .query_row(
                "SELECT name, parent, is_dir FROM entries WHERE path = ?1",
                [&to],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("the moved directory row exists");
        assert_eq!(row.0, name_of_to);
        assert_eq!(row.1, parent_of_to);
        assert_eq!(row.2, 1, "a renamed directory stays a directory");
        let child_parent: String = conn
            .query_row(
                "SELECT parent FROM entries WHERE path = ?1",
                [path(&["to", "child.txt"])],
                |row| row.get(0),
            )
            .expect("the direct child row exists");
        assert_eq!(child_parent, to);
        drop(conn);
    }

    #[test]
    fn rename_of_a_volume_root_repaths_descendants() {
        let (_dir, store) = store();
        let to = format!("{}moved{}", root(), sep());
        store
            .upsert(&[entry(&["sub"], true), entry(&["sub", "file.txt"], false)])
            .expect("upsert");
        store
            .rename(&root(), &to)
            .expect("rename from the volume root");
        // The descendants keep their relative shape under the new root,
        // with exactly one separator glued on.
        let found = store.query("file", &[to.clone()], 100);
        assert_eq!(found, vec![format!("{to}sub{}file.txt", sep())]);
        let direct = store.query("sub", &[to.clone()], 100);
        assert_eq!(direct, vec![format!("{to}sub")]);
    }

    #[test]
    fn rename_to_itself_is_a_no_op() {
        let (_dir, store) = store();
        let dir = entry(&["dir"], true);
        store.upsert(&[dir.clone()]).expect("upsert");
        store
            .rename(&dir.path, &dir.path)
            .expect("rename to itself");
        assert_eq!(store.query("dir", &[root()], 10).len(), 1);
    }

    #[test]
    fn query_filters_by_roots_and_stops_at_the_limit() {
        let (_dir, store) = store();
        let mut batch = Vec::new();
        for i in 0..10 {
            let mut p = root();
            p.push_str(&format!("match-{i}.txt"));
            let (parent, name) = split_last(&p);
            batch.push(Entry {
                path: p,
                name,
                parent,
                is_dir: false,
                frn: None,
            });
        }
        batch.push(entry(&["elsewhere", "match-other.txt"], false));
        store.upsert(&batch).expect("upsert");

        let nowhere = path(&["nowhere"]);
        assert_eq!(store.query("match-", &[nowhere], 100).len(), 0);
        assert_eq!(store.query("match-", &[root()], 3).len(), 3);
        assert_eq!(store.query("match-", &[root()], 0).len(), 0);
        // No roots answers nothing, whatever the text matches.
        assert!(store.query("match-", &[], 10).is_empty());
    }

    #[test]
    fn covered_roots_mark_and_forget() {
        let (_dir, store) = store();
        let a = path(&["a"]);
        let b = path(&["b"]);
        store
            .upsert(&[entry(&["a", "x.txt"], false), entry(&["b", "y.txt"], false)])
            .expect("upsert");
        assert!(store.covered_roots().is_empty());

        store.mark_root(&a, true).expect("cover a");
        store.mark_root(&b, false).expect("uncover b");
        assert_eq!(store.covered_roots(), vec![a.clone()]);

        store.mark_root(&a, false).expect("uncover a");
        assert!(store.covered_roots().is_empty());
        // Uncovering keeps the entries; the re-crawl replaces them.
        assert_eq!(store.query("x.txt", &[root()], 10).len(), 1);

        store.mark_root(&b, true).expect("cover b");
        store.forget_root(&b).expect("forget b");
        assert!(store.covered_roots().is_empty());
        assert!(store.query("y.txt", &[root()], 10).is_empty());
        // Forgetting one root leaves the other's entries alone.
        assert_eq!(store.query("x.txt", &[root()], 10).len(), 1);
    }

    #[test]
    fn case_folding_is_pinned_per_platform() {
        if folds_case() {
            assert_eq!(fold("ReadMe.TXT"), "readme.txt");
        } else {
            assert_eq!(fold("ReadMe.TXT"), "ReadMe.TXT");
        }

        let (_dir, store) = store();
        store
            .upsert(&[entry(&["Report.PDF"], false)])
            .expect("upsert");
        let hits = store.query("report", &[root()], 10);
        if folds_case() {
            assert_eq!(hits, vec![path(&["Report.PDF"])]);
        } else {
            assert!(hits.is_empty());
        }
    }

    #[test]
    fn like_wildcards_in_names_match_literally() {
        let (_dir, store) = store();
        store
            .upsert(&[
                entry(&["weird%name.txt"], false),
                entry(&["plain.txt"], false),
                entry(&["list_a.txt"], false),
                entry(&["listba.txt"], false),
            ])
            .expect("upsert");
        // A query of "%" must mean a literal percent sign, not every row.
        assert_eq!(store.query("%", &[root()], 10).len(), 1);
        assert_eq!(store.query("weird%na", &[root()], 10).len(), 1);
        assert_eq!(store.query("plain", &[root()], 10).len(), 1);
        // `_` is a wildcard too; escaped, it matches only itself.
        assert_eq!(store.query("list_a", &[root()], 10).len(), 1);
    }

    #[test]
    fn volume_cursor_round_trips_and_forget_clears_it() {
        let (_dir, store) = store();
        let cursor = store.volume_cursor(&root());
        assert!(cursor.is_none(), "no row before anything was persisted");

        // Journal ids are opaque 64-bit values, so the high bit must survive.
        let journal_id = u64::MAX - 7;
        let root_frn = 0x0000_0000_0000_0600_0000_0000_0000_1234u128;
        store
            .set_volume_cursor(&root(), journal_id, 4096, root_frn)
            .expect("persist the cursor");
        assert_eq!(
            store.volume_cursor(&root()),
            Some(super::VolumeCursor {
                journal_id,
                next_usn: 4096,
                root_frn,
            })
        );

        // An update replaces the position rather than appending a row.
        store
            .set_volume_cursor(&root(), journal_id, 8192, root_frn)
            .expect("advance the cursor");
        assert_eq!(store.volume_cursor(&root()).map(|c| c.next_usn), Some(8192));

        store.forget_root(&root()).expect("forget the root");
        assert!(
            store.volume_cursor(&root()).is_none(),
            "forgetting a root must drop its journal position too"
        );
    }

    #[test]
    fn sweep_staging_round_trips_progress_and_directories() {
        let (_dir, store) = store();
        let journal_id = u64::MAX - 11;
        let root_frn = 0x0000_0000_0000_0600_0000_0000_0000_0005u128;
        let scan = SweepScan {
            journal_id,
            max_usn: 50_000,
            next_usn: 49_000,
            phase: SweepPhase::Dirs,
            next_frn: 0,
            root_frn: None,
        };
        store.set_sweep_scan(&root(), &scan).expect("start scan");
        assert_eq!(store.sweep_scan(&root()), Some(scan));

        let dirs = vec![
            SweepDir {
                frn: root_frn,
                parent: root_frn,
                name: String::new(),
            },
            SweepDir {
                frn: 0x0000_0000_0000_0600_0000_0000_0000_0011,
                parent: root_frn,
                name: "Users".to_owned(),
            },
        ];
        store
            .append_sweep_dirs(&root(), &dirs, 128)
            .expect("stage a directory page");
        let progressed = store.sweep_scan(&root()).expect("scan row");
        assert_eq!(progressed.next_frn, 128);
        let mut loaded = store.load_sweep_dirs(&root()).expect("load dirs");
        loaded.sort_by_key(|dir| dir.frn);
        assert_eq!(loaded, dirs);

        // Re-staging a replayed page is idempotent.
        store
            .append_sweep_dirs(&root(), &dirs[..1], 256)
            .expect("replay the page");
        assert_eq!(store.load_sweep_dirs(&root()).expect("load dirs").len(), 2);

        let files = SweepScan {
            phase: SweepPhase::Files,
            next_frn: 0,
            root_frn: Some(root_frn),
            ..progressed
        };
        store.set_sweep_scan(&root(), &files).expect("switch pass");
        store.advance_sweep(&root(), 512).expect("advance files");
        let files = store.sweep_scan(&root()).expect("scan row");
        assert_eq!(files.phase, SweepPhase::Files);
        assert_eq!(files.next_frn, 512);
        assert_eq!(files.root_frn, Some(root_frn));
        assert_eq!(files.next_usn, scan.next_usn);

        store.clear_sweep(&root()).expect("clear staging");
        assert!(store.sweep_scan(&root()).is_none());
        assert!(
            store
                .load_sweep_dirs(&root())
                .expect("load dirs")
                .is_empty()
        );
    }

    #[test]
    fn path_of_frn_finds_the_row() {
        let (_dir, store) = store();
        let file = 0x0000_0000_0000_0600_0000_0000_0000_00a1u128;
        let mut row = entry(&["proj", "main.rs"], false);
        row.frn = Some(file);
        store.upsert(&[row]).expect("upsert a row with an FRN");
        assert_eq!(store.path_of_frn(file), Some(path(&["proj", "main.rs"])));
        assert!(store.path_of_frn(file + 1).is_none());

        // Replacing a row through `rename` must keep the FRN attached.
        let to = path(&["proj", "lib.rs"]);
        store
            .rename(&path(&["proj", "main.rs"]), &to)
            .expect("rename the row");
        assert_eq!(store.path_of_frn(file), Some(to));
    }

    #[test]
    fn remove_path_drops_a_directory_subtree() {
        let (_dir, store) = store();
        store
            .upsert(&[
                entry(&["keep.txt"], false),
                entry(&["gone"], true),
                entry(&["gone", "child.txt"], false),
                entry(&["gone", "sub"], true),
                entry(&["gone", "sub", "grand.txt"], false),
                entry(&["gone-elsewhere"], true),
            ])
            .expect("upsert the tree");

        store
            .remove_path(&path(&["gone"]), true)
            .expect("remove the directory subtree");
        assert!(store.query("child", &[root()], 10).is_empty());
        assert!(store.query("grand", &[root()], 10).is_empty());
        // The removed directory is gone; the prefix-sharing sibling (whose
        // name also contains "gone") is the only remaining match.
        assert_eq!(
            store.query("gone", &[root()], 10),
            vec![path(&["gone-elsewhere"])]
        );
        assert_eq!(store.query("keep", &[root()], 10).len(), 1);

        // A file removal is exact-path only.
        store
            .remove_path(&path(&["keep.txt"]), false)
            .expect("remove the file");
        assert!(store.query("keep", &[root()], 10).is_empty());
    }

    #[test]
    fn is_under_tests_separator_boundaries() {
        // Slash-form paths are valid on both platforms for this helper.
        assert!(is_under("/home/user", "/home"));
        assert!(is_under("/home/user", "/home/"));
        assert!(is_under("/home", "/home"));
        assert!(is_under("/home/user/docs", "/home/user"));
        // A sibling that merely shares a prefix is not inside.
        assert!(!is_under("/homework", "/home"));
        assert!(!is_under("/home/user", "/home/usr"));
        // The bare-separator root contains everything absolute.
        assert!(is_under("/home", "/"));
        assert!(!is_under("relative", "/"));
    }

    #[test]
    fn is_under_follows_platform_case() {
        if folds_case() {
            assert!(is_under("/Home/User", "/home"));
        } else {
            assert!(!is_under("/Home/User", "/home"));
        }
    }

    #[cfg(windows)]
    #[test]
    fn is_under_handles_windows_roots() {
        assert!(is_under("C:\\Users", "C:\\"));
        assert!(is_under("C:\\Users\\me", "C:\\Users"));
        assert!(is_under("C:\\", "C:\\"));
        assert!(!is_under("D:\\Users", "C:\\"));
        assert!(!is_under("/Users", "C:\\"));
        assert!(is_under("C:/Users", "C:\\"));
    }

    #[test]
    fn split_last_derives_parent_and_name() {
        let (parent, name) = split_last(&path(&["home", "user", "file.txt"]));
        assert_eq!(parent, path(&["home", "user"]));
        assert_eq!(name, "file.txt");

        let (parent, name) = split_last(&path(&["file.txt"]));
        assert_eq!(parent, root());
        assert_eq!(name, "file.txt");

        let (parent, name) = split_last(&root());
        assert_eq!(parent, "");
        assert_eq!(name, root());
    }

    fn named(parent: &str, name: &str) -> Entry {
        let path = if parent.ends_with(sep()) {
            format!("{parent}{name}")
        } else {
            format!("{parent}{}{name}", sep())
        };
        Entry {
            path,
            name: name.to_owned(),
            parent: parent.to_owned(),
            is_dir: false,
            frn: None,
        }
    }

    #[test]
    fn trigram_query_matches_the_same_rows_as_a_folded_substring() {
        let (_dir, store) = store();
        let names = [
            "report-2024.txt",
            "report.pdf",
            "my-report-card.md",
            "数据报告.txt",
            "项目-文档.txt",
            "weird%name.txt",
            "list_a.txt",
            "listba.txt",
            "a\"quote\".txt",
            "MiXeD-Case.TXT",
            "alpha_beta_gamma.log",
        ];
        let parent = path(&["proj"]);
        let batch: Vec<Entry> = names.iter().map(|name| named(&parent, name)).collect();
        store.upsert(&batch).expect("upsert");

        let queries = [
            "report",
            "REPORT",
            "数据报告",
            "文档",
            "项目-文档",
            "weird%na",
            "%",
            "list_a",
            "listba",
            "a\"quote",
            "\"quote\"",
            "Mixed",
            "alpha_beta",
            "pha_b",
            "zz",
            "x",
        ];
        for query in queries {
            let folded_query = fold(query);
            let mut expected: Vec<String> = batch
                .iter()
                .filter(|entry| fold(&entry.name).contains(&folded_query))
                .map(|entry| entry.path.clone())
                .collect();
            expected.sort();
            let mut found = store.query(query, &[root()], 100);
            found.sort();
            assert_eq!(found, expected, "query {query:?}");
        }
    }

    #[test]
    fn advanced_queries_keep_like_semantics_with_trigram_narrowing() {
        use crate::fs::search_query::SearchQuery;
        use std::ops::ControlFlow;

        fn run(store: &Store, roots: &[String], raw: &str) -> Vec<String> {
            let parsed = SearchQuery::parse(raw);
            let mut hits = Vec::new();
            store.query_advanced(&parsed, roots, |path| {
                hits.push(path.to_owned());
                ControlFlow::Continue(())
            });
            hits.sort();
            hits
        }

        let (_dir, store) = store();
        let names = [
            "report-2024.txt",
            "report.pdf",
            "photo.png",
            "old-report.txt",
            "weird%name.txt",
            "数据报告.txt",
            "a.b",
            "list_a.txt",
            "abacus.txt",
        ];
        let batch: Vec<Entry> = names.iter().map(|name| named(&root(), name)).collect();
        store.upsert(&batch).expect("upsert");
        let roots = vec![root()];
        let p = |name: &str| named(&root(), name).path;

        assert_eq!(
            run(&store, &roots, "ext:txt report"),
            vec![p("old-report.txt"), p("report-2024.txt")]
        );
        assert_eq!(run(&store, &roots, "ext:txt | ext:png"), {
            let mut expected: Vec<String> = [
                "report-2024.txt",
                "photo.png",
                "old-report.txt",
                "weird%name.txt",
                "数据报告.txt",
                "list_a.txt",
                "abacus.txt",
            ]
            .iter()
            .map(|name| p(name))
            .collect();
            expected.sort();
            expected
        });
        assert_eq!(run(&store, &roots, "report -old"), {
            let mut expected = vec![p("report-2024.txt"), p("report.pdf")];
            expected.sort();
            expected
        });
        assert_eq!(run(&store, &roots, "weird%name"), vec![p("weird%name.txt")]);
        assert_eq!(run(&store, &roots, "a.b"), vec![p("a.b")]);
        // No literal run reaches three characters: both branches fall back
        // to the LIKE scan, and the short-literal branch still answers.
        assert_eq!(run(&store, &roots, "ab"), vec![p("abacus.txt")]);
        assert_eq!(
            run(&store, &roots, "ext:pdf | ab"),
            vec![p("abacus.txt"), p("report.pdf")]
        );
    }

    #[test]
    fn root_filter_matches_is_under_across_roots_and_siblings() {
        let (_dir, store) = store();
        store
            .upsert(&[
                entry(&["proj", "report-one.txt"], false),
                entry(&["proj", "sub", "report-two.txt"], false),
                entry(&["proj-other", "report-three.txt"], false),
                entry(&["elsewhere", "report-four.txt"], false),
            ])
            .expect("upsert");
        let proj = path(&["proj"]);
        let other = path(&["proj-other"]);
        let elsewhere = path(&["elsewhere"]);

        let mut narrow = store.query("report", &[proj.clone()], 100);
        narrow.sort();
        assert_eq!(
            narrow,
            vec![
                path(&["proj", "report-one.txt"]),
                path(&["proj", "sub", "report-two.txt"])
            ]
        );

        let with_trailing = format!("{proj}{}", sep());
        assert_eq!(store.query("report", &[with_trailing], 100).len(), 2);

        let mut wide = store.query("report", &[proj.clone(), other.clone()], 100);
        wide.sort();
        assert_eq!(wide.len(), 3);
        assert!(!wide.contains(&path(&["elsewhere", "report-four.txt"])));

        let mut everything = store.query("report", &[root()], 100);
        everything.sort();
        assert_eq!(everything.len(), 4);

        // Advanced queries push every root down too.
        let parsed = crate::fs::search_query::SearchQuery::parse("ext:txt report");
        let mut narrow_advanced = Vec::new();
        store.query_advanced(&parsed, std::slice::from_ref(&proj), |hit| {
            narrow_advanced.push(hit.to_owned());
            std::ops::ControlFlow::Continue(())
        });
        narrow_advanced.sort();
        assert_eq!(
            narrow_advanced,
            vec![
                path(&["proj", "report-one.txt"]),
                path(&["proj", "sub", "report-two.txt"])
            ]
        );

        if folds_case() {
            let upper = proj.to_uppercase();
            assert_eq!(store.query("report", &[upper], 100).len(), 2);
        } else {
            let upper = proj.to_uppercase();
            assert!(store.query("report", &[upper], 100).is_empty());
        }
        let _ = elsewhere;
    }

    #[test]
    fn replacing_a_row_keeps_its_rowid_and_updates_the_trigram_index() {
        let (_dir, store) = store();
        let target = path(&["report.txt"]);
        store
            .upsert(&[entry(&["report.txt"], false)])
            .expect("insert");
        let rowid_before: i64 = store
            .lock()
            .query_row(
                "SELECT rowid FROM entries WHERE path = ?1",
                rusqlite::params![target],
                |row| row.get(0),
            )
            .expect("rowid before");
        let mut renamed = entry(&["report.txt"], false);
        renamed.name = "summary.txt".to_owned();
        store.upsert(&[renamed]).expect("replace");
        let rowid_after: i64 = store
            .lock()
            .query_row(
                "SELECT rowid FROM entries WHERE path = ?1",
                rusqlite::params![target],
                |row| row.get(0),
            )
            .expect("rowid after");
        assert_eq!(rowid_before, rowid_after);
        assert!(store.query("report", &[root()], 10).is_empty());
        assert_eq!(store.query("summary", &[root()], 10), vec![target]);
    }

    #[test]
    fn migrating_old_rows_backfills_folded_columns_and_trigram_index() {
        let dir = tempfile::TempDir::new().expect("create a temp dir");
        let database = dir.path().join("file-index.db");
        {
            let conn = rusqlite::Connection::open(&database).expect("create the old schema");
            conn.execute(
                "CREATE TABLE entries(
                     path   TEXT PRIMARY KEY,
                     name   TEXT NOT NULL,
                     parent TEXT NOT NULL,
                     is_dir INTEGER NOT NULL
                 )",
                [],
            )
            .expect("old entries table");
            for name in ["Report.PDF", "数据报告-文档.txt", "plain.txt"] {
                conn.execute(
                    "INSERT INTO entries VALUES(?1, ?2, ?3, 0)",
                    rusqlite::params![format!("{}{name}", root()), name, root()],
                )
                .expect("seed the old row");
            }
        }

        let store = Store::open(dir.path()).expect("migrate the old database");
        if folds_case() {
            assert_eq!(
                store.query("report", &[root()], 10),
                vec![format!("{}Report.PDF", root())]
            );
        } else {
            assert!(store.query("report", &[root()], 10).is_empty());
            assert_eq!(
                store.query("Report", &[root()], 10),
                vec![format!("{}Report.PDF", root())]
            );
        }
        assert_eq!(
            store.query("数据报告", &[root()], 10),
            vec![format!("{}数据报告-文档.txt", root())]
        );

        let fresh = named(&root(), "fresh-name.txt");
        store
            .upsert(&[fresh.clone()])
            .expect("upsert after migrating");
        assert_eq!(
            store.query("fresh-name", &[root()], 10),
            vec![fresh.path.clone()]
        );
        store
            .remove_path(&fresh.path, false)
            .expect("delete after migrating");
        assert!(store.query("fresh-name", &[root()], 10).is_empty());
    }

    #[test]
    fn reader_queries_do_not_block_the_writer() {
        use crate::fs::search_query::SearchQuery;
        use std::ops::ControlFlow;
        use std::sync::mpsc;
        use std::time::Duration;

        let (_dir, store) = store();
        store
            .upsert(&[
                entry(&["report-one.txt"], false),
                entry(&["report-two.txt"], false),
            ])
            .expect("upsert");
        let roots = vec![root()];
        let parsed = SearchQuery::parse("report");
        let reader_store = store.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let reader = std::thread::spawn(move || {
            let mut first = true;
            reader_store.query_advanced(&parsed, &roots, |_path| {
                if first {
                    first = false;
                    let _ = started_tx.send(());
                    let _ = release_rx.recv();
                }
                ControlFlow::Continue(())
            });
        });
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("reader reached its first row");

        let writer_store = store.clone();
        let (done_tx, done_rx) = mpsc::channel();
        let writer = std::thread::spawn(move || {
            let row = named(&root(), "during-query.txt");
            let _ = done_tx.send(writer_store.upsert(&[row]));
        });
        let wrote = done_rx.recv_timeout(Duration::from_secs(5));
        let _ = release_tx.send(());
        let _ = reader.join();
        let _ = writer.join();
        assert!(wrote.is_ok(), "an open reader must not block an upsert");
        wrote.expect("writer sent").expect("upsert succeeded");
        assert_eq!(store.query("during-query", &[root()], 10).len(), 1);
    }

    /// Manual release benchmark for the name queries and writer concurrency
    /// (not part of the normal suite):
    /// `cargo test -p dae-core --lib --release reports_name_query_costs -- --ignored --nocapture`.
    #[test]
    #[ignore = "manual release benchmark; run with --release --ignored --nocapture"]
    fn reports_name_query_costs() {
        use crate::fs::search_query::SearchQuery;
        use std::ops::ControlFlow;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        const ROWS: usize = 800_000;
        const QUERY_LIMIT: usize = 1_000;

        fn report(label: &str, samples: &mut Vec<f64>, hits: usize) {
            samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let median = samples[samples.len() / 2];
            let max = *samples.last().unwrap();
            println!("{label:<32} median {median:8.2} ms  max {max:8.2} ms  hits {hits}");
        }

        let (_dir, store) = store();
        let started = Instant::now();
        let mut batch = Vec::with_capacity(5_000);
        for i in 0..ROWS {
            let dir = format!("dir-{:04}", i % 500);
            let dir_path = format!("{}{}", root(), dir);
            let name = if i % 500 == 7 {
                format!("项目-{i}-文档.txt")
            } else if i % 1000 == 3 {
                format!("project-{i}-report.txt")
            } else if i % 10_000 == 5 {
                format!("needle-{i}.log")
            } else {
                match i % 4 {
                    0 => format!("img_{i}.png"),
                    1 => format!("notes-{i}.md"),
                    2 => format!("main-{i}.rs"),
                    _ => format!("data-{i}.json"),
                }
            };
            batch.push(Entry {
                path: format!("{dir_path}{}{name}", sep()),
                name,
                parent: dir_path,
                is_dir: false,
                frn: None,
            });
            if batch.len() == 5_000 {
                store.upsert(&batch).expect("upsert the seed batch");
                batch.clear();
            }
        }
        if !batch.is_empty() {
            store.upsert(&batch).expect("upsert the last seed batch");
        }
        println!(
            "seed rows={ROWS} stored={} in {:.0} ms",
            store.count_entries(),
            started.elapsed().as_secs_f64() * 1000.0
        );

        let roots = vec![root()];
        for (label, text) in [
            ("query common(report)", "report"),
            ("query rare(needle)", "needle"),
            ("query none", "zzzz-no-such-name"),
            ("query cjk", "文档"),
            ("query short(im)", "im"),
            ("query short none(zz)", "zz"),
        ] {
            let mut samples = Vec::new();
            let mut hits = 0;
            for _ in 0..7 {
                let t = Instant::now();
                hits = store.query(text, &roots, QUERY_LIMIT).len();
                samples.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            report(label, &mut samples, hits);
        }

        for (label, raw) in [
            ("advanced txt+report", "ext:txt report"),
            ("advanced ext:png none", "ext:png zzzz-no-such-name"),
        ] {
            let parsed = SearchQuery::parse(raw);
            let mut samples = Vec::new();
            let mut hits = 0;
            for _ in 0..7 {
                let t = Instant::now();
                let mut found = 0usize;
                store.query_advanced(&parsed, &roots, |_path| {
                    found += 1;
                    if found >= QUERY_LIMIT {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                });
                hits = found;
                samples.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            report(label, &mut samples, hits);
        }

        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let running = std::sync::Arc::clone(&stop);
        let query_store = store.clone();
        let query_roots = roots.clone();
        let worker = std::thread::spawn(move || {
            let mut scans = 0u32;
            while !running.load(Ordering::Relaxed) {
                let _ = query_store.query("zzzz-no-such-name", &query_roots, QUERY_LIMIT);
                scans += 1;
                std::thread::sleep(Duration::from_millis(2));
            }
            scans
        });
        std::thread::sleep(Duration::from_millis(20));
        let mut latencies = Vec::new();
        for i in 0..10 {
            let row = Entry {
                path: format!("{}writes-{i}.txt", root()),
                name: format!("writes-{i}.txt"),
                parent: root(),
                is_dir: false,
                frn: None,
            };
            let t = Instant::now();
            store.upsert(&[row]).expect("upsert during queries");
            latencies.push(t.elapsed().as_secs_f64() * 1000.0);
            std::thread::sleep(Duration::from_millis(1));
        }
        stop.store(true, Ordering::Relaxed);
        let scans = worker.join().expect("query worker joins");
        report(
            "upsert during no-match query",
            &mut latencies,
            scans as usize,
        );
    }
}
