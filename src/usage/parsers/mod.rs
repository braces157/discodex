mod jsonl;
mod sessions;
mod sqlite;

use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, BufRead, Read},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::Value;

use super::{
    project::{ProjectResolver, resolve_project_name},
    types::{MAX_FILE_BYTES, MAX_LINE_BYTES, MAX_RECORDS, ParsedFile, Record},
};
use crate::provider::SessionStore;

pub(crate) use self::sessions::droid_log_path;

use self::{
    jsonl::{
        parse_antigravity_file, parse_claude_file, parse_codex_file, parse_deepseek_file,
        parse_gemini_file, parse_qwen_file,
    },
    sessions::{
        parse_aider_file, parse_cline_like_file, parse_copilot_file, parse_droid_file,
        parse_junie_file,
    },
    sqlite::{parse_crush_db, parse_opencode_db, parse_zcode_db, parse_zed_db},
};

pub(crate) fn parse_source(
    path: &Path,
    root: &Path,
    provider: &str,
    store: SessionStore,
) -> io::Result<ParsedFile> {
    if store == SessionStore::Sqlite {
        return match provider {
            "opencode" | "kilo-code" => parse_opencode_db(path, provider),
            "zed" => parse_zed_db(path),
            "crush" => parse_crush_db(path),
            "zcode" => parse_zcode_db(path),
            _ => Ok(ParsedFile::default()),
        };
    }

    match provider {
        "codex" => parse_codex_file(path),
        "claude-code" => parse_claude_file(path),
        "antigravity" | "t3-code" => parse_antigravity_file(path, root, provider),
        "deepseek-harness" => parse_deepseek_file(path),
        "gemini-cli" => parse_gemini_file(path),
        "qwen-code" => parse_qwen_file(path),
        "factory-droid" => parse_droid_file(path),
        "copilot-cli" => parse_copilot_file(path),
        "junie" => parse_junie_file(path),
        "cline" | "roo-code" => parse_cline_like_file(path, provider),
        "aider" => parse_aider_file(path),
        _ => Ok(ParsedFile::default()),
    }
}

pub(crate) fn is_zstd_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zst") || ext.eq_ignore_ascii_case("zstd"))
}

pub(crate) fn read_capped_bytes(path: &Path, max_bytes: u64) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(max_bytes + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Ok(None);
    }
    Ok(Some(bytes))
}

pub(crate) fn read_zstd_bytes(
    path: &Path,
    provider: &str,
    warnings: &mut BTreeSet<String>,
) -> io::Result<Option<Vec<u8>>> {
    let Some(compressed) = read_capped_bytes(path, MAX_FILE_BYTES)? else {
        warnings.insert(format!(
            "Coverage excludes files larger than {} MiB.",
            MAX_FILE_BYTES / 1024 / 1024
        ));
        return Ok(None);
    };
    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset < compressed.len() {
        let remaining = &compressed[offset..];
        if remaining.len() >= 4
            && remaining[1..4] == [0x2a, 0x4d, 0x18]
            && (0x50..=0x5f).contains(&remaining[0])
        {
            if remaining.len() < 8 {
                warnings.insert(format!(
                    "{provider} unfinished compressed frame was skipped; coverage may be incomplete."
                ));
                break;
            }
            let payload_len =
                u32::from_le_bytes([remaining[4], remaining[5], remaining[6], remaining[7]])
                    as usize;
            let Some(frame_len) = 8usize.checked_add(payload_len) else {
                warnings.insert(format!(
                    "{provider} malformed compressed frame was skipped; coverage is incomplete."
                ));
                break;
            };
            if frame_len > remaining.len() {
                warnings.insert(format!(
                    "{provider} unfinished compressed frame was skipped; coverage may be incomplete."
                ));
                break;
            }
            offset += frame_len;
            continue;
        }
        if remaining.len() >= 4 && remaining[..4] != [0x28, 0xb5, 0x2f, 0xfd] {
            warnings.insert(format!(
                "{provider} malformed compressed frame was skipped; coverage is incomplete."
            ));
            break;
        }
        let Ok(frame_len) = zstd::zstd_safe::find_frame_compressed_size(remaining) else {
            warnings.insert(format!(
                "{provider} unfinished compressed frame was skipped; coverage may be incomplete."
            ));
            break;
        };
        let mut decoder = zstd::stream::read::Decoder::new(&remaining[..frame_len])?;
        let budget = (MAX_FILE_BYTES as usize).saturating_sub(out.len()) + 1;
        let mut chunk = Vec::new();
        if (&mut decoder)
            .take(budget as u64)
            .read_to_end(&mut chunk)
            .is_err()
        {
            warnings.insert(format!(
                "{provider} malformed compressed frame was skipped; coverage is incomplete."
            ));
            break;
        }
        if out.len() + chunk.len() > MAX_FILE_BYTES as usize {
            warnings.insert(format!(
                "Coverage excludes decompressed files larger than {} MiB.",
                MAX_FILE_BYTES / 1024 / 1024
            ));
            return Ok(None);
        }
        out.extend_from_slice(&chunk);
        offset += frame_len;
    }
    Ok(Some(out))
}

pub(crate) const JSONL_READER_CAPACITY: usize = 64 * 1024;

pub(crate) fn for_each_jsonl_value(
    reader: impl BufRead,
    provider: &str,
    warnings: &mut BTreeSet<String>,
    handle: impl FnMut(usize, Value, &mut BTreeSet<String>) -> bool,
) -> io::Result<()> {
    for_each_jsonl_value_filtered(reader, provider, warnings, |_| true, handle)
}

pub(crate) fn for_each_jsonl_value_filtered(
    mut reader: impl BufRead,
    provider: &str,
    warnings: &mut BTreeSet<String>,
    mut might_match: impl FnMut(&[u8]) -> bool,
    mut handle: impl FnMut(usize, Value, &mut BTreeSet<String>) -> bool,
) -> io::Result<()> {
    let mut buffer = Vec::new();
    let mut sequence = 0usize;
    loop {
        buffer.clear();
        let read = reader
            .by_ref()
            .take((MAX_LINE_BYTES + 1) as u64)
            .read_until(b'\n', &mut buffer)?;
        if read == 0 {
            break;
        }
        sequence += 1;
        if buffer.len() > MAX_LINE_BYTES {
            warnings.insert(format!(
                "{provider} lines larger than 2 MiB were skipped; coverage is incomplete."
            ));
            while !buffer.ends_with(b"\n") {
                buffer.clear();
                if reader
                    .by_ref()
                    .take((MAX_LINE_BYTES + 1) as u64)
                    .read_until(b'\n', &mut buffer)?
                    == 0
                {
                    break;
                }
            }
            continue;
        }
        let trimmed = trim_ascii_bytes(&buffer);
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with(b"{") && trimmed.ends_with(b"}") && !might_match(trimmed) {
            continue;
        }
        let value: Value = match serde_json::from_slice(trimmed) {
            Ok(value) => value,
            Err(_) => {
                warnings.insert(format!(
                    "{provider} malformed or unfinished JSONL records were skipped; coverage is incomplete."
                ));
                continue;
            }
        };
        if !handle(sequence, value, warnings) {
            break;
        }
    }
    Ok(())
}

fn trim_ascii_bytes(mut bytes: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = bytes.split_first() {
        if first.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    while let Some((&last, rest)) = bytes.split_last() {
        if last.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

pub(crate) fn push_record(parsed: &mut ParsedFile, provider: &str, record: Record) -> bool {
    if parsed.records.len() >= MAX_RECORDS {
        parsed.warnings.insert(format!(
            "{provider} metadata records capped at {MAX_RECORDS} per file; coverage is incomplete."
        ));
        return false;
    }
    parsed.records.push(record);
    true
}

pub(crate) fn parse_flexible_timestamp(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.timestamp_millis());
    }
    let n = trimmed.parse::<i64>().ok()?;
    timestamp_ms(&Value::from(n))
}

pub(crate) fn system_time_ms(t: SystemTime) -> Option<i64> {
    t.duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
}

pub(crate) fn extract_project_from_fields(
    value: &Value,
    keys: &[&str],
    resolver: &mut ProjectResolver,
) -> Option<String> {
    for key in keys {
        let candidate = if key.starts_with('/') {
            value.pointer(key)
        } else {
            value.get(*key)
        };
        if let Some(raw) = candidate.and_then(Value::as_str)
            && let Some(project) = resolver.resolve(raw)
        {
            return Some(project);
        }
    }
    None
}

pub(crate) fn resolve_project_from_path(path: &Path) -> Option<String> {
    resolve_project_name(&path.to_string_lossy())
}

pub(crate) fn label(value: &Value, max: usize) -> String {
    value
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= max
                && !s.starts_with('/')
                && s.as_bytes().get(1) != Some(&b':')
                && !s.contains("://")
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.:/@".contains(&c))
        })
        .unwrap_or("")
        .to_owned()
}

pub(crate) fn identity(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .map(str::to_owned)
}

pub(crate) fn task_id(payload: &Value) -> String {
    identity(&payload["turn_id"])
        .or_else(|| identity(&payload["task_id"]))
        .unwrap_or_default()
}

pub(crate) fn number(value: &Value, key: &str) -> Option<u64> {
    value.get(key)?.as_u64()
}

pub(crate) fn timestamp_ms(value: &Value) -> Option<i64> {
    if let Some(s) = value.as_str() {
        return chrono::DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|date| date.timestamp_millis());
    }
    let n = value.as_i64()?;
    if n < 0 {
        None
    } else if n < 100_000_000_000 {
        n.checked_mul(1000)
    } else {
        Some(n)
    }
}
