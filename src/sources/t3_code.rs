//! T3 Code adapter: durable orchestration events in `statev2.sqlite`
//!
//! T3 Code persists thread, project, run, and turn-item updates in a local
//! SQLite database (`%USERPROFILE%\.t3\userdata\statev2.sqlite`, WAL mode).
//! The adapter reads only structural metadata: workspace folder name, inferred
//! stack/language, file basename, normalized tool activity label, validated
//! model identifier, structured plan checklist items, and timestamps. Prompts,
//! assistant messages, reasoning prose, thread titles, raw commands, tool
//! output, and full paths never leave this module.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::Value;

use super::{StoreEvent, column_json, column_text, open_database};
use crate::events::{
    ParsedEvent, StepItem, ToolActivity, basename, classify_tool, extract_file_basename,
    parse_steps_array, project_name, timestamp_ms,
};

const ROW_LIMIT: i64 = 200;

const MAX_BATCHES_PER_POLL: usize = 50;

const EVENT_TABLES: &[&str] = &["orchestration_events", "orchestration_v2_events"];

const STALE_BOOTSTRAP_MS: i64 = 900_000;

/// Maximum age since the latest PR watch sync before treating a persisted
/// `watch` object as stale (e.g. T3 Code exited without clearing it).
/// T3 Code refreshes watched PR snapshots roughly every 1-15 minutes.
const PR_WATCH_STALE_MS: i64 = 2_700_000;

const SUBAGENT_WAIT_STALE_MS: i64 = 2_700_000;

const BACKGROUND_TASK_WAIT_STALE_MS: i64 = 2_700_000;

const PASSIVE_WAIT_HEARTBEAT_MS: i64 = 60_000;

const ACTIVE_SUBAGENT_STATUSES: &[&str] =
    &["preparing", "starting", "pending", "running", "waiting"];

const ACTIVE_RUN_STATUSES: &[&str] = &["queued", "preparing", "starting", "running", "waiting"];

const TERMINAL_RUN_STATUSES: &[&str] = &[
    "completed",
    "failed",
    "cancelled",
    "interrupted",
    "errored",
    "stopped",
];

const OUTSTANDING_DELIVERY_STATES: &[&str] = &["pending", "claimed"];

const DATABASE_PATHS: &[&str] = &[
    "statev2.sqlite",
    "userdata/statev2.sqlite",
    "state.sqlite",
    "userdata/state.sqlite",
];

#[derive(Clone, Default)]
struct ThreadContext {
    cwd: Option<String>,
    model: Option<String>,
    is_subagent: bool,
}

fn is_subagent_thread_id(thread_id: &str) -> bool {
    thread_id.starts_with("thread:subagent:") || thread_id.starts_with("thread:delegated-task:")
}

fn is_subagent_lineage(payload: &Value) -> bool {
    payload
        .pointer("/lineage/relationshipToParent")
        .and_then(Value::as_str)
        .is_some_and(|rel| rel.eq_ignore_ascii_case("subagent"))
}

fn load_subagent_threads(connection: &Connection) -> HashSet<String> {
    let mut subagents = HashSet::new();
    if let Ok(mut stmt) = connection.prepare(
        "SELECT child_thread_id FROM orchestration_v2_projection_subagents \
         WHERE child_thread_id IS NOT NULL AND child_thread_id != ''",
    ) && let Ok(mut rows) = stmt.query([])
    {
        while let Ok(Some(row)) = rows.next() {
            if let Some(id) = column_text(row, "child_thread_id").filter(|s| !s.is_empty()) {
                subagents.insert(id);
            }
        }
    }
    if let Ok(mut stmt) = connection
        .prepare("SELECT thread_id, payload_json FROM orchestration_v2_projection_threads")
        && let Ok(mut rows) = stmt.query([])
    {
        while let Ok(Some(row)) = rows.next() {
            let Some(thread_id) = column_text(row, "thread_id").filter(|s| !s.is_empty()) else {
                continue;
            };
            if is_subagent_thread_id(&thread_id) {
                subagents.insert(thread_id);
                continue;
            }
            let Some(raw) = column_text(row, "payload_json") else {
                continue;
            };
            if !raw.contains("subagent") {
                continue;
            }
            if let Ok(payload) = serde_json::from_str::<Value>(&raw)
                && is_subagent_lineage(&payload)
            {
                subagents.insert(thread_id);
            }
        }
    }
    subagents
}

#[derive(Clone, Debug)]
struct ActivePrWatch {
    activity: String,
    started_at_ms: Option<i64>,
}

#[derive(Clone, Debug)]
struct ActiveSubagentWait {
    activity: String,
    started_at_ms: Option<i64>,
    suppresses_all_completions: bool,
    claimed_owning_run_ids: HashSet<String>,
    active_chain_keys: HashSet<String>,
}

#[derive(Clone, Debug)]
struct ActiveBackgroundTaskWait {
    activity: String,
    started_at_ms: Option<i64>,
    active_chain_keys: HashSet<String>,
}

#[derive(Clone, Debug, Default)]
struct RunProjectionInfo {
    run_id: String,
    thread_id: String,
    ordinal: i64,
    status: String,
    requested_at_ms: Option<i64>,
    started_at_ms: Option<i64>,
    work_started_at_ms: Option<i64>,
}

#[derive(Clone, Debug, Default)]
struct ThreadProjectionInfo {
    updated_at_ms: Option<i64>,
    archived: bool,
    deleted: bool,
    is_subagent: bool,
}

struct EventRow {
    sequence: i64,
    event_id: Option<String>,
    stream_id: Option<String>,
    aggregate_kind: Option<String>,
    event_type: String,
    occurred_at: Option<String>,
    payload: Option<Value>,
}

/// Databases that hold T3 Code activity below the given root.
pub fn databases(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for relative in DATABASE_PATHS {
        let candidate = root.join(relative);
        if candidate.is_file() && !found.contains(&candidate) {
            found.push(candidate);
        }
    }
    found
}

/// T3 launches ACP children as independent DSH sessions without a subagent
/// descriptor. The native thread ID is the session directory in the DSH log.
pub(crate) fn is_delegated_deepseek_session(root: &Path, session_id: &str) -> bool {
    databases(root).into_iter().any(|db| {
        let Ok(connection) = open_database(&db) else {
            return false;
        };
        let _read_tx = connection.unchecked_transaction().ok();
        let Ok(mut stmt) = connection.prepare(
            "SELECT thread_id FROM orchestration_v2_projection_provider_threads
             WHERE (provider LIKE '%deepseek%' OR provider LIKE '%dsh%'
                    OR (json_valid(payload_json)
                        AND json_extract(payload_json, '$.nativeThreadRef.driver') = 'acpRegistry'))
               AND CASE WHEN json_valid(payload_json)
                        THEN json_extract(payload_json, '$.nativeThreadRef.nativeId') END = ?1",
        ) else {
            return false;
        };
        let Ok(rows) = stmt.query_map([session_id], |row| row.get::<_, String>(0)) else {
            return false;
        };
        let mut subagents: Option<HashSet<String>> = None;
        rows.flatten().any(|id| {
            is_subagent_thread_id(&id)
                || subagents
                    .get_or_insert_with(|| load_subagent_threads(&connection))
                    .contains(&id)
        })
    })
}

/// Reads the most recent completed T3 Code runs (metadata-only: project basename,
/// validated model label, start/completion timestamps, duration, and structured steps)
/// directly from `statev2.sqlite` so Live history includes recent T3 Code runs on cold start.
pub fn recent_completed_runs(
    root: &Path,
    limit: usize,
) -> Vec<crate::live_agents::CompletedAgentEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for db in databases(root) {
        let Ok(connection) = open_database(&db) else {
            continue;
        };
        collect_recent_completed_from_db(&connection, limit, &mut out);
    }
    out.sort_by_key(|b| std::cmp::Reverse(b.completed_at_ms));
    out.truncate(limit);
    out
}

fn run_started_at_ms(payload: &Value) -> Option<i64> {
    ["workStartedAt", "startedAt", "requestedAt"]
        .iter()
        .find_map(|field| payload.get(*field).and_then(timestamp_ms))
}

fn history_active_chains(
    connection: &Connection,
    run_projections: &[RunProjectionInfo],
) -> HashMap<String, Vec<Option<String>>> {
    let mut active_run_chains: HashMap<String, Vec<Option<String>>> = HashMap::new();
    for run in run_projections {
        if ACTIVE_RUN_STATUSES.contains(&run.status.as_str()) {
            active_run_chains
                .entry(run.thread_id.clone())
                .or_default()
                .push(run_projection_chain_key(run));
        }
    }
    if let Some(active_run_threads) = load_active_run_threads(connection) {
        for thread_id in active_run_threads {
            active_run_chains
                .entry(thread_id)
                .or_insert_with(|| vec![None]);
        }
    }
    active_run_chains
}

struct RunUpdate {
    stream_id: Option<String>,
    occurred_at: Option<String>,
    payload: Value,
}

fn read_recent_run_updates(
    connection: &Connection,
    table: &str,
    limit: usize,
) -> Option<Vec<RunUpdate>> {
    let query = format!(
        "SELECT stream_id, occurred_at, payload_json FROM {table} \
         WHERE event_type = 'run.updated' \
         ORDER BY sequence DESC LIMIT ?"
    );
    let mut stmt = connection.prepare(&query).ok()?;
    let mut rows = stmt.query([(limit * 24).max(240) as i64]).ok()?;
    let mut updates = Vec::new();
    while let Ok(Some(row)) = rows.next() {
        let Some(payload) = column_json(row, "payload_json") else {
            continue;
        };
        let status = payload["status"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if TERMINAL_RUN_STATUSES.contains(&status.as_str()) {
            updates.push(RunUpdate {
                stream_id: column_text(row, "stream_id"),
                occurred_at: column_text(row, "occurred_at"),
                payload,
            });
        }
    }
    Some(updates)
}

fn collect_recent_completed_from_db(
    connection: &Connection,
    limit: usize,
    out: &mut Vec<crate::live_agents::CompletedAgentEntry>,
) {
    let _read_tx = connection.unchecked_transaction().ok();
    let now_ms = crate::now_ms();
    let subagent_threads = load_subagent_threads(connection);
    let runs = load_run_projections(connection);
    let active_subagent_waits = load_wait_candidates(connection)
        .map(|candidates| {
            resolve_active_subagent_waits(connection, &subagent_threads, now_ms, candidates, &runs)
        })
        .unwrap_or_default();
    let active_background_task_waits = load_background_task_candidates(connection)
        .map(|candidates| {
            resolve_active_background_task_waits(
                connection,
                &subagent_threads,
                now_ms,
                candidates,
                &runs,
            )
        })
        .unwrap_or_default();
    let active_run_chains = history_active_chains(connection, &runs);
    let mut latest_chain_ordinal: HashMap<(String, String), i64> = HashMap::new();
    let mut run_ordinals: HashMap<String, i64> = HashMap::new();
    for run in &runs {
        if run.ordinal > 0 {
            if !run.run_id.is_empty() {
                run_ordinals.insert(run.run_id.clone(), run.ordinal);
            }
            if let Some(chain_key) = run_projection_chain_key(run) {
                latest_chain_ordinal
                    .entry((run.thread_id.clone(), chain_key))
                    .and_modify(|max| *max = (*max).max(run.ordinal))
                    .or_insert(run.ordinal);
            }
        }
    }
    let mut thread_cache: HashMap<String, ThreadContext> = HashMap::new();
    let mut project_cache: HashMap<String, Option<String>> = HashMap::new();
    let mut seen_runs: HashSet<String> = HashSet::new();
    let mut seen_chains: HashSet<(String, String)> = HashSet::new();

    for &table in EVENT_TABLES {
        let Some(updates) = read_recent_run_updates(connection, table, limit) else {
            continue;
        };
        let mut added_any = false;
        for update in updates {
            if out.len() >= limit {
                break;
            }
            let payload = update.payload;
            let Some(run_id) = payload["id"].as_str().filter(|id| !id.is_empty()) else {
                continue;
            };
            if !seen_runs.insert(run_id.to_string()) {
                continue;
            }
            let Some(thread_id) = payload
                .get("threadId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| update.stream_id.filter(|s| !s.is_empty()))
            else {
                continue;
            };
            if is_subagent_thread_id(&thread_id) || subagent_threads.contains(&thread_id) {
                continue;
            }
            let Some(completed_at_ms) = payload
                .get("completedAt")
                .and_then(timestamp_ms)
                .or_else(|| update.occurred_at.as_deref().and_then(parse_timestamp_str))
            else {
                continue;
            };
            let ctx = resolve_thread_context(
                connection,
                &thread_id,
                &mut thread_cache,
                &mut project_cache,
            );
            if ctx.is_subagent {
                continue;
            }
            let chain_key = run_chain_key(&payload, run_id);
            let run_ordinal = payload
                .get("ordinal")
                .and_then(Value::as_i64)
                .or_else(|| run_ordinals.get(run_id).copied())
                .unwrap_or(0);
            if run_ordinal > 0
                && latest_chain_ordinal
                    .get(&(thread_id.clone(), chain_key.clone()))
                    .is_some_and(|&max_ord| max_ord > run_ordinal)
            {
                continue;
            }
            if active_subagent_waits.get(&thread_id).is_some_and(|wait| {
                if wait.suppresses_all_completions {
                    wait.active_chain_keys.is_empty() || wait.active_chain_keys.contains(&chain_key)
                } else {
                    wait.claimed_owning_run_ids.contains(run_id)
                }
            }) {
                continue;
            }
            if active_background_task_waits
                .get(&thread_id)
                .is_some_and(|wait| {
                    wait.active_chain_keys.is_empty() || wait.active_chain_keys.contains(&chain_key)
                })
            {
                continue;
            }
            if active_run_chains.get(&thread_id).is_some_and(|chains| {
                chains
                    .iter()
                    .any(|chain| chain.as_ref().is_none_or(|active| active == &chain_key))
            }) {
                continue;
            }
            if !seen_chains.insert((thread_id.clone(), chain_key)) {
                continue;
            }
            let started_at_ms = run_started_at_ms(&payload).unwrap_or(completed_at_ms);
            let duration_ms = completed_at_ms.saturating_sub(started_at_ms).max(0) as u64;
            let cwd = payload
                .get("worktreePath")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .or(ctx.cwd);
            let project = cwd
                .as_deref()
                .and_then(project_name)
                .unwrap_or_else(|| "T3 Code".to_string());
            let agent = payload
                .get("modelSelection")
                .and_then(extract_model_label)
                .or(ctx.model);
            let steps = lookup_projected_plan(connection, &thread_id, run_id).unwrap_or_default();

            out.push(crate::live_agents::CompletedAgentEntry {
                id: crate::live_agents::opaque_live_id("t3-code", &format!("{thread_id}:{run_id}")),
                provider_slug: "t3-code".to_string(),
                provider_name: "T3 Code".to_string(),
                project,
                agent,
                started_at_ms,
                completed_at_ms,
                duration_ms,
                steps,
            });
            added_any = true;
        }
        if added_any {
            break;
        }
    }
}

/// Poll the T3 Code database for orchestration events written since the last poll.
pub(crate) fn poll_connection(
    connection: &Connection,
    seen: &mut HashSet<String>,
) -> Vec<StoreEvent> {
    poll_connection_at(connection, seen, crate::now_ms())
}

struct PollSnapshot {
    active_pr_watches: HashMap<String, ActivePrWatch>,
    active_subagent_waits: HashMap<String, ActiveSubagentWait>,
    active_background_task_waits: HashMap<String, ActiveBackgroundTaskWait>,
    active_run_threads: Option<HashSet<String>>,
    active_run_ids: HashMap<String, HashSet<String>>,
    active_run_chains: HashMap<String, HashSet<String>>,
}

type WakeIndex = HashMap<(String, String), Vec<(String, i64)>>;

#[derive(Default)]
struct ThreadChainOrdinals {
    max_by_chain: HashMap<String, i64>,
    by_run_id: HashMap<String, i64>,
}

struct PollContext<'a> {
    connection: &'a Connection,
    seen: &'a mut HashSet<String>,
    subagent_threads: HashSet<String>,
    suppressed_completed_threads: HashSet<String>,
    running_state_threads: HashSet<String>,
    wake_index: WakeIndex,
    snapshot: PollSnapshot,
    thread_chain_ordinals: HashMap<String, ThreadChainOrdinals>,
    thread_cache: HashMap<String, ThreadContext>,
    project_cache: HashMap<String, Option<String>>,
    out: Vec<StoreEvent>,
}

impl<'a> PollContext<'a> {
    fn is_subagent(&self, thread_id: &str) -> bool {
        is_subagent_thread_id(thread_id) || self.subagent_threads.contains(thread_id)
    }

    fn mark_subagent(&mut self, thread_id: &str) {
        if !thread_id.is_empty() {
            self.subagent_threads.insert(thread_id.to_string());
            self.seen.insert(format!("subagent_thread:{thread_id}"));
        }
    }

    // Child events can precede their subagent declaration in the same batch.
    fn scan_subagents(&mut self, rows: &[EventRow]) -> HashMap<String, i64> {
        let mut latest: HashMap<String, i64> = HashMap::new();
        for row in rows {
            let Some(payload) = row.payload.as_ref() else {
                continue;
            };
            match row.event_type.as_str() {
                "subagent.updated" => {
                    if let Some(child) = payload["childThreadId"].as_str() {
                        self.mark_subagent(child);
                    }
                    if subagent_payload_suppresses_completion(payload)
                        && let Some(thread) = resolve_thread_id(row, payload)
                    {
                        let seq = latest.entry(thread).or_insert(row.sequence);
                        *seq = (*seq).max(row.sequence);
                    }
                }
                "thread.created" | "thread.metadata-updated" if is_subagent_lineage(payload) => {
                    if let Some(thread) = resolve_thread_id(row, payload) {
                        self.mark_subagent(&thread);
                    }
                }
                _ => {}
            }
        }

        latest
    }

    fn process_rows(
        &mut self,
        rows: Vec<EventRow>,
        initial_poll: bool,
        now_ms: i64,
        cursor_seq: &mut i64,
    ) {
        let latest_subagent = self.scan_subagents(&rows);
        for row in rows {
            *cursor_seq = (*cursor_seq).max(row.sequence);

            let key = row
                .event_id
                .as_deref()
                .filter(|id| !id.is_empty())
                .map(|id| format!("event:{id}"))
                .unwrap_or_else(|| format!("seq:{}", row.sequence));
            if !self.seen.insert(key) {
                continue;
            }

            if row
                .aggregate_kind
                .as_deref()
                .is_some_and(|kind| !kind.eq_ignore_ascii_case("thread"))
            {
                continue;
            }

            let Some(payload) = row.payload.as_ref() else {
                continue;
            };
            let Some(thread_id) = resolve_thread_id(&row, payload) else {
                continue;
            };
            if self.is_subagent(&thread_id) {
                continue;
            }

            let occurred_ms = row.occurred_at.as_deref().and_then(parse_timestamp_str);
            if initial_poll
                && occurred_ms.is_some_and(|ts| now_ms.saturating_sub(ts) > STALE_BOOTSTRAP_MS)
            {
                continue;
            }

            let ctx = resolve_thread_context(
                self.connection,
                &thread_id,
                &mut self.thread_cache,
                &mut self.project_cache,
            );
            if ctx.is_subagent {
                self.mark_subagent(&thread_id);
                continue;
            }

            if matches!(row.event_type.as_str(), "run.created" | "run.updated") {
                let status = payload
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let ev_run_id = resolve_run_id(&row.event_type, payload);
                let has_other_active_run = self
                    .snapshot
                    .active_run_ids
                    .get(&thread_id)
                    .is_some_and(|ids| ids.iter().any(|id| Some(id.as_str()) != ev_run_id));
                if ACTIVE_RUN_STATUSES.contains(&status.as_str()) {
                    self.seen.insert(format!("run_active:{thread_id}"));
                } else if TERMINAL_RUN_STATUSES.contains(&status.as_str()) && !has_other_active_run
                {
                    self.seen.remove(&format!("run_active:{thread_id}"));
                }
            }

            emit_thread_context(&thread_id, &ctx, payload, self.seen, &mut self.out);

            let translated =
                translate_event(&row.event_type, payload, occurred_ms, now_ms, self.seen);
            let run_id = resolve_run_id(&row.event_type, payload);
            let chain_key = run_id.map(|id| run_chain_key(payload, id));
            let payload_ordinal = payload.get("ordinal").and_then(Value::as_i64);
            let has_terminal_event = translated
                .iter()
                .any(|ev| matches!(ev, ParsedEvent::Completed | ParsedEvent::TerminalCandidate));
            let suppress = latest_subagent
                .get(&thread_id)
                .is_some_and(|seq| *seq > row.sequence)
                || self.suppress_completion(
                    &thread_id,
                    run_id,
                    chain_key.as_deref(),
                    row.sequence,
                    has_terminal_event,
                    payload_ordinal,
                );
            self.emit_turn_events(
                &thread_id,
                run_id,
                chain_key.as_deref(),
                translated,
                suppress,
                initial_poll,
            );
        }
    }

    fn is_superseded_chain_run(
        &mut self,
        thread_id: &str,
        run_id: &str,
        chain_key: &str,
        payload_ordinal: Option<i64>,
    ) -> bool {
        let entry = self
            .thread_chain_ordinals
            .entry(thread_id.to_string())
            .or_insert_with(|| load_thread_chain_ordinals(self.connection, thread_id));
        let ordinal = payload_ordinal
            .or_else(|| entry.by_run_id.get(run_id).copied())
            .unwrap_or(0);
        ordinal > 0
            && entry
                .max_by_chain
                .get(chain_key)
                .is_some_and(|&max_ord| max_ord > ordinal)
    }

    fn suppress_completion(
        &mut self,
        thread_id: &str,
        run_id: Option<&str>,
        chain_key: Option<&str>,
        sequence: i64,
        has_terminal_event: bool,
        payload_ordinal: Option<i64>,
    ) -> bool {
        if self.snapshot.active_pr_watches.contains_key(thread_id)
            || self
                .snapshot
                .active_background_task_waits
                .contains_key(thread_id)
            || self
                .snapshot
                .active_subagent_waits
                .get(thread_id)
                .is_some_and(|wait| {
                    wait.suppresses_all_completions
                        || run_id.is_none()
                        || run_id.is_some_and(|id| wait.claimed_owning_run_ids.contains(id))
                })
        {
            return true;
        }
        if self
            .snapshot
            .active_run_ids
            .get(thread_id)
            .is_some_and(|ids| ids.iter().any(|id| Some(id.as_str()) != run_id))
        {
            return true;
        }
        let Some(chain_key) = chain_key else {
            return self.wake_index.iter().any(|((tid, _), wakes)| {
                tid == thread_id && wakes.iter().any(|(_, seq)| *seq > sequence)
            });
        };
        if self
            .snapshot
            .active_run_chains
            .get(thread_id)
            .is_some_and(|chains| chains.contains(chain_key))
            || self
                .wake_index
                .get(&(thread_id.to_string(), chain_key.to_string()))
                .is_some_and(|wakes| {
                    wakes
                        .iter()
                        .any(|(id, seq)| *seq > sequence && Some(id.as_str()) != run_id)
                })
        {
            return true;
        }
        if has_terminal_event
            && let Some(run_id) = run_id
            && self.is_superseded_chain_run(thread_id, run_id, chain_key, payload_ordinal)
        {
            return true;
        }
        false
    }

    fn emit_turn_events(
        &mut self,
        thread_id: &str,
        run_id: Option<&str>,
        chain_key: Option<&str>,
        events: Vec<ParsedEvent>,
        suppress: bool,
        initial_poll: bool,
    ) {
        let mut emitted_completed = false;
        let mut emitted_steps = false;
        for event in events {
            match &event {
                ParsedEvent::Completed | ParsedEvent::TerminalCandidate if suppress => {
                    self.suppressed_completed_threads
                        .insert(thread_id.to_string());
                    continue;
                }
                ParsedEvent::TaskStarted { .. }
                | ParsedEvent::Thinking { .. }
                | ParsedEvent::ToolStarted { .. }
                | ParsedEvent::TrackedToolStarted { .. }
                    if suppress =>
                {
                    self.running_state_threads.insert(thread_id.to_string());
                }
                ParsedEvent::Completed => emitted_completed = true,
                ParsedEvent::StepsUpdated { .. } => emitted_steps = true,
                _ => {}
            }
            self.out.push(StoreEvent {
                session: thread_id.to_string(),
                event,
            });
        }
        if emitted_completed
            && let Some(chain_key) = chain_key
            && self
                .snapshot
                .active_subagent_waits
                .get(thread_id)
                .is_some_and(|wait| {
                    !wait.suppresses_all_completions && wait.active_chain_keys.contains(chain_key)
                })
        {
            self.seen
                .insert(format!("passive_wait_claimed_consumed:{thread_id}"));
        }
        if initial_poll
            && !emitted_completed
            && let Some(run_id) = run_id
        {
            let first = self.seen.insert(format!("plan_boot:{thread_id}:{run_id}"));
            if first
                && !emitted_steps
                && let Some(steps) = lookup_projected_plan(self.connection, thread_id, run_id)
            {
                self.out.push(StoreEvent {
                    session: thread_id.to_string(),
                    event: ParsedEvent::StepsUpdated { steps },
                });
            }
        }
    }
}

#[cfg(test)]
fn poll_at(db: &Path, seen: &mut HashSet<String>, now_ms: i64) -> Vec<StoreEvent> {
    let Ok(connection) = open_database(db) else {
        return Vec::new();
    };
    poll_connection_at(&connection, seen, now_ms)
}

fn poll_connection_at(
    connection: &Connection,
    seen: &mut HashSet<String>,
    now_ms: i64,
) -> Vec<StoreEvent> {
    // Hold a single deferred read transaction across projection and event queries so
    // WAL reads observe one consistent snapshot (preventing a newly committed wake run
    // from being overwritten by a PR watch heartbeat from an earlier snapshot).
    let _read_tx = connection.unchecked_transaction().ok();

    let existing_cursor = parse_cursor(seen);
    let initial_poll = existing_cursor.is_none() && seen.is_empty();
    let mut subagent_threads = load_subagent_threads(connection);
    for entry in seen.iter() {
        if let Some(id) = entry.strip_prefix("subagent_thread:") {
            subagent_threads.insert(id.to_string());
        }
    }
    let active_pr_watches = load_active_pr_watches(connection, &subagent_threads, now_ms);
    let subagent_candidates = load_wait_candidates(connection);
    let background_candidates = load_background_task_candidates(connection);
    let shared_runs = if subagent_candidates.is_some() || background_candidates.is_some() {
        load_run_projections(connection)
    } else {
        Vec::new()
    };
    let active_subagent_waits = subagent_candidates
        .map(|candidates| {
            resolve_active_subagent_waits(
                connection,
                &subagent_threads,
                now_ms,
                candidates,
                &shared_runs,
            )
        })
        .unwrap_or_default();
    let active_background_task_waits = background_candidates
        .map(|candidates| {
            resolve_active_background_task_waits(
                connection,
                &subagent_threads,
                now_ms,
                candidates,
                &shared_runs,
            )
        })
        .unwrap_or_default();
    let (active_run_threads, active_run_ids, active_run_chains) = load_active_run_state(connection);
    let mut ctx = PollContext {
        connection,
        seen,
        subagent_threads,
        suppressed_completed_threads: HashSet::new(),
        running_state_threads: HashSet::new(),
        wake_index: WakeIndex::new(),
        snapshot: PollSnapshot {
            active_pr_watches,
            active_subagent_waits,
            active_background_task_waits,
            active_run_threads,
            active_run_ids,
            active_run_chains,
        },
        thread_chain_ordinals: HashMap::new(),
        thread_cache: HashMap::new(),
        project_cache: HashMap::new(),
        out: Vec::new(),
    };

    match existing_cursor {
        None => {
            let Some((table, mut rows)) = read_bootstrap_rows(ctx.connection) else {
                return Vec::new();
            };
            rows.reverse();
            ctx.wake_index = collect_wake_index(std::slice::from_ref(&rows));
            let mut max_seq = -1_i64;
            ctx.process_rows(rows, initial_poll, now_ms, &mut max_seq);
            store_cursor(ctx.seen, table, max_seq);
        }
        Some((mut table, mut cursor_seq)) => {
            if let Some(max_db_seq) = max_sequence(ctx.connection, table)
                && max_db_seq < cursor_seq
            {
                cursor_seq = -1;
                store_cursor(ctx.seen, table, cursor_seq);
            }
            if cursor_seq < 0
                && max_sequence(ctx.connection, table).unwrap_or(-1) < 0
                && let Some(active_table) = EVENT_TABLES.iter().copied().find(|&candidate| {
                    candidate != table && max_sequence(ctx.connection, candidate).unwrap_or(-1) >= 0
                })
            {
                table = active_table;
                store_cursor(ctx.seen, table, cursor_seq);
            }
            let mut batches: Vec<Vec<EventRow>> = Vec::new();
            let mut read_cursor = cursor_seq;
            for _ in 0..MAX_BATCHES_PER_POLL {
                let Some(rows) = read_event_batch(ctx.connection, table, read_cursor) else {
                    break;
                };
                if rows.is_empty() {
                    break;
                }
                read_cursor = rows.last().map_or(read_cursor, |row| row.sequence);
                let batch_len = rows.len();
                batches.push(rows);
                if batch_len < ROW_LIMIT as usize {
                    break;
                }
            }
            ctx.wake_index = collect_wake_index(&batches);
            for rows in batches {
                ctx.process_rows(rows, false, now_ms, &mut cursor_seq);
                store_cursor(ctx.seen, table, cursor_seq);
            }
        }
    }

    ctx.poll_runtime_requests(initial_poll, now_ms);
    ctx.poll_passive_waits(now_ms);
    ctx.out
}

impl<'a> PollContext<'a> {
    fn poll_runtime_requests(&mut self, initial_poll: bool, now_ms: i64) {
        let Ok(mut stmt) = self.connection.prepare(
            "SELECT runtime_request_id, thread_id, kind, status, created_at \
             FROM orchestration_v2_projection_runtime_requests \
             WHERE status = 'pending'",
        ) else {
            return;
        };
        let Ok(mut rows) = stmt.query([]) else {
            return;
        };

        let mut active_pending_keys: HashSet<String> = HashSet::new();
        let mut active_stale_keys: HashSet<String> = HashSet::new();
        let mut active_threads: HashSet<String> = HashSet::new();
        let mut pending_rows: Vec<(String, String, String, Option<i64>)> = Vec::new();
        while let Ok(Some(row)) = rows.next() {
            let Some(req_id) = column_text(row, "runtime_request_id") else {
                continue;
            };
            let Some(thread_id) = column_text(row, "thread_id") else {
                continue;
            };
            let kind = column_text(row, "kind").unwrap_or_default();
            let created_ms = column_text(row, "created_at")
                .as_deref()
                .and_then(parse_timestamp_str);
            pending_rows.push((req_id, thread_id, kind, created_ms));
        }

        for (req_id, thread_id, kind, created_ms) in pending_rows {
            if self.is_subagent(&thread_id) {
                continue;
            }
            let stale_key = format!("req_stale:{req_id}:{thread_id}");
            if self.seen.contains(&stale_key) {
                active_stale_keys.insert(stale_key);
                continue;
            }
            if initial_poll
                && created_ms.is_some_and(|ts| now_ms.saturating_sub(ts) > STALE_BOOTSTRAP_MS)
            {
                self.seen.insert(stale_key.clone());
                active_stale_keys.insert(stale_key);
                continue;
            }
            let ctx = resolve_thread_context(
                self.connection,
                &thread_id,
                &mut self.thread_cache,
                &mut self.project_cache,
            );
            if ctx.is_subagent {
                self.mark_subagent(&thread_id);
                continue;
            }
            let key = format!("req_pending:{req_id}:{thread_id}");
            active_pending_keys.insert(key.clone());
            active_threads.insert(thread_id.clone());
            if self.seen.insert(key) {
                emit_thread_context(&thread_id, &ctx, &Value::Null, self.seen, &mut self.out);
                let activity = if kind.to_ascii_lowercase().contains("approval") {
                    "Needs approval"
                } else {
                    "Waiting for input"
                };
                self.out.push(StoreEvent {
                    session: thread_id,
                    event: ParsedEvent::WaitingForInput {
                        activity: activity.to_string(),
                    },
                });
            }
        }

        let resolved_keys: Vec<String> = self
            .seen
            .iter()
            .filter(|k| k.starts_with("req_pending:") && !active_pending_keys.contains(*k))
            .cloned()
            .collect();
        for key in resolved_keys {
            self.seen.remove(&key);
            if let Some((_, rest)) = key.split_once(':')
                && let Some((_, thread_id)) = rest.split_once(':')
                && !active_threads.contains(thread_id)
            {
                let already_updated = self.out.iter().any(|ev| {
                    ev.session == thread_id
                        && matches!(
                            ev.event,
                            ParsedEvent::Completed
                                | ParsedEvent::WaitingForInput { .. }
                                | ParsedEvent::ToolStarted { .. }
                                | ParsedEvent::TrackedToolStarted { .. }
                        )
                });
                if !already_updated {
                    let has_passive_wait =
                        self.snapshot.active_subagent_waits.contains_key(thread_id)
                            || self
                                .snapshot
                                .active_background_task_waits
                                .contains_key(thread_id)
                            || self.snapshot.active_pr_watches.contains_key(thread_id);
                    if has_passive_wait && !self.has_active_run(thread_id) {
                        continue;
                    }
                    self.out.push(StoreEvent {
                        session: thread_id.to_string(),
                        event: ParsedEvent::Thinking { reasoning: None },
                    });
                }
            }
        }
        self.seen
            .retain(|k| !k.starts_with("req_stale:") || active_stale_keys.contains(k));
    }

    fn has_active_run(&self, thread_id: &str) -> bool {
        if let Some(runs) = self.snapshot.active_run_threads.as_ref() {
            if runs.contains(thread_id) {
                return true;
            }
            if self.suppressed_completed_threads.contains(thread_id) {
                return false;
            }
        }
        let live_from_out = self
            .out
            .iter()
            .rev()
            .find(|ev| {
                ev.session == thread_id
                    && matches!(
                        ev.event,
                        ParsedEvent::TaskStarted { .. }
                            | ParsedEvent::Thinking { .. }
                            | ParsedEvent::ToolStarted { .. }
                            | ParsedEvent::TrackedToolStarted { .. }
                            | ParsedEvent::WaitingForInput { .. }
                            | ParsedEvent::Completed
                    )
            })
            .is_some_and(|ev| !matches!(ev.event, ParsedEvent::Completed));
        live_from_out
            || self.snapshot.active_run_threads.is_none()
                && self.seen.contains(&format!("run_active:{thread_id}"))
    }

    fn has_pending_request(&self, thread_id: &str) -> bool {
        let suffix = format!(":{thread_id}");
        self.seen
            .iter()
            .any(|key| key.starts_with("req_pending:") && key.ends_with(&suffix))
    }

    fn poll_passive_waits(&mut self, now_ms: i64) {
        let active_waits = &self.snapshot.active_subagent_waits;
        self.seen.retain(|key| {
            key.strip_prefix("passive_wait_claimed_consumed:")
                .is_none_or(|thread_id| {
                    active_waits.get(thread_id).is_some_and(|wait| {
                        !wait.suppresses_all_completions && !wait.claimed_owning_run_ids.is_empty()
                    })
                })
        });
        let mut threads: Vec<String> = Vec::new();
        threads.extend(self.snapshot.active_subagent_waits.keys().cloned());
        threads.extend(self.snapshot.active_background_task_waits.keys().cloned());
        threads.extend(self.snapshot.active_pr_watches.keys().cloned());
        for key in self.seen.iter() {
            if let Some(thread_id) = key.strip_prefix("passive_wait_tracked:") {
                threads.push(thread_id.to_string());
            }
        }
        threads.sort();
        threads.dedup();

        for thread_id in threads {
            if self.has_active_run(&thread_id) || self.has_pending_request(&thread_id) {
                clear_passive_wait_keys(self.seen, &thread_id);
                continue;
            }

            let claimed_consumed = self
                .seen
                .contains(&format!("passive_wait_claimed_consumed:{thread_id}"));
            let passive = (!claimed_consumed)
                .then(|| {
                    self.snapshot
                        .active_subagent_waits
                        .get(&thread_id)
                        .map(|wait| (wait.activity.clone(), wait.started_at_ms))
                })
                .flatten()
                .or_else(|| {
                    self.snapshot
                        .active_background_task_waits
                        .get(&thread_id)
                        .map(|wait| (wait.activity.clone(), wait.started_at_ms))
                })
                .or_else(|| {
                    self.snapshot
                        .active_pr_watches
                        .get(&thread_id)
                        .map(|watch| (watch.activity.clone(), watch.started_at_ms))
                });
            if claimed_consumed && passive.is_none() {
                clear_passive_wait_keys(self.seen, &thread_id);
                continue;
            }

            let active_prefix = format!("passive_wait_active:{thread_id}:");
            let hb_prefix = format!("passive_wait_hb:{thread_id}:");
            let tracked_key = format!("passive_wait_tracked:{thread_id}");

            if let Some((activity, started_at_ms)) = passive {
                let exact_active = format!("{active_prefix}{activity}");
                let already_active = self.seen.contains(&exact_active);
                let last_hb_ms = self.seen.iter().find_map(|key| {
                    key.strip_prefix(&hb_prefix)
                        .and_then(|raw| raw.parse::<i64>().ok())
                });
                let heartbeat_due = !already_active
                    || last_hb_ms
                        .is_none_or(|ts| now_ms.saturating_sub(ts) >= PASSIVE_WAIT_HEARTBEAT_MS)
                    || self.running_state_threads.contains(&thread_id);
                if heartbeat_due {
                    let ctx = resolve_thread_context(
                        self.connection,
                        &thread_id,
                        &mut self.thread_cache,
                        &mut self.project_cache,
                    );
                    emit_thread_context(&thread_id, &ctx, &Value::Null, self.seen, &mut self.out);
                    update_thread_state(self.seen, &active_prefix, &activity);
                    update_thread_state(self.seen, &hb_prefix, &now_ms.to_string());
                    self.seen.insert(tracked_key);
                    self.out.push(StoreEvent {
                        session: thread_id.clone(),
                        event: ParsedEvent::Waiting {
                            activity,
                            started_at_ms,
                        },
                    });
                }
            } else if self.seen.contains(&tracked_key) {
                clear_passive_wait_keys(self.seen, &thread_id);
                let already_updated = self.out.iter().any(|ev| {
                    ev.session == thread_id
                        && matches!(
                            ev.event,
                            ParsedEvent::TaskStarted { .. }
                                | ParsedEvent::Thinking { .. }
                                | ParsedEvent::ToolStarted { .. }
                                | ParsedEvent::TrackedToolStarted { .. }
                                | ParsedEvent::WaitingForInput { .. }
                                | ParsedEvent::Waiting { .. }
                                | ParsedEvent::Completed
                        )
                });
                if !already_updated {
                    self.out.push(StoreEvent {
                        session: thread_id.clone(),
                        event: ParsedEvent::WaitEnded,
                    });
                }
            }
        }
    }
}

fn clear_passive_wait_keys(seen: &mut HashSet<String>, thread_id: &str) {
    let active_prefix = format!("passive_wait_active:{thread_id}:");
    let hb_prefix = format!("passive_wait_hb:{thread_id}:");
    let tracked_key = format!("passive_wait_tracked:{thread_id}");
    seen.retain(|key| {
        !key.starts_with(&active_prefix) && !key.starts_with(&hb_prefix) && key != &tracked_key
    });
}

fn collect_wake_index(batches: &[Vec<EventRow>]) -> WakeIndex {
    let mut index = WakeIndex::new();
    for rows in batches {
        for row in rows {
            if !matches!(row.event_type.as_str(), "run.created" | "run.updated") {
                continue;
            }
            let Some(payload) = row.payload.as_ref() else {
                continue;
            };
            if payload.get("workStartedAt").is_none_or(Value::is_null) {
                continue;
            }
            let Some(thread_id) = resolve_thread_id(row, payload) else {
                continue;
            };
            let run_id = payload
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let chain_key = run_chain_key(payload, run_id);
            index
                .entry((thread_id, chain_key))
                .or_default()
                .push((run_id.to_string(), row.sequence));
        }
    }
    index
}

fn load_active_run_threads(connection: &Connection) -> Option<HashSet<String>> {
    let mut stmt = connection
        .prepare(
            "SELECT DISTINCT thread_id FROM orchestration_v2_projection_runs \
             WHERE status IN ('queued', 'preparing', 'starting', 'running', 'waiting')",
        )
        .ok()?;
    let mut rows = stmt.query([]).ok()?;
    let mut active = HashSet::new();
    while let Ok(Some(row)) = rows.next() {
        if let Some(thread_id) = column_text(row, "thread_id").filter(|s| !s.is_empty()) {
            active.insert(thread_id);
        }
    }
    Some(active)
}

type ActiveRunState = (
    Option<HashSet<String>>,
    HashMap<String, HashSet<String>>,
    HashMap<String, HashSet<String>>,
);

fn load_active_run_state(connection: &Connection) -> ActiveRunState {
    let Ok(mut stmt) = connection.prepare(
        "SELECT * FROM orchestration_v2_projection_runs \
         WHERE status IN ('queued', 'preparing', 'starting', 'running', 'waiting')",
    ) else {
        return (None, HashMap::new(), HashMap::new());
    };
    let Ok(mut rows) = stmt.query([]) else {
        return (None, HashMap::new(), HashMap::new());
    };
    let mut active_threads = HashSet::new();
    let mut active_ids: HashMap<String, HashSet<String>> = HashMap::new();
    let mut active_chains: HashMap<String, HashSet<String>> = HashMap::new();
    while let Ok(Some(row)) = rows.next() {
        let Some(thread_id) = column_text(row, "thread_id").filter(|s| !s.is_empty()) else {
            continue;
        };
        active_threads.insert(thread_id.clone());
        let payload = column_json(row, "payload_json");
        let payload_ref = payload.as_ref().unwrap_or(&Value::Null);
        let run_id = column_text(row, "run_id")
            .filter(|s| !s.is_empty())
            .or_else(|| {
                payload_ref
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default();
        if !run_id.is_empty() {
            active_ids
                .entry(thread_id.clone())
                .or_default()
                .insert(run_id.clone());
        }
        let work_started = parse_timestamp_column(column_text(row, "work_started_at"))
            .or_else(|| payload_ref.get("workStartedAt").and_then(timestamp_ms));
        let started = parse_timestamp_column(column_text(row, "started_at"))
            .or_else(|| payload_ref.get("startedAt").and_then(timestamp_ms));
        if let Some(chain_key) = canonical_chain_key(work_started, started, &run_id) {
            active_chains
                .entry(thread_id)
                .or_default()
                .insert(chain_key);
        }
    }
    (Some(active_threads), active_ids, active_chains)
}

fn load_thread_chain_ordinals(connection: &Connection, thread_id: &str) -> ThreadChainOrdinals {
    let mut out = ThreadChainOrdinals::default();
    let Ok(mut stmt) =
        connection.prepare("SELECT * FROM orchestration_v2_projection_runs WHERE thread_id = ?1")
    else {
        return out;
    };
    let Ok(mut rows) = stmt.query([thread_id]) else {
        return out;
    };
    while let Ok(Some(row)) = rows.next() {
        let payload = column_json(row, "payload_json");
        let payload_ref = payload.as_ref().unwrap_or(&Value::Null);
        let ordinal = column_text(row, "ordinal")
            .and_then(|raw| raw.trim().parse::<i64>().ok())
            .or_else(|| payload_ref.get("ordinal").and_then(Value::as_i64))
            .unwrap_or(0);
        if ordinal <= 0 {
            continue;
        }
        let run_id = column_text(row, "run_id")
            .filter(|s| !s.is_empty())
            .or_else(|| {
                payload_ref
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default();
        if !run_id.is_empty() {
            out.by_run_id.insert(run_id.clone(), ordinal);
        }
        let work_started = parse_timestamp_column(column_text(row, "work_started_at"))
            .or_else(|| payload_ref.get("workStartedAt").and_then(timestamp_ms));
        let started = parse_timestamp_column(column_text(row, "started_at"))
            .or_else(|| payload_ref.get("startedAt").and_then(timestamp_ms));
        if let Some(chain_key) = canonical_chain_key(work_started, started, &run_id) {
            out.max_by_chain
                .entry(chain_key)
                .and_modify(|max| *max = (*max).max(ordinal))
                .or_insert(ordinal);
        }
    }
    out
}

fn is_active_subagent_status(status: &str, completed: bool) -> bool {
    ACTIVE_SUBAGENT_STATUSES.contains(&status) && !completed
}

fn subagent_payload_suppresses_completion(payload: &Value) -> bool {
    let status = payload
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let completed = match payload.get("completedAt") {
        None | Some(Value::Null) => false,
        Some(Value::String(raw)) if raw.trim().is_empty() => false,
        Some(_) => true,
    };
    let delivery_outstanding = payload
        .pointer("/completionDelivery/state")
        .and_then(Value::as_str)
        .map(|raw| raw.trim().to_ascii_lowercase())
        .is_some_and(|state| OUTSTANDING_DELIVERY_STATES.contains(&state.as_str()));
    is_active_subagent_status(&status, completed) || delivery_outstanding
}

fn parse_timestamp_column(raw: Option<String>) -> Option<i64> {
    let raw = raw?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    parse_timestamp_str(trimmed).or_else(|| {
        trimmed.parse::<i64>().ok().map(|number| {
            if number.abs() < 10_000_000_000 {
                number.saturating_mul(1_000)
            } else {
                number
            }
        })
    })
}

fn load_thread_projections(connection: &Connection) -> HashMap<String, ThreadProjectionInfo> {
    let mut out = HashMap::new();
    let Ok(mut stmt) = connection.prepare("SELECT * FROM orchestration_v2_projection_threads")
    else {
        return out;
    };
    let Ok(mut rows) = stmt.query([]) else {
        return out;
    };
    while let Ok(Some(row)) = rows.next() {
        let Some(thread_id) = column_text(row, "thread_id").filter(|s| !s.is_empty()) else {
            continue;
        };
        let payload = column_json(row, "payload_json");
        let payload_ref = payload.as_ref().unwrap_or(&Value::Null);
        let updated_at_ms = parse_timestamp_column(column_text(row, "updated_at"))
            .or_else(|| payload_ref.get("updatedAt").and_then(timestamp_ms));
        let archived = column_text(row, "archived_at")
            .is_some_and(|value| !value.trim().is_empty())
            || payload_ref
                .get("archivedAt")
                .is_some_and(|value| !value.is_null());
        let deleted = column_text(row, "deleted_at").is_some_and(|value| !value.trim().is_empty())
            || payload_ref
                .get("deletedAt")
                .is_some_and(|value| !value.is_null());
        out.insert(
            thread_id.clone(),
            ThreadProjectionInfo {
                updated_at_ms,
                archived,
                deleted,
                is_subagent: is_subagent_thread_id(&thread_id) || is_subagent_lineage(payload_ref),
            },
        );
    }
    out
}

fn load_run_projections(connection: &Connection) -> Vec<RunProjectionInfo> {
    let mut out = Vec::new();
    let Ok(mut stmt) = connection.prepare("SELECT * FROM orchestration_v2_projection_runs") else {
        return out;
    };
    let Ok(mut rows) = stmt.query([]) else {
        return out;
    };
    while let Ok(Some(row)) = rows.next() {
        let payload = column_json(row, "payload_json");
        let payload_ref = payload.as_ref().unwrap_or(&Value::Null);
        let Some(thread_id) = column_text(row, "thread_id")
            .filter(|s| !s.is_empty())
            .or_else(|| {
                payload_ref
                    .get("threadId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
        else {
            continue;
        };
        let run_id = column_text(row, "run_id")
            .filter(|s| !s.is_empty())
            .or_else(|| {
                payload_ref
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default();
        let ordinal = column_text(row, "ordinal")
            .and_then(|raw| raw.trim().parse::<i64>().ok())
            .or_else(|| payload_ref.get("ordinal").and_then(Value::as_i64))
            .unwrap_or(0);
        let status = column_text(row, "status")
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                payload_ref
                    .get("status")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let requested_at_ms = parse_timestamp_column(column_text(row, "requested_at"))
            .or_else(|| payload_ref.get("requestedAt").and_then(timestamp_ms));
        let started_at_ms = parse_timestamp_column(column_text(row, "started_at"))
            .or_else(|| payload_ref.get("startedAt").and_then(timestamp_ms));
        let work_started_at_ms = parse_timestamp_column(column_text(row, "work_started_at"))
            .or_else(|| payload_ref.get("workStartedAt").and_then(timestamp_ms));
        out.push(RunProjectionInfo {
            run_id,
            thread_id,
            ordinal,
            status,
            requested_at_ms,
            started_at_ms,
            work_started_at_ms,
        });
    }
    out
}

fn canonical_chain_key(
    work_started_at_ms: Option<i64>,
    started_at_ms: Option<i64>,
    run_id: &str,
) -> Option<String> {
    if let Some(ms) = work_started_at_ms.or(started_at_ms) {
        return Some(format!("ts:{ms}"));
    }
    (!run_id.is_empty()).then(|| format!("run:{run_id}"))
}

fn run_chain_key(payload: &Value, run_id: &str) -> String {
    let work_started = payload.get("workStartedAt").and_then(timestamp_ms);
    let started = payload.get("startedAt").and_then(timestamp_ms);
    if let Some(key) = canonical_chain_key(work_started, started, "") {
        return key;
    }
    for field in ["workStartedAt", "startedAt"] {
        if let Some(raw) = payload
            .get(field)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|raw| !raw.is_empty())
        {
            return format!("ts_raw:{raw}");
        }
    }
    format!("run:{run_id}")
}

fn run_projection_chain_key(run: &RunProjectionInfo) -> Option<String> {
    canonical_chain_key(run.work_started_at_ms, run.started_at_ms, &run.run_id)
}

struct ActiveCandidateRow {
    subagent_id: String,
    thread_id: String,
    child_thread_id: String,
    run_id: String,
    started_at_ms: Option<i64>,
    updated_at_ms: Option<i64>,
    running_active: bool,
    delivery_pending: bool,
    delivery_claimed: bool,
}

struct WaitCandidates {
    candidates: Vec<ActiveCandidateRow>,
    child_parent: HashMap<String, String>,
}

fn load_wait_candidates(connection: &Connection) -> Option<WaitCandidates> {
    let mut stmt = connection
        .prepare("SELECT * FROM orchestration_v2_projection_subagents")
        .ok()?;
    let mut rows = stmt.query([]).ok()?;
    let mut candidates: Vec<ActiveCandidateRow> = Vec::new();
    let mut child_parent: HashMap<String, String> = HashMap::new();
    let mut row_index = 0usize;
    while let Ok(Some(row)) = rows.next() {
        let col_thread_id = column_text(row, "thread_id").unwrap_or_default();
        let col_child_id = column_text(row, "child_thread_id").unwrap_or_default();
        if !col_child_id.is_empty() && !col_thread_id.is_empty() {
            child_parent
                .entry(col_child_id.clone())
                .or_insert_with(|| col_thread_id.clone());
        }

        let col_status = column_text(row, "status")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let col_completed = parse_timestamp_column(column_text(row, "completed_at"));
        let col_delivery = column_text(row, "completion_delivery_state")
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().to_ascii_lowercase());

        let raw_payload = if col_status.is_empty()
            || col_delivery.is_none()
            || is_active_subagent_status(&col_status, col_completed.is_some())
            || col_delivery
                .as_deref()
                .is_some_and(|s| OUTSTANDING_DELIVERY_STATES.contains(&s))
        {
            column_text(row, "payload_json")
        } else {
            None
        };
        let needs_payload_parse = raw_payload.as_deref().is_some_and(|raw| {
            col_status.is_empty()
                || (col_delivery.is_none() && raw.contains("completionDelivery"))
                || is_active_subagent_status(&col_status, col_completed.is_some())
                || col_delivery
                    .as_deref()
                    .is_some_and(|s| OUTSTANDING_DELIVERY_STATES.contains(&s))
        });
        let payload = if needs_payload_parse {
            raw_payload
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        } else {
            None
        };
        let payload_ref = payload.as_ref().unwrap_or(&Value::Null);

        let status = if !col_status.is_empty() {
            col_status
        } else {
            payload_ref
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        };
        let completed_at_ms =
            col_completed.or_else(|| payload_ref.get("completedAt").and_then(timestamp_ms));
        let delivery_state = col_delivery.or_else(|| {
            payload_ref
                .pointer("/completionDelivery/state")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
        });

        let running_active = is_active_subagent_status(&status, completed_at_ms.is_some());
        let delivery_pending = delivery_state.as_deref() == Some("pending");
        let delivery_claimed = delivery_state.as_deref() == Some("claimed");
        if !running_active && !delivery_pending && !delivery_claimed {
            row_index += 1;
            continue;
        }

        let subagent_id = column_text(row, "subagent_id")
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                payload_ref
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| format!("row:{row_index}"));
        let thread_id = if !col_thread_id.is_empty() {
            col_thread_id
        } else {
            payload_ref
                .get("threadId")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_default()
        };
        let child_thread_id = if !col_child_id.is_empty() {
            col_child_id
        } else {
            payload_ref
                .get("childThreadId")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_default()
        };
        if !child_thread_id.is_empty() && !thread_id.is_empty() {
            child_parent
                .entry(child_thread_id.clone())
                .or_insert_with(|| thread_id.clone());
        }
        let run_id = column_text(row, "run_id")
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                payload_ref
                    .get("runId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default();
        let started_at_ms = parse_timestamp_column(column_text(row, "started_at"))
            .or_else(|| payload_ref.get("startedAt").and_then(timestamp_ms));
        let updated_at_ms = parse_timestamp_column(column_text(row, "updated_at"))
            .or_else(|| payload_ref.get("updatedAt").and_then(timestamp_ms));

        candidates.push(ActiveCandidateRow {
            subagent_id,
            thread_id,
            child_thread_id,
            run_id,
            started_at_ms,
            updated_at_ms,
            running_active,
            delivery_pending,
            delivery_claimed,
        });
        row_index += 1;
    }

    (!candidates.is_empty()).then_some(WaitCandidates {
        candidates,
        child_parent,
    })
}

#[cfg(test)]
fn load_active_subagent_waits(
    connection: &Connection,
    subagent_threads: &HashSet<String>,
    now_ms: i64,
) -> HashMap<String, ActiveSubagentWait> {
    let Some(candidates) = load_wait_candidates(connection) else {
        return HashMap::new();
    };
    let runs = load_run_projections(connection);
    resolve_active_subagent_waits(connection, subagent_threads, now_ms, candidates, &runs)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BackgroundTaskSource {
    ProviderThread,
    TurnItem,
}

struct BackgroundTaskCandidate {
    thread_id: String,
    task_id: String,
    kind: String,
    run_id: Option<String>,
    last_run_ordinal: Option<i64>,
    updated_at_ms: Option<i64>,
    source: BackgroundTaskSource,
}

fn load_background_task_candidates(
    connection: &Connection,
) -> Option<Vec<BackgroundTaskCandidate>> {
    let mut candidates = Vec::new();

    // Matches `orchestration_v2_projection_provider_threads_pending_tasks_idx`.
    if let Ok(mut stmt) = connection.prepare(
        "SELECT * FROM orchestration_v2_projection_provider_threads \
         WHERE CASE WHEN json_valid(payload_json) \
           THEN json_array_length(payload_json, '$.pendingBackgroundTasks') > 0 \
           ELSE 0 END",
    ) && let Ok(mut rows) = stmt.query([])
    {
        let mut row_idx = 0usize;
        while let Ok(Some(row)) = rows.next() {
            let Some(payload) = column_json(row, "payload_json") else {
                row_idx += 1;
                continue;
            };
            let owner_node = column_text(row, "owner_node_id")
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    payload
                        .get("ownerNodeId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_string)
                });
            if owner_node.is_some() {
                row_idx += 1;
                continue;
            }
            let Some(thread_id) = column_text(row, "thread_id")
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    payload
                        .get("appThreadId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_string)
                })
            else {
                row_idx += 1;
                continue;
            };
            let provider_thread_id = column_text(row, "provider_thread_id")
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    payload
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_else(|| format!("pt:{row_idx}"));
            let updated_at_ms = parse_timestamp_column(column_text(row, "updated_at"))
                .or_else(|| payload.get("updatedAt").and_then(timestamp_ms));
            let last_run_ordinal = column_text(row, "last_run_ordinal")
                .and_then(|s| s.trim().parse::<i64>().ok())
                .or_else(|| payload.get("lastRunOrdinal").and_then(Value::as_i64));
            if let Some(tasks) = payload
                .get("pendingBackgroundTasks")
                .and_then(Value::as_array)
            {
                for (task_idx, task) in tasks.iter().enumerate() {
                    if task.get("awaited").and_then(Value::as_bool) == Some(false) {
                        continue;
                    }
                    let task_id = task
                        .get("taskId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("{provider_thread_id}:{task_idx}"));
                    let kind = task
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("command")
                        .trim()
                        .to_ascii_lowercase();
                    let run_id = task
                        .get("runId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_string);
                    candidates.push(BackgroundTaskCandidate {
                        thread_id: thread_id.clone(),
                        task_id,
                        kind,
                        run_id,
                        last_run_ordinal,
                        updated_at_ms,
                        source: BackgroundTaskSource::ProviderThread,
                    });
                }
            }
            row_idx += 1;
        }
    }

    // Matches `orchestration_v2_projection_turn_items_recovery_idx` so Codex background
    // commands (`completionWake: "always"`) that outlive a turn keep the thread waiting.
    if let Ok(mut stmt) = connection.prepare(
        "SELECT * FROM orchestration_v2_projection_turn_items \
         WHERE type IN ('command_execution', 'dynamic_tool', 'subagent') \
           AND status IN ('pending', 'running', 'waiting')",
    ) && let Ok(mut rows) = stmt.query([])
    {
        let mut row_idx = 0usize;
        while let Ok(Some(row)) = rows.next() {
            let item_type = column_text(row, "type")
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            if item_type != "command_execution" {
                row_idx += 1;
                continue;
            }
            let Some(payload) = column_json(row, "payload_json") else {
                row_idx += 1;
                continue;
            };
            let wakes_always = payload
                .get("completionWake")
                .and_then(Value::as_str)
                .is_some_and(|w| w.eq_ignore_ascii_case("always"));
            if !wakes_always {
                row_idx += 1;
                continue;
            }
            let Some(thread_id) = column_text(row, "thread_id")
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    payload
                        .get("threadId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_string)
                })
            else {
                row_idx += 1;
                continue;
            };
            let task_id = payload
                .pointer("/nativeItemRef/nativeId")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .or_else(|| column_text(row, "turn_item_id").filter(|s| !s.trim().is_empty()))
                .or_else(|| {
                    payload
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| format!("turn_item:{row_idx}"));
            let run_id = column_text(row, "run_id")
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    payload
                        .get("runId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_string)
                });
            let updated_at_ms = parse_timestamp_column(column_text(row, "updated_at"))
                .or_else(|| payload.get("updatedAt").and_then(timestamp_ms))
                .or_else(|| payload.get("startedAt").and_then(timestamp_ms));
            candidates.push(BackgroundTaskCandidate {
                thread_id,
                task_id,
                kind: "command".to_string(),
                run_id,
                last_run_ordinal: None,
                updated_at_ms,
                source: BackgroundTaskSource::TurnItem,
            });
            row_idx += 1;
        }
    }

    (!candidates.is_empty()).then_some(candidates)
}

fn background_task_kind_label(kind: &str) -> &'static str {
    match kind {
        "timer" | "cron" | "schedule" => "Waiting on timer",
        "subagent" => "Waiting on subagent",
        "workflow" => "Waiting on workflow",
        _ => "Waiting on background task",
    }
}

fn format_background_task_wait_activity(tasks: &HashMap<String, &'static str>) -> String {
    let count = tasks.len();
    let mut labels = tasks.values().copied();
    let Some(first) = labels.next() else {
        return "Waiting on background task".to_string();
    };
    if count <= 1 {
        return first.to_string();
    }
    if !labels.all(|label| label == first) {
        return format!("Waiting on {count} background tasks");
    }
    match first {
        "Waiting on timer" => format!("Waiting on {count} timers"),
        "Waiting on subagent" => format!("Waiting on {count} subagents"),
        "Waiting on workflow" => format!("Waiting on {count} workflows"),
        _ => format!("Waiting on {count} background tasks"),
    }
}

fn resolve_active_background_task_waits(
    connection: &Connection,
    subagent_threads: &HashSet<String>,
    now_ms: i64,
    candidates: Vec<BackgroundTaskCandidate>,
    run_rows: &[RunProjectionInfo],
) -> HashMap<String, ActiveBackgroundTaskWait> {
    let thread_info = load_thread_projections(connection);
    let mut runs_by_id: HashMap<&str, &RunProjectionInfo> = HashMap::new();
    let mut runs_by_thread: HashMap<&str, Vec<&RunProjectionInfo>> = HashMap::new();
    for run in run_rows {
        if !run.run_id.is_empty() {
            runs_by_id.insert(run.run_id.as_str(), run);
        }
        runs_by_thread
            .entry(run.thread_id.as_str())
            .or_default()
            .push(run);
    }

    struct ThreadAcc {
        tasks: HashMap<String, &'static str>,
        owning_run_ids: HashSet<String>,
        earliest_updated_ms: Option<i64>,
    }

    let mut per_thread: HashMap<String, ThreadAcc> = HashMap::new();
    for cand in candidates {
        if is_subagent_thread_id(&cand.thread_id) || subagent_threads.contains(&cand.thread_id) {
            continue;
        }
        let info = thread_info.get(&cand.thread_id);
        if info.is_some_and(|t| t.is_subagent || t.archived || t.deleted) {
            continue;
        }

        let resolved_run: Option<&RunProjectionInfo> = cand
            .run_id
            .as_deref()
            .and_then(|id| runs_by_id.get(id).copied())
            .or_else(|| {
                let ord = cand.last_run_ordinal?;
                runs_by_thread
                    .get(cand.thread_id.as_str())?
                    .iter()
                    .copied()
                    .find(|run| run.ordinal == ord)
            });

        // Ignore orphaned command turn-items whose owning run failed/cancelled/interrupted.
        if cand.source == BackgroundTaskSource::TurnItem
            && let Some(run) = resolved_run
            && !ACTIVE_RUN_STATUSES.contains(&run.status.as_str())
            && run.status != "completed"
        {
            continue;
        }

        let owning_run_ts = resolved_run.and_then(|run| {
            run.started_at_ms
                .or(run.requested_at_ms)
                .or(run.work_started_at_ms)
        });
        let freshness_ms = cand
            .updated_at_ms
            .or(owning_run_ts)
            .or_else(|| info.and_then(|t| t.updated_at_ms));
        if freshness_ms.is_some_and(|ts| now_ms.saturating_sub(ts) > BACKGROUND_TASK_WAIT_STALE_MS)
        {
            continue;
        }

        let entry = per_thread
            .entry(cand.thread_id.clone())
            .or_insert_with(|| ThreadAcc {
                tasks: HashMap::new(),
                owning_run_ids: HashSet::new(),
                earliest_updated_ms: None,
            });
        let label = background_task_kind_label(&cand.kind);
        entry
            .tasks
            .entry(cand.task_id)
            .and_modify(|existing| {
                if cand.source == BackgroundTaskSource::ProviderThread {
                    *existing = label;
                }
            })
            .or_insert(label);
        if let Some(run) = resolved_run
            && !run.run_id.is_empty()
        {
            entry.owning_run_ids.insert(run.run_id.clone());
        } else if let Some(run_id) = cand.run_id {
            entry.owning_run_ids.insert(run_id);
        }
        if let Some(ts) = cand.updated_at_ms {
            entry.earliest_updated_ms = Some(
                entry
                    .earliest_updated_ms
                    .map_or(ts, |current| current.min(ts)),
            );
        }
    }

    let mut out = HashMap::new();
    for (thread_id, acc) in per_thread {
        if acc.tasks.is_empty() {
            continue;
        }
        let activity = format_background_task_wait_activity(&acc.tasks);
        let started_at_ms = resolve_subagent_wait_started_at(
            &thread_id,
            &acc.owning_run_ids,
            &runs_by_id,
            &runs_by_thread,
            acc.earliest_updated_ms,
        );
        let mut active_chain_keys = HashSet::new();
        for run_id in &acc.owning_run_ids {
            if let Some(run) = runs_by_id.get(run_id.as_str()) {
                if let Some(key) = run_projection_chain_key(run) {
                    active_chain_keys.insert(key);
                }
            } else {
                active_chain_keys.insert(format!("run:{run_id}"));
            }
        }
        if active_chain_keys.is_empty()
            && let Some(key) = latest_run_timestamp(runs_by_thread.get(thread_id.as_str()), |run| {
                run.work_started_at_ms.or(run.started_at_ms)
            })
        {
            active_chain_keys.insert(format!("ts:{key}"));
        }
        out.insert(
            thread_id,
            ActiveBackgroundTaskWait {
                activity,
                started_at_ms,
                active_chain_keys,
            },
        );
    }
    out
}

fn resolve_active_subagent_waits(
    connection: &Connection,
    subagent_threads: &HashSet<String>,
    now_ms: i64,
    WaitCandidates {
        candidates,
        child_parent,
    }: WaitCandidates,
    run_rows: &[RunProjectionInfo],
) -> HashMap<String, ActiveSubagentWait> {
    let thread_info = load_thread_projections(connection);
    let mut runs_by_id: HashMap<&str, &RunProjectionInfo> = HashMap::new();
    let mut runs_by_thread: HashMap<&str, Vec<&RunProjectionInfo>> = HashMap::new();
    let mut active_child_run_requested_at: HashMap<&str, i64> = HashMap::new();
    for run in run_rows {
        if !run.run_id.is_empty() {
            runs_by_id.insert(run.run_id.as_str(), run);
        }
        runs_by_thread
            .entry(run.thread_id.as_str())
            .or_default()
            .push(run);
        if ACTIVE_RUN_STATUSES.contains(&run.status.as_str())
            && let Some(requested) = run.requested_at_ms
        {
            active_child_run_requested_at
                .entry(run.thread_id.as_str())
                .and_modify(|current| *current = (*current).max(requested))
                .or_insert(requested);
        }
    }

    struct ParentAccumulator {
        subagent_ids: HashSet<String>,
        owning_run_ids: HashSet<String>,
        claimed_owning_run_ids: HashSet<String>,
        suppresses_all_completions: bool,
        earliest_child_started_ms: Option<i64>,
    }

    let mut parents: HashMap<String, ParentAccumulator> = HashMap::new();
    for row in candidates {
        let child_thread_updated = thread_info
            .get(&row.child_thread_id)
            .and_then(|info| info.updated_at_ms);
        let child_run_requested = active_child_run_requested_at
            .get(row.child_thread_id.as_str())
            .copied();
        let latest_activity_ms = [
            child_thread_updated,
            row.updated_at_ms,
            row.started_at_ms,
            child_run_requested,
        ]
        .into_iter()
        .flatten()
        .max();
        if latest_activity_ms.is_some_and(|ts| now_ms.saturating_sub(ts) > SUBAGENT_WAIT_STALE_MS) {
            continue;
        }

        let mut parent = if !row.thread_id.is_empty() {
            row.thread_id.clone()
        } else {
            child_parent
                .get(&row.child_thread_id)
                .cloned()
                .unwrap_or_default()
        };
        if parent.is_empty() {
            continue;
        }
        let mut visited = HashSet::new();
        while visited.insert(parent.clone()) {
            match child_parent.get(&parent) {
                Some(next) if !next.is_empty() && next != &parent => parent = next.clone(),
                _ => break,
            }
        }
        if is_subagent_thread_id(&parent) || subagent_threads.contains(&parent) {
            continue;
        }
        if let Some(info) = thread_info.get(&parent)
            && (info.is_subagent || info.archived || info.deleted)
        {
            continue;
        }

        let entry = parents.entry(parent).or_insert_with(|| ParentAccumulator {
            subagent_ids: HashSet::new(),
            owning_run_ids: HashSet::new(),
            claimed_owning_run_ids: HashSet::new(),
            suppresses_all_completions: false,
            earliest_child_started_ms: None,
        });
        entry.subagent_ids.insert(row.subagent_id);
        if row.running_active || row.delivery_pending {
            entry.suppresses_all_completions = true;
        }
        if !row.run_id.is_empty() {
            if row.delivery_claimed {
                entry.claimed_owning_run_ids.insert(row.run_id.clone());
            }
            entry.owning_run_ids.insert(row.run_id);
        }
        if let Some(started) = row.started_at_ms {
            entry.earliest_child_started_ms = Some(
                entry
                    .earliest_child_started_ms
                    .map_or(started, |current| current.min(started)),
            );
        }
    }

    let mut out = HashMap::new();
    for (parent, acc) in parents {
        let count = acc.subagent_ids.len();
        if count == 0 {
            continue;
        }
        let activity = if count <= 1 {
            "Waiting on subagent".to_string()
        } else {
            format!("Waiting on {count} subagents")
        };
        let started_at_ms = resolve_subagent_wait_started_at(
            &parent,
            &acc.owning_run_ids,
            &runs_by_id,
            &runs_by_thread,
            acc.earliest_child_started_ms,
        );
        let mut active_chain_keys = HashSet::new();
        for run_id in &acc.owning_run_ids {
            if let Some(run) = runs_by_id.get(run_id.as_str()) {
                if let Some(key) = run_projection_chain_key(run) {
                    active_chain_keys.insert(key);
                }
            } else {
                active_chain_keys.insert(format!("run:{run_id}"));
            }
        }
        out.insert(
            parent,
            ActiveSubagentWait {
                activity,
                started_at_ms,
                suppresses_all_completions: acc.suppresses_all_completions,
                claimed_owning_run_ids: acc.claimed_owning_run_ids,
                active_chain_keys,
            },
        );
    }
    out
}

fn resolve_subagent_wait_started_at(
    parent: &str,
    owning_run_ids: &HashSet<String>,
    runs_by_id: &HashMap<&str, &RunProjectionInfo>,
    runs_by_thread: &HashMap<&str, Vec<&RunProjectionInfo>>,
    earliest_child_started_ms: Option<i64>,
) -> Option<i64> {
    let mut owning_work_started: Option<i64> = None;
    let mut owning_started: Option<i64> = None;
    for run_id in owning_run_ids {
        let Some(run) = runs_by_id.get(run_id.as_str()) else {
            continue;
        };
        if let Some(ts) = run.work_started_at_ms {
            owning_work_started = Some(owning_work_started.map_or(ts, |current| current.min(ts)));
        }
        if let Some(ts) = run.started_at_ms {
            owning_started = Some(owning_started.map_or(ts, |current| current.min(ts)));
        }
    }
    if let Some(ts) = owning_work_started {
        return Some(ts);
    }
    if let Some(ts) = owning_started {
        return Some(ts);
    }
    if let Some(ts) = latest_run_timestamp(runs_by_thread.get(parent), |run| {
        run.work_started_at_ms.or(run.started_at_ms)
    }) {
        return Some(ts);
    }
    earliest_child_started_ms
}

fn latest_run_timestamp(
    runs: Option<&Vec<&RunProjectionInfo>>,
    pick: impl Fn(&RunProjectionInfo) -> Option<i64>,
) -> Option<i64> {
    runs?
        .iter()
        .filter_map(|run| {
            pick(run).map(|ts| (run.ordinal, run.requested_at_ms.unwrap_or(i64::MIN), ts))
        })
        .max_by_key(|(ordinal, requested, _)| (*ordinal, *requested))
        .map(|(_, _, ts)| ts)
}

fn load_active_pr_watches(
    connection: &Connection,
    subagent_threads: &HashSet<String>,
    now_ms: i64,
) -> HashMap<String, ActivePrWatch> {
    let queries = [
        "SELECT thread_id, updated_at, payload_json \
         FROM orchestration_v2_projection_threads \
         WHERE archived_at IS NULL AND deleted_at IS NULL",
        "SELECT thread_id, payload_json FROM orchestration_v2_projection_threads",
    ];
    let mut raw_rows: Vec<(String, Option<String>, String)> = Vec::new();
    for query in queries {
        let Ok(mut stmt) = connection.prepare(query) else {
            continue;
        };
        let Ok(mut rows) = stmt.query([]) else {
            continue;
        };
        while let Ok(Some(row)) = rows.next() {
            let Some(thread_id) = column_text(row, "thread_id").filter(|s| !s.is_empty()) else {
                continue;
            };
            let Some(payload_json) = column_text(row, "payload_json") else {
                continue;
            };
            if !payload_json.contains("\"watch\"") {
                continue;
            }
            let updated_at = column_text(row, "updated_at");
            raw_rows.push((thread_id, updated_at, payload_json));
        }
        break;
    }

    let mut out = HashMap::new();
    for (thread_id, updated_at, payload_json) in raw_rows {
        if is_subagent_thread_id(&thread_id) || subagent_threads.contains(&thread_id) {
            continue;
        }
        let Ok(payload) = serde_json::from_str::<Value>(&payload_json) else {
            continue;
        };
        if is_subagent_lineage(&payload)
            || payload.get("archivedAt").is_some_and(|v| !v.is_null())
            || payload.get("deletedAt").is_some_and(|v| !v.is_null())
        {
            continue;
        }
        if let Some(watch) = extract_active_pr_watch(&payload, updated_at.as_deref(), now_ms) {
            out.insert(thread_id, watch);
        }
    }
    out
}

fn extract_active_pr_watch(
    thread_payload: &Value,
    updated_at: Option<&str>,
    now_ms: i64,
) -> Option<ActivePrWatch> {
    let mut candidates: Vec<&Value> = Vec::new();
    if let Some(prs) = thread_payload.get("pullRequests").and_then(Value::as_array) {
        candidates.extend(prs.iter());
    }
    if let Some(linked) = thread_payload
        .get("linkedPullRequest")
        .filter(|v| v.is_object())
    {
        let linked_num = linked.get("number").and_then(Value::as_u64);
        let duplicate = linked_num.is_some_and(|num| {
            candidates
                .iter()
                .any(|pr| pr.get("number").and_then(Value::as_u64) == Some(num))
        });
        if !duplicate {
            candidates.push(linked);
        }
    }

    let mut numbers: Vec<u64> = Vec::new();
    let mut watched_count: usize = 0;
    let mut earliest_start_ms: Option<i64> = None;
    let mut latest_activity_ms: Option<i64> = None;

    for pr in candidates {
        let Some(watch) = pr.get("watch").filter(|v| v.is_object()) else {
            continue;
        };
        let snapshot = pr.get("snapshot").filter(|v| v.is_object());
        if let Some(state) = snapshot
            .and_then(|s| s.get("state"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            && !state.eq_ignore_ascii_case("open")
        {
            continue;
        }

        watched_count += 1;
        if let Some(num) = pr.get("number").and_then(Value::as_u64) {
            numbers.push(num);
        }
        let started_ms = watch.get("startedAt").and_then(timestamp_ms);
        if let Some(ts) = started_ms {
            earliest_start_ms = Some(earliest_start_ms.map_or(ts, |cur| cur.min(ts)));
            latest_activity_ms = Some(latest_activity_ms.map_or(ts, |cur| cur.max(ts)));
        }
        for ts in [
            snapshot
                .and_then(|s| s.get("syncedAt"))
                .and_then(timestamp_ms),
            snapshot
                .and_then(|s| s.get("updatedAt"))
                .and_then(timestamp_ms),
        ]
        .into_iter()
        .flatten()
        {
            latest_activity_ms = Some(latest_activity_ms.map_or(ts, |cur| cur.max(ts)));
        }
    }

    if watched_count == 0 {
        return None;
    }

    let freshness_ms = latest_activity_ms
        .or_else(|| updated_at.and_then(parse_timestamp_str))
        .or_else(|| thread_payload.get("updatedAt").and_then(timestamp_ms));
    if freshness_ms.is_some_and(|ts| now_ms.saturating_sub(ts) > PR_WATCH_STALE_MS) {
        return None;
    }

    numbers.sort_unstable();
    numbers.dedup();
    let activity = if watched_count > 1 || numbers.len() > 1 {
        format!("Watching {} PRs", watched_count.max(numbers.len()))
    } else if let Some(&num) = numbers.first() {
        format!("Watching PR #{num}")
    } else {
        "Watching pull request".to_string()
    };

    Some(ActivePrWatch {
        activity,
        started_at_ms: earliest_start_ms.or(freshness_ms),
    })
}

fn parse_cursor(seen: &HashSet<String>) -> Option<(&'static str, i64)> {
    seen.iter().find_map(|entry| {
        let rest = entry.strip_prefix("cursor:")?;
        let (table_raw, seq_raw) = rest.rsplit_once(':')?;
        let table = EVENT_TABLES.iter().copied().find(|&t| t == table_raw)?;
        let seq = seq_raw.parse::<i64>().ok()?;
        Some((table, seq))
    })
}

fn store_cursor(seen: &mut HashSet<String>, table: &str, sequence: i64) {
    let exact = format!("cursor:{table}:{sequence}");
    if !seen.contains(&exact) {
        seen.retain(|entry| !entry.starts_with("cursor:"));
        seen.insert(exact);
    }
}

fn max_sequence(connection: &Connection, table: &str) -> Option<i64> {
    let query = format!("SELECT COALESCE(MAX(sequence), -1) FROM {table}");
    let mut stmt = connection.prepare(&query).ok()?;
    stmt.query_row([], |row| row.get::<_, i64>(0)).ok()
}

fn read_bootstrap_rows(connection: &Connection) -> Option<(&'static str, Vec<EventRow>)> {
    let mut first_empty: Option<&'static str> = None;
    for &table in EVENT_TABLES {
        let query = format!("SELECT * FROM {table} ORDER BY sequence DESC LIMIT ?");
        let Ok(mut stmt) = connection.prepare(&query) else {
            continue;
        };
        let Ok(rows) = stmt.query(rusqlite::params![ROW_LIMIT]) else {
            continue;
        };
        let parsed = collect_event_rows(rows);
        if !parsed.is_empty() {
            return Some((table, parsed));
        }
        first_empty.get_or_insert(table);
    }
    first_empty.map(|table| (table, Vec::new()))
}

fn read_event_batch(connection: &Connection, table: &str, after_seq: i64) -> Option<Vec<EventRow>> {
    let query = format!("SELECT * FROM {table} WHERE sequence > ? ORDER BY sequence ASC LIMIT ?");
    let mut stmt = connection.prepare(&query).ok()?;
    let rows = stmt.query(rusqlite::params![after_seq, ROW_LIMIT]).ok()?;
    Some(collect_event_rows(rows))
}

fn collect_event_rows(mut rows: rusqlite::Rows<'_>) -> Vec<EventRow> {
    let mut out = Vec::new();
    while let Ok(Some(row)) = rows.next() {
        let Some(event_type) = column_text(row, "event_type") else {
            continue;
        };
        let sequence = column_text(row, "sequence")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        let event_id = column_text(row, "event_id");
        let stream_id = column_text(row, "thread_id").or_else(|| column_text(row, "stream_id"));
        let aggregate_kind = column_text(row, "aggregate_kind");
        let occurred_at = column_text(row, "occurred_at");
        let payload = column_json(row, "payload_json");
        out.push(EventRow {
            sequence,
            event_id,
            stream_id,
            aggregate_kind,
            event_type,
            occurred_at,
            payload,
        });
    }
    out
}

fn resolve_run_id<'a>(event_type: &str, payload: &'a Value) -> Option<&'a str> {
    if matches!(event_type, "run.created" | "run.updated") {
        payload
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    } else {
        payload
            .get("runId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    }
}

fn lookup_projected_plan(
    connection: &Connection,
    thread_id: &str,
    run_id: &str,
) -> Option<Vec<StepItem>> {
    let mut stmt = connection
        .prepare(
            "SELECT payload_json FROM orchestration_v2_projection_plans \
             WHERE thread_id = ?1 AND run_id = ?2 ORDER BY rowid DESC LIMIT 1",
        )
        .ok()?;
    let payload = stmt
        .query_row(rusqlite::params![thread_id, run_id], |row| {
            Ok(column_json(row, "payload_json"))
        })
        .ok()
        .flatten()?;
    payload.get("steps").and_then(parse_steps_array)
}

fn resolve_thread_id(row: &EventRow, payload: &Value) -> Option<String> {
    payload
        .get("threadId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| row.stream_id.clone().filter(|s| !s.is_empty()))
}

fn resolve_thread_context(
    connection: &Connection,
    thread_id: &str,
    thread_cache: &mut HashMap<String, ThreadContext>,
    project_cache: &mut HashMap<String, Option<String>>,
) -> ThreadContext {
    if let Some(cached) = thread_cache.get(thread_id) {
        return cached.clone();
    }

    let mut ctx = ThreadContext::default();
    let mut project_id: Option<String> = None;

    for query in [
        "SELECT project_id, payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ? LIMIT 1",
        "SELECT project_id, worktree_path, model_selection_json FROM projection_threads WHERE thread_id = ? LIMIT 1",
    ] {
        let Ok(mut stmt) = connection.prepare(query) else {
            continue;
        };
        let Ok(mut rows) = stmt.query(rusqlite::params![thread_id]) else {
            continue;
        };
        if let Ok(Some(row)) = rows.next() {
            project_id = column_text(row, "project_id");
            if let Some(worktree) =
                column_text(row, "worktree_path").filter(|s| !s.trim().is_empty())
            {
                ctx.cwd = Some(worktree);
            }
            if let Some(payload) = column_json(row, "payload_json") {
                if is_subagent_lineage(&payload) {
                    ctx.is_subagent = true;
                }
                if ctx.cwd.is_none()
                    && let Some(wt) = payload
                        .get("worktreePath")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                {
                    ctx.cwd = Some(wt.to_string());
                }
                if let Some(sel) = payload.get("modelSelection") {
                    ctx.model = extract_model_label(sel);
                }
            } else if let Some(sel) = column_json(row, "model_selection_json") {
                ctx.model = extract_model_label(&sel);
            }
            break;
        }
    }

    if ctx.cwd.is_none()
        && let Some(pid) = project_id
    {
        ctx.cwd = resolve_project_workspace(connection, &pid, project_cache);
    }

    thread_cache.insert(thread_id.to_string(), ctx.clone());
    ctx
}

fn resolve_project_workspace(
    connection: &Connection,
    project_id: &str,
    project_cache: &mut HashMap<String, Option<String>>,
) -> Option<String> {
    if let Some(cached) = project_cache.get(project_id) {
        return cached.clone();
    }
    let workspace = connection
        .prepare("SELECT workspace_root FROM projection_projects WHERE project_id = ? LIMIT 1")
        .ok()
        .and_then(|mut stmt| {
            stmt.query_row(rusqlite::params![project_id], |row| {
                Ok(column_text(row, "workspace_root"))
            })
            .ok()
            .flatten()
        })
        .filter(|s| !s.trim().is_empty());
    project_cache.insert(project_id.to_string(), workspace.clone());
    workspace
}

fn update_thread_state(seen: &mut HashSet<String>, prefix: &str, value: &str) -> bool {
    let exact = format!("{prefix}{value}");
    if seen.contains(&exact) {
        return false;
    }
    seen.retain(|entry| !entry.starts_with(prefix));
    seen.insert(exact);
    true
}

fn emit_thread_context(
    thread_id: &str,
    ctx: &ThreadContext,
    payload: &Value,
    seen: &mut HashSet<String>,
    out: &mut Vec<StoreEvent>,
) {
    let cwd = payload
        .get("worktreePath")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .or_else(|| ctx.cwd.clone());

    if let Some(cwd) = cwd
        && let Some(project) = project_name(&cwd)
        && update_thread_state(seen, &format!("meta:{thread_id}:"), &project)
    {
        out.push(StoreEvent {
            session: thread_id.to_string(),
            event: ParsedEvent::SessionMetadata { project, cwd },
        });
    }

    let model = payload
        .get("modelSelection")
        .and_then(extract_model_label)
        .or_else(|| ctx.model.clone());
    if let Some(agent) = model
        && update_thread_state(seen, &format!("agent:{thread_id}:"), &agent)
    {
        out.push(StoreEvent {
            session: thread_id.to_string(),
            event: ParsedEvent::AgentDetected { agent },
        });
    }
}

fn translate_event(
    event_type: &str,
    payload: &Value,
    occurred_ms: Option<i64>,
    now_ms: i64,
    seen: &mut HashSet<String>,
) -> Vec<ParsedEvent> {
    match event_type {
        "run.created" | "run.updated" => {
            let status = payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let run_id = payload.get("id").and_then(Value::as_str).unwrap_or("");
            if matches!(status.as_str(), "preparing" | "starting" | "running") {
                if !run_id.is_empty() {
                    let was_waiting = seen.remove(&format!("run_waiting:{run_id}"));
                    if !seen.insert(format!("run_started:{run_id}")) {
                        return if was_waiting {
                            vec![ParsedEvent::Thinking { reasoning: None }]
                        } else {
                            Vec::new()
                        };
                    }
                }
                let started_at_ms = run_started_at_ms(payload).or(occurred_ms).unwrap_or(now_ms);
                vec![ParsedEvent::TaskStarted { started_at_ms }]
            } else if status == "waiting" {
                if !run_id.is_empty() {
                    seen.insert(format!("run_waiting:{run_id}"));
                }
                vec![ParsedEvent::WaitingForInput {
                    activity: "Waiting for input".to_string(),
                }]
            } else if TERMINAL_RUN_STATUSES.contains(&status.as_str()) {
                if !run_id.is_empty() {
                    seen.remove(&format!("run_waiting:{run_id}"));
                    if !seen.insert(format!("run_completed:{run_id}")) {
                        return Vec::new();
                    }
                }
                vec![ParsedEvent::Completed]
            } else {
                Vec::new()
            }
        }
        "plan.updated" => payload
            .get("steps")
            .and_then(parse_steps_array)
            .map(|steps| vec![ParsedEvent::StepsUpdated { steps }])
            .unwrap_or_default(),
        "turn-item.updated" => translate_turn_item(payload),
        "provider-turn.updated" => {
            let status = payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            match status.as_str() {
                "running" => vec![ParsedEvent::Thinking { reasoning: None }],
                "completed" | "failed" | "cancelled" | "interrupted" | "errored" => {
                    vec![ParsedEvent::TerminalCandidate]
                }
                _ => Vec::new(),
            }
        }
        "node.updated" => {
            let kind = payload
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let status = payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            if kind == "reasoning" && status == "running" {
                vec![ParsedEvent::Thinking { reasoning: None }]
            } else {
                Vec::new()
            }
        }
        "subagent.updated" => {
            if let Some(child_id) = payload
                .get("childThreadId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                vec![ParsedEvent::SubagentSpawned {
                    conversation_id: child_id.to_string(),
                    agent: String::new(),
                }]
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

fn translate_turn_item(payload: &Value) -> Vec<ParsedEvent> {
    let item_type = payload
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let status = payload
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let call_id = payload
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());

    let is_active = matches!(status.as_str(), "running" | "pending" | "in_progress");
    let is_done = matches!(
        status.as_str(),
        "completed" | "failed" | "cancelled" | "interrupted" | "errored" | "stopped"
    );

    enum ToolKind {
        Command,
        Dynamic,
        Search(&'static str),
        FileChange,
    }

    let tool = match item_type.as_str() {
        "reasoning" | "assistant_message" if is_active => {
            return vec![ParsedEvent::Thinking { reasoning: None }];
        }
        "command_execution" => ToolKind::Command,
        "dynamic_tool" | "mcp_tool" => ToolKind::Dynamic,
        "file_search" => ToolKind::Search("Searching project"),
        "web_search" => ToolKind::Search("Browsing documentation"),
        "file_change" => ToolKind::FileChange,
        _ => return Vec::new(),
    };
    if is_done {
        return vec![match call_id {
            Some(id) => ParsedEvent::TrackedToolFinished {
                call_id: id.to_string(),
            },
            None => ParsedEvent::ToolFinished,
        }];
    }
    if !is_active {
        return Vec::new();
    }

    let activity = match tool {
        ToolKind::Command => {
            let command = payload.get("input").and_then(Value::as_str).unwrap_or("");
            ToolActivity::with_file(classify_tool("shell", command), None)
        }
        ToolKind::Dynamic => {
            let name = payload
                .get("toolName")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_ascii_lowercase();
            let input = payload.get("input").unwrap_or(&Value::Null);
            if matches!(
                name.as_str(),
                "update_steps" | "update_plan" | "todowrite" | "todo_write"
            ) && let Some(steps) = input
                .get("steps")
                .or_else(|| input.get("plan"))
                .or_else(|| input.get("todos"))
                .and_then(parse_steps_array)
            {
                return vec![ParsedEvent::StepsUpdated { steps }];
            }
            let command = input
                .get("CommandLine")
                .or_else(|| input.get("command"))
                .or_else(|| input.get("cmd"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let file = extract_file_basename(input);
            ToolActivity::with_file(classify_tool(&name, command), file)
        }
        ToolKind::Search(label) => ToolActivity::with_file(label, None),
        ToolKind::FileChange => {
            let file = payload
                .get("fileName")
                .and_then(Value::as_str)
                .and_then(basename)
                .or_else(|| payload.get("input").and_then(extract_file_basename));
            ToolActivity::with_file("Editing files", file)
        }
    };
    vec![match call_id {
        Some(id) => ParsedEvent::TrackedToolStarted {
            call_id: id.to_string(),
            activity,
        },
        None => ParsedEvent::ToolStarted { activity },
    }]
}

fn parse_timestamp_str(raw: &str) -> Option<i64> {
    timestamp_ms(&Value::String(raw.to_string()))
}

fn extract_model_label(selection: &Value) -> Option<String> {
    let model = selection.get("model").and_then(Value::as_str)?;
    if model.is_empty()
        || model.len() > 128
        || !model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:/@".contains(&b))
    {
        return None;
    }

    let effort = extract_effort_option(selection.get("options"));
    Some(match effort {
        Some(effort) => format!("{model} ({effort})"),
        None => model.to_string(),
    })
}

fn extract_effort_option(options: Option<&Value>) -> Option<String> {
    let options = options?;
    let raw = if let Some(arr) = options.as_array() {
        arr.iter().find_map(|entry| {
            let id = entry.get("id").and_then(Value::as_str)?;
            matches!(
                id,
                "thought_level" | "effort" | "reasoning_effort" | "reasoningEffort"
            )
            .then(|| entry.get("value").and_then(Value::as_str))
            .flatten()
        })
    } else if let Some(map) = options.as_object() {
        [
            "thought_level",
            "effort",
            "reasoning_effort",
            "reasoningEffort",
        ]
        .into_iter()
        .find_map(|key| map.get(key).and_then(Value::as_str))
    } else {
        None
    }?;

    let valid = !raw.is_empty()
        && raw.len() <= 24
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
    valid.then(|| raw.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDb {
        dir: PathBuf,
        path: PathBuf,
    }

    impl TempDb {
        fn new(label: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "discodex-t3-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("statev2.sqlite");
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE projection_projects (
                    project_id TEXT PRIMARY KEY,
                    workspace_root TEXT NOT NULL
                 );
                 CREATE TABLE orchestration_v2_projection_threads (
                    thread_id TEXT PRIMARY KEY,
                    project_id TEXT NOT NULL,
                    payload_json TEXT NOT NULL
                 );
                 CREATE TABLE orchestration_events (
                    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                    event_id TEXT NOT NULL UNIQUE,
                    aggregate_kind TEXT NOT NULL,
                    stream_id TEXT NOT NULL,
                    event_type TEXT NOT NULL,
                    occurred_at TEXT NOT NULL,
                    payload_json TEXT NOT NULL
                 );",
            )
            .unwrap();
            Self { dir, path }
        }

        fn conn(&self) -> Connection {
            Connection::open(&self.path).unwrap()
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn iso_ms(ms: i64) -> String {
        chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }

    fn insert_event(
        conn: &Connection,
        event_id: &str,
        thread_id: &str,
        event_type: &str,
        occurred_at: &str,
        payload_json: &str,
    ) {
        conn.execute(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, 'thread', ?2, ?3, ?4, ?5)",
            rusqlite::params![event_id, thread_id, event_type, occurred_at, payload_json],
        )
        .unwrap();
    }

    #[test]
    fn databases_discovers_statev2_and_skips_wal_sidecars() {
        let tmp = TempDb::new("discover");
        std::fs::write(tmp.dir.join("statev2.sqlite-wal"), b"wal").unwrap();
        std::fs::write(tmp.dir.join("server-owner.sqlite"), b"").unwrap();
        assert_eq!(databases(&tmp.dir), vec![tmp.path.clone()]);
    }

    #[test]
    fn only_known_tool_items_emit_lifecycle_events() {
        let item = |kind: &str, status: &str, id: &str| {
            translate_turn_item(&serde_json::json!({"type": kind, "status": status, "id": id}))
        };
        for kind in [
            "command_execution",
            "dynamic_tool",
            "mcp_tool",
            "file_search",
            "web_search",
            "file_change",
        ] {
            assert!(matches!(
                item(kind, "pending", "").as_slice(),
                [ParsedEvent::ToolStarted { .. }]
            ));
            assert_eq!(item(kind, "stopped", ""), [ParsedEvent::ToolFinished]);
            assert_eq!(
                item(kind, "errored", "id"),
                [ParsedEvent::TrackedToolFinished {
                    call_id: "id".into()
                }]
            );
            assert!(item(kind, "unknown", "id").is_empty());
        }
        for kind in ["reasoning", "assistant_message", "unknown"] {
            assert!(item(kind, "completed", "id").is_empty());
        }
    }

    #[test]
    fn polls_runs_tools_files_and_strips_private_text() {
        let tmp = TempDb::new("poll-events");
        let conn = tmp.conn();
        conn.execute(
            "INSERT INTO projection_projects (project_id, workspace_root) VALUES (?1, ?2)",
            rusqlite::params!["proj-1", r"C:\Users\Alice\Documents\Discodex"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json) VALUES (?1, ?2, ?3)",
            rusqlite::params![
                "thread-1",
                "proj-1",
                r#"{"id":"thread-1","title":"SECRET_THREAD_TITLE","modelSelection":{"instanceId":"antigravity","model":"gemini-4-neon","options":[{"id":"thought_level","value":"xhigh"}]}}"#
            ],
        )
        .unwrap();

        let events = [
            (
                "evt-1",
                "thread",
                "thread-1",
                "run.created",
                "2026-11-25T10:00:00.000Z",
                r#"{"id":"run-1","threadId":"thread-1","status":"starting","modelSelection":{"model":"gemini-4-neon","options":[{"id":"thought_level","value":"xhigh"}]},"requestedAt":"2026-11-25T10:00:00.000Z"}"#,
            ),
            (
                "evt-2",
                "thread",
                "thread-1",
                "turn-item.updated",
                "2026-11-25T10:00:01.000Z",
                r#"{"id":"call-read","threadId":"thread-1","type":"dynamic_tool","status":"running","toolName":"Read","title":"SECRET_TOOL_TITLE","input":{"Path":"C:\\Users\\Alice\\Documents\\Discodex\\src\\provider.rs"}}"#,
            ),
            (
                "evt-3",
                "thread",
                "thread-1",
                "turn-item.updated",
                "2026-11-25T10:00:02.000Z",
                r#"{"id":"call-cmd","threadId":"thread-1","type":"command_execution","status":"running","input":"cargo test --secret-token=TOPSECRET","output":"PRIVATE_OUTPUT"}"#,
            ),
            (
                "evt-4",
                "thread",
                "thread-1",
                "turn-item.updated",
                "2026-11-25T10:00:03.000Z",
                r#"{"id":"call-read","threadId":"thread-1","type":"dynamic_tool","status":"completed","toolName":"Read"}"#,
            ),
            (
                "evt-5",
                "thread",
                "thread-1",
                "turn-item.updated",
                "2026-11-25T10:00:04.000Z",
                r#"{"id":"call-edit","threadId":"thread-1","type":"file_change","status":"running","fileName":"C:\\Users\\Alice\\Documents\\Discodex\\src\\main.rs"}"#,
            ),
            (
                "evt-5b",
                "thread",
                "thread-1",
                "turn-item.updated",
                "2026-11-25T10:00:04.500Z",
                r#"{"id":"call-search","threadId":"thread-1","type":"file_search","status":"running","title":"SECRET_QUERY"}"#,
            ),
            (
                "evt-6",
                "thread",
                "thread-1",
                "turn-item.updated",
                "2026-11-25T10:00:05.000Z",
                r#"{"id":"msg-1","threadId":"thread-1","type":"reasoning","status":"running","text":"SECRET_REASONING_BODY"}"#,
            ),
            (
                "evt-7",
                "thread",
                "thread-1",
                "run.updated",
                "2026-11-25T10:00:06.000Z",
                r#"{"id":"run-1","threadId":"thread-1","status":"completed"}"#,
            ),
        ];

        for (id, kind, sid, etype, at, pj) in events {
            conn.execute(
                "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![id, kind, sid, etype, at, pj],
            )
            .unwrap();
        }

        let now = parse_timestamp_str("2026-11-25T10:00:10.000Z").unwrap();
        let mut seen = HashSet::new();
        let polled = poll_at(&tmp.path, &mut seen, now);
        let serialized = format!("{polled:?}");

        assert!(!serialized.contains("SECRET_THREAD_TITLE"));
        assert!(!serialized.contains("SECRET_TOOL_TITLE"));
        assert!(!serialized.contains("TOPSECRET"));
        assert!(!serialized.contains("PRIVATE_OUTPUT"));
        assert!(!serialized.contains("SECRET_REASONING_BODY"));
        assert!(!serialized.contains("SECRET_QUERY"));

        assert!(polled.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::SessionMetadata { project, .. } if project == "Discodex"
        )));
        assert!(polled.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::AgentDetected { agent } if agent == "gemini-4-neon (xhigh)"
        )));
        assert!(polled.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::TrackedToolStarted { call_id, activity }
                if call_id == "call-read"
                    && activity.label == "Reading project files"
                    && activity.file.as_deref() == Some("provider.rs")
                    && activity.language.as_deref() == Some("Rust")
        )));
        assert!(polled.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::TrackedToolStarted { call_id, activity }
                if call_id == "call-cmd" && activity.label == "Running Rust tests"
        )));
        assert!(polled.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::TrackedToolFinished { call_id } if call_id == "call-read"
        )));
        assert!(polled.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::TrackedToolStarted { call_id, activity }
                if call_id == "call-edit"
                    && activity.label == "Editing files"
                    && activity.file.as_deref() == Some("main.rs")
        )));
        assert!(polled.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::TrackedToolStarted { call_id, activity }
                if call_id == "call-search" && activity.label == "Searching project"
        )));
        assert!(
            polled
                .iter()
                .any(|e| matches!(&e.event, ParsedEvent::Thinking { reasoning: None }))
        );
        assert!(
            polled
                .iter()
                .any(|e| matches!(e.event, ParsedEvent::Completed))
        );

        assert!(poll_at(&tmp.path, &mut seen, now + 1_000).is_empty());
    }

    #[test]
    fn cold_bootstrap_skips_stale_unclosed_runs() {
        let tmp = TempDb::new("stale-bootstrap");
        let conn = tmp.conn();
        conn.execute(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "evt-old",
                "thread",
                "thread-old",
                "run.created",
                "2026-11-25T08:00:00.000Z",
                r#"{"id":"run-old","threadId":"thread-old","status":"running"}"#
            ],
        )
        .unwrap();

        let now = parse_timestamp_str("2026-11-25T10:00:00.000Z").unwrap();
        let mut seen = HashSet::new();
        assert!(poll_at(&tmp.path, &mut seen, now).is_empty());
        assert!(seen.contains("event:evt-old"));
    }

    #[test]
    fn model_label_rejects_prose_and_extracts_effort() {
        let valid = serde_json::json!({
            "model": "gpt-5.4",
            "options": {"effort": "high"}
        });
        assert_eq!(
            extract_model_label(&valid).as_deref(),
            Some("gpt-5.4 (high)")
        );

        let prose = serde_json::json!({
            "model": "some invalid model with spaces"
        });
        assert_eq!(extract_model_label(&prose), None);
    }

    #[test]
    fn incremental_cursor_reads_more_than_200_events_in_ascending_batches() {
        let tmp = TempDb::new("cursor-batches");
        let conn = tmp.conn();
        let now = parse_timestamp_str("2026-11-25T10:00:10.000Z").unwrap();

        conn.execute(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "evt-seed",
                "thread",
                "thread-1",
                "run.created",
                "2026-11-25T10:00:00.000Z",
                r#"{"id":"run-0","threadId":"thread-1","status":"starting"}"#
            ],
        )
        .unwrap();

        let mut seen = HashSet::new();
        let first = poll_at(&tmp.path, &mut seen, now);
        assert_eq!(first.len(), 1);

        conn.execute(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "evt-early-tool",
                "thread",
                "thread-1",
                "turn-item.updated",
                "2026-11-25T10:00:01.000Z",
                r#"{"id":"call-early","threadId":"thread-1","type":"file_search","status":"running"}"#
            ],
        )
        .unwrap();
        for idx in 0..240 {
            conn.execute(
                "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    format!("evt-burst-{idx}"),
                    "thread",
                    "thread-1",
                    "turn-item.updated",
                    "2026-11-25T10:00:02.000Z",
                    r#"{"id":"msg-burst","threadId":"thread-1","type":"reasoning","status":"running"}"#
                ],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "evt-complete",
                "thread",
                "thread-1",
                "run.updated",
                "2026-11-25T10:00:03.000Z",
                r#"{"id":"run-0","threadId":"thread-1","status":"completed"}"#
            ],
        )
        .unwrap();

        let polled = poll_at(&tmp.path, &mut seen, now + 2_000);
        assert!(polled.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::TrackedToolStarted { call_id, .. } if call_id == "call-early"
        )));
        assert!(matches!(
            polled.last().map(|e| &e.event),
            Some(ParsedEvent::Completed)
        ));
        assert!(poll_at(&tmp.path, &mut seen, now + 4_000).is_empty());
    }

    #[test]
    fn thread_context_reemits_when_model_or_project_returns_to_earlier_value() {
        let tmp = TempDb::new("context-return");
        let conn = tmp.conn();
        let now = parse_timestamp_str("2026-11-25T10:00:10.000Z").unwrap();

        let rows = [
            (
                "evt-a1",
                r#"{"id":"run-1","threadId":"thread-1","status":"starting","worktreePath":"C:\\repo\\alpha","modelSelection":{"model":"model-a"}}"#,
            ),
            (
                "evt-a2",
                r#"{"id":"run-1","threadId":"thread-1","status":"running","worktreePath":"C:\\repo\\alpha","modelSelection":{"model":"model-a"}}"#,
            ),
            (
                "evt-b",
                r#"{"id":"run-2","threadId":"thread-1","status":"starting","worktreePath":"C:\\repo\\beta","modelSelection":{"model":"model-b"}}"#,
            ),
            (
                "evt-a3",
                r#"{"id":"run-3","threadId":"thread-1","status":"starting","worktreePath":"C:\\repo\\alpha","modelSelection":{"model":"model-a"}}"#,
            ),
        ];
        for (id, payload) in rows {
            conn.execute(
                "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, 'thread', 'thread-1', 'run.created', '2026-11-25T10:00:01.000Z', ?2)",
                rusqlite::params![id, payload],
            )
            .unwrap();
        }

        let mut seen = HashSet::new();
        let polled = poll_at(&tmp.path, &mut seen, now);
        let agents: Vec<&str> = polled
            .iter()
            .filter_map(|e| match &e.event {
                ParsedEvent::AgentDetected { agent } => Some(agent.as_str()),
                _ => None,
            })
            .collect();
        let projects: Vec<&str> = polled
            .iter()
            .filter_map(|e| match &e.event {
                ParsedEvent::SessionMetadata { project, .. } => Some(project.as_str()),
                _ => None,
            })
            .collect();

        assert_eq!(agents, vec!["model-a", "model-b", "model-a"]);
        assert_eq!(projects, vec!["alpha", "beta", "alpha"]);
    }

    #[test]
    fn empty_first_poll_initializes_cursor_and_drains_burst_in_ascending_batches() {
        let tmp = TempDb::new("empty-first-burst");
        let conn = tmp.conn();
        let now = parse_timestamp_str("2026-11-25T10:00:10.000Z").unwrap();

        let mut seen = HashSet::new();
        assert!(poll_at(&tmp.path, &mut seen, now).is_empty());
        assert!(seen.contains("cursor:orchestration_events:-1"));

        conn.execute(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "evt-first",
                "thread",
                "thread-1",
                "turn-item.updated",
                "2026-11-25T10:00:11.000Z",
                r#"{"id":"call-first","threadId":"thread-1","type":"file_search","status":"running"}"#
            ],
        )
        .unwrap();
        for idx in 0..240 {
            conn.execute(
                "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    format!("evt-empty-burst-{idx}"),
                    "thread",
                    "thread-1",
                    "turn-item.updated",
                    "2026-11-25T10:00:12.000Z",
                    r#"{"id":"msg-burst","threadId":"thread-1","type":"reasoning","status":"running"}"#
                ],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "evt-last",
                "thread",
                "thread-1",
                "run.updated",
                "2026-11-25T10:00:13.000Z",
                r#"{"id":"run-1","threadId":"thread-1","status":"completed"}"#
            ],
        )
        .unwrap();

        let polled = poll_at(&tmp.path, &mut seen, now + 2_000);
        assert!(polled.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::TrackedToolStarted { call_id, .. } if call_id == "call-first"
        )));
        assert!(matches!(
            polled.last().map(|e| &e.event),
            Some(ParsedEvent::Completed)
        ));
        assert!(poll_at(&tmp.path, &mut seen, now + 4_000).is_empty());
    }

    #[test]
    fn polls_plan_updated_and_bootstraps_matching_run_plan_projection() {
        use crate::events::{StepItem, StepStatus};

        let tmp = TempDb::new("plan-steps");
        let conn = tmp.conn();
        conn.execute_batch(
            "CREATE TABLE orchestration_v2_projection_plans (
                plan_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                run_id TEXT,
                node_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                status TEXT NOT NULL,
                payload_json TEXT NOT NULL
             );",
        )
        .unwrap();

        conn.execute(
            "INSERT INTO orchestration_v2_projection_plans (plan_id, thread_id, run_id, node_id, kind, status, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                "plan-old",
                "thread-1",
                "run-old",
                "node-1",
                "todo_list",
                "active",
                r#"{"steps":[{"id":"s1","text":"Stale step","status":"running"}]}"#
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_plans (plan_id, thread_id, run_id, node_id, kind, status, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                "plan-cur",
                "thread-1",
                "run-2",
                "node-2",
                "todo_list",
                "active",
                r#"{"steps":[{"id":"s1","text":"Audit handlers","status":"completed"},{"id":"s2","text":"Fix bugs","status":"running"}]}"#
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "evt-tool",
                "thread",
                "thread-1",
                "turn-item.updated",
                "2026-11-25T10:00:05.000Z",
                r#"{"id":"call-1","threadId":"thread-1","runId":"run-2","type":"file_search","status":"running"}"#
            ],
        )
        .unwrap();

        let now = parse_timestamp_str("2026-11-25T10:00:10.000Z").unwrap();
        let mut seen = HashSet::new();
        let bootstrapped = poll_at(&tmp.path, &mut seen, now);
        assert!(bootstrapped.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::StepsUpdated { steps } if steps == &vec![
                StepItem { title: "Audit handlers".to_string(), status: StepStatus::Done },
                StepItem { title: "Fix bugs".to_string(), status: StepStatus::InProgress },
            ]
        )));

        conn.execute(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "evt-plan",
                "thread",
                "thread-1",
                "plan.updated",
                "2026-11-25T10:00:12.000Z",
                r#"{"id":"plan-cur","threadId":"thread-1","runId":"run-2","status":"completed","kind":"todo_list","steps":[{"id":"s1","text":"Audit handlers","status":"completed"},{"id":"s2","text":"Fix bugs","status":"completed"}]}"#
            ],
        )
        .unwrap();
        let live = poll_at(&tmp.path, &mut seen, now + 3_000);
        assert_eq!(
            live.iter().map(|e| &e.event).collect::<Vec<_>>(),
            vec![&ParsedEvent::StepsUpdated {
                steps: vec![
                    StepItem {
                        title: "Audit handlers".to_string(),
                        status: StepStatus::Done,
                    },
                    StepItem {
                        title: "Fix bugs".to_string(),
                        status: StepStatus::Done,
                    },
                ],
            }]
        );
    }

    #[test]
    fn polls_waiting_run_and_runtime_requests_for_user_input() {
        let tmp = TempDb::new("runtime-requests");
        let conn = tmp.conn();
        conn.execute_batch(
            "CREATE TABLE orchestration_v2_projection_runtime_requests (
                runtime_request_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at TEXT NOT NULL,
                payload_json TEXT NOT NULL
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects (project_id, workspace_root) VALUES (?1, ?2)",
            rusqlite::params!["proj-1", r"C:\Users\Alice\Documents\Discodex"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json) VALUES (?1, ?2, ?3)",
            rusqlite::params!["thread-1", "proj-1", r#"{"id":"thread-1"}"#],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "evt-run",
                "thread",
                "thread-1",
                "run.updated",
                "2026-11-25T10:00:00.000Z",
                r#"{"id":"run-1","threadId":"thread-1","status":"waiting"}"#
            ],
        )
        .unwrap();

        let now = parse_timestamp_str("2026-11-25T10:00:10.000Z").unwrap();
        let mut seen = HashSet::new();
        let polled = poll_at(&tmp.path, &mut seen, now);
        assert!(polled.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::WaitingForInput { activity } if activity == "Waiting for input"
        )));

        conn.execute(
            "INSERT INTO orchestration_v2_projection_runtime_requests (runtime_request_id, thread_id, kind, status, created_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "req-1",
                "thread-1",
                "approval",
                "pending",
                "2026-11-25T10:00:12.000Z",
                r#"{"prompt":"PRIVATE_APPROVAL_PROMPT"}"#
            ],
        )
        .unwrap();
        let pending = poll_at(&tmp.path, &mut seen, now + 3_000);
        assert!(!format!("{pending:?}").contains("PRIVATE_APPROVAL_PROMPT"));
        assert!(pending.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::WaitingForInput { activity } if activity == "Needs approval"
        )));

        conn.execute(
            "UPDATE orchestration_v2_projection_runtime_requests SET status = 'resolved' WHERE runtime_request_id = 'req-1'",
            [],
        )
        .unwrap();
        let resolved = poll_at(&tmp.path, &mut seen, now + 5_000);
        assert!(
            resolved
                .iter()
                .any(|e| matches!(&e.event, ParsedEvent::Thinking { reasoning: None }))
        );
    }

    #[test]
    fn recent_completed_runs_extracts_metadata_without_leaking_private_text() {
        let tmp = TempDb::new("recent-completed");
        let conn = tmp.conn();
        conn.execute(
            "INSERT INTO projection_projects (project_id, workspace_root) VALUES (?1, ?2)",
            rusqlite::params!["proj-1", r"C:\Users\Alice\Documents\Discodex"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json) VALUES (?1, ?2, ?3)",
            rusqlite::params![
                "thread-1",
                "proj-1",
                r#"{"id":"thread-1","title":"PRIVATE_THREAD_TITLE","modelSelection":{"model":"gemini-4-neon","options":[{"id":"effort","value":"high"}]}}"#
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "evt-done-1",
                "thread",
                "thread-1",
                "run.updated",
                "2026-11-25T10:02:00.000Z",
                r#"{"id":"run-1","threadId":"thread-1","status":"completed","startedAt":"2026-11-25T10:00:00.000Z","completedAt":"2026-11-25T10:02:00.000Z","summary":"PRIVATE_SUMMARY"}"#
            ],
        )
        .unwrap();

        let completed = recent_completed_runs(&tmp.dir, 5);
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].provider_slug, "t3-code");
        assert_eq!(completed[0].project, "Discodex");
        assert_eq!(completed[0].agent.as_deref(), Some("gemini-4-neon (high)"));
        assert_eq!(completed[0].duration_ms, 120_000);
        let debug = format!("{completed:?}");
        assert!(!debug.contains("PRIVATE_THREAD_TITLE"));
        assert!(!debug.contains("PRIVATE_SUMMARY"));
    }

    #[test]
    fn stale_bootstrap_runtime_request_stays_suppressed_on_later_polls() {
        let tmp = TempDb::new("stale-req-suppressed");
        let conn = tmp.conn();
        conn.execute_batch(
            "CREATE TABLE orchestration_v2_projection_runtime_requests (
                runtime_request_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at TEXT NOT NULL,
                payload_json TEXT NOT NULL
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects (project_id, workspace_root) VALUES (?1, ?2)",
            rusqlite::params!["proj-1", r"C:\Users\Alice\Documents\Discodex"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json) VALUES (?1, ?2, ?3)",
            rusqlite::params!["thread-1", "proj-1", r#"{"id":"thread-1"}"#],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runtime_requests (runtime_request_id, thread_id, kind, status, created_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "req-old",
                "thread-1",
                "approval",
                "pending",
                "2026-11-25T09:00:00.000Z",
                "{}"
            ],
        )
        .unwrap();

        let now = parse_timestamp_str("2026-11-25T10:00:00.000Z").unwrap();
        let mut seen = HashSet::new();
        assert!(poll_at(&tmp.path, &mut seen, now).is_empty());
        assert!(poll_at(&tmp.path, &mut seen, now + 2_000).is_empty());

        conn.execute(
            "INSERT INTO orchestration_v2_projection_runtime_requests (runtime_request_id, thread_id, kind, status, created_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "req-new",
                "thread-1",
                "approval",
                "pending",
                "2026-11-25T10:00:03.000Z",
                "{}"
            ],
        )
        .unwrap();
        let next = poll_at(&tmp.path, &mut seen, now + 4_000);
        assert!(next.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::WaitingForInput { activity } if activity == "Needs approval"
        )));
    }

    #[test]
    fn same_run_resuming_from_waiting_clears_waiting_without_restarting_task() {
        let mut seen = HashSet::new();
        let started = translate_event(
            "run.created",
            &serde_json::json!({"id": "run-1", "status": "starting"}),
            Some(1_000),
            1_000,
            &mut seen,
        );
        assert_eq!(
            started,
            vec![ParsedEvent::TaskStarted {
                started_at_ms: 1_000
            }]
        );

        let waiting = translate_event(
            "run.updated",
            &serde_json::json!({"id": "run-1", "status": "waiting"}),
            Some(2_000),
            2_000,
            &mut seen,
        );
        assert_eq!(
            waiting,
            vec![ParsedEvent::WaitingForInput {
                activity: "Waiting for input".to_string()
            }]
        );

        let resumed = translate_event(
            "run.updated",
            &serde_json::json!({"id": "run-1", "status": "running"}),
            Some(3_000),
            3_000,
            &mut seen,
        );
        assert_eq!(resumed, vec![ParsedEvent::Thinking { reasoning: None }]);

        let duplicate = translate_event(
            "run.updated",
            &serde_json::json!({"id": "run-1", "status": "running"}),
            Some(4_000),
            4_000,
            &mut seen,
        );
        assert!(duplicate.is_empty());

        let done_first = translate_event(
            "run.updated",
            &serde_json::json!({"id": "run-1", "status": "completed"}),
            Some(5_000),
            5_000,
            &mut seen,
        );
        assert_eq!(done_first, vec![ParsedEvent::Completed]);
        let done_dup = translate_event(
            "run.updated",
            &serde_json::json!({"id": "run-1", "status": "completed"}),
            Some(5_020),
            5_020,
            &mut seen,
        );
        assert!(done_dup.is_empty());
    }

    #[test]
    fn duplicate_terminal_updates_with_work_started_at_emit_one_completion() {
        let tmp = TempDb::new("duplicate-terminal-work-start");
        let conn = tmp.conn();
        let t0 = "2026-11-25T10:00:00.000Z";
        insert_event(
            &conn,
            "evt-start",
            "thread-1",
            "run.created",
            t0,
            r#"{"id":"run-1","threadId":"thread-1","status":"running","workStartedAt":"2026-11-25T10:00:00.000Z","startedAt":"2026-11-25T10:00:00.000Z"}"#,
        );
        let mut seen = HashSet::new();
        let _ = poll_at(
            &tmp.path,
            &mut seen,
            parse_timestamp_str(t0).unwrap() + 1_000,
        );

        let done = r#"{"id":"run-1","threadId":"thread-1","status":"completed","workStartedAt":"2026-11-25T10:00:00.000Z","startedAt":"2026-11-25T10:00:00.000Z","completedAt":"2026-11-25T10:00:05.000Z"}"#;
        insert_event(
            &conn,
            "evt-done-1",
            "thread-1",
            "run.updated",
            "2026-11-25T10:00:05.000Z",
            done,
        );
        insert_event(
            &conn,
            "evt-done-2",
            "thread-1",
            "run.updated",
            "2026-11-25T10:00:05.020Z",
            done,
        );

        let polled = poll_at(
            &tmp.path,
            &mut seen,
            parse_timestamp_str("2026-11-25T10:00:06.000Z").unwrap(),
        );
        assert_eq!(
            polled
                .iter()
                .filter(|event| event.session == "thread-1"
                    && matches!(event.event, ParsedEvent::Completed))
                .count(),
            1,
            "duplicate terminal updates must preserve one completion: {polled:?}"
        );
    }

    #[test]
    fn wake_completion_across_batches_suppresses_intermediate_completion() {
        let tmp = TempDb::new("wake-across-batches");
        let conn = tmp.conn();
        insert_event(
            &conn,
            "evt-start",
            "thread-1",
            "run.created",
            "2026-11-25T10:00:00.000Z",
            r#"{"id":"run-1","threadId":"thread-1","status":"running","workStartedAt":"2026-11-25T10:00:00.000Z","startedAt":"2026-11-25T10:00:00.000Z"}"#,
        );
        let mut seen = HashSet::new();
        let _ = poll_at(
            &tmp.path,
            &mut seen,
            parse_timestamp_str("2026-11-25T10:00:01.000Z").unwrap(),
        );

        for idx in 0..199 {
            insert_event(
                &conn,
                &format!("evt-filler-{idx}"),
                "thread-1",
                "unknown",
                "2026-11-25T10:00:02.000Z",
                &format!(r#"{{"id":"filler-{idx}","threadId":"thread-1"}}"#),
            );
        }
        insert_event(
            &conn,
            "evt-run1-done",
            "thread-1",
            "run.updated",
            "2026-11-25T10:00:03.000Z",
            r#"{"id":"run-1","threadId":"thread-1","status":"completed","workStartedAt":"2026-11-25T10:00:00.000Z","startedAt":"2026-11-25T10:00:00.000Z","completedAt":"2026-11-25T10:00:03.000Z"}"#,
        );
        insert_event(
            &conn,
            "evt-run2-start",
            "thread-1",
            "run.created",
            "2026-11-25T10:00:04.000Z",
            r#"{"id":"run-2","threadId":"thread-1","status":"running","workStartedAt":"2026-11-25T10:00:00.000Z","startedAt":"2026-11-25T10:00:04.000Z"}"#,
        );
        insert_event(
            &conn,
            "evt-run2-done",
            "thread-1",
            "run.updated",
            "2026-11-25T10:00:05.000Z",
            r#"{"id":"run-2","threadId":"thread-1","status":"completed","workStartedAt":"2026-11-25T10:00:00.000Z","startedAt":"2026-11-25T10:00:04.000Z","completedAt":"2026-11-25T10:00:05.000Z"}"#,
        );

        let polled = poll_at(
            &tmp.path,
            &mut seen,
            parse_timestamp_str("2026-11-25T10:00:06.000Z").unwrap(),
        );
        assert_eq!(
            polled
                .iter()
                .filter(|event| event.session == "thread-1"
                    && matches!(event.event, ParsedEvent::Completed))
                .count(),
            1,
            "only the final wake completion should be emitted: {polled:?}"
        );
    }

    #[test]
    fn polls_pr_watch_lifecycle_heartbeat_wake_and_stop() {
        let tmp = TempDb::new("pr-watch-lifecycle");
        let conn = tmp.conn();
        conn.execute_batch(
            "CREATE TABLE orchestration_v2_projection_runs (
                run_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                status TEXT NOT NULL
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects (project_id, workspace_root) VALUES (?1, ?2)",
            rusqlite::params!["proj-1", r"C:\Users\Alice\Documents\Discodex"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json) VALUES (?1, ?2, ?3)",
            rusqlite::params![
                "thread-1",
                "proj-1",
                r#"{"id":"thread-1","modelSelection":{"model":"gemini-4-neon"},"pullRequests":[{"number":16,"snapshot":{"state":"open","syncedAt":"2026-12-06T14:01:09.000Z"},"watch":{"startedAt":"2026-12-06T14:01:06.000Z","until":"merged"}}]}"#
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, status) VALUES (?1, ?2, ?3)",
            rusqlite::params!["run-1", "thread-1", "running"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "evt-1",
                "thread",
                "thread-1",
                "run.created",
                "2026-12-06T14:00:00.000Z",
                r#"{"id":"run-1","threadId":"thread-1","status":"running","startedAt":"2026-12-06T14:00:00.000Z"}"#
            ],
        )
        .unwrap();

        let t0 = parse_timestamp_str("2026-12-06T14:01:10.000Z").unwrap();
        let watch_start = parse_timestamp_str("2026-12-06T14:01:06.000Z").unwrap();
        let mut seen = HashSet::new();

        let initial = poll_at(&tmp.path, &mut seen, t0);
        assert!(
            initial
                .iter()
                .any(|e| matches!(e.event, ParsedEvent::TaskStarted { .. }))
        );
        assert!(
            !initial
                .iter()
                .any(|e| matches!(e.event, ParsedEvent::Waiting { .. }))
        );

        conn.execute(
            "UPDATE orchestration_v2_projection_runs SET status = 'completed' WHERE run_id = 'run-1'",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "evt-2",
                "thread",
                "thread-1",
                "run.updated",
                "2026-12-06T14:01:14.000Z",
                r#"{"id":"run-1","threadId":"thread-1","status":"completed"}"#
            ],
        )
        .unwrap();
        let waiting = poll_at(&tmp.path, &mut seen, t0 + 5_000);
        assert!(
            !waiting
                .iter()
                .any(|e| matches!(e.event, ParsedEvent::Completed))
        );
        assert!(waiting.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::Waiting { activity, started_at_ms }
                if activity == "Watching PR #16" && *started_at_ms == Some(watch_start)
        )));

        assert!(poll_at(&tmp.path, &mut seen, t0 + 7_000).is_empty());
        let heartbeat = poll_at(&tmp.path, &mut seen, t0 + 66_000);
        assert!(heartbeat.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::Waiting { activity, .. } if activity == "Watching PR #16"
        )));

        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, status) VALUES (?1, ?2, ?3)",
            rusqlite::params!["run-2", "thread-1", "running"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "evt-3",
                "thread",
                "thread-1",
                "run.created",
                "2026-12-06T14:03:00.000Z",
                r#"{"id":"run-2","threadId":"thread-1","status":"starting","requestedAt":"2026-12-06T14:03:00.000Z"}"#
            ],
        )
        .unwrap();
        let woke = poll_at(&tmp.path, &mut seen, t0 + 110_000);
        assert!(
            woke.iter()
                .any(|e| matches!(e.event, ParsedEvent::TaskStarted { .. }))
        );
        assert!(
            !woke
                .iter()
                .any(|e| matches!(e.event, ParsedEvent::WaitEnded))
        );

        conn.execute(
            "UPDATE orchestration_v2_projection_runs SET status = 'completed' WHERE run_id = 'run-2'",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "evt-4",
                "thread",
                "thread-1",
                "run.updated",
                "2026-12-06T14:04:00.000Z",
                r#"{"id":"run-2","threadId":"thread-1","status":"completed"}"#
            ],
        )
        .unwrap();
        let back_to_wait = poll_at(&tmp.path, &mut seen, t0 + 170_000);
        assert!(
            !back_to_wait
                .iter()
                .any(|e| matches!(e.event, ParsedEvent::Completed))
        );
        assert!(back_to_wait.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::Waiting { activity, .. } if activity == "Watching PR #16"
        )));

        conn.execute(
            "UPDATE orchestration_v2_projection_threads SET payload_json = ?1 WHERE thread_id = 'thread-1'",
            rusqlite::params![
                r#"{"id":"thread-1","modelSelection":{"model":"gemini-4-neon"},"pullRequests":[{"number":16,"snapshot":{"state":"open"},"watch":null}]}"#
            ],
        )
        .unwrap();
        let stopped = poll_at(&tmp.path, &mut seen, t0 + 175_000);
        assert!(
            stopped
                .iter()
                .any(|e| matches!(e.event, ParsedEvent::WaitEnded))
        );
        assert!(
            !stopped
                .iter()
                .any(|e| matches!(e.event, ParsedEvent::Completed))
        );
    }

    #[test]
    fn cold_start_picks_up_fresh_pr_watch_and_ignores_stale_or_merged() {
        let tmp = TempDb::new("pr-watch-cold-start");
        let conn = tmp.conn();
        conn.execute(
            "INSERT INTO projection_projects (project_id, workspace_root) VALUES (?1, ?2)",
            rusqlite::params!["proj-1", r"C:\Users\Alice\Documents\Discodex"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json) VALUES (?1, ?2, ?3)",
            rusqlite::params![
                "thread-live",
                "proj-1",
                r#"{"id":"thread-live","pullRequests":[{"number":16,"snapshot":{"state":"open","syncedAt":"2026-12-06T14:26:00.000Z"},"watch":{"startedAt":"2026-12-06T14:05:00.000Z"}}]}"#
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json) VALUES (?1, ?2, ?3)",
            rusqlite::params![
                "thread-stale",
                "proj-1",
                r#"{"id":"thread-stale","pullRequests":[{"number":15,"snapshot":{"state":"open","syncedAt":"2026-12-06T12:00:00.000Z"},"watch":{"startedAt":"2026-12-06T11:55:00.000Z"}}]}"#
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json) VALUES (?1, ?2, ?3)",
            rusqlite::params![
                "thread-merged",
                "proj-1",
                r#"{"id":"thread-merged","pullRequests":[{"number":14,"snapshot":{"state":"merged","syncedAt":"2026-12-06T14:29:00.000Z"},"watch":{"startedAt":"2026-12-06T14:00:00.000Z"}}]}"#
            ],
        )
        .unwrap();

        let now = parse_timestamp_str("2026-12-06T14:30:00.000Z").unwrap();
        let mut seen = HashSet::new();
        let polled = poll_at(&tmp.path, &mut seen, now);
        assert!(polled.iter().any(|e| {
            e.session == "thread-live"
                && matches!(
                    &e.event,
                    ParsedEvent::Waiting { activity, .. } if activity == "Watching PR #16"
                )
        }));
        assert!(!polled.iter().any(|e| e.session == "thread-stale"));
        assert!(!polled.iter().any(|e| e.session == "thread-merged"));
    }

    #[test]
    fn pr_watch_heartbeat_does_not_overwrite_run_waiting_for_input() {
        let tmp = TempDb::new("pr-watch-waiting-run");
        let conn = tmp.conn();
        conn.execute_batch(
            "CREATE TABLE orchestration_v2_projection_runs (
                run_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                status TEXT NOT NULL
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects (project_id, workspace_root) VALUES (?1, ?2)",
            rusqlite::params!["proj-1", r"C:\Users\Alice\Documents\Discodex"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json) VALUES (?1, ?2, ?3)",
            rusqlite::params![
                "thread-1",
                "proj-1",
                r#"{"id":"thread-1","pullRequests":[{"number":17,"snapshot":{"state":"open","syncedAt":"2026-12-06T14:29:00.000Z"},"watch":{"startedAt":"2026-12-06T14:20:00.000Z"}}]}"#
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, status) VALUES (?1, ?2, ?3)",
            rusqlite::params!["run-1", "thread-1", "waiting"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "evt-w1",
                "thread",
                "thread-1",
                "run.updated",
                "2026-12-06T14:29:30.000Z",
                r#"{"id":"run-1","threadId":"thread-1","status":"waiting"}"#
            ],
        )
        .unwrap();

        let now = parse_timestamp_str("2026-12-06T14:30:00.000Z").unwrap();
        let mut seen = HashSet::new();
        let polled = poll_at(&tmp.path, &mut seen, now);
        assert!(
            polled
                .iter()
                .any(|e| matches!(&e.event, ParsedEvent::WaitingForInput { .. }))
        );
        assert!(
            !polled
                .iter()
                .any(|e| matches!(&e.event, ParsedEvent::Waiting { .. }))
        );
        let later = poll_at(&tmp.path, &mut seen, now + 90_000);
        assert!(
            !later
                .iter()
                .any(|e| matches!(&e.event, ParsedEvent::Waiting { .. }))
        );
    }

    #[test]
    fn queued_wake_run_on_watched_pr_never_emits_intermediate_completed() {
        let tmp = TempDb::new("pr-watch-queued-wake");
        let conn = tmp.conn();
        conn.execute_batch(
            "CREATE TABLE orchestration_v2_projection_runs (
                run_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                status TEXT NOT NULL
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects (project_id, workspace_root) VALUES (?1, ?2)",
            rusqlite::params!["proj-1", r"C:\Users\Alice\Documents\Discodex"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json) VALUES (?1, ?2, ?3)",
            rusqlite::params![
                "thread-1",
                "proj-1",
                r#"{"id":"thread-1","pullRequests":[{"number":17,"snapshot":{"state":"open","syncedAt":"2026-12-06T15:59:00.000Z"},"watch":{"startedAt":"2026-12-06T15:39:00.000Z"}}]}"#
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, status) VALUES (?1, ?2, ?3)",
            rusqlite::params!["run-16", "thread-1", "running"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "evt-15-done",
                "thread",
                "thread-1",
                "run.updated",
                "2026-12-06T15:59:18.611Z",
                r#"{"id":"run-15","threadId":"thread-1","status":"completed"}"#
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "evt-16-start",
                "thread",
                "thread-1",
                "run.updated",
                "2026-12-06T15:59:19.457Z",
                r#"{"id":"run-16","threadId":"thread-1","status":"running","startedAt":"2026-12-06T15:59:19.457Z"}"#
            ],
        )
        .unwrap();

        let now = parse_timestamp_str("2026-12-06T15:59:20.000Z").unwrap();
        let mut seen = HashSet::new();
        let polled = poll_at(&tmp.path, &mut seen, now);
        assert!(
            !polled
                .iter()
                .any(|e| matches!(e.event, ParsedEvent::Completed)),
            "intermediate wake run completion on a watched PR must not fire Completed"
        );
        assert!(
            polled
                .iter()
                .any(|e| matches!(e.event, ParsedEvent::TaskStarted { .. }))
        );
    }

    #[test]
    fn suppresses_subagent_threads_while_keeping_parent_and_user_forks() {
        let tmp = TempDb::new("subagent-filter");
        let conn = tmp.conn();
        conn.execute_batch(
            "CREATE TABLE orchestration_v2_projection_subagents (
                subagent_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                child_thread_id TEXT
             );
             CREATE TABLE orchestration_v2_projection_runtime_requests (
                runtime_request_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at TEXT NOT NULL
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects (project_id, workspace_root) VALUES (?1, ?2)",
            rusqlite::params!["proj-1", r"C:\Users\Alice\Documents\Discodex"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json) VALUES (?1, ?2, ?3)",
            rusqlite::params![
                "parent-1",
                "proj-1",
                r#"{"id":"parent-1","lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"parent-1"}}"#
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json) VALUES (?1, ?2, ?3)",
            rusqlite::params![
                "fork-1",
                "proj-1",
                r#"{"id":"fork-1","createdBy":"user","lineage":{"parentThreadId":"parent-1","relationshipToParent":"fork","rootThreadId":"parent-1"}}"#
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json) VALUES (?1, ?2, ?3)",
            rusqlite::params![
                "thread:subagent:abc123",
                "proj-1",
                r#"{"id":"thread:subagent:abc123","createdBy":"agent","lineage":{"parentThreadId":"parent-1","relationshipToParent":"subagent","rootThreadId":"parent-1"}}"#
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json) VALUES (?1, ?2, ?3)",
            rusqlite::params![
                "child-uuid-999",
                "proj-1",
                r#"{"id":"child-uuid-999","createdBy":"agent","lineage":{"parentThreadId":"parent-1","relationshipToParent":"subagent","rootThreadId":"parent-1"}}"#
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_subagents (subagent_id, thread_id, child_thread_id) VALUES (?1, ?2, ?3)",
            rusqlite::params!["sub-1", "parent-1", "child-uuid-999"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json) VALUES (?1, ?2, ?3)",
            rusqlite::params!["legacy-child-777", "proj-1", r#"{"id":"legacy-child-777"}"#],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_subagents (subagent_id, thread_id, child_thread_id) VALUES (?1, ?2, ?3)",
            rusqlite::params!["sub-legacy", "parent-1", "legacy-child-777"],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO orchestration_v2_projection_runtime_requests (runtime_request_id, thread_id, kind, status, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                "req-sub",
                "child-uuid-999",
                "command_approval",
                "pending",
                "2026-12-06T15:59:18.000Z"
            ],
        )
        .unwrap();

        for (eid, tid, etype, ts, payload) in [
            (
                "e1",
                "parent-1",
                "run.updated",
                "2026-12-06T15:59:00.000Z",
                r#"{"id":"run-p1","threadId":"parent-1","status":"running","startedAt":"2026-12-06T15:59:00.000Z"}"#,
            ),
            (
                "e2",
                "thread:subagent:abc123",
                "provider-turn.updated",
                "2026-12-06T15:59:05.000Z",
                r#"{"id":"pt-1","threadId":"thread:subagent:abc123","status":"completed"}"#,
            ),
            (
                "e3",
                "child-uuid-999",
                "run.updated",
                "2026-12-06T15:59:10.000Z",
                r#"{"id":"run-c1","threadId":"child-uuid-999","status":"completed","startedAt":"2026-12-06T15:59:01.000Z","completedAt":"2026-12-06T15:59:10.000Z"}"#,
            ),
            (
                "e4",
                "fork-1",
                "run.updated",
                "2026-12-06T15:59:12.000Z",
                r#"{"id":"run-f1","threadId":"fork-1","status":"completed","startedAt":"2026-12-06T15:59:02.000Z","completedAt":"2026-12-06T15:59:12.000Z"}"#,
            ),
            (
                "e5",
                "legacy-child-777",
                "run.updated",
                "2026-12-06T15:59:11.000Z",
                r#"{"id":"run-legacy","threadId":"legacy-child-777","status":"completed","startedAt":"2026-12-06T15:59:09.000Z","completedAt":"2026-12-06T15:59:11.000Z"}"#,
            ),
            (
                "e6",
                "parent-1",
                "run.updated",
                "2026-12-06T15:59:15.000Z",
                r#"{"id":"run-p1","threadId":"parent-1","status":"completed","startedAt":"2026-12-06T15:59:00.000Z","completedAt":"2026-12-06T15:59:15.000Z"}"#,
            ),
        ] {
            conn.execute(
                "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, event_type, occurred_at, payload_json) VALUES (?1, 'thread', ?2, ?3, ?4, ?5)",
                rusqlite::params![eid, tid, etype, ts, payload],
            )
            .unwrap();
        }

        let now = parse_timestamp_str("2026-12-06T15:59:20.000Z").unwrap();
        let mut seen = HashSet::new();
        let polled = poll_at(&tmp.path, &mut seen, now);
        assert!(
            polled.iter().all(|e| e.session != "thread:subagent:abc123"
                && e.session != "child-uuid-999"
                && e.session != "legacy-child-777"),
            "subagent threads must not emit live events: {polled:?}"
        );
        assert!(
            polled
                .iter()
                .any(|e| e.session == "parent-1"
                    && matches!(e.event, ParsedEvent::TaskStarted { .. }))
        );
        assert!(
            polled
                .iter()
                .any(|e| e.session == "parent-1" && matches!(e.event, ParsedEvent::Completed)),
            "a legacy subagents table without status must not block parent Completed"
        );
        assert!(
            polled
                .iter()
                .any(|e| e.session == "fork-1" && matches!(e.event, ParsedEvent::Completed))
        );

        let history = recent_completed_runs(tmp.path.parent().unwrap(), 10);
        assert_eq!(
            history.len(),
            2,
            "only non-subagent completed runs belong in history: {history:?}"
        );
        assert!(history.iter().any(|entry| entry.duration_ms == 15_000));
        assert!(history.iter().any(|entry| entry.duration_ms == 10_000));
    }

    #[test]
    fn waits_for_active_subagent_and_suppresses_intermediate_parent_completion() {
        let tmp = TempDb::new("subagent-wait-swarm");
        let conn = tmp.conn();
        conn.execute_batch(
            "ALTER TABLE orchestration_v2_projection_threads ADD COLUMN updated_at TEXT;
             CREATE TABLE orchestration_v2_projection_subagents (
                subagent_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                run_id TEXT,
                child_thread_id TEXT,
                status TEXT,
                started_at TEXT,
                completed_at TEXT,
                updated_at TEXT,
                completion_delivery_state TEXT,
                payload_json TEXT
             );
             CREATE TABLE orchestration_v2_projection_runs (
                run_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                ordinal INTEGER,
                status TEXT,
                requested_at TEXT,
                payload_json TEXT
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects (project_id, workspace_root) VALUES (?1, ?2)",
            rusqlite::params!["proj-1", r"C:\Users\Alice\Documents\Discodex"],
        )
        .unwrap();

        let parent = "parent-1";
        let t0 = crate::now_ms() - 600_000;
        let t1 = t0 + 60_000;
        let t2 = t0 + 120_000;
        let t3 = t0 + 130_000;
        let t4 = t0 + 180_000;
        let t5 = t0 + 190_000;

        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json, updated_at) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![parent, "proj-1", r#"{"id":"parent-1"}"#, iso_ms(t0)],
        )
        .unwrap();
        for child in ["child-1", "child-2"] {
            conn.execute(
                "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json, updated_at) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![
                    child,
                    "proj-1",
                    format!(r#"{{"id":"{child}"}}"#),
                    iso_ms(t0 + 1_000)
                ],
            )
            .unwrap();
        }

        let run_payload =
            |run_id: &str, ordinal: i64, status: &str, started: i64, completed: Option<i64>| {
                let mut value = serde_json::json!({
                    "id": run_id,
                    "threadId": parent,
                    "ordinal": ordinal,
                    "status": status,
                    "workStartedAt": iso_ms(t0),
                    "startedAt": iso_ms(started),
                    "requestedAt": iso_ms(started),
                });
                if let Some(completed) = completed {
                    value["completedAt"] = Value::String(iso_ms(completed));
                }
                value
            };
        let insert_run = |run_id: &str,
                          ordinal: i64,
                          status: &str,
                          started: i64,
                          completed: Option<i64>| {
            let payload = run_payload(run_id, ordinal, status, started, completed);
            conn.execute(
                    "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, status, requested_at, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    rusqlite::params![
                        run_id,
                        parent,
                        ordinal,
                        status,
                        iso_ms(started),
                        payload.to_string()
                    ],
                )
                .unwrap();
        };

        insert_run("run-1", 1, "running", t0, None);
        for (idx, child) in ["child-1", "child-2"].into_iter().enumerate() {
            conn.execute(
                "INSERT INTO orchestration_v2_projection_subagents (subagent_id, thread_id, run_id, child_thread_id, status, started_at, completed_at, updated_at, completion_delivery_state, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, NULL, ?8)",
                rusqlite::params![
                    format!("sub-{}", idx + 1),
                    parent,
                    "run-1",
                    child,
                    "running",
                    iso_ms(t0 + 1_000),
                    iso_ms(t0 + 1_000),
                    "{}"
                ],
            )
            .unwrap();
        }
        insert_event(
            &conn,
            "evt-run1-start",
            parent,
            "run.created",
            &iso_ms(t0),
            &run_payload("run-1", 1, "running", t0, None).to_string(),
        );

        let mut seen = HashSet::new();
        let mut all = Vec::new();

        let p1 = poll_at(&tmp.path, &mut seen, t0 + 2_000);
        assert!(p1.iter().any(|e| {
            e.session == parent
                && matches!(e.event, ParsedEvent::TaskStarted { started_at_ms } if started_at_ms == t0)
        }));
        assert!(!p1.iter().any(|e| matches!(e.event, ParsedEvent::Completed)));
        all.extend(p1);

        conn.execute(
            "UPDATE orchestration_v2_projection_runs SET status = 'completed' WHERE run_id = 'run-1'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE orchestration_v2_projection_threads SET updated_at = ?1 WHERE thread_id IN ('child-1', 'child-2')",
            rusqlite::params![iso_ms(t1 - 5_000)],
        )
        .unwrap();
        insert_event(
            &conn,
            "evt-run1-done",
            parent,
            "run.updated",
            &iso_ms(t1),
            &run_payload("run-1", 1, "completed", t0, Some(t1)).to_string(),
        );
        let p2 = poll_at(&tmp.path, &mut seen, t1 + 2_000);
        assert!(
            !p2.iter().any(|e| matches!(e.event, ParsedEvent::Completed)),
            "intermediate completion must be suppressed: {p2:?}"
        );
        assert!(
            p2.iter().any(|e| {
                e.session == parent
                    && matches!(
                        &e.event,
                        ParsedEvent::Waiting { activity, started_at_ms }
                            if activity == "Waiting on 2 subagents" && *started_at_ms == Some(t0)
                    )
            }),
            "expected Waiting on 2 subagents: {p2:?}"
        );
        all.extend(p2);

        conn.execute(
            "UPDATE orchestration_v2_projection_subagents SET status = 'completed', completed_at = ?1, completion_delivery_state = 'delivered', updated_at = ?1 WHERE subagent_id = 'sub-1'",
            rusqlite::params![iso_ms(t2)],
        )
        .unwrap();
        conn.execute(
            "UPDATE orchestration_v2_projection_threads SET updated_at = ?1 WHERE thread_id = 'child-1'",
            rusqlite::params![iso_ms(t2)],
        )
        .unwrap();
        insert_run("run-2", 2, "running", t2, None);
        insert_event(
            &conn,
            "evt-run2-start",
            parent,
            "run.created",
            &iso_ms(t2),
            &run_payload("run-2", 2, "running", t2, None).to_string(),
        );
        let p3 = poll_at(&tmp.path, &mut seen, t2 + 2_000);
        assert!(!p3.iter().any(|e| matches!(e.event, ParsedEvent::Completed)));
        assert!(
            p3.iter().any(|e| {
                e.session == parent
                    && matches!(e.event, ParsedEvent::TaskStarted { started_at_ms } if started_at_ms == t0)
            }),
            "workStartedAt should preserve continuous duration: {p3:?}"
        );
        all.extend(p3);

        conn.execute(
            "UPDATE orchestration_v2_projection_runs SET status = 'completed' WHERE run_id = 'run-2'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE orchestration_v2_projection_threads SET updated_at = ?1 WHERE thread_id = 'child-2'",
            rusqlite::params![iso_ms(t3 - 1_000)],
        )
        .unwrap();
        insert_event(
            &conn,
            "evt-run2-done",
            parent,
            "run.updated",
            &iso_ms(t3),
            &run_payload("run-2", 2, "completed", t2, Some(t3)).to_string(),
        );
        let p4 = poll_at(&tmp.path, &mut seen, t3 + 2_000);
        assert!(
            !p4.iter().any(|e| matches!(e.event, ParsedEvent::Completed)),
            "intermediate wake completion must be suppressed: {p4:?}"
        );
        assert!(
            p4.iter().any(|e| {
                e.session == parent
                    && matches!(
                        &e.event,
                        ParsedEvent::Waiting { activity, started_at_ms }
                            if activity == "Waiting on subagent" && *started_at_ms == Some(t0)
                    )
            }),
            "expected Waiting on subagent: {p4:?}"
        );
        all.extend(p4);

        conn.execute(
            "UPDATE orchestration_v2_projection_subagents SET status = 'completed', completed_at = ?1, completion_delivery_state = 'delivered', updated_at = ?1 WHERE subagent_id = 'sub-2'",
            rusqlite::params![iso_ms(t4)],
        )
        .unwrap();
        conn.execute(
            "UPDATE orchestration_v2_projection_threads SET updated_at = ?1 WHERE thread_id = 'child-2'",
            rusqlite::params![iso_ms(t4)],
        )
        .unwrap();
        insert_run("run-3", 3, "running", t4, None);
        insert_event(
            &conn,
            "evt-run3-start",
            parent,
            "run.created",
            &iso_ms(t4),
            &run_payload("run-3", 3, "running", t4, None).to_string(),
        );
        let p5 = poll_at(&tmp.path, &mut seen, t4 + 2_000);
        assert!(!p5.iter().any(|e| matches!(e.event, ParsedEvent::Completed)));
        assert!(p5.iter().any(|e| {
            e.session == parent
                && matches!(e.event, ParsedEvent::TaskStarted { started_at_ms } if started_at_ms == t0)
        }));
        all.extend(p5);

        conn.execute(
            "UPDATE orchestration_v2_projection_runs SET status = 'completed' WHERE run_id = 'run-3'",
            [],
        )
        .unwrap();
        insert_event(
            &conn,
            "evt-run3-done",
            parent,
            "run.updated",
            &iso_ms(t5),
            &run_payload("run-3", 3, "completed", t4, Some(t5)).to_string(),
        );
        let p6 = poll_at(&tmp.path, &mut seen, t5 + 2_000);
        assert!(
            p6.iter()
                .any(|e| { e.session == parent && matches!(e.event, ParsedEvent::Completed) })
        );
        all.extend(p6);

        let completed_count = all
            .iter()
            .filter(|e| e.session == parent && matches!(e.event, ParsedEvent::Completed))
            .count();
        assert_eq!(
            completed_count, 1,
            "only the final wake run may emit Completed: {all:?}"
        );
        let waiting_activities: Vec<&str> = all
            .iter()
            .filter_map(|e| match &e.event {
                ParsedEvent::Waiting { activity, .. } if e.session == parent => {
                    Some(activity.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            waiting_activities,
            vec!["Waiting on 2 subagents", "Waiting on subagent"]
        );

        let history = recent_completed_runs(&tmp.dir, 10);
        assert_eq!(
            history.len(),
            1,
            "wake chain must collapse to one history entry: {history:?}"
        );
        assert_eq!(history[0].started_at_ms, t0);
        assert_eq!(history[0].completed_at_ms, t5);
        assert_eq!(history[0].duration_ms, (t5 - t0) as u64);
    }

    #[test]
    fn subagent_wait_status_delivery_stale_and_schema_matrix() {
        let tmp = TempDb::new("subagent-wait-matrix");
        let conn = tmp.conn();
        conn.execute_batch(
            "ALTER TABLE orchestration_v2_projection_threads ADD COLUMN updated_at TEXT;
             ALTER TABLE orchestration_v2_projection_threads ADD COLUMN archived_at TEXT;
             ALTER TABLE orchestration_v2_projection_threads ADD COLUMN deleted_at TEXT;
             CREATE TABLE orchestration_v2_projection_subagents (
                subagent_id TEXT,
                thread_id TEXT,
                child_thread_id TEXT,
                status TEXT,
                started_at TEXT,
                completed_at TEXT,
                updated_at TEXT,
                completion_delivery_state TEXT,
                payload_json TEXT
             );
             CREATE TABLE orchestration_v2_projection_runs (
                run_id TEXT,
                thread_id TEXT,
                status TEXT,
                requested_at TEXT
             );",
        )
        .unwrap();

        let now = crate::now_ms();
        let fresh = iso_ms(now - 60_000);
        let stale = iso_ms(now - 46 * 60_000);

        let insert_thread = |thread_id: &str,
                             updated_at: Option<&str>,
                             archived_at: Option<&str>,
                             deleted_at: Option<&str>| {
            conn.execute(
                "INSERT OR REPLACE INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json, updated_at, archived_at, deleted_at) VALUES (?1, 'proj-1', ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    thread_id,
                    format!(r#"{{"id":"{thread_id}"}}"#),
                    updated_at,
                    archived_at,
                    deleted_at
                ],
            )
            .unwrap();
        };
        let insert_subagent = |subagent_id: &str,
                               parent: &str,
                               child: &str,
                               status: &str,
                               started: Option<&str>,
                               completed: Option<&str>,
                               updated: Option<&str>,
                               delivery: Option<&str>,
                               payload: &str| {
            conn.execute(
                "INSERT INTO orchestration_v2_projection_subagents (subagent_id, thread_id, child_thread_id, status, started_at, completed_at, updated_at, completion_delivery_state, payload_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                rusqlite::params![
                    subagent_id,
                    parent,
                    child,
                    status,
                    started,
                    completed,
                    updated,
                    delivery,
                    payload
                ],
            )
            .unwrap();
        };
        let insert_run = |run_id: &str, thread_id: &str, status: &str, requested_at: &str| {
            conn.execute(
                "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, status, requested_at) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![run_id, thread_id, status, requested_at],
            )
            .unwrap();
        };

        for status in ["preparing", "starting", "pending", "running", "waiting"] {
            insert_subagent(
                &format!("s-{status}"),
                &format!("p-{status}"),
                &format!("c-{status}"),
                status,
                Some(&fresh),
                None,
                Some(&fresh),
                None,
                "{}",
            );
        }
        insert_subagent(
            "s-idle",
            "p-idle",
            "c-idle",
            "idle",
            Some(&fresh),
            None,
            Some(&fresh),
            None,
            "{}",
        );
        insert_subagent(
            "s-done",
            "p-done",
            "c-done",
            "completed",
            Some(&fresh),
            Some(&fresh),
            Some(&fresh),
            None,
            "{}",
        );
        insert_subagent(
            "s-running-done",
            "p-running-done",
            "c-running-done",
            "running",
            Some(&fresh),
            Some(&fresh),
            Some(&fresh),
            None,
            "{}",
        );

        for state in [
            "pending",
            "claimed",
            "delivered",
            "acknowledged",
            "disposed",
        ] {
            insert_subagent(
                &format!("s-delivery-{state}"),
                &format!("p-delivery-{state}"),
                &format!("c-delivery-{state}"),
                "completed",
                Some(&fresh),
                Some(&fresh),
                Some(&fresh),
                Some(state),
                "{}",
            );
        }
        insert_subagent(
            "s-payload-pending",
            "p-payload-pending",
            "c-payload-pending",
            "completed",
            Some(&fresh),
            Some(&fresh),
            Some(&fresh),
            None,
            r#"{"completionDelivery":{"state":"pending"}}"#,
        );
        insert_subagent(
            "s-payload-ack",
            "p-payload-ack",
            "c-payload-ack",
            "completed",
            Some(&fresh),
            Some(&fresh),
            Some(&fresh),
            None,
            r#"{"completionDelivery":{"state":"acknowledged"}}"#,
        );

        insert_thread("c-stale", Some(&stale), None, None);
        insert_subagent(
            "s-stale",
            "p-stale",
            "c-stale",
            "running",
            Some(&stale),
            None,
            Some(&stale),
            None,
            "{}",
        );
        insert_run("r-stale", "c-stale", "running", &stale);

        insert_thread("c-live-child", Some(&fresh), None, None);
        insert_subagent(
            "s-live-child",
            "p-live-child",
            "c-live-child",
            "running",
            Some(&stale),
            None,
            Some(&stale),
            None,
            "{}",
        );
        insert_run("r-live-child", "c-live-child", "running", &stale);

        insert_thread("c-live-run", Some(&stale), None, None);
        insert_subagent(
            "s-live-run",
            "p-live-run",
            "c-live-run",
            "running",
            Some(&stale),
            None,
            Some(&stale),
            None,
            "{}",
        );
        insert_run("r-live-run", "c-live-run", "running", &fresh);

        insert_thread("nested-parent", Some(&fresh), None, None);
        insert_subagent(
            "s-root",
            "p-root",
            "nested-parent",
            "running",
            Some(&fresh),
            None,
            Some(&fresh),
            None,
            "{}",
        );
        insert_subagent(
            "s-nested",
            "nested-parent",
            "c-nested",
            "running",
            Some(&fresh),
            None,
            Some(&fresh),
            None,
            "{}",
        );

        insert_thread("p-archived", Some(&fresh), Some(&fresh), None);
        insert_subagent(
            "s-archived",
            "p-archived",
            "c-archived",
            "running",
            Some(&fresh),
            None,
            Some(&fresh),
            None,
            "{}",
        );
        insert_thread("p-deleted", Some(&fresh), None, Some(&fresh));
        insert_subagent(
            "s-deleted",
            "p-deleted",
            "c-deleted",
            "running",
            Some(&fresh),
            None,
            Some(&fresh),
            None,
            "{}",
        );

        let subagent_threads = load_subagent_threads(&conn);
        let waits = load_active_subagent_waits(&conn, &subagent_threads, now);

        for status in ["preparing", "starting", "pending", "running", "waiting"] {
            assert!(
                waits.contains_key(&format!("p-{status}")),
                "active status {status} should hold parent: {waits:?}"
            );
        }
        assert!(
            !waits.contains_key("p-idle"),
            "idle must be ignored: {waits:?}"
        );
        assert!(!waits.contains_key("p-done"));
        assert!(!waits.contains_key("p-running-done"));

        assert!(waits.contains_key("p-delivery-pending"));
        assert!(waits.contains_key("p-delivery-claimed"));
        assert!(!waits.contains_key("p-delivery-delivered"));
        assert!(!waits.contains_key("p-delivery-acknowledged"));
        assert!(!waits.contains_key("p-delivery-disposed"));
        assert!(waits.contains_key("p-payload-pending"));
        assert!(!waits.contains_key("p-payload-ack"));

        assert!(
            !waits.contains_key("p-stale"),
            "stale wait must be dropped: {waits:?}"
        );
        assert!(
            waits.contains_key("p-live-child"),
            "fresh child thread update keeps wait alive"
        );
        assert!(
            waits.contains_key("p-live-run"),
            "fresh child run request keeps wait alive"
        );
        assert_eq!(
            waits.get("p-root").map(|wait| wait.activity.as_str()),
            Some("Waiting on 2 subagents"),
            "nested subagents should roll up to the root parent: {waits:?}"
        );
        assert!(!waits.contains_key("p-archived"));
        assert!(!waits.contains_key("p-deleted"));

        conn.execute_batch(
            "DROP TABLE orchestration_v2_projection_subagents;
             CREATE TABLE orchestration_v2_projection_subagents (
                thread_id TEXT,
                status TEXT
             );
             INSERT INTO orchestration_v2_projection_subagents (thread_id, status) VALUES ('p-min', 'running');",
        )
        .unwrap();
        let minimal = load_active_subagent_waits(&conn, &HashSet::new(), now);
        assert_eq!(minimal.len(), 1);
        assert_eq!(minimal["p-min"].activity, "Waiting on subagent");
        assert_eq!(minimal["p-min"].started_at_ms, None);

        conn.execute_batch(
            "DROP TABLE orchestration_v2_projection_subagents;
             CREATE TABLE orchestration_v2_projection_subagents (
                subagent_id TEXT,
                thread_id TEXT,
                child_thread_id TEXT
             );
             INSERT INTO orchestration_v2_projection_subagents (subagent_id, thread_id, child_thread_id) VALUES ('s-legacy', 'p-legacy', 'c-legacy');",
        )
        .unwrap();
        assert!(load_active_subagent_waits(&conn, &HashSet::new(), now).is_empty());

        conn.execute_batch("DROP TABLE orchestration_v2_projection_subagents;")
            .unwrap();
        assert!(load_active_subagent_waits(&conn, &HashSet::new(), now).is_empty());
    }

    #[test]
    fn subagent_wait_priority_with_pr_watch_and_runtime_requests() {
        let tmp = TempDb::new("subagent-wait-priority");
        let conn = tmp.conn();
        conn.execute_batch(
            "CREATE TABLE orchestration_v2_projection_subagents (
                subagent_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                child_thread_id TEXT,
                status TEXT,
                started_at TEXT,
                completed_at TEXT,
                updated_at TEXT,
                completion_delivery_state TEXT
             );
             CREATE TABLE orchestration_v2_projection_runtime_requests (
                runtime_request_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at TEXT NOT NULL
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects (project_id, workspace_root) VALUES (?1, ?2)",
            rusqlite::params!["proj-1", r"C:\Users\Alice\Documents\Discodex"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json) VALUES (?1, ?2, ?3)",
            rusqlite::params![
                "parent-1",
                "proj-1",
                r#"{"id":"parent-1","pullRequests":[{"number":16,"snapshot":{"state":"open","syncedAt":"2026-12-20T12:00:00.000Z"},"watch":{"startedAt":"2026-12-20T11:59:00.000Z","until":"merged"}}]}"#
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_subagents (subagent_id, thread_id, child_thread_id, status, started_at, completed_at, updated_at, completion_delivery_state) VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, NULL)",
            rusqlite::params![
                "sub-1",
                "parent-1",
                "child-1",
                "running",
                "2026-12-20T12:00:00.000Z",
                "2026-12-20T12:00:00.000Z"
            ],
        )
        .unwrap();

        let t0 = parse_timestamp_str("2026-12-20T12:00:00.000Z").unwrap();
        let watch_start = parse_timestamp_str("2026-12-20T11:59:00.000Z").unwrap();
        let mut seen = HashSet::new();

        let subagent = poll_at(&tmp.path, &mut seen, t0 + 2_000);
        assert!(subagent.iter().any(|e| {
            e.session == "parent-1"
                && matches!(
                    &e.event,
                    ParsedEvent::Waiting { activity, started_at_ms }
                        if activity == "Waiting on subagent" && *started_at_ms == Some(t0)
                )
        }));
        assert!(!subagent.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::Waiting { activity, .. } if activity == "Watching PR #16"
        )));

        conn.execute(
            "UPDATE orchestration_v2_projection_subagents SET status = 'completed', completed_at = '2026-12-20T12:00:05.000Z', completion_delivery_state = 'acknowledged' WHERE subagent_id = 'sub-1'",
            [],
        )
        .unwrap();
        let pr_watch = poll_at(&tmp.path, &mut seen, t0 + 10_000);
        assert!(pr_watch.iter().any(|e| {
            e.session == "parent-1"
                && matches!(
                    &e.event,
                    ParsedEvent::Waiting { activity, started_at_ms }
                        if activity == "Watching PR #16" && *started_at_ms == Some(watch_start)
                )
        }));
        assert!(
            !pr_watch
                .iter()
                .any(|e| matches!(e.event, ParsedEvent::WaitEnded))
        );

        conn.execute(
            "UPDATE orchestration_v2_projection_subagents SET status = 'running', completed_at = NULL, completion_delivery_state = NULL, started_at = '2026-12-20T12:00:12.000Z', updated_at = '2026-12-20T12:00:12.000Z' WHERE subagent_id = 'sub-1'",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runtime_requests (runtime_request_id, thread_id, kind, status, created_at) VALUES ('req-1', 'parent-1', 'approval', 'pending', '2026-12-20T12:00:12.000Z')",
            [],
        )
        .unwrap();
        let pending = poll_at(&tmp.path, &mut seen, t0 + 15_000);
        assert!(pending.iter().any(|e| {
            e.session == "parent-1"
                && matches!(&e.event, ParsedEvent::WaitingForInput { activity } if activity == "Needs approval")
        }));
        assert!(!pending.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::Waiting { .. } | ParsedEvent::WaitEnded
        )));

        conn.execute(
            "UPDATE orchestration_v2_projection_runtime_requests SET status = 'resolved' WHERE runtime_request_id = 'req-1'",
            [],
        )
        .unwrap();
        let restored = poll_at(&tmp.path, &mut seen, t0 + 20_000);
        assert!(!restored.iter().any(|e| matches!(
            &e.event,
            ParsedEvent::Thinking { .. } | ParsedEvent::WaitEnded
        )));
        assert!(restored.iter().any(|e| {
            e.session == "parent-1"
                && matches!(
                    &e.event,
                    ParsedEvent::Waiting { activity, .. } if activity == "Waiting on subagent"
                )
        }));
    }

    #[test]
    fn same_batch_intermediate_completion_and_wait_ended_without_wake() {
        let tmp = TempDb::new("subagent-wait-same-batch");
        let conn = tmp.conn();
        conn.execute_batch(
            "ALTER TABLE orchestration_v2_projection_threads ADD COLUMN updated_at TEXT;
             CREATE TABLE orchestration_v2_projection_subagents (
                subagent_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                child_thread_id TEXT,
                status TEXT,
                started_at TEXT,
                completed_at TEXT,
                updated_at TEXT,
                completion_delivery_state TEXT,
                payload_json TEXT
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects (project_id, workspace_root) VALUES (?1, ?2)",
            rusqlite::params!["proj-1", r"C:\Users\Alice\Documents\Discodex"],
        )
        .unwrap();
        let t0 = crate::now_ms() - 600_000;
        for thread_id in ["parent-a", "parent-b", "child-b"] {
            conn.execute(
                "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json, updated_at) VALUES (?1, 'proj-1', ?2, ?3)",
                rusqlite::params![
                    thread_id,
                    format!(r#"{{"id":"{thread_id}"}}"#),
                    iso_ms(t0)
                ],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO orchestration_v2_projection_subagents (subagent_id, thread_id, child_thread_id, status, started_at, completed_at, updated_at, completion_delivery_state, payload_json) VALUES ('sub-b', 'parent-b', 'child-b', 'running', ?1, NULL, ?1, NULL, '{}')",
            rusqlite::params![iso_ms(t0)],
        )
        .unwrap();

        let mut seen = HashSet::new();
        let first = poll_at(&tmp.path, &mut seen, t0 + 2_000);
        assert!(first.iter().any(|e| {
            e.session == "parent-b"
                && matches!(
                    &e.event,
                    ParsedEvent::Waiting { activity, .. } if activity == "Waiting on subagent"
                )
        }));

        insert_event(
            &conn,
            "evt-a1",
            "parent-a",
            "run.updated",
            &iso_ms(t0 + 10_000),
            &format!(
                r#"{{"id":"run-1","threadId":"parent-a","status":"completed","workStartedAt":"{}","startedAt":"{}","completedAt":"{}"}}"#,
                iso_ms(t0),
                iso_ms(t0),
                iso_ms(t0 + 10_000)
            ),
        );
        insert_event(
            &conn,
            "evt-a2",
            "parent-a",
            "run.updated",
            &iso_ms(t0 + 10_000),
            &format!(
                r#"{{"id":"run-2","threadId":"parent-a","status":"running","workStartedAt":"{}","startedAt":"{}"}}"#,
                iso_ms(t0),
                iso_ms(t0 + 10_000)
            ),
        );
        insert_event(
            &conn,
            "evt-a3",
            "parent-a",
            "run.updated",
            &iso_ms(t0 + 20_000),
            &format!(
                r#"{{"id":"run-2","threadId":"parent-a","status":"completed","workStartedAt":"{}","startedAt":"{}","completedAt":"{}"}}"#,
                iso_ms(t0),
                iso_ms(t0 + 10_000),
                iso_ms(t0 + 20_000)
            ),
        );

        let batch = poll_at(&tmp.path, &mut seen, t0 + 22_000);
        let completed_a = batch
            .iter()
            .filter(|e| e.session == "parent-a" && matches!(e.event, ParsedEvent::Completed))
            .count();
        assert_eq!(completed_a, 1, "only final completion may emit: {batch:?}");
        assert!(batch.iter().any(|e| {
            e.session == "parent-a"
                && matches!(e.event, ParsedEvent::TaskStarted { started_at_ms } if started_at_ms == t0)
        }));

        conn.execute(
            "UPDATE orchestration_v2_projection_subagents SET status = 'completed', completed_at = ?1, completion_delivery_state = 'delivered', updated_at = ?1 WHERE subagent_id = 'sub-b'",
            rusqlite::params![iso_ms(t0 + 25_000)],
        )
        .unwrap();
        let ended = poll_at(&tmp.path, &mut seen, t0 + 30_000);
        assert!(
            ended
                .iter()
                .any(|e| e.session == "parent-b" && matches!(e.event, ParsedEvent::WaitEnded))
        );
        assert!(
            !ended
                .iter()
                .any(|e| e.session == "parent-b" && matches!(e.event, ParsedEvent::Completed))
        );
    }

    #[test]
    fn delegated_task_thread_ids_are_filtered_without_projection_metadata() {
        let tmp = TempDb::new("delegated-task-filter");
        let conn = tmp.conn();
        conn.execute(
            "INSERT INTO projection_projects (project_id, workspace_root) VALUES (?1, ?2)",
            rusqlite::params!["proj-1", r"C:\Users\Alice\Documents\Discodex"],
        )
        .unwrap();
        for thread_id in [
            "parent-1",
            "thread:delegated-task:abc123",
            "thread:delegated-taskish:control",
        ] {
            conn.execute(
                "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json) VALUES (?1, 'proj-1', ?2)",
                rusqlite::params![thread_id, format!(r#"{{"id":"{thread_id}"}}"#)],
            )
            .unwrap();
        }
        let t0 = "2026-12-20T12:00:00.000Z";
        insert_event(
            &conn,
            "evt-parent",
            "parent-1",
            "run.updated",
            t0,
            r#"{"id":"run-parent","threadId":"parent-1","status":"running","startedAt":"2026-12-20T12:00:00.000Z"}"#,
        );
        insert_event(
            &conn,
            "evt-delegated",
            "thread:delegated-task:abc123",
            "run.updated",
            "2026-12-20T12:00:10.000Z",
            r#"{"id":"run-delegated","threadId":"thread:delegated-task:abc123","status":"completed","startedAt":"2026-12-20T12:00:00.000Z","completedAt":"2026-12-20T12:00:05.000Z"}"#,
        );
        insert_event(
            &conn,
            "evt-control",
            "thread:delegated-taskish:control",
            "run.updated",
            "2026-12-20T12:00:10.000Z",
            r#"{"id":"run-control","threadId":"thread:delegated-taskish:control","status":"completed","startedAt":"2026-12-20T12:00:00.000Z","completedAt":"2026-12-20T12:00:10.000Z"}"#,
        );

        assert!(is_subagent_thread_id("thread:delegated-task:abc123"));
        assert!(!is_subagent_thread_id("thread:delegated-taskish:control"));

        let now = parse_timestamp_str("2026-12-20T12:00:15.000Z").unwrap();
        let mut seen = HashSet::new();
        let polled = poll_at(&tmp.path, &mut seen, now);
        assert!(
            polled
                .iter()
                .all(|e| e.session != "thread:delegated-task:abc123"),
            "delegated-task thread must be filtered without metadata: {polled:?}"
        );
        assert!(polled.iter().any(|e| {
            e.session == "thread:delegated-taskish:control"
                && matches!(e.event, ParsedEvent::Completed)
        }));
        assert!(polled.iter().any(|e| {
            e.session == "parent-1" && matches!(e.event, ParsedEvent::TaskStarted { .. })
        }));

        let history = recent_completed_runs(&tmp.dir, 10);
        assert_eq!(
            history.len(),
            1,
            "only the control thread belongs in history: {history:?}"
        );
        assert_eq!(history[0].duration_ms, 10_000);
    }

    #[test]
    fn claimed_delivery_does_not_swallow_final_wake_completion_and_preserves_prior_chain_history() {
        let tmp = TempDb::new("claimed-delivery-and-chains");
        let conn = tmp.conn();
        conn.execute_batch(
            "ALTER TABLE orchestration_v2_projection_threads ADD COLUMN updated_at TEXT;
             CREATE TABLE orchestration_v2_projection_subagents (
                subagent_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                run_id TEXT,
                child_thread_id TEXT,
                status TEXT,
                started_at TEXT,
                completed_at TEXT,
                updated_at TEXT,
                completion_delivery_state TEXT,
                payload_json TEXT
             );
             CREATE TABLE orchestration_v2_projection_runs (
                run_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                ordinal INTEGER,
                status TEXT,
                requested_at TEXT,
                completed_at TEXT,
                payload_json TEXT
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects (project_id, workspace_root) VALUES (?1, ?2)",
            rusqlite::params!["proj-1", r"C:\Users\Alice\Documents\Discodex"],
        )
        .unwrap();

        let now = crate::now_ms();
        let t0 = now - 300_000;
        let t1 = now - 240_000;
        let t2 = now - 200_000;
        let t3 = now - 180_000;
        let t4 = now - 60_000;
        let t5 = now - 40_000;

        for tid in ["parent-1", "child-1", "child-2"] {
            conn.execute(
                "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json, updated_at) VALUES (?1, 'proj-1', ?2, ?3)",
                rusqlite::params![tid, format!(r#"{{"id":"{tid}"}}"#), iso_ms(t5)],
            )
            .unwrap();
        }

        // Chain 1: run-1 has ONLY startedAt = t0 (no workStartedAt, matching real T3 ordinal 1).
        let run1_payload = serde_json::json!({
            "id": "run-1",
            "threadId": "parent-1",
            "ordinal": 1,
            "status": "completed",
            "startedAt": iso_ms(t0),
            "completedAt": iso_ms(t1),
        });
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, status, requested_at, completed_at, payload_json) VALUES ('run-1', 'parent-1', 1, 'completed', ?1, ?2, ?3)",
            rusqlite::params![iso_ms(t0), iso_ms(t1), run1_payload.to_string()],
        )
        .unwrap();
        insert_event(
            &conn,
            "e-r1-done",
            "parent-1",
            "run.updated",
            &iso_ms(t1),
            &run1_payload.to_string(),
        );

        // Child 1 completed and entered `claimed` delivery; wake run-2 (workStartedAt = t0) completes
        // BEFORE T3 transitions `claimed` -> `delivered` (0.5-3.3s later).
        conn.execute(
            "INSERT INTO orchestration_v2_projection_subagents (subagent_id, thread_id, run_id, child_thread_id, status, started_at, completed_at, updated_at, completion_delivery_state, payload_json) VALUES ('sub-1', 'parent-1', 'run-1', 'child-1', 'completed', ?1, ?2, ?2, 'claimed', '{}')",
            rusqlite::params![iso_ms(t0 + 5_000), iso_ms(t2)],
        )
        .unwrap();
        let run2_start = serde_json::json!({
            "id": "run-2",
            "threadId": "parent-1",
            "ordinal": 2,
            "status": "running",
            "startedAt": iso_ms(t2),
            "workStartedAt": iso_ms(t0),
        });
        let run2_done = serde_json::json!({
            "id": "run-2",
            "threadId": "parent-1",
            "ordinal": 2,
            "status": "completed",
            "startedAt": iso_ms(t2),
            "workStartedAt": iso_ms(t0),
            "completedAt": iso_ms(t3),
        });
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, status, requested_at, completed_at, payload_json) VALUES ('run-2', 'parent-1', 2, 'completed', ?1, ?2, ?3)",
            rusqlite::params![iso_ms(t2), iso_ms(t3), run2_done.to_string()],
        )
        .unwrap();
        insert_event(
            &conn,
            "e-r2-start",
            "parent-1",
            "run.created",
            &iso_ms(t2),
            &run2_start.to_string(),
        );
        insert_event(
            &conn,
            "e-r2-done",
            "parent-1",
            "run.updated",
            &iso_ms(t3),
            &run2_done.to_string(),
        );

        let mut seen = HashSet::new();
        let p1 = poll_at(&tmp.path, &mut seen, t3 + 1_000);
        let completed_count = p1
            .iter()
            .filter(|e| e.session == "parent-1" && matches!(e.event, ParsedEvent::Completed))
            .count();
        assert_eq!(
            completed_count, 1,
            "final wake run-2 must emit Completed even while sub-1 is still claimed (and run-1 must stay suppressed): {p1:?}"
        );
        let history_claimed = recent_completed_runs(&tmp.dir, 10);
        assert_eq!(
            history_claimed.len(),
            1,
            "claimed delivery must retain the final continuation in history: {history_claimed:?}"
        );
        assert_eq!(history_claimed[0].started_at_ms, t0);
        assert_eq!(history_claimed[0].completed_at_ms, t3);

        conn.execute(
            "UPDATE orchestration_v2_projection_subagents SET completion_delivery_state = 'delivered' WHERE subagent_id = 'sub-1'",
            [],
        )
        .unwrap();
        let run3_done = serde_json::json!({
            "id": "run-3",
            "threadId": "parent-1",
            "ordinal": 3,
            "status": "completed",
            "startedAt": iso_ms(t4),
            "completedAt": iso_ms(t5),
        });
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, status, requested_at, completed_at, payload_json) VALUES ('run-3', 'parent-1', 3, 'completed', ?1, ?2, ?3)",
            rusqlite::params![iso_ms(t4), iso_ms(t5), run3_done.to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_subagents (subagent_id, thread_id, run_id, child_thread_id, status, started_at, completed_at, updated_at, completion_delivery_state, payload_json) VALUES ('sub-2', 'parent-1', 'run-3', 'child-2', 'running', ?1, NULL, ?2, NULL, '{}')",
            rusqlite::params![iso_ms(t4 + 5_000), iso_ms(t5)],
        )
        .unwrap();
        insert_event(
            &conn,
            "e-r3-done",
            "parent-1",
            "run.updated",
            &iso_ms(t5),
            &run3_done.to_string(),
        );

        let p2 = poll_at(&tmp.path, &mut seen, now);
        assert!(
            !p2.iter()
                .any(|e| e.session == "parent-1" && matches!(e.event, ParsedEvent::Completed)),
            "run-3 completion must be suppressed while sub-2 is running: {p2:?}"
        );
        assert!(
            p2.iter().any(|e| {
                e.session == "parent-1"
                    && matches!(
                        &e.event,
                        ParsedEvent::Waiting { activity, started_at_ms }
                            if activity == "Waiting on subagent" && *started_at_ms == Some(t4)
                    )
            }),
            "new user turn wait must start at run-3 startedAt (t4), not Chain 1 workStartedAt (t0): {p2:?}"
        );

        let history = recent_completed_runs(&tmp.dir, 10);
        assert_eq!(
            history.len(),
            1,
            "Chain 1 must stay visible while in-progress Chain 2 is hidden: {history:?}"
        );
        assert_eq!(history[0].started_at_ms, t0);
        assert_eq!(history[0].completed_at_ms, t3);
        assert_eq!(history[0].duration_ms, (t3 - t0) as u64);
    }

    #[test]
    fn stale_owning_run_reemission_and_provider_turn_without_run_id_are_suppressed() {
        let tmp = TempDb::new("stale-owning-run-and-provider-turn");
        let conn = tmp.conn();
        conn.execute_batch(
            "ALTER TABLE orchestration_v2_projection_threads ADD COLUMN updated_at TEXT;
             CREATE TABLE orchestration_v2_projection_subagents (
                subagent_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                run_id TEXT,
                child_thread_id TEXT,
                status TEXT,
                started_at TEXT,
                completed_at TEXT,
                updated_at TEXT,
                completion_delivery_state TEXT,
                payload_json TEXT
             );
             CREATE TABLE orchestration_v2_projection_runs (
                run_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                ordinal INTEGER,
                status TEXT,
                requested_at TEXT,
                completed_at TEXT,
                payload_json TEXT
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects (project_id, workspace_root) VALUES ('proj-1', ?1)",
            [r"C:\Users\Alice\Documents\Discodex"],
        )
        .unwrap();

        let now = crate::now_ms();
        let t0 = now - 180_000;
        let t1 = now - 120_000;
        let t2 = now - 60_000;
        let t3 = now - 10_000;

        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json, updated_at) VALUES ('parent-1', 'proj-1', '{\"id\":\"parent-1\"}', ?1)",
            [iso_ms(t3)],
        )
        .unwrap();

        // Chain 1: ordinal 1 (owning) -> ordinal 2 (final wake). T3 later re-emits ordinal 1
        // terminal after subagent delivery settles (highest sequence in orchestration_events).
        let run1_done = serde_json::json!({
            "id": "run-1",
            "threadId": "parent-1",
            "ordinal": 1,
            "status": "completed",
            "startedAt": iso_ms(t0),
            "completedAt": iso_ms(t1),
        });
        let run2_done = serde_json::json!({
            "id": "run-2",
            "threadId": "parent-1",
            "ordinal": 2,
            "status": "completed",
            "startedAt": iso_ms(t2),
            "workStartedAt": iso_ms(t0),
            "completedAt": iso_ms(t3),
        });
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, status, requested_at, completed_at, payload_json) VALUES ('run-1', 'parent-1', 1, 'completed', ?1, ?2, ?3)",
            rusqlite::params![iso_ms(t0), iso_ms(t1), run1_done.to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, status, requested_at, completed_at, payload_json) VALUES ('run-2', 'parent-1', 2, 'completed', ?1, ?2, ?3)",
            rusqlite::params![iso_ms(t2), iso_ms(t3), run2_done.to_string()],
        )
        .unwrap();
        insert_event(
            &conn,
            "e-r2-done",
            "parent-1",
            "run.updated",
            &iso_ms(t3),
            &run2_done.to_string(),
        );
        insert_event(
            &conn,
            "e-r1-stale-reemit",
            "parent-1",
            "run.updated",
            &iso_ms(t3 + 1_000),
            &run1_done.to_string(),
        );

        let mut seen = HashSet::new();
        let polled = poll_at(&tmp.path, &mut seen, now);
        let completed_count = polled
            .iter()
            .filter(|e| e.session == "parent-1" && matches!(e.event, ParsedEvent::Completed))
            .count();
        assert_eq!(
            completed_count, 1,
            "stale re-emitted ordinal 1 must be suppressed while ordinal 2 completes once: {polled:?}"
        );

        let history = recent_completed_runs(&tmp.dir, 10);
        assert_eq!(history.len(), 1);
        assert_eq!(
            history[0].completed_at_ms, t3,
            "history must keep ordinal 2 completion rather than stale re-emitted ordinal 1"
        );

        // Another run (ordinal 3) starts running; provider-turn.updated (no runId) and a stale
        // terminal from an unrelated older run must not emit TerminalCandidate or Completed.
        let run3_running = serde_json::json!({
            "id": "run-3",
            "threadId": "parent-1",
            "ordinal": 3,
            "status": "running",
            "startedAt": iso_ms(now),
        });
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, status, requested_at, completed_at, payload_json) VALUES ('run-3', 'parent-1', 3, 'running', ?1, NULL, ?2)",
            rusqlite::params![iso_ms(now), run3_running.to_string()],
        )
        .unwrap();
        insert_event(
            &conn,
            "e-pt-done",
            "parent-1",
            "provider-turn.updated",
            &iso_ms(now + 100),
            r#"{"id":"pt-old","status":"completed"}"#,
        );
        insert_event(
            &conn,
            "e-old-other-run",
            "parent-1",
            "run.updated",
            &iso_ms(now + 200),
            r#"{"id":"run-0","threadId":"parent-1","ordinal":0,"status":"failed","startedAt":"2026-12-20T00:00:00.000Z"}"#,
        );

        let polled2 = poll_at(&tmp.path, &mut seen, now + 500);
        assert!(
            !polled2.iter().any(|e| matches!(
                e.event,
                ParsedEvent::Completed | ParsedEvent::TerminalCandidate
            )),
            "provider-turn.updated without runId and stale run terminal must be suppressed while run-3 is active: {polled2:?}"
        );
    }

    #[test]
    fn t3_delegate_and_task_status_tools_do_not_trigger_waiting_for_input_and_interrupted_finishes()
    {
        for tool in [
            "t3-code.delegate_task",
            "t3-code-direct.delegate_task",
            "t3-code.task_status",
            "t3-code.task_cancel",
        ] {
            let payload = serde_json::json!({
                "id": "call-1",
                "type": "dynamic_tool",
                "toolName": tool,
                "status": "running",
                "input": {}
            });
            let events = translate_turn_item(&payload);
            assert_eq!(
                events,
                vec![ParsedEvent::TrackedToolStarted {
                    call_id: "call-1".to_string(),
                    activity: ToolActivity::with_file("Running coding agent", None),
                }],
                "tool `{tool}` must classify as Running coding agent"
            );
        }

        let interrupted = serde_json::json!({
            "id": "cmd-1",
            "type": "command_execution",
            "status": "interrupted",
            "input": "cargo test"
        });
        assert_eq!(
            translate_turn_item(&interrupted),
            vec![ParsedEvent::TrackedToolFinished {
                call_id: "cmd-1".to_string(),
            }]
        );
    }

    #[test]
    fn delegated_deepseek_session_matches_alternate_acp_provider_instances() {
        let tmp = TempDb::new("dsh-acp-provider-variants");
        let conn = tmp.conn();
        conn.execute_batch(
            "CREATE TABLE orchestration_v2_projection_provider_threads (
                thread_id TEXT, provider TEXT, payload_json TEXT
             );
             INSERT INTO orchestration_v2_projection_provider_threads VALUES
               ('thread:delegated-task:1', 'acpRegistry_deepseek_harness_dsh_2', '{\"nativeThreadRef\":{\"driver\":\"acpRegistry\",\"nativeId\":\"sess-v2\"}}'),
               ('thread:delegated-task:2', 'custom_acp_instance', '{\"nativeThreadRef\":{\"driver\":\"acpRegistry\",\"nativeId\":\"sess-acp\"}}'),
               ('thread:main-1', 'acpRegistry_deepseek_harness_dsh_2', '{\"nativeThreadRef\":{\"driver\":\"acpRegistry\",\"nativeId\":\"sess-main\"}}');",
        )
        .unwrap();
        drop(conn);

        assert!(is_delegated_deepseek_session(&tmp.dir, "sess-v2"));
        assert!(is_delegated_deepseek_session(&tmp.dir, "sess-acp"));
        assert!(!is_delegated_deepseek_session(&tmp.dir, "sess-main"));
    }

    #[test]
    fn pending_background_task_suppresses_completion_and_preserves_waiting_until_wake_finishes() {
        let tmp = TempDb::new("pending-bg-task-wait");
        let conn = tmp.conn();
        conn.execute_batch(
            "ALTER TABLE orchestration_v2_projection_threads ADD COLUMN updated_at TEXT;
             CREATE TABLE orchestration_v2_projection_runs (
                run_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                ordinal INTEGER,
                status TEXT,
                requested_at TEXT,
                completed_at TEXT,
                payload_json TEXT
             );
             CREATE TABLE orchestration_v2_projection_provider_threads (
                provider_thread_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                owner_node_id TEXT,
                provider TEXT,
                status TEXT,
                last_run_ordinal INTEGER,
                updated_at TEXT,
                payload_json TEXT
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects (project_id, workspace_root) VALUES ('proj-1', ?1)",
            [r"D:\OCD"],
        )
        .unwrap();
        let now = crate::now_ms();
        let t_old_start = now - 300_000;
        let t_old_done = now - 250_000;
        let t_start = now - 90_000;
        let t_bg_pause = now - 50_000;
        let t_wake = now - 15_000;
        let t_done = now - 2_000;

        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json, updated_at) VALUES ('t-ocd', 'proj-1', '{\"id\":\"t-ocd\"}', ?1)",
            [iso_ms(t_bg_pause)],
        )
        .unwrap();

        // Earlier completed chain must remain visible in cold-start history.
        let run23 = serde_json::json!({
            "id": "run:t-ocd:23",
            "threadId": "t-ocd",
            "ordinal": 23,
            "status": "completed",
            "startedAt": iso_ms(t_old_start),
            "completedAt": iso_ms(t_old_done),
        });
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs VALUES ('run:t-ocd:23', 't-ocd', 23, 'completed', ?1, ?2, ?3)",
            rusqlite::params![iso_ms(t_old_start), iso_ms(t_old_done), run23.to_string()],
        )
        .unwrap();
        insert_event(
            &conn,
            "e-23-done",
            "t-ocd",
            "run.updated",
            &iso_ms(t_old_done),
            &run23.to_string(),
        );

        // Run 24 completes while an awaited background command is still pending on provider-thread.
        let run24 = serde_json::json!({
            "id": "run:t-ocd:24",
            "threadId": "t-ocd",
            "ordinal": 24,
            "status": "completed",
            "startedAt": iso_ms(t_start),
            "completedAt": iso_ms(t_bg_pause),
        });
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs VALUES ('run:t-ocd:24', 't-ocd', 24, 'completed', ?1, ?2, ?3)",
            rusqlite::params![iso_ms(t_start), iso_ms(t_bg_pause), run24.to_string()],
        )
        .unwrap();
        let pt_waiting = serde_json::json!({
            "id": "pt-ocd",
            "appThreadId": "t-ocd",
            "status": "idle",
            "lastRunOrdinal": 24,
            "updatedAt": iso_ms(t_bg_pause),
            "pendingBackgroundTasks": [{
                "taskId": "call_bg_1",
                "description": "cargo build --release",
                "awaited": true,
                "kind": "command"
            }]
        });
        conn.execute(
            "INSERT INTO orchestration_v2_projection_provider_threads VALUES ('pt-ocd', 't-ocd', NULL, 'antigravity_3', 'idle', 24, ?1, ?2)",
            rusqlite::params![iso_ms(t_bg_pause), pt_waiting.to_string()],
        )
        .unwrap();
        insert_event(
            &conn,
            "e-24-start",
            "t-ocd",
            "run.updated",
            &iso_ms(t_start),
            &serde_json::json!({
                "id": "run:t-ocd:24",
                "threadId": "t-ocd",
                "ordinal": 24,
                "status": "running",
                "startedAt": iso_ms(t_start),
            })
            .to_string(),
        );
        insert_event(
            &conn,
            "e-24-pt",
            "t-ocd",
            "provider-turn.updated",
            &iso_ms(t_bg_pause),
            &serde_json::json!({
                "id": "turn-24",
                "status": "completed"
            })
            .to_string(),
        );
        insert_event(
            &conn,
            "e-24-done",
            "t-ocd",
            "run.updated",
            &iso_ms(t_bg_pause),
            &run24.to_string(),
        );

        let mut seen = HashSet::new();
        let p1 = poll_at(&tmp.path, &mut seen, t_bg_pause + 1_000);
        assert!(
            !p1.iter().any(|e| matches!(
                e.event,
                ParsedEvent::Completed | ParsedEvent::TerminalCandidate
            )),
            "run 24 completion must be suppressed while pendingBackgroundTasks is awaited: {p1:?}"
        );
        assert!(
            p1.iter().any(|e| matches!(
                &e.event,
                ParsedEvent::Waiting { activity, started_at_ms }
                    if activity == "Waiting on background task" && *started_at_ms == Some(t_start)
            )),
            "expected Waiting on background task anchored at run 24 startedAt: {p1:?}"
        );

        let history_while_waiting = recent_completed_runs(&tmp.dir, 10);
        assert_eq!(
            history_while_waiting.len(),
            1,
            "history must keep completed run 23 and hide in-progress run 24: {history_while_waiting:?}"
        );
        assert_eq!(history_while_waiting[0].completed_at_ms, t_old_done);

        // Background task completes -> wake run 25 starts with workStartedAt = t_start,
        // clears pendingBackgroundTasks, and finishes cleanly at t_done.
        let run25_done = serde_json::json!({
            "id": "run:t-ocd:25",
            "threadId": "t-ocd",
            "ordinal": 25,
            "status": "completed",
            "workStartedAt": iso_ms(t_start),
            "startedAt": iso_ms(t_wake),
            "completedAt": iso_ms(t_done),
        });
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs VALUES ('run:t-ocd:25', 't-ocd', 25, 'completed', ?1, ?2, ?3)",
            rusqlite::params![iso_ms(t_wake), iso_ms(t_done), run25_done.to_string()],
        )
        .unwrap();
        let pt_done = serde_json::json!({
            "id": "pt-ocd",
            "appThreadId": "t-ocd",
            "status": "idle",
            "lastRunOrdinal": 25,
            "updatedAt": iso_ms(t_done),
            "pendingBackgroundTasks": []
        });
        conn.execute(
            "UPDATE orchestration_v2_projection_provider_threads SET last_run_ordinal = 25, updated_at = ?1, payload_json = ?2 WHERE provider_thread_id = 'pt-ocd'",
            rusqlite::params![iso_ms(t_done), pt_done.to_string()],
        )
        .unwrap();
        insert_event(
            &conn,
            "e-25-start",
            "t-ocd",
            "run.updated",
            &iso_ms(t_wake),
            &serde_json::json!({
                "id": "run:t-ocd:25",
                "threadId": "t-ocd",
                "ordinal": 25,
                "status": "running",
                "workStartedAt": iso_ms(t_start),
                "startedAt": iso_ms(t_wake),
            })
            .to_string(),
        );
        insert_event(
            &conn,
            "e-25-done",
            "t-ocd",
            "run.updated",
            &iso_ms(t_done),
            &run25_done.to_string(),
        );

        let p2 = poll_at(&tmp.path, &mut seen, now);
        let completed_count = p2
            .iter()
            .filter(|e| matches!(e.event, ParsedEvent::Completed))
            .count();
        assert_eq!(
            completed_count, 1,
            "wake run 25 must emit exactly one Completed once pendingBackgroundTasks clears: {p2:?}"
        );
    }

    #[test]
    fn non_awaited_background_task_does_not_suppress_completion_and_cancelled_task_emits_wait_ended()
     {
        let tmp = TempDb::new("non-awaited-and-wait-ended");
        let conn = tmp.conn();
        conn.execute_batch(
            "ALTER TABLE orchestration_v2_projection_threads ADD COLUMN updated_at TEXT;
             CREATE TABLE orchestration_v2_projection_runs (
                run_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                ordinal INTEGER,
                status TEXT,
                requested_at TEXT,
                completed_at TEXT,
                payload_json TEXT
             );
             CREATE TABLE orchestration_v2_projection_provider_threads (
                provider_thread_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                owner_node_id TEXT,
                provider TEXT,
                status TEXT,
                last_run_ordinal INTEGER,
                updated_at TEXT,
                payload_json TEXT
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects (project_id, workspace_root) VALUES ('proj-1', ?1)",
            [r"D:\OCD"],
        )
        .unwrap();
        let now = crate::now_ms();
        let t0 = now - 30_000;
        let t1 = now - 10_000;

        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json, updated_at) VALUES ('t-daemon', 'proj-1', '{\"id\":\"t-daemon\"}', ?1), ('t-timer', 'proj-1', '{\"id\":\"t-timer\"}', ?1)",
            [iso_ms(t1)],
        )
        .unwrap();
        let pt_daemon = serde_json::json!({
            "id": "pt-daemon",
            "appThreadId": "t-daemon",
            "status": "idle",
            "updatedAt": iso_ms(t1),
            "pendingBackgroundTasks": [{
                "taskId": "daemon-1",
                "awaited": false,
                "kind": "command"
            }]
        });
        let pt_timer = serde_json::json!({
            "id": "pt-timer",
            "appThreadId": "t-timer",
            "status": "idle",
            "updatedAt": iso_ms(t1),
            "pendingBackgroundTasks": [
                {"taskId": "tm-1", "awaited": true, "kind": "timer"},
                {"taskId": "tm-2", "awaited": true, "kind": "timer"}
            ]
        });
        conn.execute(
            "INSERT INTO orchestration_v2_projection_provider_threads VALUES ('pt-daemon', 't-daemon', NULL, 'antigravity_3', 'idle', 1, ?1, ?2), ('pt-timer', 't-timer', NULL, 'antigravity_3', 'idle', 1, ?1, ?3)",
            rusqlite::params![iso_ms(t1), pt_daemon.to_string(), pt_timer.to_string()],
        )
        .unwrap();
        insert_event(
            &conn,
            "e-daemon-done",
            "t-daemon",
            "run.updated",
            &iso_ms(t1),
            &serde_json::json!({
                "id": "run:t-daemon:1",
                "threadId": "t-daemon",
                "ordinal": 1,
                "status": "completed",
                "startedAt": iso_ms(t0),
                "completedAt": iso_ms(t1),
            })
            .to_string(),
        );
        insert_event(
            &conn,
            "e-timer-done",
            "t-timer",
            "run.updated",
            &iso_ms(t1),
            &serde_json::json!({
                "id": "run:t-timer:1",
                "threadId": "t-timer",
                "ordinal": 1,
                "status": "completed",
                "startedAt": iso_ms(t0),
                "completedAt": iso_ms(t1),
            })
            .to_string(),
        );

        let mut seen = HashSet::new();
        let p1 = poll_at(&tmp.path, &mut seen, t1 + 1_000);
        assert!(
            p1.iter()
                .any(|e| e.session == "t-daemon" && matches!(e.event, ParsedEvent::Completed)),
            "awaited=false daemon task must not suppress completion: {p1:?}"
        );
        assert!(
            !p1.iter()
                .any(|e| e.session == "t-timer" && matches!(e.event, ParsedEvent::Completed)),
            "awaited timers must suppress completion: {p1:?}"
        );
        assert!(
            p1.iter().any(|e| {
                e.session == "t-timer"
                    && matches!(
                        &e.event,
                        ParsedEvent::Waiting { activity, .. } if activity == "Waiting on 2 timers"
                    )
            }),
            "expected Waiting on 2 timers: {p1:?}"
        );

        // Clearing pendingBackgroundTasks without a wake run must emit WaitEnded (not Completed).
        conn.execute(
            "UPDATE orchestration_v2_projection_provider_threads SET payload_json = '{\"id\":\"pt-timer\",\"appThreadId\":\"t-timer\",\"pendingBackgroundTasks\":[]}' WHERE provider_thread_id = 'pt-timer'",
            [],
        )
        .unwrap();
        let p2 = poll_at(&tmp.path, &mut seen, now);
        assert!(
            p2.iter()
                .any(|e| e.session == "t-timer" && matches!(e.event, ParsedEvent::WaitEnded)),
            "clearing awaited tasks without wake must emit WaitEnded: {p2:?}"
        );
        assert!(
            !p2.iter()
                .any(|e| e.session == "t-timer" && matches!(e.event, ParsedEvent::Completed)),
            "clearing awaited tasks without wake must not emit Completed: {p2:?}"
        );
    }

    #[test]
    fn codex_running_command_with_completion_wake_always_preserves_waiting() {
        let tmp = TempDb::new("codex-bg-command-wait");
        let conn = tmp.conn();
        conn.execute_batch(
            "ALTER TABLE orchestration_v2_projection_threads ADD COLUMN updated_at TEXT;
             CREATE TABLE orchestration_v2_projection_runs (
                run_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                ordinal INTEGER,
                status TEXT,
                requested_at TEXT,
                completed_at TEXT,
                payload_json TEXT
             );
             CREATE TABLE orchestration_v2_projection_turn_items (
                turn_item_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                run_id TEXT,
                type TEXT,
                status TEXT,
                updated_at TEXT,
                payload_json TEXT
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects (project_id, workspace_root) VALUES ('proj-1', ?1)",
            [r"D:\OCD"],
        )
        .unwrap();
        let now = crate::now_ms();
        let t0 = now - 40_000;
        let t1 = now - 15_000;

        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, payload_json, updated_at) VALUES ('t-codex', 'proj-1', '{\"id\":\"t-codex\"}', ?1)",
            [iso_ms(t1)],
        )
        .unwrap();
        let run1 = serde_json::json!({
            "id": "run:t-codex:1",
            "threadId": "t-codex",
            "ordinal": 1,
            "status": "completed",
            "startedAt": iso_ms(t0),
            "completedAt": iso_ms(t1),
        });
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs VALUES ('run:t-codex:1', 't-codex', 1, 'completed', ?1, ?2, ?3)",
            rusqlite::params![iso_ms(t0), iso_ms(t1), run1.to_string()],
        )
        .unwrap();
        let cmd_payload = serde_json::json!({
            "id": "turn-item:exec-1",
            "threadId": "t-codex",
            "runId": "run:t-codex:1",
            "type": "command_execution",
            "status": "running",
            "nativeItemRef": {"driver": "codex", "nativeId": "exec-1"},
            "startedAt": iso_ms(t0 + 5_000),
            "updatedAt": iso_ms(t0 + 5_000),
            "completionWake": "always"
        });
        conn.execute(
            "INSERT INTO orchestration_v2_projection_turn_items VALUES ('turn-item:exec-1', 't-codex', 'run:t-codex:1', 'command_execution', 'running', ?1, ?2)",
            rusqlite::params![iso_ms(t0 + 5_000), cmd_payload.to_string()],
        )
        .unwrap();
        insert_event(
            &conn,
            "e-codex-done",
            "t-codex",
            "run.updated",
            &iso_ms(t1),
            &run1.to_string(),
        );

        let mut seen = HashSet::new();
        let p1 = poll_at(&tmp.path, &mut seen, now);
        assert!(
            !p1.iter().any(|e| matches!(e.event, ParsedEvent::Completed)),
            "running Codex background command must suppress run completion: {p1:?}"
        );
        assert!(
            p1.iter().any(|e| matches!(
                &e.event,
                ParsedEvent::Waiting { activity, started_at_ms }
                    if activity == "Waiting on background task" && *started_at_ms == Some(t0)
            )),
            "expected Waiting on background task anchored at run 1 startedAt: {p1:?}"
        );
    }
}
