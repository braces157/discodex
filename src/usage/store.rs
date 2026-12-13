use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Cursor, Read},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, ErrorCode, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{
    discovery::feed_fnv1a,
    types::{ArchiveStatus, Fingerprint, ParsedFile, Record, SessionSummary},
};

pub const DB_FILE_NAME: &str = "discodex.db";
const SCHEMA_VERSION: &str = "5";
const MAX_BLOB_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;
const BUSY_TIMEOUT_MS: u64 = 5_000;

/// Canonical archived record set for one `(provider, opaque_session_id)` pair.
///
/// Contains only normalized numeric usage metadata and a local project basename;
/// raw file paths, raw conversation IDs, prompts, and responses are never stored.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ArchivedSession {
    pub(crate) provider: String,
    pub(crate) session_id: String,
    pub(crate) project: String,
    pub(crate) records: Vec<Record>,
    pub(crate) archived_at_ms: i64,
}

enum OpenFailure {
    Corrupt(io::Error),
    Other(io::Error),
}

/// Persistent local SQLite index (`discodex.db`) for zero-reparse cold starts,
/// materialized session summaries, and explicit user-triggered history archives.
pub(crate) struct UsageStore {
    conn: Connection,
    recovered_corrupt: bool,
}

impl UsageStore {
    pub(crate) fn open(db_path: &Path) -> io::Result<Self> {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent)?;
        }
        match Self::open_existing(db_path) {
            Ok(store) => Ok(store),
            Err(OpenFailure::Corrupt(err)) if db_path.exists() => {
                // Only quarantine genuine corruption/not-a-database errors, never busy/lock errors.
                if quarantine_corrupt_db(db_path).is_err() {
                    return Err(err);
                }
                let mut store = Self::open_existing(db_path).map_err(|e| match e {
                    OpenFailure::Corrupt(err) | OpenFailure::Other(err) => err,
                })?;
                store.recovered_corrupt = true;
                Ok(store)
            }
            Err(OpenFailure::Corrupt(err) | OpenFailure::Other(err)) => Err(err),
        }
    }

    fn open_existing(db_path: &Path) -> Result<Self, OpenFailure> {
        let mut conn = Connection::open(db_path).map_err(classify_sqlite_err)?;
        conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))
            .map_err(classify_sqlite_err)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;",
        )
        .map_err(classify_sqlite_err)?;

        let has_schema_meta: bool = conn
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_meta'",
                [],
                |_| Ok(true),
            )
            .optional()
            .map_err(classify_sqlite_err)?
            .unwrap_or(false);

        let existing_version: Option<String> = if has_schema_meta {
            conn.query_row(
                "SELECT value FROM schema_meta WHERE key = 'schema_version'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(classify_sqlite_err)?
        } else {
            None
        };

        if matches!(existing_version.as_deref(), Some("1" | "2" | "3" | "4")) {
            // Schema v1-v4 -> v5: clear live source cache so updated extractors
            // (including Codex forked subagents whose rollout repeats parent session_meta)
            // re-index cleanly while preserving user archives.
            let tx = conn.transaction().map_err(classify_sqlite_err)?;
            tx.execute_batch(
                "DELETE FROM source_files;
                 DELETE FROM session_summaries WHERE origin = 'live';",
            )
            .map_err(classify_sqlite_err)?;
            tx.execute(
                "INSERT OR REPLACE INTO schema_meta (key, value) VALUES ('schema_version', ?1)",
                params![SCHEMA_VERSION],
            )
            .map_err(classify_sqlite_err)?;
            tx.commit().map_err(classify_sqlite_err)?;
        } else if !has_schema_meta || existing_version.is_none() {
            let tx = conn.transaction().map_err(classify_sqlite_err)?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS schema_meta (
                     key   TEXT PRIMARY KEY,
                     value TEXT NOT NULL
                 );

                 CREATE TABLE IF NOT EXISTS source_files (
                     source_key     TEXT PRIMARY KEY,
                     scope_key      TEXT NOT NULL,
                     provider       TEXT NOT NULL,
                     bytes          INTEGER NOT NULL,
                     modified_ns    INTEGER,
                     extra_bytes    INTEGER NOT NULL DEFAULT 0,
                     extra_mod_ns   INTEGER,
                     parsed_blob    BLOB NOT NULL,
                     updated_at_ms  INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS idx_source_files_scope ON source_files (scope_key);

                 CREATE TABLE IF NOT EXISTS archived_sessions (
                     provider       TEXT NOT NULL,
                     session_id     TEXT NOT NULL,
                     project_label  TEXT NOT NULL,
                     records_blob   BLOB NOT NULL,
                     archived_at_ms INTEGER NOT NULL,
                     PRIMARY KEY (provider, session_id)
                 );

                 CREATE TABLE IF NOT EXISTS session_summaries (
                     origin              TEXT NOT NULL CHECK (origin IN ('live', 'archived')),
                     provider            TEXT NOT NULL,
                     session_id          TEXT NOT NULL,
                     project_label       TEXT NOT NULL,
                     primary_model       TEXT NOT NULL,
                     effort              TEXT NOT NULL,
                     started_at_ms       INTEGER NOT NULL,
                     last_seen_ms        INTEGER NOT NULL,
                     task_time_ms        INTEGER,
                     requests            INTEGER NOT NULL,
                     input_tokens        INTEGER,
                     cached_input_tokens INTEGER,
                     cache_write_tokens  INTEGER,
                     output_tokens       INTEGER,
                     reasoning_tokens    INTEGER,
                     estimated_cost_usd  REAL,
                     cache_savings_usd   REAL,
                     cost_partial        INTEGER NOT NULL DEFAULT 0,
                     archived_at_ms      INTEGER,
                     PRIMARY KEY (origin, provider, session_id)
                 );
                 CREATE INDEX IF NOT EXISTS idx_sessions_time ON session_summaries (last_seen_ms DESC);
                 CREATE INDEX IF NOT EXISTS idx_sessions_project ON session_summaries (project_label, last_seen_ms DESC);",
            )
            .map_err(classify_sqlite_err)?;
            tx.execute(
                "INSERT OR REPLACE INTO schema_meta (key, value) VALUES ('schema_version', ?1)",
                params![SCHEMA_VERSION],
            )
            .map_err(classify_sqlite_err)?;
            tx.commit().map_err(classify_sqlite_err)?;
        } else if existing_version.as_deref() != Some(SCHEMA_VERSION) {
            return Err(OpenFailure::Other(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Unsupported discodex.db schema version {:?}",
                    existing_version
                ),
            )));
        }

        Ok(Self {
            conn,
            recovered_corrupt: false,
        })
    }

    pub(crate) fn take_recovered_corrupt(&mut self) -> bool {
        std::mem::take(&mut self.recovered_corrupt)
    }

    pub(crate) fn archive_revision(&self) -> u64 {
        self.conn
            .query_row(
                "SELECT value FROM schema_meta WHERE key = 'archive_revision'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
    }

    /// Loads one cached `ParsedFile` from SQLite if its stored fingerprint matches `expected`.
    /// Called lazily in candidate order so scan byte/record limits and cancellation stop early.
    pub(crate) fn load_matching_source(
        &self,
        scope_key: &str,
        source_key: &str,
        expected: &Fingerprint,
    ) -> Option<ParsedFile> {
        expected.modified?;
        let row = self
            .conn
            .query_row(
                "SELECT bytes, modified_ns, extra_bytes, extra_mod_ns, parsed_blob
                 FROM source_files WHERE scope_key = ?1 AND source_key = ?2",
                params![scope_key, source_key],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, Option<i64>>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                        row.get::<_, Vec<u8>>(4)?,
                    ))
                },
            )
            .optional()
            .ok()??;
        let stored_fp = Fingerprint {
            bytes: row.0.max(0) as u64,
            modified: row.1.and_then(ns_to_system_time),
            extra_bytes: row.2.max(0) as u64,
            extra_modified: row.3.and_then(ns_to_system_time),
        };
        if stored_fp != *expected {
            return None;
        }
        decode_zstd_json::<ParsedFile>(&row.4)
    }

    /// Atomically persists newly parsed source files and prunes deleted live sources.
    pub(crate) fn sync_sources(
        &mut self,
        scope_key: &str,
        live_keys: &BTreeSet<String>,
        upserts: &[(String, String, Fingerprint, &ParsedFile)],
        now_ms: i64,
    ) -> io::Result<()> {
        let mut stale_keys = Vec::new();
        {
            let mut stmt = self
                .conn
                .prepare("SELECT source_key FROM source_files WHERE scope_key = ?1")
                .map_err(sqlite_io_err)?;
            let mut rows = stmt.query(params![scope_key]).map_err(sqlite_io_err)?;
            while let Some(row) = rows.next().map_err(sqlite_io_err)? {
                if let Ok(key) = row.get::<_, String>(0)
                    && !live_keys.contains(&key)
                {
                    stale_keys.push(key);
                }
            }
        }
        if stale_keys.is_empty() && upserts.is_empty() {
            return Ok(());
        }

        let tx = self.conn.transaction().map_err(sqlite_io_err)?;
        if !stale_keys.is_empty() {
            let mut del_stmt = tx
                .prepare("DELETE FROM source_files WHERE source_key = ?1")
                .map_err(sqlite_io_err)?;
            for key in stale_keys {
                del_stmt.execute(params![key]).map_err(sqlite_io_err)?;
            }
        }

        if !upserts.is_empty() {
            let mut upsert_stmt = tx
                .prepare(
                    "INSERT OR REPLACE INTO source_files
                     (source_key, scope_key, provider, bytes, modified_ns, extra_bytes, extra_mod_ns, parsed_blob, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                )
                .map_err(sqlite_io_err)?;
            for (source_key, provider, fp, parsed) in upserts {
                let Ok(blob) = encode_zstd_json(parsed) else {
                    continue;
                };
                upsert_stmt
                    .execute(params![
                        source_key,
                        scope_key,
                        provider,
                        fp.bytes.min(i64::MAX as u64) as i64,
                        fp.modified.and_then(system_time_to_ns),
                        fp.extra_bytes.min(i64::MAX as u64) as i64,
                        fp.extra_modified.and_then(system_time_to_ns),
                        blob,
                        now_ms,
                    ])
                    .map_err(sqlite_io_err)?;
            }
        }
        tx.commit().map_err(sqlite_io_err)
    }

    /// Reads archived sessions together with their consistent `(last_saved_at_ms, archive_revision)`
    /// inside a single read snapshot.
    pub(crate) fn load_archive_snapshot(&self) -> (Vec<ArchivedSession>, Option<i64>, u64) {
        let mut out = Vec::new();
        let last_saved = self
            .conn
            .query_row(
                "SELECT value FROM schema_meta WHERE key = 'last_saved_at_ms'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
            .and_then(|s| s.parse::<i64>().ok());
        let revision = self
            .conn
            .query_row(
                "SELECT value FROM schema_meta WHERE key = 'archive_revision'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);

        let Ok(mut stmt) = self.conn.prepare(
            "SELECT provider, session_id, project_label, records_blob, archived_at_ms
             FROM archived_sessions
             ORDER BY provider, session_id",
        ) else {
            return (out, last_saved, revision);
        };
        let Ok(mut rows) = stmt.query([]) else {
            return (out, last_saved, revision);
        };
        while let Ok(Some(row)) = rows.next() {
            let (Ok(provider), Ok(session_id), Ok(project), Ok(blob), Ok(archived_at_ms)) = (
                row.get::<_, String>(0),
                row.get::<_, String>(1),
                row.get::<_, String>(2),
                row.get::<_, Vec<u8>>(3),
                row.get::<_, i64>(4),
            ) else {
                continue;
            };
            if let Some(records) = decode_zstd_json::<Vec<Record>>(&blob) {
                out.push(ArchivedSession {
                    provider,
                    session_id,
                    project,
                    records,
                    archived_at_ms,
                });
            }
        }
        (out, last_saved, revision)
    }

    pub(crate) fn save_snapshot(
        &mut self,
        sessions: &[ArchivedSession],
        now_ms: i64,
    ) -> io::Result<ArchiveStatus> {
        // Pre-encode & enforce MAX_BLOB_DECOMPRESSED_BYTES before mutating SQLite so
        // an oversized session fails cleanly and leaves any prior readable archive intact.
        let mut encoded = Vec::with_capacity(sessions.len());
        for s in sessions {
            let blob = encode_zstd_json(&s.records)?;
            encoded.push((s, blob));
        }

        let tx = self.conn.transaction().map_err(sqlite_io_err)?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT OR REPLACE INTO archived_sessions
                     (provider, session_id, project_label, records_blob, archived_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )
                .map_err(sqlite_io_err)?;
            for (s, blob) in &encoded {
                stmt.execute(params![s.provider, s.session_id, s.project, blob, now_ms,])
                    .map_err(sqlite_io_err)?;
            }
        }
        let next_rev = bump_archive_revision(&tx)?;
        tx.execute(
            "INSERT OR REPLACE INTO schema_meta (key, value) VALUES ('last_saved_at_ms', ?1)",
            params![now_ms.to_string()],
        )
        .map_err(sqlite_io_err)?;
        let saved_sessions: i64 = tx
            .query_row("SELECT COUNT(*) FROM archived_sessions", [], |row| {
                row.get(0)
            })
            .map_err(sqlite_io_err)?;
        tx.commit().map_err(sqlite_io_err)?;
        Ok(ArchiveStatus {
            saved_sessions: saved_sessions.max(0) as usize,
            saved_only_sessions: 0,
            last_saved_at_ms: Some(now_ms),
            archive_revision: next_rev,
        })
    }

    pub(crate) fn purge_archive(&mut self) -> io::Result<u64> {
        let tx = self.conn.transaction().map_err(sqlite_io_err)?;
        tx.execute("DELETE FROM archived_sessions", [])
            .map_err(sqlite_io_err)?;
        tx.execute(
            "DELETE FROM session_summaries WHERE origin = 'archived'",
            [],
        )
        .map_err(sqlite_io_err)?;
        tx.execute("DELETE FROM schema_meta WHERE key = 'last_saved_at_ms'", [])
            .map_err(sqlite_io_err)?;
        let next_rev = bump_archive_revision(&tx)?;
        tx.commit().map_err(sqlite_io_err)?;
        Ok(next_rev)
    }

    /// Materializes reconciled `All`-period session summaries into SQLite for fast inspection.
    pub(crate) fn replace_session_summaries(
        &mut self,
        summaries: &[SessionSummary],
    ) -> io::Result<()> {
        let tx = self.conn.transaction().map_err(sqlite_io_err)?;
        tx.execute("DELETE FROM session_summaries", [])
            .map_err(sqlite_io_err)?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT OR REPLACE INTO session_summaries
                     (origin, provider, session_id, project_label, primary_model, effort,
                      started_at_ms, last_seen_ms, task_time_ms, requests,
                      input_tokens, cached_input_tokens, cache_write_tokens,
                      output_tokens, reasoning_tokens, estimated_cost_usd, cache_savings_usd,
                      cost_partial, archived_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
                )
                .map_err(sqlite_io_err)?;
            for s in summaries {
                let origin = if s.archived { "archived" } else { "live" };
                stmt.execute(params![
                    origin,
                    s.provider,
                    s.session_id,
                    s.project,
                    s.primary_model,
                    s.effort,
                    s.started_at_ms,
                    s.last_seen_ms,
                    s.task_time_ms.map(|v| v.min(i64::MAX as u64) as i64),
                    s.requests.min(i64::MAX as u64) as i64,
                    s.input_tokens.map(|v| v.min(i64::MAX as u64) as i64),
                    s.cached_input_tokens.map(|v| v.min(i64::MAX as u64) as i64),
                    s.cache_write_tokens.map(|v| v.min(i64::MAX as u64) as i64),
                    s.output_tokens.map(|v| v.min(i64::MAX as u64) as i64),
                    s.reasoning_tokens.map(|v| v.min(i64::MAX as u64) as i64),
                    s.estimated_cost_usd,
                    s.cache_savings_usd,
                    i32::from(s.cost_partial),
                    Option::<i64>::None,
                ])
                .map_err(sqlite_io_err)?;
            }
        }
        tx.commit().map_err(sqlite_io_err)
    }

    /// Incrementally updates only changed or removed `session_summaries` rows so active
    /// sessions avoid deleting and rewriting the entire table on every debounced refresh.
    pub(crate) fn sync_session_summaries_delta(
        &mut self,
        upserts: &[&SessionSummary],
        deletes: &[(bool, String, String)],
    ) -> io::Result<()> {
        if upserts.is_empty() && deletes.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction().map_err(sqlite_io_err)?;
        if !deletes.is_empty() {
            let mut del_stmt = tx
                .prepare(
                    "DELETE FROM session_summaries
                     WHERE origin = ?1 AND provider = ?2 AND session_id = ?3",
                )
                .map_err(sqlite_io_err)?;
            for (archived, provider, session_id) in deletes {
                let origin = if *archived { "archived" } else { "live" };
                del_stmt
                    .execute(params![origin, provider, session_id])
                    .map_err(sqlite_io_err)?;
            }
        }
        if !upserts.is_empty() {
            let mut stmt = tx
                .prepare(
                    "INSERT OR REPLACE INTO session_summaries
                     (origin, provider, session_id, project_label, primary_model, effort,
                      started_at_ms, last_seen_ms, task_time_ms, requests,
                      input_tokens, cached_input_tokens, cache_write_tokens,
                      output_tokens, reasoning_tokens, estimated_cost_usd, cache_savings_usd,
                      cost_partial, archived_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
                )
                .map_err(sqlite_io_err)?;
            for s in upserts {
                let origin = if s.archived { "archived" } else { "live" };
                stmt.execute(params![
                    origin,
                    s.provider,
                    s.session_id,
                    s.project,
                    s.primary_model,
                    s.effort,
                    s.started_at_ms,
                    s.last_seen_ms,
                    s.task_time_ms.map(|v| v.min(i64::MAX as u64) as i64),
                    s.requests.min(i64::MAX as u64) as i64,
                    s.input_tokens.map(|v| v.min(i64::MAX as u64) as i64),
                    s.cached_input_tokens.map(|v| v.min(i64::MAX as u64) as i64),
                    s.cache_write_tokens.map(|v| v.min(i64::MAX as u64) as i64),
                    s.output_tokens.map(|v| v.min(i64::MAX as u64) as i64),
                    s.reasoning_tokens.map(|v| v.min(i64::MAX as u64) as i64),
                    s.estimated_cost_usd,
                    s.cache_savings_usd,
                    i32::from(s.cost_partial),
                    Option::<i64>::None,
                ])
                .map_err(sqlite_io_err)?;
            }
        }
        tx.commit().map_err(sqlite_io_err)
    }
}

fn bump_archive_revision(tx: &rusqlite::Transaction<'_>) -> io::Result<u64> {
    let current: u64 = tx
        .query_row(
            "SELECT value FROM schema_meta WHERE key = 'archive_revision'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(sqlite_io_err)?
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let next = current.saturating_add(1);
    tx.execute(
        "INSERT OR REPLACE INTO schema_meta (key, value) VALUES ('archive_revision', ?1)",
        params![next.to_string()],
    )
    .map_err(sqlite_io_err)?;
    Ok(next)
}

/// Replaces raw conversation IDs in `Record.session` and `session_projects` keys with
/// deterministic opaque session handles at the parse boundary so raw IDs are never stored
/// in `discodex.db`, `usage-cache.json`, or `UsageSnapshot`.
pub(crate) fn anonymize_parsed_file(provider: &str, parsed: &mut ParsedFile) {
    let mut remapped_projects = BTreeMap::new();
    for (raw_session, project) in std::mem::take(&mut parsed.session_projects) {
        let opaque = opaque_session_id(provider, &raw_session);
        remapped_projects.entry(opaque).or_insert(project);
    }
    parsed.session_projects = remapped_projects;
    for record in &mut parsed.records {
        record.session = opaque_session_id(provider, &record.session);
    }
}

/// Computes an opaque 128-bit digest for `(provider, path)` so raw paths are never stored in SQLite.
pub(crate) fn opaque_source_key(provider: &str, path: &Path) -> String {
    let mut hi: u64 = 0xcbf2_9ce4_8422_2325;
    let mut lo: u64 = 0xaf63_dc4c_8601_ec8c;
    let normalized = path.to_string_lossy().to_ascii_lowercase();
    for chunk in [provider.as_bytes(), b"\0", normalized.as_bytes()] {
        feed_fnv1a(&mut hi, chunk);
        feed_fnv1a(&mut lo, chunk);
        feed_fnv1a(&mut lo, b"\xff");
    }
    format!("{hi:016x}{lo:016x}")
}

/// Computes a deterministic opaque session handle so raw conversation IDs/paths
/// never leak into `UsageSnapshot`, `usage-cache.json`, or `discodex.db`.
pub(crate) fn opaque_session_id(provider: &str, raw_session_id: &str) -> String {
    let mut hi: u64 = 0xcbf2_9ce4_8422_2325;
    let mut lo: u64 = 0x8422_2325_cbf2_9ce4;
    for chunk in [provider.as_bytes(), b"\0", raw_session_id.as_bytes()] {
        feed_fnv1a(&mut hi, chunk);
        feed_fnv1a(&mut lo, chunk);
        feed_fnv1a(&mut lo, b"\xfe");
    }
    format!("s-{hi:08x}{:04x}", (lo & 0xffff))
}

/// Derives `discodex.db` in the same directory as `rates_path`.
pub fn db_path_from_rates(rates_path: &Path) -> PathBuf {
    rates_path.with_file_name(DB_FILE_NAME)
}

fn encode_zstd_json<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    let json =
        serde_json::to_vec(value).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    if json.len() > MAX_BLOB_DECOMPRESSED_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Session archive payload exceeds {} MiB limit.",
                MAX_BLOB_DECOMPRESSED_BYTES / 1024 / 1024
            ),
        ));
    }
    zstd::stream::encode_all(Cursor::new(json), 1)
}

fn decode_zstd_json<T: for<'de> Deserialize<'de>>(blob: &[u8]) -> Option<T> {
    let decoder = zstd::stream::read::Decoder::new(Cursor::new(blob)).ok()?;
    let mut out = Vec::new();
    decoder
        .take((MAX_BLOB_DECOMPRESSED_BYTES + 1) as u64)
        .read_to_end(&mut out)
        .ok()?;
    if out.len() > MAX_BLOB_DECOMPRESSED_BYTES {
        return None;
    }
    serde_json::from_slice(&out).ok()
}

fn system_time_to_ns(t: SystemTime) -> Option<i64> {
    let dur = t.duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(dur.as_nanos()).ok()
}

fn ns_to_system_time(ns: i64) -> Option<SystemTime> {
    let unsigned = u64::try_from(ns).ok()?;
    UNIX_EPOCH.checked_add(Duration::from_nanos(unsigned))
}

fn quarantine_corrupt_db(db_path: &Path) -> io::Result<()> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let backup_main = db_path.with_file_name(format!("discodex.db.corrupt-{stamp}"));

    // Move main DB and all recovery sidecars (-wal, -shm, -journal) together.
    // If moving any existing file fails, roll back previous moves so originals stay intact.
    let mut pairs: Vec<(PathBuf, PathBuf)> = vec![(db_path.to_path_buf(), backup_main.clone())];
    for suffix in ["-wal", "-shm", "-journal"] {
        let src = PathBuf::from(format!("{}{suffix}", db_path.display()));
        if src.exists() {
            let dst = PathBuf::from(format!("{}{suffix}", backup_main.display()));
            pairs.push((src, dst));
        }
    }
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (src, dst) in pairs {
        if let Err(err) = fs::rename(&src, &dst) {
            for (orig_src, orig_dst) in moved.into_iter().rev() {
                let _ = fs::rename(&orig_dst, &orig_src);
            }
            return Err(err);
        }
        moved.push((src, dst));
    }
    Ok(())
}

fn classify_sqlite_err(err: rusqlite::Error) -> OpenFailure {
    let is_corrupt = matches!(
        err.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    );
    let io_err = sqlite_io_err(err);
    if is_corrupt {
        OpenFailure::Corrupt(io_err)
    } else {
        OpenFailure::Other(io_err)
    }
}

fn sqlite_io_err(err: rusqlite::Error) -> io::Error {
    io::Error::other(err.to_string())
}
