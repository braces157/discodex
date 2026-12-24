use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::Value;

use crate::{
    events, now_ms,
    provider::{self, Provider, SessionSource, SessionStore},
    sources,
    state::ActivityState,
    watcher::{self, LogTailer},
};

const RECENT_DOCUMENTS: usize = 12;
const WATCHED_DOC_RESCAN_MS: i64 = 30_000;
const AIDER_IDLE_RESCAN_MS: i64 = 120_000;
const SQLITE_ACTIVE_TIMER_POLL_MS: i64 = 25_000;
const SQLITE_ERROR_RETRY_MS: i64 = 10_000;
type DocumentState = (SystemTime, HashSet<String>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct DbFileStamp {
    db_len: u64,
    db_mtime: Option<SystemTime>,
    wal_len: u64,
    wal_mtime: Option<SystemTime>,
}

fn sqlite_file_stamp(db: &Path) -> Option<DbFileStamp> {
    let meta = std::fs::metadata(db).ok()?;
    let mut wal = db.as_os_str().to_os_string();
    wal.push("-wal");
    let (wal_len, wal_mtime) = std::fs::metadata(Path::new(&wal)).map_or((0, None), |wal_meta| {
        (wal_meta.len(), wal_meta.modified().ok())
    });
    Some(DbFileStamp {
        db_len: meta.len(),
        db_mtime: meta.modified().ok(),
        wal_len,
        wal_mtime,
    })
}

fn is_sqlite_shm_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with("-shm"))
}

const CLAUDE_DESKTOP_RELEASED_SUFFIX: &str = ".desktop-released.json";

fn claude_released_session_log(path: &Path) -> Option<PathBuf> {
    let filename = path.file_name()?.to_str()?;
    let lower = filename.to_ascii_lowercase();
    let stem_len = lower.strip_suffix(CLAUDE_DESKTOP_RELEASED_SUFFIX)?.len();
    let stem = &filename[..stem_len];
    (!stem.is_empty()).then(|| path.with_file_name(format!("{stem}.jsonl")))
}

fn is_claude_session_released(log_path: &Path) -> bool {
    let Some(stem) = log_path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    log_path
        .with_file_name(format!("{stem}{CLAUDE_DESKTOP_RELEASED_SUFFIX}"))
        .exists()
}

fn is_t3_code_originator(originator: &str) -> bool {
    let normalized = originator.trim().to_ascii_lowercase();
    matches!(normalized.as_str(), "t3 code" | "t3-code" | "t3code")
        || normalized.starts_with("t3 code ")
        || normalized.starts_with("t3 code(")
}

fn codex_session_meta(line: &str) -> Option<Value> {
    if !line.contains("\"session_meta\"") {
        return None;
    }
    let value: Value = serde_json::from_str(line).ok()?;
    (value.get("type")?.as_str()? == "session_meta").then_some(value)
}

fn is_t3_code_codex_session_meta(line: &str) -> bool {
    line.contains("\"originator\"")
        && codex_session_meta(line).is_some_and(|value| {
            value
                .pointer("/payload/originator")
                .and_then(Value::as_str)
                .is_some_and(is_t3_code_originator)
        })
}

fn has_parent_id(record: &Value, key: &str, fallback: &str) -> bool {
    record
        .get(key)
        .or_else(|| record.get(fallback))
        .and_then(Value::as_str)
        .is_some_and(|id| !id.trim().is_empty())
}

fn is_subagent_log_line(provider: Provider, path: &Path, line: &str) -> bool {
    let parse = || serde_json::from_str::<Value>(line);
    match provider {
        Provider::Codex => {
            line.contains("\"subagent\"")
                && codex_session_meta(line).is_some_and(|value| {
                    let source_subagent = match value.pointer("/payload/source") {
                        Some(Value::String(s)) => s.trim().eq_ignore_ascii_case("subagent"),
                        Some(Value::Object(map)) => map.contains_key("subagent"),
                        _ => false,
                    };
                    let thread_source_subagent = value
                        .pointer("/payload/thread_source")
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.trim().eq_ignore_ascii_case("subagent"));
                    source_subagent || thread_source_subagent
                })
        }
        Provider::ClaudeCode => {
            line.contains("\"isSidechain\"")
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.to_ascii_lowercase().starts_with("agent-"))
                && parse().is_ok_and(|v| v["isSidechain"].as_bool() == Some(true))
        }
        Provider::DeepSeekHarness => {
            line.contains("subagent/descriptor")
                && parse().is_ok_and(|v| v["type"] == "subagent/descriptor")
        }
        Provider::FactoryDroid => {
            line.contains("\"session_start\"")
                && (line.contains("\"parent\"") || line.contains("\"callingSessionId\""))
                && parse().is_ok_and(|v| {
                    v["type"] == "session_start" && has_parent_id(&v, "callingSessionId", "parent")
                })
        }
        Provider::Cursor => {
            (line.contains("parentConversationId") || line.contains("parent_conversation_id"))
                && parse().is_ok_and(|v| {
                    has_parent_id(&v, "parentConversationId", "parent_conversation_id")
                })
        }
        _ => false,
    }
}

#[derive(Debug)]
pub struct ReadObservation {
    pub provider: Provider,
    pub last_read_ms: i64,
    pub result: Result<(), String>,
    pub recognized_events: usize,
}

pub struct Ingestion {
    sources: Vec<SessionSource>,
    tailer: LogTailer,
    documents: HashMap<PathBuf, DocumentState>,
    databases: HashMap<PathBuf, HashSet<String>>,
    db_stamps: HashMap<PathBuf, (DbFileStamp, i64)>,
    watched_doc_roots: HashSet<PathBuf>,
    last_doc_scan_ms: HashMap<PathBuf, i64>,
    aider_found_any: bool,
    last_aider_scan_ms: i64,
    antigravity_workspace_checked: HashSet<PathBuf>,
    antigravity_main_sessions: HashSet<PathBuf>,
    suppressed_logs: HashSet<PathBuf>,
    pub observations: HashMap<(PathBuf, PathBuf), ReadObservation>,
}

impl Ingestion {
    pub fn new(sources: Vec<SessionSource>) -> Self {
        Self {
            sources,
            tailer: LogTailer::default(),
            documents: HashMap::new(),
            databases: HashMap::new(),
            db_stamps: HashMap::new(),
            watched_doc_roots: HashSet::new(),
            last_doc_scan_ms: HashMap::new(),
            aider_found_any: false,
            last_aider_scan_ms: 0,
            antigravity_workspace_checked: HashSet::new(),
            antigravity_main_sessions: HashSet::new(),
            suppressed_logs: HashSet::new(),
            observations: HashMap::new(),
        }
    }

    fn has_t3_code_database(&self) -> bool {
        self.sources.iter().any(|source| {
            source.provider == Provider::T3Code
                && !sources::databases(Provider::T3Code, &source.root).is_empty()
        })
    }

    /// Marks `root` as actively monitored by the OS filesystem watcher so periodic
    /// `JsonFiles`/`JsonLineSnapshot` directory walks can fall back to a low-frequency rescan.
    pub fn mark_watched_root(&mut self, root: &Path) {
        self.watched_doc_roots.insert(root.to_path_buf());
    }

    pub fn sources(&self) -> &[SessionSource] {
        &self.sources
    }

    pub fn bootstrap(&mut self, activity: &mut ActivityState) {
        for source in self.sources.clone() {
            if source.store == SessionStore::LogFiles {
                for path in recent_logs(&source) {
                    if source.provider == Provider::ClaudeCode && is_claude_session_released(&path)
                    {
                        continue;
                    }
                    let modified = std::fs::metadata(&path)
                        .and_then(|metadata| metadata.modified())
                        .unwrap_or(UNIX_EPOCH);
                    if SystemTime::now()
                        .duration_since(modified)
                        .unwrap_or_default()
                        <= Duration::from_secs(900)
                    {
                        self.read_log(activity, &source, &path, Some(modified));
                    }
                }
            } else {
                self.poll_source(activity, &source, true);
            }
        }
    }

    pub fn poll_stores(&mut self, activity: &mut ActivityState) {
        for source in self.sources.clone() {
            if source.store != SessionStore::LogFiles {
                self.poll_source(activity, &source, false);
            }
        }
    }

    pub fn poll_aider(&mut self, activity: &mut ActivityState) {
        let now = now_ms();
        if !self.aider_found_any
            && self.last_aider_scan_ms > 0
            && now.saturating_sub(self.last_aider_scan_ms) < AIDER_IDLE_RESCAN_MS
        {
            return;
        }
        self.last_aider_scan_ms = now;
        let mut found = false;
        for source in self.sources.clone() {
            if source.provider == Provider::Aider {
                for path in recent_logs(&source) {
                    found = true;
                    self.read_log(activity, &source, &path, None);
                }
            }
        }
        self.aider_found_any = found;
    }

    pub fn handle_path(&mut self, activity: &mut ActivityState, path: &Path) {
        if let Some(session_log) = claude_released_session_log(path)
            && self.sources.iter().any(|source| {
                source.provider == Provider::ClaudeCode && path.starts_with(&source.root)
            })
            && path.exists()
        {
            self.tailer.remove(&session_log);
            activity.remove_session(&session_log);
            return;
        }
        let Some(source) = provider::source_for_path(&self.sources, path).cloned() else {
            return;
        };
        match source.store {
            SessionStore::LogFiles => self.read_log(activity, &source, path, None),
            SessionStore::JsonFiles | SessionStore::JsonLineSnapshot => {
                self.read_document(activity, &source, path);
            }
            SessionStore::Sqlite => {
                // SQLite WAL readers (including Discodex itself) create/touch `-shm`
                // index files on open; ignoring `-shm` prevents self-triggering poll loops.
                if is_sqlite_shm_path(path) {
                    return;
                }
                self.poll_source(activity, &source, true);
            }
        }
    }

    fn observe(&mut self, path: &Path, source: &SessionSource, result: Result<usize, String>) {
        let key = (source.root.clone(), path.to_path_buf());
        let previous = self
            .observations
            .get(&key)
            .map_or(0, |obs| obs.recognized_events);
        let recognized_events = previous + result.as_ref().copied().unwrap_or_default();
        self.observations.insert(
            key,
            ReadObservation {
                provider: source.provider,
                last_read_ms: now_ms(),
                result: result.map(|_| ()),
                recognized_events,
            },
        );
    }

    /// Prunes active log-backed sessions whose files were deleted from disk or
    /// explicitly released by Claude Code Desktop (`*.desktop-released.json`).
    pub fn prune_deleted_log_sessions(&mut self, activity: &mut ActivityState) {
        for (path, provider) in activity.active_session_paths() {
            let is_managed_log = self.sources.iter().any(|source| {
                source.store == SessionStore::LogFiles
                    && source.provider == provider
                    && path.starts_with(&source.root)
            });
            if !is_managed_log {
                continue;
            }
            if matches!(path.try_exists(), Ok(false))
                || (provider == Provider::ClaudeCode && is_claude_session_released(&path))
            {
                self.tailer.remove(&path);
                activity.remove_session(&path);
            }
        }
    }

    fn read_log(
        &mut self,
        activity: &mut ActivityState,
        source: &SessionSource,
        path: &Path,
        historical: Option<SystemTime>,
    ) {
        if source.provider == Provider::ClaudeCode && is_claude_session_released(path) {
            self.tailer.remove(path);
            activity.remove_session(path);
            return;
        }
        if historical.is_some() {
            self.suppressed_logs.remove(path);
        } else if self.suppressed_logs.contains(path) {
            if matches!(path.try_exists(), Ok(false)) {
                self.suppressed_logs.remove(path);
            }
            return;
        }
        let result = if historical.is_some() {
            self.tailer.read_from_start(path)
        } else {
            self.tailer.read_new(path)
        };
        if let Err(err) = &result
            && err.kind() == std::io::ErrorKind::NotFound
        {
            self.tailer.remove(path);
            self.suppressed_logs.remove(path);
            activity.remove_session(path);
            return;
        }
        let result = match result {
            Ok(lines) => {
                let suppress_t3_child = source.provider == Provider::Codex
                    && lines.iter().any(|line| is_t3_code_codex_session_meta(line))
                    && self.has_t3_code_database();
                let suppress_subagent_line = lines
                    .iter()
                    .any(|line| is_subagent_log_line(source.provider, path, line));
                let suppress_t3_deepseek_child = source.provider == Provider::DeepSeekHarness
                    && !lines.is_empty()
                    && self.has_t3_code_database()
                    && lines
                        .iter()
                        .any(|line| is_deepseek_delegation_boundary(line))
                    && is_t3_delegated_deepseek_log(&self.sources, path);
                let suppress_antigravity_subagent = source.provider == Provider::Antigravity
                    && !lines.is_empty()
                    && !self.antigravity_main_sessions.contains(path)
                    && match lookup_antigravity_subagent(path) {
                        AntigravitySubagentLookup::Subagent => true,
                        AntigravitySubagentLookup::Main => {
                            self.antigravity_main_sessions.insert(path.to_path_buf());
                            false
                        }
                        AntigravitySubagentLookup::Unknown => false,
                    };
                if suppress_t3_child
                    || suppress_subagent_line
                    || suppress_t3_deepseek_child
                    || suppress_antigravity_subagent
                {
                    self.tailer.remove(path);
                    self.suppressed_logs.insert(path.to_path_buf());
                    activity.remove_session(path);
                    Ok(0)
                } else {
                    let observed = historical.and_then(system_time_ms).unwrap_or_else(now_ms);
                    let count = apply_lines(
                        activity,
                        path,
                        source.provider,
                        lines,
                        observed,
                        historical.is_some(),
                        &self.sources,
                    );
                    if source.provider == Provider::Antigravity
                        && count > 0
                        && !activity.has_direct_project(path)
                        && !self.antigravity_workspace_checked.contains(path)
                    {
                        match lookup_antigravity_workspace(path) {
                            AntigravityWorkspaceLookup::Found(event) => {
                                activity.apply(path, source.provider, event, observed);
                            }
                            AntigravityWorkspaceLookup::Empty => {
                                self.antigravity_workspace_checked
                                    .insert(path.to_path_buf());
                            }
                            AntigravityWorkspaceLookup::Unavailable => {}
                        }
                    }
                    Ok(count)
                }
            }
            Err(error) => Err(format!("Log read failed ({:?})", error.kind())),
        };
        self.observe(path, source, result);
    }

    fn read_document(&mut self, activity: &mut ActivityState, source: &SessionSource, path: &Path) {
        let result = (|| {
            let modified = std::fs::metadata(path)
                .and_then(|meta| meta.modified())
                .map_err(|error| format!("Session metadata unavailable ({:?})", error.kind()))?;
            if self
                .documents
                .get(path)
                .is_some_and(|(seen, _)| *seen == modified)
            {
                return Ok(0);
            }
            let text = std::fs::read_to_string(path)
                .map_err(|error| format!("Session read failed ({:?})", error.kind()))?;
            let document = if source.store == SessionStore::JsonFiles {
                Some(
                    serde_json::from_str::<Value>(&text)
                        .map_err(|_| "Invalid session JSON; retrying".to_string())?,
                )
            } else {
                None
            };
            let entry = self
                .documents
                .entry(path.to_path_buf())
                .or_insert_with(|| (modified, HashSet::new()));
            let events = match document {
                Some(document) => {
                    sources::parse_json_document(source.provider, &document, &mut entry.1)
                }
                None => {
                    sources::parse_jsonl_snapshot_at(source.provider, path, &text, &mut entry.1)
                }
            };
            entry.0 = modified;
            let count = events.len();
            let key = provider::session_key(source.provider, path);
            let now = now_ms();
            let observed = system_time_ms(modified)
                .map(|ts| ts.min(now))
                .unwrap_or(now);
            for event in events {
                activity.apply(&key, source.provider, event, observed);
            }
            Ok(count)
        })();
        self.observe(path, source, result);
    }

    fn poll_source(&mut self, activity: &mut ActivityState, source: &SessionSource, force: bool) {
        let now = now_ms();
        if source.store != SessionStore::Sqlite {
            if !force && self.watched_doc_roots.contains(&source.root) {
                let has_pending_retry = self
                    .observations
                    .iter()
                    .any(|((root, _), obs)| root == &source.root && obs.result.is_err());
                if !has_pending_retry
                    && self
                        .last_doc_scan_ms
                        .get(&source.root)
                        .is_some_and(|&ts| now.saturating_sub(ts) < WATCHED_DOC_RESCAN_MS)
                {
                    return;
                }
            }
            self.last_doc_scan_ms.insert(source.root.clone(), now);
            for path in watcher::recent_documents(&source.root, source.provider, RECENT_DOCUMENTS) {
                self.read_document(activity, source, &path);
            }
            return;
        }
        for database in sources::databases(source.provider, &source.root) {
            let current_stamp = sqlite_file_stamp(&database);
            if !force
                && let Some(stamp) = &current_stamp
                && stamp.db_mtime.is_some()
                && let Some((prev_stamp, last_polled_ms)) = self.db_stamps.get(&database)
                && prev_stamp == stamp
            {
                let obs_key = (source.root.clone(), database.clone());
                let prev_ok = self
                    .observations
                    .get(&obs_key)
                    .is_some_and(|obs| obs.result.is_ok());
                let age_ms = now.saturating_sub(*last_polled_ms);
                if prev_ok {
                    let needs_timer = self.databases.get(&database).is_some_and(|seen| {
                        sources::sqlite_has_active_timer(source.provider, seen)
                    });
                    if !needs_timer || age_ms < SQLITE_ACTIVE_TIMER_POLL_MS {
                        continue;
                    }
                } else if age_ms < SQLITE_ERROR_RETRY_MS {
                    continue;
                }
            }

            let result = sources::open_database(&database)
                .and_then(|connection| {
                    connection
                        .query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0))?;
                    Ok(connection)
                })
                .map_err(|_| {
                    "Database cannot be read (access, lock, or invalid SQLite store)".to_string()
                })
                .map(|connection| {
                    let seen = self.databases.entry(database.clone()).or_default();
                    let events = sources::poll_database_connection(
                        source.provider,
                        &database,
                        &connection,
                        seen,
                    );
                    let count = events.len();
                    let observed = now_ms();
                    for event in events {
                        let key =
                            PathBuf::from(format!("{}#{}", database.display(), event.session));
                        activity.apply(&key, source.provider, event.event, observed);
                    }
                    count
                });
            // Store the pre-read stamp so any WAL commit arriving during the read
            // still differs on the next poll instead of being swallowed.
            if let Some(stamp) = current_stamp.or_else(|| sqlite_file_stamp(&database)) {
                self.db_stamps.insert(database.clone(), (stamp, now_ms()));
            }
            self.observe(&database, source, result);
        }
    }
}

pub fn recent_logs(source: &SessionSource) -> Vec<PathBuf> {
    if source.provider == Provider::Aider {
        watcher::recent_logs_at_depth(&source.root, source.provider, 8, 2)
    } else {
        watcher::recent_logs(&source.root, source.provider, 8)
    }
}

fn is_deepseek_delegation_boundary(line: &str) -> bool {
    line.contains("turn/start")
        || line.contains("step/start")
        || line.contains("approval/asked")
        || line.contains("turn/end")
        || line.contains("session/end-seed")
        || (line.contains("\"session\"") && line.contains("\"version\""))
}

fn is_t3_delegated_deepseek_log(sources: &[SessionSource], path: &Path) -> bool {
    let Some(id) = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|id| id.to_str())
    else {
        return false;
    };
    sources.iter().any(|source| {
        source.provider == Provider::T3Code
            && sources::t3_code::is_delegated_deepseek_session(&source.root, id)
    })
}

fn apply_lines(
    activity: &mut ActivityState,
    path: &Path,
    provider: Provider,
    lines: Vec<String>,
    observed: i64,
    historical: bool,
    sources: &[SessionSource],
) -> usize {
    let mut count = 0;
    let mut checked_non_terminal = false;
    for line in lines {
        let observed = if historical {
            events::line_timestamp_ms(&line).unwrap_or(observed)
        } else {
            observed
        };
        for event in sources::parse_log_line_at(provider, path, &line) {
            if provider == Provider::DeepSeekHarness && !activity.is_t3_delegated(path) {
                let is_completed = matches!(event, events::ParsedEvent::Completed);
                let is_boundary = matches!(
                    event,
                    events::ParsedEvent::TaskStarted { .. }
                        | events::ParsedEvent::Thinking { reasoning: None }
                        | events::ParsedEvent::WaitingForInput { .. }
                );
                if (is_completed || (is_boundary && !checked_non_terminal))
                    && is_t3_delegated_deepseek_log(sources, path)
                {
                    activity.mark_t3_delegated(path);
                }
                if is_boundary {
                    checked_non_terminal = true;
                }
            }
            activity.apply(path, provider, event, observed);
            count += 1;
        }
    }
    count
}

#[cfg(test)]
pub(crate) fn apply_historical_lines(
    activity: &mut ActivityState,
    path: &Path,
    provider: Provider,
    lines: Vec<String>,
    observed: i64,
) {
    apply_lines(activity, path, provider, lines, observed, true, &[]);
}

fn system_time_ms(time: SystemTime) -> Option<i64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
}

enum AntigravityWorkspaceLookup {
    Found(events::ParsedEvent),
    Empty,
    Unavailable,
}

fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

fn extract_antigravity_db_and_id(path: &Path) -> Option<(PathBuf, String)> {
    use std::path::Component;

    let components: Vec<Component<'_>> = path.components().collect();
    for i in (1..components.len()).rev() {
        let Component::Normal(seg) = components[i] else {
            continue;
        };
        if !seg.to_string_lossy().eq_ignore_ascii_case("brain") {
            continue;
        }
        let Component::Normal(parent) = components[i - 1] else {
            continue;
        };
        if !parent.to_string_lossy().eq_ignore_ascii_case("antigravity") {
            continue;
        }
        let Some(Component::Normal(id_os)) = components.get(i + 1) else {
            continue;
        };
        let id = id_os.to_str()?;
        if id.is_empty() || id.starts_with('.') {
            return None;
        }
        let mut root = PathBuf::new();
        for component in &components[..i] {
            root.push(component);
        }
        if root.as_os_str().is_empty() {
            return None;
        }
        let db_path = strip_verbatim_prefix(root.join("conversation_summaries.db"));
        return Some((db_path, id.to_string()));
    }
    None
}

enum AntigravitySubagentLookup {
    Subagent,
    Main,
    Unknown,
}

fn lookup_antigravity_subagent(path: &Path) -> AntigravitySubagentLookup {
    let Some((db_path, conversation_id)) = extract_antigravity_db_and_id(path) else {
        return AntigravitySubagentLookup::Unknown;
    };
    if !db_path.is_file() {
        return AntigravitySubagentLookup::Unknown;
    }
    let Ok(connection) = sources::open_database(&db_path) else {
        return AntigravitySubagentLookup::Unknown;
    };
    if connection
        .query_row(
            "SELECT 1 FROM conversation_parents WHERE conversation_id = ?1 LIMIT 1",
            [conversation_id.as_str()],
            |_| Ok(true),
        )
        .unwrap_or(false)
    {
        return AntigravitySubagentLookup::Subagent;
    }
    match connection.query_row(
        "SELECT parent_conversation_id, nesting_depth FROM conversation_summaries WHERE conversation_id = ?1 LIMIT 1",
        [conversation_id.as_str()],
        |row| {
            let parent = sources::column_text(row, 0).unwrap_or_default();
            let depth = row.get::<_, i64>(1).unwrap_or(0);
            Ok(!parent.trim().is_empty() || depth > 0)
        },
    ) {
        Ok(true) => AntigravitySubagentLookup::Subagent,
        Ok(false) => AntigravitySubagentLookup::Main,
        Err(_) => AntigravitySubagentLookup::Unknown,
    }
}

fn lookup_antigravity_workspace(path: &Path) -> AntigravityWorkspaceLookup {
    let Some((db_path, conversation_id)) = extract_antigravity_db_and_id(path) else {
        return AntigravityWorkspaceLookup::Unavailable;
    };
    if !db_path.is_file() {
        return AntigravityWorkspaceLookup::Unavailable;
    }
    let Ok(connection) = sources::open_database(&db_path) else {
        return AntigravityWorkspaceLookup::Unavailable;
    };
    let result: rusqlite::Result<Option<String>> = connection.query_row(
        "SELECT workspace_uris FROM conversation_summaries WHERE conversation_id = ?1 LIMIT 1",
        [conversation_id.as_str()],
        |row| Ok(sources::column_text(row, 0)),
    );
    match result {
        Ok(Some(raw)) if !raw.trim().is_empty() => {
            match events::metadata_from_workspace_uris_json(&raw) {
                Some(event) => AntigravityWorkspaceLookup::Found(event),
                None => AntigravityWorkspaceLookup::Empty,
            }
        }
        Ok(_) => AntigravityWorkspaceLookup::Empty,
        Err(_) => AntigravityWorkspaceLookup::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_document_is_retried_and_unchanged_records_are_not_replayed() {
        let root = std::env::temp_dir().join(format!(
            "discodex-ingestion-document-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("ui_messages.json");
        std::fs::write(&path, "[").unwrap();
        let source = SessionSource {
            provider: Provider::RooCode,
            root: root.clone(),
            store: SessionStore::JsonFiles,
        };
        let mut ingestion = Ingestion::new(vec![source]);
        let mut activity = ActivityState::default();
        ingestion.bootstrap(&mut activity);
        assert!(activity.selected_presence().is_none());
        let key = (root.clone(), path.clone());
        assert!(ingestion.observations[&key].result.is_err());
        std::fs::write(
            &path,
            r#"[{"ts":1792540721901,"type":"say","say":"api_req_started"}]"#,
        )
        .unwrap();
        ingestion.poll_stores(&mut activity);
        assert!(activity.selected_presence().is_some());
        assert!(ingestion.observations[&key].result.is_ok());
        let count = ingestion.observations[&key].recognized_events;
        activity.discard_stale_active(now_ms() + 180_001, 180_000);
        assert!(activity.selected_presence().is_none());
        ingestion.poll_stores(&mut activity);
        assert!(activity.selected_presence().is_none());
        assert_eq!(ingestion.observations[&key].recognized_events, count);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn log_notifications_tail_only_complete_new_records() {
        use std::io::Write;
        let root =
            std::env::temp_dir().join(format!("discodex-ingestion-log-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("rollout-1.jsonl");
        std::fs::write(
            &path,
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}\n",
        )
        .unwrap();
        let mut ingestion = Ingestion::new(vec![SessionSource {
            provider: Provider::Codex,
            root: root.clone(),
            store: SessionStore::LogFiles,
        }]);
        let mut activity = ActivityState::default();
        ingestion.bootstrap(&mut activity);
        assert!(activity.selected_presence().is_some());
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        write!(
            file,
            "{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"task_complete\"}}}}"
        )
        .unwrap();
        ingestion.handle_path(&mut activity, &path);
        assert!(activity.selected_presence().is_some());
        writeln!(file).unwrap();
        ingestion.handle_path(&mut activity, &path);
        assert!(activity.selected_presence().is_none());
        ingestion.handle_path(&mut activity, &path);
        assert!(activity.selected_presence().is_none());
        drop(file);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn extracts_antigravity_db_and_id_for_standard_and_verbatim_paths() {
        let standard = Path::new(
            r"C:\Users\PC\.gemini\antigravity\brain\fe535acc-0687-4b43-ba85-18a33c0f7221\.system_generated\logs\transcript.jsonl",
        );
        assert_eq!(
            extract_antigravity_db_and_id(standard),
            Some((
                PathBuf::from(r"C:\Users\PC\.gemini\antigravity\conversation_summaries.db"),
                "fe535acc-0687-4b43-ba85-18a33c0f7221".to_string(),
            ))
        );

        let verbatim = Path::new(
            r"\\?\C:\Users\PC\.gemini\antigravity\brain\fe535acc-0687-4b43-ba85-18a33c0f7221\.system_generated\logs\transcript.jsonl",
        );
        assert_eq!(
            extract_antigravity_db_and_id(verbatim),
            Some((
                PathBuf::from(r"C:\Users\PC\.gemini\antigravity\conversation_summaries.db"),
                "fe535acc-0687-4b43-ba85-18a33c0f7221".to_string(),
            ))
        );

        let hidden = Path::new(r"C:\Users\PC\.gemini\antigravity\brain\.hidden\transcript.jsonl");
        assert_eq!(extract_antigravity_db_and_id(hidden), None);

        let account_named_brain = Path::new(
            r"C:\Users\brain\.gemini\antigravity\brain\conv-123\.system_generated\logs\transcript.jsonl",
        );
        assert_eq!(
            extract_antigravity_db_and_id(account_named_brain),
            Some((
                PathBuf::from(r"C:\Users\brain\.gemini\antigravity\conversation_summaries.db"),
                "conv-123".to_string(),
            ))
        );

        let verbatim_account_brain = Path::new(
            r"\\?\C:\Users\brain\.gemini\antigravity\brain\conv-123\.system_generated\logs\transcript.jsonl",
        );
        assert_eq!(
            extract_antigravity_db_and_id(verbatim_account_brain),
            Some((
                PathBuf::from(r"C:\Users\brain\.gemini\antigravity\conversation_summaries.db"),
                "conv-123".to_string(),
            ))
        );
    }

    #[test]
    fn antigravity_resolves_workspace_from_conversation_summaries_db_and_keeps_orchestrator_variant()
     {
        let root =
            std::env::temp_dir().join(format!("discodex-ingestion-agy-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let agy_root = root.join("antigravity");
        let conv_id = "conv-neon-123";
        let log_dir = agy_root
            .join("brain")
            .join(conv_id)
            .join(".system_generated")
            .join("logs");
        std::fs::create_dir_all(&log_dir).unwrap();

        let db_path = agy_root.join("conversation_summaries.db");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY, workspace_uris TEXT NOT NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries (conversation_id, workspace_uris) VALUES (?1, ?2)",
            rusqlite::params![conv_id, r#"["file:///Z:/nonexistent/Discodex"]"#],
        )
        .unwrap();
        drop(conn);

        let transcript = log_dir.join("transcript.jsonl");
        let user_input = serde_json::json!({
            "step_index": 0,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-11-19T07:30:12Z",
            "content": "<USER_REQUEST>\nhi\n</USER_REQUEST>\n<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from None to Orchestrator (Neon). No need to comment.\n</USER_SETTINGS_CHANGE>"
        })
        .to_string();
        let command = serde_json::json!({
            "step_index": 1,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "model": "gemini-pro-orchestrator-neon",
            "created_at": "2026-11-19T07:30:14Z",
            "tool_calls": [{
                "name": "run_command",
                "arguments": { "CommandLine": "cargo test" }
            }]
        })
        .to_string();
        std::fs::write(&transcript, format!("{user_input}\n{command}\n")).unwrap();

        let mut ingestion = Ingestion::new(vec![SessionSource {
            provider: Provider::Antigravity,
            root: agy_root.join("brain"),
            store: SessionStore::LogFiles,
        }]);
        let mut activity = ActivityState::default();
        ingestion.handle_path(&mut activity, &transcript);

        let presence = activity.selected_presence().unwrap();
        assert_eq!(presence.provider, Provider::Antigravity);
        assert_eq!(presence.project, "Discodex");
        assert_eq!(presence.agent.as_deref(), Some("Orchestrator (Neon)"));
        assert_eq!(presence.activity, "Running Rust tests");

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn antigravity_empty_workspace_uris_caches_checked_path() {
        let root = std::env::temp_dir().join(format!(
            "discodex-ingestion-agy-empty-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let agy_root = root.join("antigravity");
        let conv_id = "conv-empty-456";
        let log_dir = agy_root
            .join("brain")
            .join(conv_id)
            .join(".system_generated")
            .join("logs");
        std::fs::create_dir_all(&log_dir).unwrap();

        let db_path = agy_root.join("conversation_summaries.db");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY, workspace_uris TEXT NOT NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries (conversation_id, workspace_uris) VALUES (?1, ?2)",
            rusqlite::params![conv_id, ""],
        )
        .unwrap();
        drop(conn);

        let transcript = log_dir.join("transcript.jsonl");
        let user_input = serde_json::json!({
            "step_index": 0,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-11-19T07:30:12Z",
            "content": "<USER_REQUEST>\nhello\n</USER_REQUEST>"
        })
        .to_string();
        std::fs::write(&transcript, format!("{user_input}\n")).unwrap();

        let mut ingestion = Ingestion::new(vec![SessionSource {
            provider: Provider::Antigravity,
            root: agy_root.join("brain"),
            store: SessionStore::LogFiles,
        }]);
        let mut activity = ActivityState::default();
        ingestion.handle_path(&mut activity, &transcript);

        let presence = activity.selected_presence().unwrap();
        assert_eq!(presence.project, "AI session");
        assert!(
            ingestion
                .antigravity_workspace_checked
                .contains(&transcript)
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn antigravity_replaces_inherited_project_with_own_summary_workspace() {
        let root = std::env::temp_dir().join(format!(
            "discodex-ingestion-agy-inherit-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let agy_root = root.join("antigravity");
        let conv_a = "conv-a";
        let conv_b = "conv-b";
        let dir_a = agy_root
            .join("brain")
            .join(conv_a)
            .join(".system_generated")
            .join("logs");
        let dir_b = agy_root
            .join("brain")
            .join(conv_b)
            .join(".system_generated")
            .join("logs");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();

        let db_path = agy_root.join("conversation_summaries.db");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY, workspace_uris TEXT NOT NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries (conversation_id, workspace_uris) VALUES (?1, ?2)",
            rusqlite::params![conv_b, r#"["file:///Z:/nonexistent/ProjectB"]"#],
        )
        .unwrap();
        drop(conn);

        let transcript_b = dir_b.join("transcript.jsonl");
        let b_start = serde_json::json!({
            "step_index": 0,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-11-19T07:30:10Z",
            "content": "<USER_REQUEST>\nhi\n</USER_REQUEST>"
        })
        .to_string();
        std::fs::write(&transcript_b, format!("{b_start}\n")).unwrap();

        let mut ingestion = Ingestion::new(vec![SessionSource {
            provider: Provider::Antigravity,
            root: agy_root.join("brain"),
            store: SessionStore::LogFiles,
        }]);
        let mut activity = ActivityState::default();

        activity.apply(
            &transcript_b,
            Provider::Antigravity,
            events::ParsedEvent::TaskStarted {
                started_at_ms: 1_000,
            },
            1_000,
        );
        let transcript_a = dir_a.join("transcript.jsonl");
        activity.apply(
            &transcript_a,
            Provider::Antigravity,
            events::ParsedEvent::SessionMetadata {
                project: "ProjectA".to_string(),
                cwd: r"Z:\nonexistent\ProjectA".to_string(),
            },
            1_000,
        );
        assert_eq!(activity.selected_presence().unwrap().project, "ProjectA");
        assert!(!activity.has_direct_project(&transcript_b));

        ingestion.handle_path(&mut activity, &transcript_b);
        let presence = activity.selected_presence().unwrap();
        assert_eq!(presence.project, "ProjectB");
        assert!(activity.has_direct_project(&transcript_b));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stale_document_uses_file_mtime_and_is_discarded_as_inactive() {
        let root = std::env::temp_dir().join(format!(
            "discodex-ingestion-stale-doc-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let chats = root.join("proj").join("chats");
        std::fs::create_dir_all(&chats).unwrap();
        std::fs::write(root.join("proj").join(".project_root"), r"C:\work\OldRepo").unwrap();

        let chat = chats.join("session-old.jsonl");
        let old_ts = now_ms() - 86_400_000;
        let line = serde_json::json!({
            "id": "msg-1",
            "type": "user",
            "timestamp": old_ts,
            "content": "old prompt"
        })
        .to_string();
        std::fs::write(&chat, format!("{line}\n")).unwrap();
        let old_mtime = SystemTime::now() - Duration::from_secs(86_400);
        let file = std::fs::OpenOptions::new().write(true).open(&chat).unwrap();
        file.set_modified(old_mtime).unwrap();
        drop(file);

        let mut ingestion = Ingestion::new(vec![SessionSource {
            provider: Provider::GeminiCli,
            root: root.clone(),
            store: SessionStore::JsonLineSnapshot,
        }]);
        let mut activity = ActivityState::default();
        ingestion.bootstrap(&mut activity);
        activity.discard_stale_active(now_ms(), 180_000);

        assert!(activity.all_active_live_agents().is_empty());
        assert!(activity.selected_presence().is_none());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sqlite_poll_skips_unchanged_db_and_ignores_shm_events() {
        let root = std::env::temp_dir().join(format!(
            "discodex-ingestion-sqlite-skip-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let db = root.join("db.sqlite");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE session (id TEXT PRIMARY KEY, directory TEXT NOT NULL, path TEXT, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL);
             CREATE TABLE turn_usage (session_id TEXT NOT NULL, turn_id TEXT NOT NULL, status TEXT NOT NULL, started_at INTEGER NOT NULL, completed_at INTEGER, PRIMARY KEY (session_id, turn_id));
             CREATE TABLE model_usage (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, model_id TEXT NOT NULL, variant TEXT, status TEXT NOT NULL, started_at INTEGER NOT NULL);
             CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT NOT NULL, session_id TEXT NOT NULL, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL, data TEXT NOT NULL);",
        )
        .unwrap();
        drop(conn);

        let source = SessionSource {
            provider: Provider::ZCode,
            root: root.clone(),
            store: SessionStore::Sqlite,
        };
        let mut ingestion = Ingestion::new(vec![source]);
        let mut activity = ActivityState::default();
        ingestion.bootstrap(&mut activity);
        let key = (root.clone(), db.clone());
        let first_read_ms = ingestion.observations[&key].last_read_ms;

        std::thread::sleep(Duration::from_millis(20));
        ingestion.poll_stores(&mut activity);
        assert_eq!(ingestion.observations[&key].last_read_ms, first_read_ms);

        ingestion.handle_path(&mut activity, &root.join("db.sqlite-shm"));
        assert_eq!(ingestion.observations[&key].last_read_ms, first_read_ms);

        let conn = rusqlite::Connection::open(&db).unwrap();
        let ts = now_ms();
        conn.execute(
            "INSERT INTO session VALUES ('s1', ?1, NULL, ?2, ?2)",
            rusqlite::params![env!("CARGO_MANIFEST_DIR"), ts],
        )
        .unwrap();
        drop(conn);
        std::thread::sleep(Duration::from_millis(20));
        ingestion.poll_stores(&mut activity);
        assert!(ingestion.observations[&key].last_read_ms > first_read_ms);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn sqlite_poll_rechecks_unchanged_t3_db_for_passive_waits() {
        let root = std::env::temp_dir().join(format!(
            "discodex-ingestion-t3-passive-wait-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let db = root.join("statev2.sqlite");
        let conn = rusqlite::Connection::open(&db).unwrap();
        drop(conn);

        let source = SessionSource {
            provider: Provider::T3Code,
            root: root.clone(),
            store: SessionStore::Sqlite,
        };
        let mut ingestion = Ingestion::new(vec![source]);
        let mut activity = ActivityState::default();
        ingestion.bootstrap(&mut activity);
        let first_read_ms = ingestion.observations[&(root.clone(), db.clone())].last_read_ms;
        let (stamp, _) = ingestion.db_stamps[&db].clone();

        ingestion
            .databases
            .get_mut(&db)
            .unwrap()
            .insert("passive_wait_active:thread-1:Waiting on subagent".to_string());
        ingestion
            .observations
            .get_mut(&(root.clone(), db.clone()))
            .unwrap()
            .last_read_ms = 0;
        ingestion.db_stamps.insert(
            db.clone(),
            (stamp, first_read_ms - SQLITE_ACTIVE_TIMER_POLL_MS - 1),
        );

        ingestion.poll_stores(&mut activity);
        assert!(ingestion.observations[&(root.clone(), db)].last_read_ms > 0);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn claude_desktop_released_or_deleted_sessions_are_pruned_immediately() {
        let root = std::env::temp_dir().join(format!(
            "discodex-claude-release-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let proj = root.join("C--Users-PC-Documents-Discodex");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&proj).unwrap();

        let session_a = proj.join("a4708a7d-5d51-4f3b-82e4-2160337e4bc6.jsonl");
        let session_b = proj.join("9242800c-9e5f-45e1-9f2f-0a636082b6fe.jsonl");
        let start_line = serde_json::json!({
            "type": "user",
            "cwd": env!("CARGO_MANIFEST_DIR"),
            "timestamp": now_ms(),
            "message": { "content": [{ "type": "text", "text": "hello" }] }
        })
        .to_string();
        std::fs::write(&session_a, format!("{start_line}\n")).unwrap();
        std::fs::write(&session_b, format!("{start_line}\n")).unwrap();

        let source = SessionSource {
            provider: Provider::ClaudeCode,
            root: root.clone(),
            store: SessionStore::LogFiles,
        };
        let mut ingestion = Ingestion::new(vec![source]);
        let mut activity = ActivityState::default();
        ingestion.handle_path(&mut activity, &session_a);
        ingestion.handle_path(&mut activity, &session_b);
        assert_eq!(activity.all_active_live_agents().len(), 2);

        // Claude Desktop writes a `.desktop-released.json` tombstone when deleting a session.
        let released = proj.join("a4708a7d-5d51-4f3b-82e4-2160337e4bc6.desktop-released.json");
        std::fs::write(&released, r#"{"v":1,"reason":"delete"}"#).unwrap();
        ingestion.handle_path(&mut activity, &released);
        ingestion.handle_path(&mut activity, &session_a);
        assert_eq!(activity.all_active_live_agents().len(), 1);
        assert!(activity.take_completed_live_agents().is_empty());

        activity.apply(
            &session_b,
            Provider::ClaudeCode,
            events::ParsedEvent::TerminalCandidate,
            1_000,
        );
        std::fs::remove_file(&session_b).unwrap();
        ingestion.prune_deleted_log_sessions(&mut activity);
        activity.expire_terminal_candidates(10_000);
        assert!(activity.all_active_live_agents().is_empty());
        assert!(activity.take_completed_live_agents().is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn deepseek_t3_child_is_silent_even_when_binding_arrives_after_start() {
        use std::io::Write;
        let root = std::env::temp_dir().join(format!(
            "discodex-t3-dsh-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let dsh = root.join("dsh");
        let t3 = root.join("t3");
        std::fs::create_dir_all(&t3).unwrap();
        let conn = rusqlite::Connection::open(t3.join("statev2.sqlite")).unwrap();
        conn.execute_batch(
            "CREATE TABLE orchestration_v2_projection_provider_threads (
                thread_id TEXT, provider TEXT, payload_json TEXT
            );",
        )
        .unwrap();
        let mut ingestion = Ingestion::new(vec![
            SessionSource {
                provider: Provider::DeepSeekHarness,
                root: dsh.clone(),
                store: SessionStore::LogFiles,
            },
            SessionSource {
                provider: Provider::T3Code,
                root: t3,
                store: SessionStore::Sqlite,
            },
        ]);
        let mut activity = ActivityState::default();
        let start = format!(
            "{{\"type\":\"turn/start\",\"time\":{}}}\n",
            now_ms() - 60_000
        );
        let end = r#"{"type":"turn/end","data":{"reason":"interrupted"}}"#;
        let child = dsh.join("child").join("session.v4.jsonl");
        std::fs::create_dir_all(child.parent().unwrap()).unwrap();
        std::fs::write(&child, &start).unwrap();
        ingestion.handle_path(&mut activity, &child);
        assert_eq!(activity.all_active_live_agents().len(), 1);

        conn.execute_batch(r#"
            INSERT INTO orchestration_v2_projection_provider_threads VALUES
              ('thread:delegated-task:1','acpRegistry_deepseek_harness_dsh','{"nativeThreadRef":{"nativeId":"child"}}'),
              ('thread:main','acpRegistry_deepseek_harness_dsh','{"nativeThreadRef":{"nativeId":"child-other"}}');
        "#).unwrap();
        drop(conn);
        writeln!(
            std::fs::OpenOptions::new()
                .append(true)
                .open(&child)
                .unwrap(),
            "{end}"
        )
        .unwrap();
        ingestion.handle_path(&mut activity, &child);
        assert!(activity.all_active_live_agents().is_empty());
        assert!(activity.selected_presences(2, &[], None).is_empty());
        assert!(activity.take_completed_live_agents().is_empty());
        assert!(ingestion.suppressed_logs.contains(&child));

        // Approval frames on a T3-delegated DeepSeek ACP child must stay silent too.
        let child_approval = dsh.join("child").join("session.v4.jsonl");
        writeln!(
            std::fs::OpenOptions::new()
                .append(true)
                .open(&child_approval)
                .unwrap(),
            r#"{{"type":"approval/asked","data":{{"id":"apr-1","toolName":"pwsh"}}}}"#
        )
        .unwrap();
        ingestion.handle_path(&mut activity, &child_approval);
        assert!(activity.all_active_live_agents().is_empty());
        assert!(activity.selected_presences(2, &[], None).is_empty());

        let other = dsh.join("child-other").join("session.v4.jsonl");
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        std::fs::write(&other, format!("{start}{end}\n")).unwrap();
        let mut replay = ActivityState::default();
        ingestion.bootstrap(&mut replay);
        let completed = replay.take_completed_live_agents();
        assert_eq!(completed.len(), 1);
        assert_eq!(
            completed[0].id,
            crate::live_agents::opaque_live_id("deepseek-harness", &other.to_string_lossy())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn t3_code_originated_codex_rollout_is_suppressed_while_standalone_codex_stays_live() {
        let root = std::env::temp_dir().join(format!(
            "discodex-t3-codex-dedup-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let t3_root = root.join("t3");
        let codex_root = root.join("codex");
        std::fs::create_dir_all(&t3_root).unwrap();
        std::fs::create_dir_all(&codex_root).unwrap();

        let db = t3_root.join("statev2.sqlite");
        let conn = rusqlite::Connection::open(&db).unwrap();
        let now_rfc3339 = chrono::DateTime::from_timestamp_millis(now_ms())
            .unwrap()
            .to_rfc3339();
        conn.execute_batch(
            "CREATE TABLE projection_projects (project_id TEXT PRIMARY KEY, workspace_root TEXT);
             CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT PRIMARY KEY, project_id TEXT, payload_json TEXT);
             CREATE TABLE orchestration_v2_events (sequence INTEGER PRIMARY KEY, event_id TEXT, thread_id TEXT, aggregate_kind TEXT, event_type TEXT, occurred_at TEXT, payload_json TEXT);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects VALUES ('proj-1', ?1)",
            rusqlite::params![r"C:\work\bar"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES ('thread-1', 'proj-1', ?1)",
            rusqlite::params![
                r#"{"id":"thread-1","modelSelection":{"instanceId":"codex","model":"gpt-6.3-astra","options":[{"id":"reasoning_effort","value":"high"}]}}"#
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_events VALUES (1, 'ev-1', 'thread-1', 'thread', 'run.created', ?1, ?2)",
            rusqlite::params![
                now_rfc3339,
                serde_json::json!({
                    "id": "run-1",
                    "threadId": "thread-1",
                    "status": "running",
                    "requestedAt": now_ms(),
                })
                .to_string()
            ],
        )
        .unwrap();
        drop(conn);

        let t3_child_log = codex_root.join("rollout-2026-12-12T03-21-22-child.jsonl");
        let t3_meta = serde_json::json!({
            "timestamp": now_rfc3339,
            "type": "session_meta",
            "payload": {
                "id": "01a266c4-7d88-79f1-8e04-c90e47278bcb",
                "originator": "T3 Code",
                "source": "vscode",
                "cwd": r"C:\work\bar",
            }
        });
        let t3_turn = serde_json::json!({
            "timestamp": now_rfc3339,
            "type": "turn_context",
            "payload": { "model": "gpt-6.3-astra" }
        });
        let t3_start = serde_json::json!({
            "timestamp": now_rfc3339,
            "type": "event_msg",
            "payload": { "type": "task_started", "started_at": now_ms() }
        });
        std::fs::write(&t3_child_log, format!("{t3_meta}\n{t3_turn}\n{t3_start}\n")).unwrap();

        let mut ingestion = Ingestion::new(vec![
            SessionSource {
                provider: Provider::Codex,
                root: codex_root.clone(),
                store: SessionStore::LogFiles,
            },
            SessionSource {
                provider: Provider::T3Code,
                root: t3_root.clone(),
                store: SessionStore::Sqlite,
            },
        ]);
        let mut activity = ActivityState::default();
        ingestion.bootstrap(&mut activity);

        let active_slugs: Vec<String> = activity
            .all_active_live_agents()
            .into_iter()
            .map(|entry| entry.provider_slug)
            .collect();
        assert_eq!(active_slugs, vec!["t3-code"]);
        let presences = activity.selected_presences(2, &[], None);
        assert_eq!(presences.len(), 1);
        assert_eq!(presences[0].provider, Provider::T3Code);

        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&t3_child_log)
            .unwrap();
        use std::io::Write;
        writeln!(
            file,
            "{}",
            serde_json::json!({
                "type": "response_item",
                "payload": {
                    "type": "function_call",
                    "name": "exec_command",
                    "arguments": "{\"cmd\":\"cargo test\"}"
                }
            })
        )
        .unwrap();
        writeln!(
            file,
            "{}",
            serde_json::json!({
                "type": "event_msg",
                "payload": { "type": "task_complete" }
            })
        )
        .unwrap();
        file.flush().unwrap();
        drop(file);
        ingestion.handle_path(&mut activity, &t3_child_log);

        let active_after: Vec<String> = activity
            .all_active_live_agents()
            .into_iter()
            .map(|entry| entry.provider_slug)
            .collect();
        assert_eq!(active_after, vec!["t3-code"]);
        assert!(activity.take_completed_live_agents().is_empty());

        let standalone_log = codex_root.join("rollout-2026-12-12T03-22-00-standalone.jsonl");
        let standalone_meta = serde_json::json!({
            "timestamp": now_rfc3339,
            "type": "session_meta",
            "payload": {
                "id": "01a266c4-7d88-79f1-8e04-000000000001",
                "originator": "codex_cli_rs",
                "source": "cli",
                "cwd": r"C:\work\other",
            }
        });
        std::fs::write(
            &standalone_log,
            format!("{standalone_meta}\n{t3_turn}\n{t3_start}\n"),
        )
        .unwrap();
        ingestion.handle_path(&mut activity, &standalone_log);

        let mut both_slugs: Vec<String> = activity
            .all_active_live_agents()
            .into_iter()
            .map(|entry| entry.provider_slug)
            .collect();
        both_slugs.sort();
        assert_eq!(both_slugs, vec!["codex", "t3-code"]);

        let fallback_log = codex_root.join("rollout-2026-12-12T03-23-00-fallback.jsonl");
        std::fs::write(&fallback_log, format!("{t3_meta}\n{t3_turn}\n{t3_start}\n")).unwrap();
        let mut codex_only = Ingestion::new(vec![SessionSource {
            provider: Provider::Codex,
            root: codex_root.clone(),
            store: SessionStore::LogFiles,
        }]);
        let mut fallback_activity = ActivityState::default();
        codex_only.handle_path(&mut fallback_activity, &fallback_log);
        let fallback_slugs: Vec<String> = fallback_activity
            .all_active_live_agents()
            .into_iter()
            .map(|entry| entry.provider_slug)
            .collect();
        assert_eq!(fallback_slugs, vec!["codex"]);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn suppresses_codex_claude_deepseek_and_antigravity_subagent_logs() {
        let root = std::env::temp_dir().join(format!(
            "discodex-subagent-ingestion-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);

        let codex_root = root.join("codex");
        std::fs::create_dir_all(&codex_root).unwrap();
        let codex_sub = codex_root.join("rollout-2026-12-13T10-00-00-sub.jsonl");
        std::fs::write(
            &codex_sub,
            concat!(
                r#"{"type":"session_meta","payload":{"id":"sub-1","originator":"codex_cli_rs","source":{"subagent":{"thread_spawn":{"parent_thread_id":"p-1"}}},"cwd":"C:\\work\\app"}}"#,
                "\n",
                r#"{"type":"event_msg","payload":{"type":"task_started"}}"#,
                "\n",
                r#"{"type":"event_msg","payload":{"type":"task_complete"}}"#,
                "\n"
            ),
        )
        .unwrap();

        let claude_root = root.join("claude");
        let claude_nested = claude_root.join("proj").join("sess").join("subagents");
        std::fs::create_dir_all(&claude_nested).unwrap();
        let claude_nested_log = claude_nested.join("agent-123.jsonl");
        std::fs::write(
            &claude_nested_log,
            r#"{"type":"user","cwd":"C:\\work\\app","message":{"role":"user","content":"sub"}}"#,
        )
        .unwrap();
        let claude_root_agent = claude_root.join("proj").join("agent-456.jsonl");
        std::fs::write(
            &claude_root_agent,
            concat!(
                r#"{"type":"user","isSidechain":true,"cwd":"C:\\work\\app","message":{"role":"user","content":"sub"}}"#,
                "\n",
                r#"{"type":"result","isSidechain":true}"#,
                "\n"
            ),
        )
        .unwrap();

        let dsh_root = root.join("dsh");
        let dsh_sub_dir = dsh_root.join("child-abc");
        std::fs::create_dir_all(&dsh_sub_dir).unwrap();
        let dsh_sub = dsh_sub_dir.join("session.v4.jsonl");
        std::fs::write(
            &dsh_sub,
            concat!(
                r#"{"type":"session","version":4,"cwd":"C:\\work\\app"}"#,
                "\n",
                r#"{"type":"subagent/descriptor","data":{"agentModel":"deepseek-v4-pro"}}"#,
                "\n",
                r#"{"type":"turn/start","time":1797171000000}"#,
                "\n"
            ),
        )
        .unwrap();

        let ag_root = root.join("antigravity");
        let ag_brain = ag_root.join("brain");
        let ag_sub_dir = ag_brain
            .join("sub-conv-789")
            .join(".system_generated")
            .join("logs");
        std::fs::create_dir_all(&ag_sub_dir).unwrap();
        let ag_db = ag_root.join("conversation_summaries.db");
        {
            let conn = rusqlite::Connection::open(&ag_db).unwrap();
            conn.execute_batch(
                "CREATE TABLE conversation_summaries (
                    conversation_id TEXT PRIMARY KEY,
                    workspace_uris TEXT NOT NULL DEFAULT '',
                    parent_conversation_id TEXT NOT NULL DEFAULT '',
                    nesting_depth INTEGER NOT NULL DEFAULT 0
                 );",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO conversation_summaries (conversation_id, workspace_uris, parent_conversation_id, nesting_depth) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params!["sub-conv-789", r#"["file:///c%3A/work/app"]"#, "parent-conv-1", 1],
            )
            .unwrap();
        }
        let ag_sub = ag_sub_dir.join("transcript.jsonl");
        std::fs::write(
            &ag_sub,
            r#"{"step_index":1,"type":"USER_INPUT","created_at":"2026-12-13T10:00:00Z","content":"run"}"#,
        )
        .unwrap();

        let mut ingestion = Ingestion::new(vec![
            SessionSource {
                provider: Provider::Codex,
                root: codex_root.clone(),
                store: SessionStore::LogFiles,
            },
            SessionSource {
                provider: Provider::ClaudeCode,
                root: claude_root,
                store: SessionStore::LogFiles,
            },
            SessionSource {
                provider: Provider::DeepSeekHarness,
                root: dsh_root,
                store: SessionStore::LogFiles,
            },
            SessionSource {
                provider: Provider::Antigravity,
                root: ag_brain,
                store: SessionStore::LogFiles,
            },
        ]);
        let mut activity = ActivityState::default();

        for path in [
            &codex_sub,
            &claude_nested_log,
            &claude_root_agent,
            &dsh_sub,
            &ag_sub,
        ] {
            ingestion.handle_path(&mut activity, path);
        }

        assert!(
            activity.all_active_live_agents().is_empty(),
            "subagent logs must not create active sessions: {:?}",
            activity.all_active_live_agents()
        );
        assert!(
            activity.take_completed_live_agents().is_empty(),
            "subagent logs must not emit completions"
        );

        let codex_thread_source = codex_root.join("rollout-thread-source-subagent.jsonl");
        std::fs::write(
            &codex_thread_source,
            concat!(
                r#"{"type":"session_meta","payload":{"id":"sub-ts","originator":"codex_cli_rs","source":"vscode","thread_source":"subagent","cwd":"C:\\work\\app"}}"#,
                "\n",
                r#"{"type":"event_msg","payload":{"type":"task_started"}}"#,
                "\n",
                r#"{"type":"event_msg","payload":{"type":"task_complete"}}"#,
                "\n"
            ),
        )
        .unwrap();
        ingestion.handle_path(&mut activity, &codex_thread_source);
        assert!(activity.all_active_live_agents().is_empty());
        assert!(activity.take_completed_live_agents().is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }
}
