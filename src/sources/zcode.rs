//! ZCode adapter: durable session, turn, model, and tool activity in `db.sqlite`.
//!
//! ZCode stores local agent runs in `%USERPROFILE%\.zcode\cli\db\db.sqlite`
//! (SQLite WAL mode). This adapter reads only structural metadata: workspace
//! folder name, inferred stack/language, file basename, normalized tool
//! activity label, model/variant identifier, and timing. Prompts, assistant
//! messages, reasoning text, raw commands, tool output, and full paths never
//! leave this module.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::Value;

use super::{StoreEvent, column_json, column_text_opt, open_database};
use crate::events::{
    ParsedEvent, ToolActivity, classify_tool, extract_file_basename, language_from_file,
    project_name, timestamp_ms,
};

const ROW_LIMIT: i64 = 200;
const STALE_BOOTSTRAP_MS: i64 = 900_000;
const BOOTSTRAP_MARKER: &str = "zcode:bootstrapped";

const DATABASE_PATHS: &[&str] = &["db.sqlite", "cli/db/db.sqlite"];

/// Databases that hold ZCode activity below the given root.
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

/// Poll the ZCode SQLite database for newly written session/turn/tool activity.
pub fn poll(db: &Path, seen: &mut HashSet<String>) -> Vec<StoreEvent> {
    poll_at(db, seen, crate::now_ms())
}

fn poll_at(db: &Path, seen: &mut HashSet<String>, now_ms: i64) -> Vec<StoreEvent> {
    let Ok(connection) = open_database(db) else {
        return Vec::new();
    };
    let initial_poll = seen.insert(BOOTSTRAP_MARKER.to_string());
    let sessions = load_session_dirs(&connection);
    let mut out = Vec::new();

    poll_turns(&connection, &sessions, seen, initial_poll, now_ms, &mut out);
    poll_models(&connection, &sessions, seen, initial_poll, now_ms, &mut out);
    poll_tool_parts(&connection, &sessions, seen, initial_poll, now_ms, &mut out);

    out
}

fn load_session_dirs(connection: &Connection) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(mut stmt) = connection
        .prepare("SELECT id, directory, path FROM session ORDER BY time_updated DESC LIMIT 200")
    else {
        return map;
    };
    let Ok(mut rows) = stmt.query([]) else {
        return map;
    };
    while let Ok(Some(row)) = rows.next() {
        let Some(id) = column_text_opt(row, "id").filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        let cwd = column_text_opt(row, "directory")
            .or_else(|| column_text_opt(row, "path"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if let Some(cwd) = cwd {
            map.insert(id, cwd);
        }
    }
    map
}

fn emit_session_metadata(
    session_id: &str,
    sessions: &HashMap<String, String>,
    seen: &mut HashSet<String>,
    out: &mut Vec<StoreEvent>,
) {
    let Some(cwd) = sessions.get(session_id) else {
        return;
    };
    let Some(project) = project_name(cwd) else {
        return;
    };
    let key = format!("meta:{session_id}:{project}");
    if seen.insert(key) {
        out.push(StoreEvent {
            session: session_id.to_string(),
            event: ParsedEvent::SessionMetadata {
                project,
                cwd: cwd.clone(),
            },
        });
    }
}

fn is_fresh_for_bootstrap(ts_ms: i64, now_ms: i64) -> bool {
    ts_ms > 0 && now_ms.saturating_sub(ts_ms) <= STALE_BOOTSTRAP_MS
}

fn poll_turns(
    connection: &Connection,
    sessions: &HashMap<String, String>,
    seen: &mut HashSet<String>,
    initial_poll: bool,
    now_ms: i64,
    out: &mut Vec<StoreEvent>,
) {
    let Ok(mut stmt) = connection.prepare(
        "SELECT session_id, turn_id, status, started_at, completed_at \
         FROM turn_usage ORDER BY started_at DESC LIMIT ?1",
    ) else {
        return;
    };
    let Ok(mut rows) = stmt.query([ROW_LIMIT]) else {
        return;
    };
    let mut records = Vec::new();
    while let Ok(Some(row)) = rows.next() {
        let Some(session_id) = column_text_opt(row, "session_id").filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(turn_id) = column_text_opt(row, "turn_id").filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(status) = column_text_opt(row, "status") else {
            continue;
        };
        let started_at = column_text_opt(row, "started_at")
            .and_then(|s| parse_ms(&s))
            .unwrap_or(0);
        let completed_at = column_text_opt(row, "completed_at").and_then(|s| parse_ms(&s));
        records.push((session_id, turn_id, status, started_at, completed_at));
    }
    records.reverse();

    for (session_id, turn_id, status, started_at, completed_at) in records {
        let status_lower = status.trim().to_ascii_lowercase();
        let key = format!("turn:{session_id}:{turn_id}:{status_lower}");
        if !seen.insert(key) {
            continue;
        }
        if initial_poll {
            if status_lower == "running" && is_fresh_for_bootstrap(started_at, now_ms) {
                emit_session_metadata(&session_id, sessions, seen, out);
                out.push(StoreEvent {
                    session: session_id,
                    event: ParsedEvent::TaskStarted {
                        started_at_ms: started_at,
                    },
                });
            }
            continue;
        }
        match status_lower.as_str() {
            "running" => {
                emit_session_metadata(&session_id, sessions, seen, out);
                out.push(StoreEvent {
                    session: session_id,
                    event: ParsedEvent::TaskStarted {
                        started_at_ms: if started_at > 0 { started_at } else { now_ms },
                    },
                });
            }
            "completed" | "error" | "cancelled" => {
                let _ = completed_at;
                out.push(StoreEvent {
                    session: session_id,
                    event: ParsedEvent::Completed,
                });
            }
            _ => {}
        }
    }
}

fn poll_models(
    connection: &Connection,
    sessions: &HashMap<String, String>,
    seen: &mut HashSet<String>,
    initial_poll: bool,
    now_ms: i64,
    out: &mut Vec<StoreEvent>,
) {
    let Ok(mut stmt) = connection.prepare(
        "SELECT id, session_id, model_id, variant, status, started_at \
         FROM model_usage ORDER BY started_at DESC LIMIT ?1",
    ) else {
        return;
    };
    let Ok(mut rows) = stmt.query([ROW_LIMIT]) else {
        return;
    };
    let mut records = Vec::new();
    while let Ok(Some(row)) = rows.next() {
        let Some(id) = column_text_opt(row, "id").filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(session_id) = column_text_opt(row, "session_id").filter(|s| !s.is_empty()) else {
            continue;
        };
        let model_id = column_text_opt(row, "model_id").unwrap_or_default();
        let variant = column_text_opt(row, "variant").unwrap_or_default();
        let status = column_text_opt(row, "status").unwrap_or_default();
        let started_at = column_text_opt(row, "started_at")
            .and_then(|s| parse_ms(&s))
            .unwrap_or(0);
        records.push((id, session_id, model_id, variant, status, started_at));
    }
    records.reverse();

    for (id, session_id, model_id, variant, status, started_at) in records {
        let status_lower = status.trim().to_ascii_lowercase();
        let key = format!("model:{id}:{status_lower}");
        if !seen.insert(key) {
            continue;
        }
        let agent = format_model_label(&model_id, &variant);
        if initial_poll {
            if status_lower == "running" && is_fresh_for_bootstrap(started_at, now_ms) {
                emit_session_metadata(&session_id, sessions, seen, out);
                if let Some(agent) = agent {
                    emit_agent(&session_id, agent, seen, out);
                }
                out.push(StoreEvent {
                    session: session_id,
                    event: ParsedEvent::Thinking { reasoning: None },
                });
            } else if let Some(agent) = agent {
                // Record the session's model label without activating historical sessions.
                emit_agent(&session_id, agent, seen, out);
            }
            continue;
        }
        if let Some(agent) = agent {
            emit_agent(&session_id, agent, seen, out);
        }
        if status_lower == "running" {
            emit_session_metadata(&session_id, sessions, seen, out);
            out.push(StoreEvent {
                session: session_id,
                event: ParsedEvent::Thinking { reasoning: None },
            });
        }
    }
}

fn emit_agent(
    session_id: &str,
    agent: String,
    seen: &mut HashSet<String>,
    out: &mut Vec<StoreEvent>,
) {
    let key = format!("agent:{session_id}:{agent}");
    if seen.insert(key) {
        out.push(StoreEvent {
            session: session_id.to_string(),
            event: ParsedEvent::AgentDetected { agent },
        });
    }
}

fn format_model_label(model_id: &str, variant: &str) -> Option<String> {
    let model = sanitize_short_label(model_id)?;
    let variant = sanitize_short_label(variant);
    match variant {
        Some(v) => Some(format!("{model} ({v})")),
        None => Some(model),
    }
}

fn sanitize_short_label(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 80 {
        return None;
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("://") {
        return None;
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return None;
    }
    Some(trimmed.to_string())
}

fn poll_tool_parts(
    connection: &Connection,
    sessions: &HashMap<String, String>,
    seen: &mut HashSet<String>,
    initial_poll: bool,
    now_ms: i64,
    out: &mut Vec<StoreEvent>,
) {
    let Ok(mut stmt) = connection.prepare(
        "SELECT id, session_id, time_updated, data \
         FROM part ORDER BY time_updated DESC LIMIT ?1",
    ) else {
        return;
    };
    let Ok(mut rows) = stmt.query([ROW_LIMIT]) else {
        return;
    };
    let mut records = Vec::new();
    while let Ok(Some(row)) = rows.next() {
        let Some(id) = column_text_opt(row, "id").filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(session_id) = column_text_opt(row, "session_id").filter(|s| !s.is_empty()) else {
            continue;
        };
        let updated_ms = column_text_opt(row, "time_updated")
            .and_then(|s| parse_ms(&s))
            .unwrap_or(0);
        let Some(data) = column_json(row, 3) else {
            continue;
        };
        records.push((id, session_id, updated_ms, data));
    }
    records.reverse();

    for (id, session_id, updated_ms, data) in records {
        let Some(part_type) = data.get("type").and_then(Value::as_str) else {
            continue;
        };
        match part_type {
            "tool" => {
                let Some(tool_name) = data.get("tool").and_then(Value::as_str) else {
                    continue;
                };
                let state = data.get("state").and_then(Value::as_object);
                let status = state
                    .and_then(|s| s.get("status"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let key = format!("part:{id}:{status}");
                if !seen.insert(key) {
                    continue;
                }
                if initial_poll
                    && (status != "running" || !is_fresh_for_bootstrap(updated_ms, now_ms))
                {
                    continue;
                }
                let call_id = data
                    .get("callID")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&id)
                    .to_string();
                match status.as_str() {
                    "running" | "pending" => {
                        emit_session_metadata(&session_id, sessions, seen, out);
                        let input = state.and_then(|s| s.get("input"));
                        let file = input.and_then(extract_file_basename);
                        let language = file
                            .as_deref()
                            .and_then(language_from_file)
                            .map(str::to_string);
                        let label = classify_tool(tool_name, "").to_string();
                        out.push(StoreEvent {
                            session: session_id,
                            event: ParsedEvent::TrackedToolStarted {
                                call_id,
                                activity: ToolActivity {
                                    label,
                                    file,
                                    language,
                                },
                            },
                        });
                    }
                    "completed" | "error" => {
                        out.push(StoreEvent {
                            session: session_id,
                            event: ParsedEvent::TrackedToolFinished { call_id },
                        });
                    }
                    _ => {}
                }
            }
            "step-start" => {
                let key = format!("part:{id}:step-start");
                if !seen.insert(key) || initial_poll {
                    continue;
                }
                emit_session_metadata(&session_id, sessions, seen, out);
                out.push(StoreEvent {
                    session: session_id,
                    event: ParsedEvent::Thinking { reasoning: None },
                });
            }
            _ => {}
        }
    }
}

fn parse_ms(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if let Ok(value) = trimmed.parse::<i64>() {
        return Some(if value.abs() < 100_000_000_000 {
            value.saturating_mul(1_000)
        } else {
            value
        });
    }
    timestamp_ms(&Value::String(trimmed.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{provider::Provider, state::ActivityState, state::Phase};

    fn create_test_db(path: &Path) -> Connection {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE session (
                id TEXT PRIMARY KEY,
                directory TEXT NOT NULL,
                path TEXT,
                time_created INTEGER NOT NULL,
                time_updated INTEGER NOT NULL
            );
            CREATE TABLE turn_usage (
                session_id TEXT NOT NULL,
                turn_id TEXT NOT NULL,
                status TEXT NOT NULL,
                started_at INTEGER NOT NULL,
                completed_at INTEGER,
                PRIMARY KEY (session_id, turn_id)
            );
            CREATE TABLE model_usage (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                model_id TEXT NOT NULL,
                variant TEXT,
                status TEXT NOT NULL,
                started_at INTEGER NOT NULL
            );
            CREATE TABLE part (
                id TEXT PRIMARY KEY,
                message_id TEXT NOT NULL,
                session_id TEXT NOT NULL,
                time_created INTEGER NOT NULL,
                time_updated INTEGER NOT NULL,
                data TEXT NOT NULL
            );
            "#,
        )
        .unwrap();
        conn
    }

    #[test]
    fn tracks_live_zcode_turn_model_tools_and_strips_private_text() {
        let dir = std::env::temp_dir().join(format!("discodex-zcode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("db.sqlite");
        let conn = create_test_db(&db);

        let base_now = 1_795_920_000_000_i64;
        // Historical completed turn before Discodex starts must not activate presence.
        conn.execute(
            "INSERT INTO session VALUES ('s-old', 'C:/secret/old-repo', NULL, ?1, ?1)",
            [base_now - 3_600_000],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO turn_usage VALUES ('s-old', 't-old', 'completed', ?1, ?2)",
            [base_now - 3_600_000, base_now - 3_590_000],
        )
        .unwrap();

        let mut seen = HashSet::new();
        let mut state = ActivityState::default();
        for ev in poll_at(&db, &mut seen, base_now) {
            state.apply(&db.join(ev.session), Provider::ZCode, ev.event, base_now);
        }
        assert!(state.selected_presence().is_none());

        // New live turn starts with model + tool call carrying private command/content.
        conn.execute(
            "INSERT INTO session VALUES ('s-live', ?1, NULL, ?2, ?2)",
            rusqlite::params![env!("CARGO_MANIFEST_DIR"), base_now + 1_000],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO turn_usage VALUES ('s-live', 't-1', 'running', ?1, NULL)",
            [base_now + 1_000],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO model_usage VALUES ('m-1', 's-live', 'GLM-5.3-Flash', 'max', 'running', ?1)",
            [base_now + 1_100],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO part VALUES ('p-1', 'msg-1', 's-live', ?1, ?1, ?2)",
            rusqlite::params![
                base_now + 1_200,
                serde_json::json!({
                    "type": "tool",
                    "tool": "Edit",
                    "callID": "call_1",
                    "state": {
                        "status": "running",
                        "input": {
                            "file_path": "C:/private/secret-folder/src/discord.rs",
                            "old_string": "SECRET_OLD_CONTENT",
                            "new_string": "SECRET_NEW_CONTENT"
                        }
                    }
                })
                .to_string()
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO part VALUES ('p-2', 'msg-1', 's-live', ?1, ?1, ?2)",
            rusqlite::params![
                base_now + 1_250,
                serde_json::json!({
                    "type": "text",
                    "text": "PRIVATE_ASSISTANT_TEXT"
                })
                .to_string()
            ],
        )
        .unwrap();

        for ev in poll_at(&db, &mut seen, base_now + 2_000) {
            let debug_str = format!("{:?}", ev.event);
            assert!(!debug_str.contains("SECRET_"));
            assert!(!debug_str.contains("PRIVATE_"));
            assert!(!debug_str.contains("secret-folder"));
            state.apply(
                &db.join(ev.session),
                Provider::ZCode,
                ev.event,
                base_now + 2_000,
            );
        }

        let snap = state.selected_presence().unwrap();
        assert_eq!(snap.provider, Provider::ZCode);
        assert_eq!(snap.agent.as_deref(), Some("GLM-5.3-Flash (max)"));
        assert_eq!(snap.phase, Phase::RunningTools);
        assert_eq!(snap.current_file.as_deref(), Some("discord.rs"));
        assert_eq!(snap.current_language.as_deref(), Some("Rust"));
        assert_eq!(snap.started_at_ms, base_now + 1_000);

        // Tool completes -> Thinking, then turn completes -> idle.
        conn.execute(
            "UPDATE part SET time_updated = ?1, data = ?2 WHERE id = 'p-1'",
            rusqlite::params![
                base_now + 3_000,
                serde_json::json!({
                    "type": "tool",
                    "tool": "Edit",
                    "callID": "call_1",
                    "state": { "status": "completed", "input": { "file_path": "C:/private/src/discord.rs" } }
                })
                .to_string()
            ],
        )
        .unwrap();
        for ev in poll_at(&db, &mut seen, base_now + 3_000) {
            state.apply(
                &db.join(ev.session),
                Provider::ZCode,
                ev.event,
                base_now + 3_000,
            );
        }
        assert_eq!(state.selected_presence().unwrap().phase, Phase::Thinking);

        conn.execute(
            "UPDATE turn_usage SET status = 'completed', completed_at = ?1 WHERE turn_id = 't-1'",
            [base_now + 4_000],
        )
        .unwrap();
        for ev in poll_at(&db, &mut seen, base_now + 4_000) {
            state.apply(
                &db.join(ev.session),
                Provider::ZCode,
                ev.event,
                base_now + 4_000,
            );
        }
        assert!(state.selected_presence().is_none());

        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
