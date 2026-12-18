use std::{
    fs::{self, File},
    io::{self, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use serde_json::Value;

use super::{
    JSONL_READER_CAPACITY, extract_project_from_fields, for_each_jsonl_value, identity, label,
    number, push_record, read_capped_bytes, resolve_project_from_path, system_time_ms,
    timestamp_ms,
};
use crate::usage::{
    discovery::fnv1a_64,
    project::ProjectResolver,
    types::{
        Context, MAX_FILE_BYTES, MAX_RECORDS, MAX_STREAMING_FILE_BYTES, ParsedFile, Record,
        RecordKind, TokenUsage,
    },
};

pub(crate) fn droid_log_path(settings_path: &Path) -> Option<PathBuf> {
    let name = settings_path.file_name()?.to_str()?;
    let lower = name.to_ascii_lowercase();
    let stem_len = lower.strip_suffix(".settings.json")?.len();
    Some(settings_path.with_file_name(format!("{}.jsonl", &name[..stem_len])))
}

fn droid_last_timestamp(jsonl_path: &Path) -> Option<i64> {
    let mut file = File::open(jsonl_path).ok()?;
    let len = file.metadata().ok()?.len();
    let tail_start = len.saturating_sub(65_536);
    file.seek(SeekFrom::Start(tail_start)).ok()?;
    let mut buf = Vec::new();
    file.take(65_537).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    for line in text.lines().rev() {
        if let Ok(val) = serde_json::from_str::<Value>(line)
            && let Some(ts) = val.get("timestamp").and_then(timestamp_ms)
        {
            return Some(ts);
        }
    }
    None
}

pub(super) fn parse_droid_file(path: &Path) -> io::Result<ParsedFile> {
    let mut parsed = ParsedFile::default();
    let Some(bytes) = read_capped_bytes(path, MAX_FILE_BYTES)? else {
        parsed.warnings.insert(format!(
            "Coverage excludes files larger than {} MiB.",
            MAX_FILE_BYTES / 1024 / 1024
        ));
        return Ok(parsed);
    };
    let doc: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => {
            parsed.warnings.insert("factory-droid malformed or unfinished settings JSON was skipped; coverage is incomplete.".to_owned());
            return Ok(parsed);
        }
    };
    let tu = &doc["tokenUsage"];
    if !tu.is_object() {
        return Ok(parsed);
    }
    let raw_in = number(tu, "inputTokens");
    let raw_out = number(tu, "outputTokens");
    let cached = number(tu, "cacheReadTokens");
    let written = number(tu, "cacheCreationTokens");
    if raw_in.unwrap_or(0) == 0
        && raw_out.unwrap_or(0) == 0
        && cached.unwrap_or(0) == 0
        && written.unwrap_or(0) == 0
    {
        return Ok(parsed);
    }
    let Some(session) = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| {
            let lower = n.to_ascii_lowercase();
            let len = lower.strip_suffix(".settings.json")?.len();
            Some(n[..len].to_owned())
        })
        .filter(|s| !s.is_empty() && s.len() <= 256)
    else {
        return Ok(parsed);
    };
    let input = raw_in.and_then(|i| i.checked_add(cached?)?.checked_add(written?));
    let usage = TokenUsage {
        input_tokens: input,
        cached_input_tokens: cached,
        cache_write_tokens: written,
        output_tokens: raw_out,
        reasoning_tokens: number(tu, "thinkingTokens"),
    };
    let time = droid_log_path(path)
        .and_then(|p| droid_last_timestamp(&p))
        .or_else(|| {
            fs::metadata(path)
                .ok()?
                .modified()
                .ok()
                .and_then(system_time_ms)
        })
        .unwrap_or(0);
    parsed.warnings.insert(
        "factory-droid reports session-level totals rather than per-request records.".to_owned(),
    );
    let mut resolver = ProjectResolver::default();
    let proj =
        extract_project_from_fields(&doc, &["cwd", "workspace", "projectRoot"], &mut resolver);
    parsed.record_project_label(&session, proj);
    parsed.records.push(Record {
        session,
        context: Context {
            model: label(&doc["model"], 128),
            effort: label(&doc["reasoningEffort"], 32),
        },
        time,
        sequence: 1,
        forked: false,
        kind: RecordKind::MessageUsage {
            id: "session".to_owned(),
            usage,
            write_1h: None,
        },
    });
    Ok(parsed)
}

fn copilot_usage_from_obj(u: &Value) -> TokenUsage {
    let raw_in = number(u, "inputTokens").or_else(|| number(u, "input_tokens"));
    let output = number(u, "outputTokens").or_else(|| number(u, "output_tokens"));
    let cached = number(u, "cacheReadTokens").or_else(|| number(u, "cache_read_input_tokens"));
    let written =
        number(u, "cacheWriteTokens").or_else(|| number(u, "cache_creation_input_tokens"));
    let input = raw_in.and_then(|i| {
        let add = cached.unwrap_or(0).saturating_add(written.unwrap_or(0));
        if add > i { i.checked_add(add) } else { Some(i) }
    });
    TokenUsage {
        input_tokens: input,
        cached_input_tokens: cached,
        cache_write_tokens: written,
        output_tokens: output,
        reasoning_tokens: None,
    }
}

pub(super) fn parse_copilot_file(path: &Path) -> io::Result<ParsedFile> {
    let mut parsed = ParsedFile::default();
    let reader = BufReader::with_capacity(
        JSONL_READER_CAPACITY,
        File::open(path)?.take(MAX_STREAMING_FILE_BYTES + 1),
    );
    let fallback_session = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .map(str::to_owned);
    let mut session = fallback_session;
    let mut resolver = ProjectResolver::default();
    let mut context = Context::default();
    let mut task_records = Vec::new();
    let mut usage_records = Vec::new();
    let mut shutdown_fallback = Vec::new();
    let mut warnings = std::mem::take(&mut parsed.warnings);
    for_each_jsonl_value(
        reader,
        "copilot-cli",
        &mut warnings,
        |sequence, value, warnings| {
            let kind_str = value["type"].as_str().unwrap_or("");
            let data = &value["data"];
            let time = value.get("timestamp").and_then(timestamp_ms).unwrap_or(0);
            let ephemeral = value["ephemeral"].as_bool() == Some(true);
            match kind_str {
                "session.start" => {
                    if let Some(id) = identity(&data["sessionId"]) {
                        session = Some(id);
                    }
                    if let Some(sess) = &session
                        && let Some(proj) = extract_project_from_fields(
                            data,
                            &["/context/cwd", "cwd", "workspace"],
                            &mut resolver,
                        )
                    {
                        parsed.record_project_label(sess, Some(proj));
                    }
                    let m = label(&data["selectedModel"], 128);
                    if !m.is_empty() {
                        context.model = m;
                    }
                }
                "session.model_change" => {
                    let m = label(&data["newModel"], 128);
                    if !m.is_empty() {
                        context.model = m;
                    }
                }
                "assistant.turn_start" if !ephemeral => {
                    let m = label(&data["model"], 128);
                    if !m.is_empty() {
                        context.model = m;
                    }
                    if let Some(sess) = &session
                        && task_records.len() < MAX_RECORDS
                    {
                        let id = identity(&data["turnId"]).unwrap_or_else(|| "turn".to_owned());
                        task_records.push(Record {
                            session: sess.clone(),
                            context: context.clone(),
                            time,
                            sequence,
                            forked: false,
                            kind: RecordKind::Start { id },
                        });
                    }
                }
                "assistant.turn_end" if !ephemeral => {
                    if let Some(sess) = &session
                        && task_records.len() < MAX_RECORDS
                    {
                        let id = identity(&data["turnId"]).unwrap_or_else(|| "turn".to_owned());
                        task_records.push(Record {
                            session: sess.clone(),
                            context: context.clone(),
                            time,
                            sequence,
                            forked: false,
                            kind: RecordKind::Complete { id },
                        });
                    }
                }
                "assistant.usage" => {
                    let Some(sess) = &session else {
                        return true;
                    };
                    if usage_records.len() >= MAX_RECORDS {
                        warnings.insert(format!("copilot-cli metadata records capped at {MAX_RECORDS} per file; coverage is incomplete."));
                        return false;
                    }
                    let u = data.get("usage").filter(|v| v.is_object()).unwrap_or(data);
                    let mut model = label(&u["model"], 128);
                    if model.is_empty() {
                        model = label(&data["model"], 128);
                    }
                    if model.is_empty() {
                        model = context.model.clone();
                    }
                    let usage = copilot_usage_from_obj(u);
                    if usage.any() {
                        let id =
                            identity(&value["id"]).unwrap_or_else(|| format!("line:{sequence}"));
                        usage_records.push(Record {
                            session: sess.clone(),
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
                        });
                    }
                }
                "session.usage_checkpoint" | "session.shutdown" => {
                    let Some(sess) = &session else {
                        return true;
                    };
                    if let Some(metrics) = data.get("modelMetrics").and_then(Value::as_object) {
                        let mut batch = Vec::new();
                        for (idx, (model_key, entry)) in metrics.iter().enumerate() {
                            let u = entry
                                .get("usage")
                                .filter(|v| v.is_object())
                                .unwrap_or(entry);
                            let usage = copilot_usage_from_obj(u);
                            if usage.any() {
                                let model = label(&Value::String(model_key.clone()), 128);
                                batch.push(Record {
                                    session: sess.clone(),
                                    context: Context {
                                        model,
                                        effort: String::new(),
                                    },
                                    time,
                                    sequence,
                                    forked: false,
                                    kind: RecordKind::MessageUsage {
                                        id: format!("shutdown:{idx}"),
                                        usage,
                                        write_1h: None,
                                    },
                                });
                            }
                        }
                        if !batch.is_empty() {
                            shutdown_fallback = batch;
                        }
                    } else {
                        let u = data.get("usage").filter(|v| v.is_object()).unwrap_or(data);
                        let usage = copilot_usage_from_obj(u);
                        if usage.any() {
                            let mut model = label(&u["model"], 128);
                            if model.is_empty() {
                                model = context.model.clone();
                            }
                            shutdown_fallback = vec![Record {
                                session: sess.clone(),
                                context: Context {
                                    model,
                                    effort: String::new(),
                                },
                                time,
                                sequence,
                                forked: false,
                                kind: RecordKind::MessageUsage {
                                    id: "shutdown:0".to_owned(),
                                    usage,
                                    write_1h: None,
                                },
                            }];
                        }
                    }
                }
                _ => {}
            }
            true
        },
    )?;
    parsed.records.extend(task_records);
    if usage_records.is_empty() {
        parsed.records.extend(shutdown_fallback);
    } else {
        parsed.records.extend(usage_records);
    }
    if parsed.records.len() > MAX_RECORDS {
        parsed.records.truncate(MAX_RECORDS);
        warnings.insert(format!(
            "copilot-cli metadata records capped at {MAX_RECORDS} per file; coverage is incomplete."
        ));
    }
    parsed.warnings = warnings;
    Ok(parsed)
}

pub(super) fn parse_junie_file(path: &Path) -> io::Result<ParsedFile> {
    let mut parsed = ParsedFile::default();
    let reader = BufReader::with_capacity(
        JSONL_READER_CAPACITY,
        File::open(path)?.take(MAX_STREAMING_FILE_BYTES + 1),
    );
    let dir_session = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .map(str::to_owned);
    let mut warnings = std::mem::take(&mut parsed.warnings);
    for_each_jsonl_value(
        reader,
        "junie",
        &mut warnings,
        |sequence, value, _warnings| {
            if value["kind"] != "SessionA2uxEvent" {
                return true;
            }
            let event = &value["event"];
            if event["state"].as_str() == Some("COMPLETED") {
                return true;
            }
            let agent_event = &event["agentEvent"];
            if agent_event["kind"] != "LlmResponseMetadataEvent" {
                return true;
            }
            let Some(model_usage) = agent_event["modelUsage"].as_array() else {
                return true;
            };
            let session = dir_session
                .clone()
                .or_else(|| identity(&value["taskId"]))
                .unwrap_or_else(|| "junie-session".to_owned());
            let time = value.get("timestampMs").and_then(timestamp_ms).unwrap_or(0);
            for (idx, entry) in model_usage.iter().enumerate() {
                let cached =
                    number(entry, "cacheReadTokens").or_else(|| number(entry, "cachedInputTokens"));
                let raw_in = number(entry, "inputTokens");
                let output = number(entry, "outputTokens");
                if raw_in.is_none() && output.is_none() && cached.is_none() {
                    continue;
                }
                let usage = TokenUsage {
                    input_tokens: raw_in,
                    cached_input_tokens: cached,
                    cache_write_tokens: None,
                    output_tokens: output,
                    reasoning_tokens: None,
                };
                let task_prefix = identity(&value["taskId"]).unwrap_or_else(|| session.clone());
                if !push_record(
                    &mut parsed,
                    "junie",
                    Record {
                        session: session.clone(),
                        context: Context {
                            model: label(&entry["model"], 128),
                            effort: String::new(),
                        },
                        time,
                        sequence,
                        forked: false,
                        kind: RecordKind::MessageUsage {
                            id: format!("{task_prefix}:{sequence}:{idx}"),
                            usage,
                            write_1h: None,
                        },
                    },
                ) {
                    return false;
                }
            }
            true
        },
    )?;
    parsed.warnings = warnings;
    Ok(parsed)
}

fn read_cline_history_model(ui_path: &Path) -> String {
    let history = ui_path.with_file_name("history_item.json");
    let Ok(Some(bytes)) = read_capped_bytes(&history, 65_536) else {
        return String::new();
    };
    let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
        return String::new();
    };
    for key in ["modelId", "model_id", "model"] {
        let m = label(&doc[key], 128);
        if !m.is_empty() {
            return m;
        }
    }
    String::new()
}

pub(super) fn parse_cline_like_file(path: &Path, provider: &str) -> io::Result<ParsedFile> {
    let mut parsed = ParsedFile::default();
    let Some(bytes) = read_capped_bytes(path, MAX_FILE_BYTES)? else {
        parsed.warnings.insert(format!(
            "Coverage excludes files larger than {} MiB.",
            MAX_FILE_BYTES / 1024 / 1024
        ));
        return Ok(parsed);
    };
    let doc: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => {
            parsed.warnings.insert(format!(
                "{provider} malformed or unfinished JSON records were skipped; coverage is incomplete."
            ));
            return Ok(parsed);
        }
    };
    let items = match &doc {
        Value::Array(items) => items.as_slice(),
        Value::Object(map) => map
            .get("messages")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]),
        _ => &[],
    };
    let session = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .unwrap_or("task-session")
        .to_owned();
    let fallback_model = read_cline_history_model(path);
    for (idx, item) in items.iter().enumerate() {
        if item["type"] != "say" || item["say"] != "api_req_started" {
            continue;
        }
        let parsed_text = item
            .get("text")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| s.starts_with('{'))
            .and_then(|s| serde_json::from_str::<Value>(s).ok());
        let src = parsed_text
            .as_ref()
            .filter(|v| {
                v.get("tokensIn").is_some()
                    || v.get("tokensOut").is_some()
                    || v.get("cacheReads").is_some()
                    || v.get("cacheWrites").is_some()
            })
            .unwrap_or(item);
        let raw_in = number(src, "tokensIn");
        let raw_out = number(src, "tokensOut");
        let cached = number(src, "cacheReads");
        let written = number(src, "cacheWrites");
        if raw_in.is_none() && raw_out.is_none() && cached.is_none() && written.is_none() {
            continue;
        }
        let input = raw_in.and_then(|i| {
            i.checked_add(cached.unwrap_or(0))?
                .checked_add(written.unwrap_or(0))
        });
        let usage = TokenUsage {
            input_tokens: input,
            cached_input_tokens: cached,
            cache_write_tokens: written,
            output_tokens: raw_out,
            reasoning_tokens: None,
        };
        let mut model = label(&src["model"], 128);
        if model.is_empty() {
            model = label(&src["modelId"], 128);
        }
        if model.is_empty() {
            model = fallback_model.clone();
        }
        let time = item.get("ts").and_then(timestamp_ms).unwrap_or(0);
        if !push_record(
            &mut parsed,
            provider,
            Record {
                session: session.clone(),
                context: Context {
                    model,
                    effort: String::new(),
                },
                time,
                sequence: idx + 1,
                forked: false,
                kind: RecordKind::MessageUsage {
                    id: format!("req:{idx}:{time}"),
                    usage,
                    write_1h: None,
                },
            },
        ) {
            break;
        }
    }
    Ok(parsed)
}

fn parse_aider_count(text: &str) -> Option<u64> {
    let cleaned = text.trim().replace(',', "");
    if cleaned.is_empty() {
        return None;
    }
    let last = cleaned.bytes().last()?;
    match last {
        b'k' | b'K' => {
            let v: f64 = cleaned[..cleaned.len() - 1].parse().ok()?;
            (v.is_finite() && v >= 0.0).then_some((v * 1_000.0).round() as u64)
        }
        b'm' | b'M' => {
            let v: f64 = cleaned[..cleaned.len() - 1].parse().ok()?;
            (v.is_finite() && v >= 0.0).then_some((v * 1_000_000.0).round() as u64)
        }
        _ => cleaned.parse::<u64>().ok(),
    }
}

fn parse_aider_tokens_line(rest: &str) -> Option<TokenUsage> {
    let prefix = rest.split(" Cost:").next().unwrap_or(rest);
    if prefix.len() > 512 {
        return None;
    }
    let mut sent = None;
    let mut received = None;
    let mut cache_read = None;
    let mut cache_write = None;
    let mut current = String::new();
    for raw_part in prefix.split(',') {
        let part_trimmed = raw_part.trim();
        if current.is_empty() {
            current.push_str(part_trimmed);
        } else {
            current.push(',');
            current.push_str(part_trimmed);
        }
        let p = current.trim().trim_end_matches('.').trim();
        let lower = p.to_ascii_lowercase();
        if let Some(num) = lower.strip_suffix(" sent") {
            sent = parse_aider_count(num);
            current.clear();
        } else if let Some(num) = lower.strip_suffix(" received") {
            received = parse_aider_count(num);
            current.clear();
        } else if let Some(num) = lower
            .strip_suffix(" cache reads")
            .or_else(|| lower.strip_suffix(" cache read"))
            .or_else(|| lower.strip_suffix(" cache hits"))
            .or_else(|| lower.strip_suffix(" cache hit"))
        {
            cache_read = parse_aider_count(num);
            current.clear();
        } else if let Some(num) = lower
            .strip_suffix(" cache writes")
            .or_else(|| lower.strip_suffix(" cache write"))
        {
            cache_write = parse_aider_count(num);
            current.clear();
        } else {
            // Only keep `current` across a comma if it is a pure numeric thousands prefix (e.g. "5" before "244 sent").
            let is_numeric_prefix = !p.is_empty()
                && p.len() <= 24
                && p.bytes().all(|b| b.is_ascii_digit() || b == b',');
            if !is_numeric_prefix {
                current.clear();
            }
        }
    }
    if sent.is_none() && received.is_none() {
        return None;
    }
    let input = sent.and_then(|s| {
        if cache_read.is_some() || cache_write.is_some() {
            let extra = cache_read
                .unwrap_or(0)
                .saturating_add(cache_write.unwrap_or(0));
            if extra > s {
                s.checked_add(extra)
            } else {
                Some(s)
            }
        } else {
            Some(s)
        }
    });
    Some(TokenUsage {
        input_tokens: input,
        cached_input_tokens: cache_read,
        cache_write_tokens: cache_write,
        output_tokens: received,
        reasoning_tokens: None,
    })
}

pub(super) fn parse_aider_file(path: &Path) -> io::Result<ParsedFile> {
    let mut parsed = ParsedFile::default();
    let Some(bytes) = read_capped_bytes(path, MAX_FILE_BYTES)? else {
        parsed.warnings.insert(format!(
            "Coverage excludes files larger than {} MiB.",
            MAX_FILE_BYTES / 1024 / 1024
        ));
        return Ok(parsed);
    };
    let text = String::from_utf8_lossy(&bytes);
    let aider_project = path.parent().and_then(resolve_project_from_path);
    let path_hash = fnv1a_64(path.to_string_lossy().as_bytes());
    let mut session_idx = 0usize;
    let mut session = format!("aider-{path_hash:016x}-0");
    parsed.record_project_label(&session, aider_project.clone());
    let mut model = String::new();
    for (idx, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim_end();
        if line.starts_with("# aider chat started at ") {
            session_idx += 1;
            session = format!("aider-{path_hash:016x}-{session_idx}");
            parsed.record_project_label(&session, aider_project.clone());
        } else if let Some(rest) = line.strip_prefix("> Main model: ") {
            if let Some(tok) = rest.split_whitespace().next() {
                let m = label(&Value::String(tok.to_owned()), 128);
                if !m.is_empty() {
                    model = m;
                }
            }
        } else if let Some(rest) = line.strip_prefix("> Tokens: ")
            && let Some(usage) = parse_aider_tokens_line(rest)
        {
            let sequence = idx + 1;
            if !push_record(
                &mut parsed,
                "aider",
                Record {
                    session: session.clone(),
                    context: Context {
                        model: model.clone(),
                        effort: String::new(),
                    },
                    time: 0,
                    sequence,
                    forked: false,
                    kind: RecordKind::MessageUsage {
                        id: format!("line:{sequence}"),
                        usage,
                        write_1h: None,
                    },
                },
            ) {
                break;
            }
        }
    }
    Ok(parsed)
}
