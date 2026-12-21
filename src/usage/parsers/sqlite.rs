use std::{
    collections::{HashMap, HashSet},
    io::{self, Read},
    path::Path,
};

use rusqlite::{Connection, Row};
use serde_json::Value;

use super::{
    extract_project_from_fields, identity, label, number, parse_flexible_timestamp, push_record,
    resolve_project_from_path, timestamp_ms, usage_with_cache,
};
use crate::sources::column_text_opt;
use crate::usage::{
    project::ProjectResolver,
    types::{Context, MAX_ZED_BLOB_BYTES, ParsedFile, Record, RecordKind, TokenUsage},
};

fn open_database(path: &Path) -> io::Result<Connection> {
    crate::sources::open_database(path).map_err(|_| io::Error::other("sqlite database open failed"))
}

fn row_read_error(_: rusqlite::Error) -> io::Error {
    io::Error::other("sqlite row read failed")
}

fn column_id(row: &Row<'_>, name: &str) -> Option<String> {
    let raw = column_text_opt(row, name)?;
    let id = raw.trim();
    (!id.is_empty() && id.len() <= 256).then(|| id.to_owned())
}

fn column_u64(row: &Row<'_>, name: &str) -> Option<u64> {
    column_text_opt(row, name)?.trim().parse().ok()
}

fn column_timestamp(row: &Row<'_>, name: &str) -> Option<i64> {
    parse_flexible_timestamp(&column_text_opt(row, name)?)
}

fn append_record(
    parsed: &mut ParsedFile,
    provider: &str,
    session: String,
    context: Context,
    time: i64,
    kind: RecordKind,
) -> bool {
    let sequence = parsed.records.len() + 1;
    push_record(
        parsed,
        provider,
        Record {
            session,
            context,
            time,
            sequence,
            forked: false,
            kind,
        },
    )
}

fn load_projects(conn: &Connection, parsed: &mut ParsedFile, queries: &[&str]) {
    let mut resolver = ProjectResolver::default();
    for sql in queries {
        let Ok(mut stmt) = conn.prepare(sql) else {
            continue;
        };
        let Ok(mut rows) = stmt.query([]) else {
            continue;
        };
        while let Ok(Some(row)) = rows.next() {
            if let Some(sid) = column_text_opt(row, "id")
                && let Some(dir) = column_text_opt(row, "directory")
                    .or_else(|| column_text_opt(row, "cwd"))
                    .or_else(|| column_text_opt(row, "workspace_path"))
            {
                parsed.record_project_label(sid.trim(), resolver.resolve(&dir));
            }
        }
    }
}

pub(super) fn parse_opencode_db(path: &Path, provider: &str) -> io::Result<ParsedFile> {
    let conn = open_database(path)?;
    let mut parsed = ParsedFile::default();
    let mut seen_ids = HashSet::new();
    load_projects(
        &conn,
        &mut parsed,
        &[
            "SELECT id, directory FROM session_v2",
            "SELECT id, directory FROM session",
            "SELECT id, cwd FROM session",
        ],
    );

    for (sql, is_v2) in [
        (
            "SELECT * FROM session_message WHERE type = 'assistant'",
            true,
        ),
        ("SELECT * FROM message", false),
    ] {
        let Ok(mut stmt) = conn.prepare(sql) else {
            continue;
        };
        let Ok(mut rows) = stmt.query([]) else {
            continue;
        };
        while let Some(row) = rows.next().map_err(row_read_error)? {
            let Some(msg_id) = column_id(row, "id") else {
                continue;
            };
            if seen_ids.contains(&msg_id) {
                continue;
            }
            let Some(data_str) = column_text_opt(row, "data") else {
                continue;
            };
            let Ok(data) = serde_json::from_str::<Value>(&data_str) else {
                continue;
            };
            if !is_v2 && data["role"].as_str() != Some("assistant") {
                continue;
            }
            let session_id = column_text_opt(row, "session_id")
                .or_else(|| column_text_opt(row, "aggregate_id"))
                .or_else(|| column_text_opt(row, "sessionID"))
                .or_else(|| data["sessionID"].as_str().map(str::to_owned))
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty() && s.len() <= 256);
            let Some(session_id) = session_id else {
                continue;
            };
            let tokens = &data["tokens"];
            if !tokens.is_object() {
                continue;
            }
            let raw_in = number(tokens, "input");
            let cached = number(&tokens["cache"], "read");
            let written = number(&tokens["cache"], "write");
            let raw_out = number(tokens, "output");
            let reasoning = number(tokens, "reasoning");
            if raw_in.unwrap_or(0) == 0
                && cached.unwrap_or(0) == 0
                && written.unwrap_or(0) == 0
                && raw_out.unwrap_or(0) == 0
                && reasoning.unwrap_or(0) == 0
            {
                continue;
            }
            let input = raw_in.and_then(|i| match (cached, written) {
                (Some(c), Some(w)) => i.checked_add(c)?.checked_add(w),
                (Some(c), None) => i.checked_add(c),
                _ => None,
            });
            let output = raw_out.and_then(|o| o.checked_add(reasoning.unwrap_or(0)));
            let usage = TokenUsage {
                input_tokens: input,
                cached_input_tokens: cached,
                cache_write_tokens: written,
                output_tokens: output,
                reasoning_tokens: reasoning,
            };
            if !usage.any() || !usage.valid() {
                continue;
            }
            seen_ids.insert(msg_id.clone());
            let model = if is_v2 {
                label(data.pointer("/model/id").unwrap_or(&Value::Null), 128)
            } else {
                label(&data["modelID"], 128)
            };
            let effort = if is_v2 {
                label(data.pointer("/model/variant").unwrap_or(&Value::Null), 32)
            } else {
                label(&data["variant"], 32)
            };
            let time = data
                .pointer("/time/completed")
                .or_else(|| data.pointer("/time/created"))
                .and_then(timestamp_ms)
                .or_else(|| column_timestamp(row, "time_created"))
                .unwrap_or(0);
            if !append_record(
                &mut parsed,
                provider,
                session_id,
                Context { model, effort },
                time,
                RecordKind::MessageUsage {
                    id: msg_id,
                    usage,
                    write_1h: None,
                },
            ) {
                return Ok(parsed);
            }
        }
    }
    Ok(parsed)
}

fn zed_decode_snapshot(data_type: Option<&str>, data: &[u8]) -> Option<Value> {
    let kind = data_type.unwrap_or("").trim().to_ascii_lowercase();
    match kind.as_str() {
        "json" => (data.len() <= MAX_ZED_BLOB_BYTES)
            .then(|| serde_json::from_slice(data).ok())
            .flatten(),
        "zstd" => zed_decode_zstd(data),
        "" => (data.len() <= MAX_ZED_BLOB_BYTES)
            .then(|| serde_json::from_slice(data).ok())
            .flatten()
            .or_else(|| zed_decode_zstd(data)),
        _ => None,
    }
}

fn zed_decode_zstd(data: &[u8]) -> Option<Value> {
    if data.is_empty() {
        return None;
    }
    let mut buffer = Vec::new();
    let mut decoder = zstd::stream::read::Decoder::new(data).ok()?;
    (&mut decoder)
        .take((MAX_ZED_BLOB_BYTES + 1) as u64)
        .read_to_end(&mut buffer)
        .ok()?;
    if buffer.len() > MAX_ZED_BLOB_BYTES {
        return None;
    }
    serde_json::from_slice(&buffer).ok()
}

fn zed_usage_from_obj(u: &Value) -> TokenUsage {
    usage_with_cache(
        number(u, "input_tokens"),
        number(u, "cache_read_input_tokens"),
        number(u, "cache_creation_input_tokens"),
        number(u, "output_tokens"),
        None,
    )
}

fn zed_model_from_snapshot(snapshot: &Value) -> String {
    match snapshot.get("model") {
        Some(Value::String(_)) => label(&snapshot["model"], 128),
        Some(Value::Object(_)) => {
            let m = label(&snapshot["model"]["model"], 128);
            if !m.is_empty() {
                m
            } else {
                label(&snapshot["model"]["id"], 128)
            }
        }
        _ => String::new(),
    }
}

pub(super) fn parse_zed_db(path: &Path) -> io::Result<ParsedFile> {
    let conn = open_database(path)?;
    let mut parsed = ParsedFile::default();
    let stmt = conn
        .prepare("SELECT id, updated_at, created_at, data_type, data FROM threads")
        .or_else(|_| conn.prepare("SELECT * FROM threads"));
    let Ok(mut stmt) = stmt else {
        return Ok(parsed);
    };
    let Ok(mut rows) = stmt.query([]) else {
        return Ok(parsed);
    };
    let mut resolver = ProjectResolver::default();
    while let Some(row) = rows.next().map_err(row_read_error)? {
        let Some(session) = column_id(row, "id") else {
            continue;
        };
        let data = match row.get_ref("data") {
            Ok(rusqlite::types::ValueRef::Blob(b) | rusqlite::types::ValueRef::Text(b)) => b,
            _ => continue,
        };
        let data_type = column_text_opt(row, "data_type");
        let Some(snapshot) = zed_decode_snapshot(data_type.as_deref(), data) else {
            continue;
        };
        let proj = extract_project_from_fields(
            &snapshot,
            &[
                "project_path",
                "cwd",
                "/worktree_snapshots/0/worktree_path",
                "/worktrees/0/path",
            ],
            &mut resolver,
        );
        parsed.record_project_label(&session, proj);
        let model = zed_model_from_snapshot(&snapshot);
        if let Some(req_map) = snapshot
            .get("request_token_usage")
            .and_then(Value::as_object)
            .filter(|m| !m.is_empty())
        {
            for (msg_id, u) in req_map {
                let usage = zed_usage_from_obj(u);
                if !usage.any() {
                    continue;
                }
                let time = u
                    .get("timestamp")
                    .or_else(|| u.get("created_at"))
                    .and_then(timestamp_ms)
                    .unwrap_or(0);
                let id = identity(&Value::String(msg_id.clone()))
                    .unwrap_or_else(|| format!("msg:{}", parsed.records.len()));
                if !append_record(
                    &mut parsed,
                    "zed",
                    session.clone(),
                    Context {
                        model: model.clone(),
                        effort: String::new(),
                    },
                    time,
                    RecordKind::MessageUsage {
                        id,
                        usage,
                        write_1h: None,
                    },
                ) {
                    return Ok(parsed);
                }
            }
        } else if let Some(cum) = snapshot
            .get("cumulative_token_usage")
            .filter(|v| v.is_object())
        {
            let usage = zed_usage_from_obj(cum);
            if !usage.any() {
                continue;
            }
            if !append_record(
                &mut parsed,
                "zed",
                session,
                Context {
                    model,
                    effort: String::new(),
                },
                0,
                RecordKind::MessageUsage {
                    id: "cumulative".to_owned(),
                    usage,
                    write_1h: None,
                },
            ) {
                return Ok(parsed);
            }
        }
    }
    Ok(parsed)
}

pub(super) fn parse_crush_db(path: &Path) -> io::Result<ParsedFile> {
    let conn = open_database(path)?;
    let mut parsed = ParsedFile::default();
    let mut session_models = HashMap::<String, Option<String>>::new();
    if let Ok(mut stmt) = conn
        .prepare("SELECT session_id, model FROM messages WHERE role = 'assistant' ORDER BY created_at ASC, rowid ASC")
        .or_else(|_| conn.prepare("SELECT session_id, model FROM messages WHERE role = 'assistant'"))
        && let Ok(mut rows) = stmt.query([])
    {
        while let Some(row) = rows.next().map_err(row_read_error)?
        {
            if let Some(sid) = column_text_opt(row, "session_id")
                && let Some(model) = column_text_opt(row, "model")
            {
                let m = label(&Value::String(model), 128);
                if !m.is_empty() {
                    session_models
                        .entry(sid)
                        .and_modify(|existing| {
                            if existing.as_deref() != Some(m.as_str()) {
                                *existing = None;
                            }
                        })
                        .or_insert(Some(m));
                }
            }
        }
    }
    let Ok(mut stmt) = conn.prepare("SELECT * FROM sessions") else {
        return Ok(parsed);
    };
    let Ok(mut rows) = stmt.query([]) else {
        return Ok(parsed);
    };
    let mut resolver = ProjectResolver::default();
    let fallback_crush_project = path
        .parent()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| !n.eq_ignore_ascii_case("crush"))
        })
        .and_then(resolve_project_from_path);
    while let Some(row) = rows.next().map_err(row_read_error)? {
        let Some(session) = column_id(row, "id") else {
            continue;
        };
        let proj = column_text_opt(row, "working_dir")
            .or_else(|| column_text_opt(row, "directory"))
            .or_else(|| column_text_opt(row, "cwd"))
            .and_then(|raw| resolver.resolve(&raw))
            .or_else(|| fallback_crush_project.clone());
        parsed.record_project_label(&session, proj);
        let prompt = column_u64(row, "prompt_tokens");
        let completion = column_u64(row, "completion_tokens");
        if prompt.unwrap_or(0) == 0 && completion.unwrap_or(0) == 0 {
            continue;
        }
        let time = column_text_opt(row, "updated_at")
            .or_else(|| column_text_opt(row, "created_at"))
            .and_then(|s| parse_flexible_timestamp(&s))
            .unwrap_or(0);
        let model = session_models
            .get(&session)
            .and_then(|opt| opt.clone())
            .unwrap_or_default();
        if !append_record(
            &mut parsed,
            "crush",
            session,
            Context {
                model,
                effort: String::new(),
            },
            time,
            RecordKind::MessageUsage {
                id: "session".to_owned(),
                usage: TokenUsage {
                    input_tokens: prompt,
                    cached_input_tokens: None,
                    cache_write_tokens: None,
                    output_tokens: completion,
                    reasoning_tokens: None,
                },
                write_1h: None,
            },
        ) {
            break;
        }
    }
    Ok(parsed)
}

fn lowercase_label(row: &Row<'_>, column: &str, max: usize) -> String {
    let raw = column_text_opt(row, column).unwrap_or_default();
    label(&Value::String(raw.to_ascii_lowercase()), max)
}

fn zcode_usage(row: &Row<'_>) -> Option<TokenUsage> {
    let input_raw = column_u64(row, "input_tokens").unwrap_or(0);
    let output_raw = column_u64(row, "output_tokens").unwrap_or(0);
    let reasoning_raw = column_u64(row, "reasoning_tokens").unwrap_or(0);
    let cache_write_raw = column_u64(row, "cache_creation_input_tokens").unwrap_or(0);
    let cache_read_raw = column_u64(row, "cache_read_input_tokens").unwrap_or(0);
    if input_raw == 0
        && output_raw == 0
        && reasoning_raw == 0
        && cache_write_raw == 0
        && cache_read_raw == 0
    {
        return None;
    }
    // ZCode normally includes cache reads and writes in input_tokens.
    let min_input = cache_read_raw.saturating_add(cache_write_raw);
    let input_tokens = if input_raw < min_input {
        input_raw.saturating_add(cache_write_raw).max(min_input)
    } else {
        input_raw
    };
    let output_tokens = output_raw.max(reasoning_raw);

    Some(TokenUsage {
        input_tokens: Some(input_tokens),
        cached_input_tokens: Some(cache_read_raw),
        cache_write_tokens: Some(cache_write_raw),
        output_tokens: Some(output_tokens),
        reasoning_tokens: Some(reasoning_raw),
    })
}

pub(super) fn parse_zcode_db(path: &Path) -> io::Result<ParsedFile> {
    let conn = open_database(path)?;
    let mut parsed = ParsedFile::default();
    let mut session_context = HashMap::<String, Context>::new();
    load_projects(
        &conn,
        &mut parsed,
        &[
            "SELECT id, directory FROM session",
            "SELECT id, cwd FROM session",
            "SELECT id, cwd FROM sessions",
            "SELECT id, workspace_path FROM sessions",
            "SELECT id, directory FROM sessions",
        ],
    );

    if let Ok(mut stmt) = conn.prepare(
        "SELECT id, session_id, model_id, variant, started_at, completed_at, \
                input_tokens, output_tokens, reasoning_tokens, \
                cache_creation_input_tokens, cache_read_input_tokens \
         FROM model_usage \
         ORDER BY started_at ASC, rowid ASC",
    ) && let Ok(mut rows) = stmt.query([])
    {
        while let Some(row) = rows.next().map_err(row_read_error)? {
            let Some(req_id) = column_id(row, "id") else {
                continue;
            };
            let Some(session) = column_id(row, "session_id") else {
                continue;
            };
            let Some(usage) = zcode_usage(row) else {
                continue;
            };
            let context = Context {
                model: lowercase_label(row, "model_id", 128),
                effort: lowercase_label(row, "variant", 64),
            };
            session_context.insert(session.clone(), context.clone());

            let started = column_timestamp(row, "started_at").unwrap_or(0);
            let completed = column_timestamp(row, "completed_at").unwrap_or(0);
            let time = if completed > 0 { completed } else { started };

            if !append_record(
                &mut parsed,
                "zcode",
                session,
                context,
                time,
                RecordKind::MessageUsage {
                    id: req_id,
                    usage,
                    write_1h: None,
                },
            ) {
                return Ok(parsed);
            }
        }
    }

    if let Ok(mut stmt) = conn.prepare(
        "SELECT session_id, turn_id, started_at, completed_at \
         FROM turn_usage \
         WHERE completed_at IS NOT NULL AND started_at > 0 AND completed_at >= started_at \
         ORDER BY started_at ASC",
    ) && let Ok(mut rows) = stmt.query([])
    {
        while let Some(row) = rows.next().map_err(row_read_error)? {
            let Some(session) = column_id(row, "session_id") else {
                continue;
            };
            let Some(turn_id) = column_id(row, "turn_id") else {
                continue;
            };
            let Some(started) = column_timestamp(row, "started_at").filter(|&t| t > 0) else {
                continue;
            };
            let Some(completed) = column_timestamp(row, "completed_at").filter(|&t| t >= started)
            else {
                continue;
            };
            let context = session_context.get(&session).cloned().unwrap_or_default();
            if !append_record(
                &mut parsed,
                "zcode",
                session.clone(),
                context.clone(),
                started,
                RecordKind::Start {
                    id: turn_id.clone(),
                },
            ) {
                break;
            }
            if !append_record(
                &mut parsed,
                "zcode",
                session,
                context,
                completed,
                RecordKind::Complete { id: turn_id },
            ) {
                break;
            }
        }
    }

    Ok(parsed)
}
