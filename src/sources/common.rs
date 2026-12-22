use serde_json::Value;

use crate::events::basename;

// Only short ASCII identifiers may reach presence. Providers differ in which
// punctuation they allow, especially for call IDs.
pub(super) fn identifier(raw: &str, max_len: usize, punctuation: &[u8]) -> Option<String> {
    let id = raw.trim();
    if id.is_empty() || id.len() > max_len {
        return None;
    }
    id.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || punctuation.contains(&byte))
        .then(|| id.to_string())
}

pub(super) fn sanitize_id(raw: &str) -> Option<String> {
    identifier(raw, 128, b"-_.:/@")
}

pub(super) fn sanitize_call_id(raw: &str) -> Option<String> {
    identifier(raw, 64, b"-_.:/")
}

pub(super) fn safe_basename(path: &str) -> Option<String> {
    basename(path.trim().trim_matches('"')).filter(|name| name != "." && name != "..")
}

pub(super) fn decode_input(raw: Option<&Value>) -> Value {
    match raw {
        Some(Value::String(text)) => serde_json::from_str(text).unwrap_or(Value::Null),
        Some(value) => value.clone(),
        None => Value::Null,
    }
}
