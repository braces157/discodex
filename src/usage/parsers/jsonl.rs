use std::{
    cell::Cell,
    collections::HashMap,
    fs::File,
    io::{self, BufRead, BufReader, Cursor, Read},
    path::Path,
};

use serde_json::Value;

use super::{
    JSONL_READER_CAPACITY, extract_project_from_fields, for_each_jsonl_value,
    for_each_jsonl_value_filtered, identity, is_zstd_path, label, number, push_record,
    read_capped_bytes, read_zstd_bytes, task_id, timestamp_ms,
};
use crate::usage::{
    project::{ProjectResolver, resolve_project_name},
    types::{
        Context, MAX_FILE_BYTES, MAX_RECORDS, MAX_STREAMING_FILE_BYTES, ParsedFile, Record,
        RecordKind, TokenUsage,
    },
};

pub(super) fn parse_codex_file(path: &Path) -> io::Result<ParsedFile> {
    let mut parsed = ParsedFile::default();
    if is_zstd_path(path) {
        let Some(bytes) = read_zstd_bytes(path, "codex", &mut parsed.warnings)? else {
            return Ok(parsed);
        };
        parse_codex_reader(Cursor::new(bytes), &mut parsed)?;
    } else {
        let reader = BufReader::with_capacity(
            JSONL_READER_CAPACITY,
            File::open(path)?.take(MAX_STREAMING_FILE_BYTES + 1),
        );
        parse_codex_reader(reader, &mut parsed)?;
    }
    Ok(parsed)
}

fn codex_line_might_match(trimmed: &[u8]) -> bool {
    let Ok(s) = std::str::from_utf8(trimmed) else {
        return true;
    };
    if let Some(rest) = s.strip_prefix(r#"{"timestamp":""#)
        && let Some((_, after_ts)) = rest.split_once('"')
        && after_ts.starts_with(r#","type":"response_item""#)
    {
        return false;
    }
    s.contains("token_count")
        || s.contains("turn_context")
        || s.contains("session_meta")
        || s.contains("task_started")
        || s.contains("turn_started")
        || s.contains("task_complete")
        || s.contains("turn_complete")
}

fn parse_codex_reader(reader: impl BufRead, parsed: &mut ParsedFile) -> io::Result<()> {
    let mut session = None;
    let mut project = None;
    let mut resolver = ProjectResolver::default();
    let mut context = Context::default();
    let mut forked = false;
    let mut fork_time = None;
    let mut warnings = std::mem::take(&mut parsed.warnings);
    for_each_jsonl_value_filtered(
        reader,
        "codex",
        &mut warnings,
        codex_line_might_match,
        |sequence, value, warnings| {
            let time = value.get("timestamp").and_then(timestamp_ms).unwrap_or(0);
            let payload = &value["payload"];
            let kind = match value["type"].as_str().unwrap_or("") {
                "session_meta" => {
                    // Forked Codex subagent rollouts emit the child's session_meta on line 1
                    // followed by a copied parent session_meta on line 2. Keep the file's own
                    // session identity and fork boundary from the first session_meta that
                    // establishes a session ID, while still allowing cwd/project fallback.
                    if session.is_none()
                        && let Some(id) = identity(&payload["id"])
                    {
                        session = Some(id);
                        forked = identity(&payload["forked_from_id"]).is_some();
                        fork_time = payload
                            .get("timestamp")
                            .and_then(timestamp_ms)
                            .or((time > 0).then_some(time));
                        if forked {
                            warnings.insert("codex forked history excludes inherited records before the fork timestamp. The first post-fork cumulative record requires a baseline or explicit last-request usage; otherwise its attribution remains unknown.".to_owned());
                        }
                    }
                    if project.is_none() {
                        project = extract_project_from_fields(
                            payload,
                            &["cwd", "workspace", "project_root"],
                            &mut resolver,
                        );
                    }
                    if let (Some(sess), Some(proj)) = (&session, &project) {
                        parsed.record_project_label(sess, Some(proj.clone()));
                    }
                    None
                }
                "turn_context" => {
                    if project.is_none() {
                        project = extract_project_from_fields(
                            payload,
                            &["cwd", "workspace", "project_root"],
                            &mut resolver,
                        );
                    }
                    if let (Some(sess), Some(proj)) = (&session, &project) {
                        parsed.record_project_label(sess, Some(proj.clone()));
                    }
                    context = Context {
                        model: label(&payload["model"], 128),
                        effort: label(
                            payload
                                .get("effort")
                                .or_else(|| payload.get("reasoning_effort"))
                                .or_else(|| {
                                    payload.pointer("/collaboration_mode/settings/reasoning_effort")
                                })
                                .unwrap_or(&Value::Null),
                            32,
                        ),
                    };
                    None
                }
                "event_msg" => match payload["type"].as_str().unwrap_or("") {
                    "token_count" if payload["info"].is_object() => {
                        let info = &payload["info"];
                        Some(RecordKind::CodexUsage {
                            total: info
                                .get("total_token_usage")
                                .filter(|v| v.is_object())
                                .map(TokenUsage::codex),
                            last: info
                                .get("last_token_usage")
                                .filter(|v| v.is_object())
                                .map(TokenUsage::codex),
                        })
                    }
                    "task_started" | "turn_started" => Some(RecordKind::Start {
                        id: task_id(payload),
                    }),
                    "task_complete" | "task_completed" | "turn_complete" | "turn_completed" => {
                        Some(RecordKind::Complete {
                            id: task_id(payload),
                        })
                    }
                    _ => None,
                },
                _ => None,
            };
            if let Some(kind) = kind {
                let Some(session) = &session else {
                    warnings.insert("codex records without a session ID were excluded because sessions and duplicated usage cannot be identified safely.".to_owned());
                    return true;
                };
                let event_time = if matches!(kind, RecordKind::Start { .. }) {
                    value
                        .pointer("/payload/started_at")
                        .and_then(timestamp_ms)
                        .unwrap_or(time)
                } else {
                    time
                };
                let kind = if forked
                    && fork_time.is_some_and(|boundary| event_time > 0 && event_time < boundary)
                {
                    match kind {
                        RecordKind::CodexUsage {
                            total: Some(total), ..
                        } => RecordKind::CodexBaseline(total),
                        _ => return true,
                    }
                } else if forked && (fork_time.is_none() || event_time <= 0) {
                    warnings.insert("codex fork records without a reliable creation/event timestamp were excluded because inherited usage cannot be attributed safely.".to_owned());
                    return true;
                } else {
                    kind
                };
                if parsed.records.len() >= MAX_RECORDS {
                    warnings.insert(format!(
                    "codex metadata records capped at {MAX_RECORDS} per file; coverage is incomplete."
                ));
                    return false;
                }
                parsed.records.push(Record {
                    session: session.clone(),
                    context: context.clone(),
                    time: event_time,
                    sequence,
                    forked,
                    kind,
                });
            }
            true
        },
    )?;
    parsed.warnings = warnings;
    Ok(())
}

pub(super) fn parse_claude_file(path: &Path) -> io::Result<ParsedFile> {
    let mut parsed = ParsedFile::default();
    let reader = BufReader::with_capacity(
        JSONL_READER_CAPACITY,
        File::open(path)?.take(MAX_STREAMING_FILE_BYTES + 1),
    );
    let mut session = None;
    let mut resolver = ProjectResolver::default();
    let mut last_effort = String::new();
    let mut warnings = std::mem::take(&mut parsed.warnings);
    for_each_jsonl_value(
        reader,
        "claude-code",
        &mut warnings,
        |sequence, value, warnings| {
            if let Some(id) = identity(&value["sessionId"]) {
                session = Some(id);
            }
            if let Some(sess) = &session
                && !parsed.session_projects.contains_key(sess)
                && let Some(proj) = extract_project_from_fields(
                    &value,
                    &["cwd", "workspace", "projectRoot"],
                    &mut resolver,
                )
            {
                parsed.record_project_label(sess, Some(proj));
            }
            match value["type"].as_str().unwrap_or("") {
                "api-request" => {
                    last_effort = label(
                        value
                            .pointer("/params/output_config/effort")
                            .or_else(|| value.pointer("/params/effort"))
                            .unwrap_or(&Value::Null),
                        32,
                    );
                }
                "assistant" if value["message"]["usage"].is_object() => {
                    let mut effort = label(
                        value
                            .get("effort")
                            .or_else(|| value.pointer("/message/effort"))
                            .unwrap_or(&Value::Null),
                        32,
                    );
                    if effort.is_empty() {
                        effort = last_effort.clone();
                    }
                    let context = Context {
                        model: label(&value["message"]["model"], 128),
                        effort,
                    };
                    match identity(&value["message"]["id"]) {
                        Some(id) => {
                            let Some(session) = &session else {
                                warnings.insert("claude-code records without a session ID were excluded because sessions and duplicated usage cannot be identified safely.".to_owned());
                                return true;
                            };
                            if parsed.records.len() >= MAX_RECORDS {
                                warnings.insert(format!("claude-code metadata records capped at {MAX_RECORDS} per file; coverage is incomplete."));
                                return false;
                            }
                            let usage = TokenUsage::claude(&value["message"]["usage"]);
                            let details = &value["message"]["usage"]["cache_creation"];
                            let write_1h =
                                number(details, "ephemeral_5m_input_tokens").and_then(|five| {
                                    let hour = number(details, "ephemeral_1h_input_tokens")?;
                                    (five.checked_add(hour) == usage.cache_write_tokens)
                                        .then_some(hour)
                                });
                            let time = value.get("timestamp").and_then(timestamp_ms).unwrap_or(0);
                            parsed.records.push(Record {
                                session: session.clone(),
                                context,
                                time,
                                sequence,
                                forked: false,
                                kind: RecordKind::ClaudeUsage {
                                    id,
                                    request_id: identity(&value["requestId"]),
                                    usage,
                                    write_1h,
                                },
                            });
                        }
                        None => {
                            warnings.insert("claude-code assistant usage without message IDs was skipped because it cannot be deduplicated safely.".to_owned());
                        }
                    }
                }
                _ => {}
            }
            true
        },
    )?;
    parsed.warnings = warnings;
    Ok(parsed)
}

fn antigravity_session_id(path: &Path, root: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(root) {
        let parts: Vec<String> = rel
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(os) => Some(os.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        // T3 Code nests transcripts at `<profile_hash>/antigravity-acp/brain/<conversation_id>/...`;
        // extract `<conversation_id>` after `brain` so each thread stays its own session.
        if let Some(brain_idx) = parts.iter().position(|p| p.eq_ignore_ascii_case("brain"))
            && let Some(conv_id) = parts.get(brain_idx + 1)
            && parts.len() > brain_idx + 2
            && !conv_id.is_empty()
            && conv_id.len() <= 256
        {
            return conv_id.clone();
        }
        if parts.len() >= 2 && !parts[0].is_empty() && parts[0].len() <= 256 {
            return parts[0].clone();
        }
    }
    "antigravity-session".to_owned()
}

pub(super) fn parse_antigravity_file(
    path: &Path,
    root: &Path,
    provider: &str,
) -> io::Result<ParsedFile> {
    let mut parsed = ParsedFile::default();
    let reader = BufReader::with_capacity(
        JSONL_READER_CAPACITY,
        File::open(path)?.take(MAX_STREAMING_FILE_BYTES + 1),
    );
    let session = antigravity_session_id(path, root);
    let mut resolver = ProjectResolver::default();
    let mut last_model = String::new();
    let has_project = Cell::new(false);
    let mut warnings = std::mem::take(&mut parsed.warnings);
    for_each_jsonl_value_filtered(
        reader,
        provider,
        &mut warnings,
        |trimmed| {
            if !has_project.get() {
                return true;
            }
            let Ok(s) = std::str::from_utf8(trimmed) else {
                return true;
            };
            s.contains("PLANNER_RESPONSE") || s.contains("CHECKPOINT")
        },
        |sequence, value, warnings| {
            if !parsed.session_projects.contains_key(&session) {
                let proj = crate::events::extract_antigravity_cwd_from_value(&value)
                    .and_then(|cwd| resolver.resolve(&cwd))
                    .or_else(|| {
                        extract_project_from_fields(
                            &value,
                            &[
                                "cwd",
                                "workspace",
                                "workspace_path",
                                "project_root",
                                "/metadata/cwd",
                                "/metadata/workspace",
                            ],
                            &mut resolver,
                        )
                    });
                parsed.record_project_label(&session, proj);
                if parsed.session_projects.contains_key(&session) {
                    has_project.set(true);
                }
            }
            let kind_str = value["type"].as_str().unwrap_or("");
            if !matches!(kind_str, "PLANNER_RESPONSE" | "CHECKPOINT") {
                return true;
            }
            let m = label(&value["model"], 128);
            if !m.is_empty() {
                last_model = m;
            }
            if value.get("input_tokens").is_none()
                && value.get("output_tokens").is_none()
                && value.get("cache_read_tokens").is_none()
            {
                return true;
            }
            if parsed.records.len() >= MAX_RECORDS {
                warnings.insert(format!(
                    "{provider} metadata records capped at {MAX_RECORDS} per file; coverage is incomplete."
                ));
                return false;
            }
            let cached = number(&value, "cache_read_tokens");
            let input = number(&value, "input_tokens").and_then(|u| u.checked_add(cached?));
            let usage = TokenUsage {
                input_tokens: input,
                cached_input_tokens: cached,
                cache_write_tokens: None,
                output_tokens: number(&value, "output_tokens"),
                reasoning_tokens: None,
            };
            let id = value
                .get("step_index")
                .and_then(Value::as_u64)
                .map(|i| format!("step:{i}"))
                .unwrap_or_else(|| format!("line:{sequence}"));
            let time = value.get("created_at").and_then(timestamp_ms).unwrap_or(0);
            parsed.records.push(Record {
                session: session.clone(),
                context: Context {
                    model: last_model.clone(),
                    effort: String::new(),
                },
                time,
                sequence,
                forked: false,
                kind: RecordKind::MessageUsage {
                    id,
                    usage,
                    write_1h: None,
                },
            });
            true
        },
    )?;
    parsed.warnings = warnings;
    Ok(parsed)
}

pub(super) fn parse_deepseek_file(path: &Path) -> io::Result<ParsedFile> {
    let mut parsed = ParsedFile::default();
    if is_zstd_path(path) {
        let Some(bytes) = read_zstd_bytes(path, "deepseek-harness", &mut parsed.warnings)? else {
            return Ok(parsed);
        };
        parse_deepseek_reader(Cursor::new(bytes), &mut parsed)?;
    } else {
        let reader = BufReader::with_capacity(
            JSONL_READER_CAPACITY,
            File::open(path)?.take(MAX_STREAMING_FILE_BYTES + 1),
        );
        parse_deepseek_reader(reader, &mut parsed)?;
    }
    Ok(parsed)
}

fn parse_deepseek_reader(reader: impl BufRead, parsed: &mut ParsedFile) -> io::Result<()> {
    let mut session: Option<String> = None;
    let mut resolver = ProjectResolver::default();
    let mut context = Context::default();
    let mut in_seed = false;
    let mut warnings = std::mem::take(&mut parsed.warnings);
    for_each_jsonl_value(
        reader,
        "deepseek-harness",
        &mut warnings,
        |sequence, value, warnings| {
            let time = value.get("time").and_then(timestamp_ms).unwrap_or(0);
            match value["type"].as_str().unwrap_or("") {
                "session" => {
                    if let Some(id) = identity(&value["id"]) {
                        session = Some(id);
                    }
                    if let Some(sess) = &session
                        && !parsed.session_projects.contains_key(sess)
                        && let Some(proj) = extract_project_from_fields(
                            &value,
                            &["cwd", "workspace", "/data/cwd", "/data/workspace"],
                            &mut resolver,
                        )
                    {
                        parsed.record_project_label(sess, Some(proj));
                    }
                    in_seed = value["isSeeded"].as_bool() == Some(true);
                }
                "working-directory/change" => {
                    if let Some(sess) = &session
                        && let Some(proj) = extract_project_from_fields(
                            &value,
                            &["/data/cwd", "/data/workspace"],
                            &mut resolver,
                        )
                    {
                        parsed.session_projects.insert(sess.clone(), proj);
                    }
                }
                "session/end-seed" => {
                    in_seed = false;
                }
                "model/selection" => {
                    let model = label(&value["data"]["model"], 128);
                    if !model.is_empty() {
                        if context.model != model {
                            context.effort.clear();
                        }
                        context.model = model;
                    }
                }
                "subagent/descriptor" => {
                    let model = label(&value["data"]["agentModel"], 128);
                    if !model.is_empty() && context.model.is_empty() {
                        context.model = model;
                    }
                }
                "request/header" => {
                    let cfg = &value["data"]["header"]["config"];
                    let model = label(&cfg["model"], 128);
                    if !model.is_empty() {
                        context.model = model;
                    }
                    context.effort = label(&cfg["reasoningEffort"], 32);
                }
                _ if in_seed => {}
                "turn/start" => {
                    let Some(session) = &session else {
                        warnings.insert("deepseek-harness records without a session ID were excluded because sessions and duplicated usage cannot be identified safely.".to_owned());
                        return true;
                    };
                    if let Some(turn) = value["data"]["turn"].as_u64() {
                        if parsed.records.len() >= MAX_RECORDS {
                            warnings.insert(format!("deepseek-harness metadata records capped at {MAX_RECORDS} per file; coverage is incomplete."));
                            return false;
                        }
                        parsed.records.push(Record {
                            session: session.clone(),
                            context: context.clone(),
                            time,
                            sequence,
                            forked: false,
                            kind: RecordKind::Start {
                                id: format!("turn:{turn}"),
                            },
                        });
                    }
                }
                "turn/end" => {
                    let Some(session) = &session else {
                        return true;
                    };
                    if let Some(turn) = value["data"]["turn"].as_u64() {
                        if parsed.records.len() >= MAX_RECORDS {
                            warnings.insert(format!("deepseek-harness metadata records capped at {MAX_RECORDS} per file; coverage is incomplete."));
                            return false;
                        }
                        parsed.records.push(Record {
                            session: session.clone(),
                            context: context.clone(),
                            time,
                            sequence,
                            forked: false,
                            kind: RecordKind::Complete {
                                id: format!("turn:{turn}"),
                            },
                        });
                    }
                }
                "assistant/message" if value["data"]["usage"].is_object() => {
                    let Some(session) = &session else {
                        warnings.insert("deepseek-harness records without a session ID were excluded because sessions and duplicated usage cannot be identified safely.".to_owned());
                        return true;
                    };
                    let u = &value["data"]["usage"];
                    let msg_model = label(&value["data"]["message"]["source"]["model"], 128);
                    let model = if msg_model.is_empty() {
                        context.model.clone()
                    } else {
                        msg_model
                    };
                    let id = identity(&value["data"]["message"]["id"])
                        .or_else(|| {
                            value
                                .get("seq")
                                .and_then(Value::as_u64)
                                .map(|s| format!("seq:{s}"))
                        })
                        .unwrap_or_else(|| format!("line:{sequence}"));
                    let cached = number(u, "cacheReadTokens").unwrap_or(0);
                    let written = number(u, "cacheWriteTokens");
                    let input = number(u, "inputTokens")
                        .and_then(|i| i.checked_add(cached))
                        .and_then(|i| i.checked_add(written.unwrap_or(0)));
                    let usage = TokenUsage {
                        input_tokens: input,
                        cached_input_tokens: Some(cached),
                        cache_write_tokens: written,
                        output_tokens: number(u, "outputTokens"),
                        reasoning_tokens: number(u, "reasoningTokens"),
                    };
                    if parsed.records.len() >= MAX_RECORDS {
                        warnings.insert(format!("deepseek-harness metadata records capped at {MAX_RECORDS} per file; coverage is incomplete."));
                        return false;
                    }
                    parsed.records.push(Record {
                        session: session.clone(),
                        context: Context {
                            model,
                            effort: context.effort.clone(),
                        },
                        time,
                        sequence,
                        forked: false,
                        kind: RecordKind::MessageUsage {
                            id,
                            usage,
                            write_1h: None,
                        },
                    });
                }
                _ => {}
            }
            true
        },
    )?;
    parsed.warnings = warnings;
    Ok(())
}

fn gemini_record_from_msg(msg: &Value, session: &str, sequence: usize) -> Option<(String, Record)> {
    if msg["type"] != "gemini" || !msg["tokens"].is_object() {
        return None;
    }
    let id = identity(&msg["id"])?;
    let t = &msg["tokens"];
    let thoughts = number(t, "thoughts");
    let output = number(t, "output").and_then(|o| o.checked_add(thoughts.unwrap_or(0)));
    let usage = TokenUsage {
        input_tokens: number(t, "input"),
        cached_input_tokens: number(t, "cached"),
        cache_write_tokens: None,
        output_tokens: output,
        reasoning_tokens: thoughts,
    };
    let model = label(&msg["model"], 128);
    let time = msg.get("timestamp").and_then(timestamp_ms).unwrap_or(0);
    Some((
        id.clone(),
        Record {
            session: session.to_owned(),
            context: Context {
                model,
                effort: String::new(),
            },
            time,
            sequence,
            forked: false,
            kind: RecordKind::MessageUsage {
                id,
                usage,
                write_1h: None,
            },
        },
    ))
}

pub(super) fn parse_gemini_file(path: &Path) -> io::Result<ParsedFile> {
    let mut parsed = ParsedFile::default();
    let marker_project = path
        .parent()
        .and_then(|chats| chats.parent())
        .map(|proj_dir| proj_dir.join(".project_root"))
        .and_then(|marker| std::fs::read_to_string(marker).ok())
        .and_then(|raw| resolve_project_name(&raw));
    let is_json = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
    if is_json {
        let Some(bytes) = read_capped_bytes(path, MAX_FILE_BYTES)? else {
            parsed.warnings.insert(format!(
                "Coverage excludes files larger than {} MiB.",
                MAX_FILE_BYTES / 1024 / 1024
            ));
            return Ok(parsed);
        };
        let value: Value = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(_) => {
                parsed.warnings.insert("gemini-cli malformed or unfinished JSON records were skipped; coverage is incomplete.".to_owned());
                return Ok(parsed);
            }
        };
        let Some(session) = identity(&value["sessionId"]) else {
            parsed.warnings.insert("gemini-cli records without a session ID were excluded because sessions and duplicated usage cannot be identified safely.".to_owned());
            return Ok(parsed);
        };
        let mut resolver = ProjectResolver::default();
        let proj = marker_project.or_else(|| {
            extract_project_from_fields(&value, &["cwd", "projectRoot", "workspace"], &mut resolver)
        });
        parsed.record_project_label(&session, proj);
        if let Some(messages) = value["messages"].as_array() {
            for (idx, msg) in messages.iter().enumerate() {
                if let Some((_, record)) = gemini_record_from_msg(msg, &session, idx + 1)
                    && !push_record(&mut parsed, "gemini-cli", record)
                {
                    break;
                }
            }
        }
        return Ok(parsed);
    }

    let reader = BufReader::with_capacity(
        JSONL_READER_CAPACITY,
        File::open(path)?.take(MAX_STREAMING_FILE_BYTES + 1),
    );
    let mut session = None;
    let mut resolver = ProjectResolver::default();
    let mut by_id = HashMap::<String, usize>::new();
    let mut warnings = std::mem::take(&mut parsed.warnings);
    for_each_jsonl_value(
        reader,
        "gemini-cli",
        &mut warnings,
        |sequence, value, warnings| {
            if let Some(id) = identity(&value["sessionId"]) {
                session = Some(id);
            }
            if let Some(sess) = &session
                && !parsed.session_projects.contains_key(sess)
            {
                let proj = marker_project.clone().or_else(|| {
                    extract_project_from_fields(
                        &value,
                        &["cwd", "projectRoot", "workspace"],
                        &mut resolver,
                    )
                });
                parsed.record_project_label(sess, proj);
            }
            let mut handle_msg = |msg: &Value| {
                let Some(sess) = &session else {
                    warnings.insert("gemini-cli records without a session ID were excluded because sessions and duplicated usage cannot be identified safely.".to_owned());
                    return true;
                };
                let Some((id, record)) = gemini_record_from_msg(msg, sess, sequence) else {
                    return true;
                };
                if let Some(&slot) = by_id.get(&id) {
                    parsed.records[slot] = record;
                    return true;
                }
                if parsed.records.len() >= MAX_RECORDS {
                    warnings.insert(format!("gemini-cli metadata records capped at {MAX_RECORDS} per file; coverage is incomplete."));
                    return false;
                }
                by_id.insert(id, parsed.records.len());
                parsed.records.push(record);
                true
            };
            if let Some(messages) = value.pointer("/$set/messages").and_then(Value::as_array) {
                for msg in messages {
                    if !handle_msg(msg) {
                        return false;
                    }
                }
            } else if !handle_msg(&value) {
                return false;
            }
            true
        },
    )?;
    parsed.warnings = warnings;
    Ok(parsed)
}

pub(super) fn parse_qwen_file(path: &Path) -> io::Result<ParsedFile> {
    let mut parsed = ParsedFile::default();
    let reader = BufReader::with_capacity(
        JSONL_READER_CAPACITY,
        File::open(path)?.take(MAX_STREAMING_FILE_BYTES + 1),
    );
    let mut session = None;
    let mut resolver = ProjectResolver::default();
    let mut telemetry = Vec::new();
    let mut fallback = Vec::new();
    let mut warnings = std::mem::take(&mut parsed.warnings);
    for_each_jsonl_value(
        reader,
        "qwen-code",
        &mut warnings,
        |sequence, value, warnings| {
            if let Some(id) = identity(&value["sessionId"]) {
                session = Some(id);
            }
            if let Some(sess) = &session
                && !parsed.session_projects.contains_key(sess)
                && let Some(proj) = extract_project_from_fields(
                    &value,
                    &["cwd", "workspace", "projectRoot"],
                    &mut resolver,
                )
            {
                parsed.record_project_label(sess, Some(proj));
            }
            let base_time = value.get("timestamp").and_then(timestamp_ms).unwrap_or(0);
            if value["type"] == "system"
                && value["subtype"] == "ui_telemetry"
                && let Some(ui) = value.pointer("/systemPayload/uiEvent")
                && ui["event.name"] == "qwen-code.api_response"
            {
                let Some(sess) = &session else {
                    warnings.insert("qwen-code records without a session ID were excluded because sessions and duplicated usage cannot be identified safely.".to_owned());
                    return true;
                };
                if telemetry.len() >= MAX_RECORDS {
                    warnings.insert(format!("qwen-code metadata records capped at {MAX_RECORDS} per file; coverage is incomplete."));
                    return false;
                }
                let time = ui
                    .get("event.timestamp")
                    .and_then(timestamp_ms)
                    .unwrap_or(base_time);
                let id = identity(&ui["response_id"])
                    .or_else(|| identity(&value["uuid"]))
                    .unwrap_or_else(|| format!("line:{sequence}"));
                let thoughts = number(ui, "thoughts_token_count");
                let raw_out = number(ui, "output_token_count");
                let usage = TokenUsage {
                    input_tokens: number(ui, "input_token_count"),
                    cached_input_tokens: number(ui, "cached_content_token_count"),
                    cache_write_tokens: None,
                    output_tokens: raw_out.and_then(|o| o.checked_add(thoughts.unwrap_or(0))),
                    reasoning_tokens: thoughts,
                };
                telemetry.push(Record {
                    session: sess.clone(),
                    context: Context {
                        model: label(&ui["model"], 128),
                        effort: String::new(),
                    },
                    time,
                    sequence,
                    forked: false,
                    kind: RecordKind::MessageUsage {
                        id,
                        usage,
                        write_1h: None,
                    },
                });
            } else if value["type"] == "assistant" && value["usageMetadata"].is_object() {
                let Some(sess) = &session else {
                    warnings.insert("qwen-code records without a session ID were excluded because sessions and duplicated usage cannot be identified safely.".to_owned());
                    return true;
                };
                if fallback.len() < MAX_RECORDS {
                    let um = &value["usageMetadata"];
                    let id = identity(&value["uuid"])
                        .or_else(|| identity(&value["messageId"]))
                        .unwrap_or_else(|| format!("line:{sequence}"));
                    let mut model = label(&value["model"], 128);
                    if model.is_empty() {
                        model = label(
                            value
                                .pointer("/executionContext/modelId")
                                .unwrap_or(&Value::Null),
                            128,
                        );
                    }
                    let thoughts = number(um, "thoughtsTokenCount");
                    let raw_out = number(um, "candidatesTokenCount");
                    let usage = TokenUsage {
                        input_tokens: number(um, "promptTokenCount"),
                        cached_input_tokens: number(um, "cachedContentTokenCount"),
                        cache_write_tokens: None,
                        output_tokens: raw_out.and_then(|o| o.checked_add(thoughts.unwrap_or(0))),
                        reasoning_tokens: thoughts,
                    };
                    fallback.push(Record {
                        session: sess.clone(),
                        context: Context {
                            model,
                            effort: String::new(),
                        },
                        time: base_time,
                        sequence,
                        forked: false,
                        kind: RecordKind::MessageUsage {
                            id,
                            usage,
                            write_1h: None,
                        },
                    });
                }
            }
            true
        },
    )?;
    parsed.records = if telemetry.is_empty() {
        fallback
    } else {
        telemetry
    };
    parsed.warnings = warnings;
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antigravity_session_id_extracts_conversation_uuid_for_t3_code_and_standalone() {
        let t3_root = Path::new(r"C:\Users\PC\.t3\userdata\providers\antigravity");
        let t3_conv_a = t3_root.join(
            r"ac0a3dfd6dddb20962cecff6ee5fe65e19d3923be20e52c5ab52ff877f7e4c32\antigravity-acp\brain\aebabebe-f15d-4b30-9b42-4601edeac78f\.system_generated\logs\transcript.jsonl",
        );
        let t3_conv_b = t3_root.join(
            r"ac0a3dfd6dddb20962cecff6ee5fe65e19d3923be20e52c5ab52ff877f7e4c32\antigravity-acp\brain\11111111-2222-3333-4444-555555555555\.system_generated\logs\transcript.jsonl",
        );
        assert_eq!(
            antigravity_session_id(&t3_conv_a, t3_root),
            "aebabebe-f15d-4b30-9b42-4601edeac78f"
        );
        assert_eq!(
            antigravity_session_id(&t3_conv_b, t3_root),
            "11111111-2222-3333-4444-555555555555"
        );

        let ag_root = Path::new(r"C:\Users\PC\.gemini\antigravity\brain");
        let ag_conv = ag_root
            .join(r"d4c6dbde-4628-46be-935e-64a5b4c7eb79\.system_generated\logs\transcript.jsonl");
        assert_eq!(
            antigravity_session_id(&ag_conv, ag_root),
            "d4c6dbde-4628-46be-935e-64a5b4c7eb79"
        );
    }
}
