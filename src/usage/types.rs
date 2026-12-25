use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    time::SystemTime,
};

use chrono::{Days, Local, TimeZone, Timelike};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::parsers::number;
use crate::provider::SessionStore;

pub(crate) const MAX_FILES: usize = 20_000;
pub(crate) const MAX_ENTRIES: usize = 200_000;
pub(crate) const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;
pub(crate) const MAX_STREAMING_FILE_BYTES: u64 = 1024 * 1024 * 1024;
pub(crate) const MAX_SCAN_BYTES: u64 = 16 * 1024 * 1024 * 1024;
pub(crate) const MAX_LINE_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const MAX_RECORDS: usize = 100_000;
pub(crate) const MAX_SCAN_RECORDS: usize = 1_000_000;
pub(crate) const MAX_ZED_BLOB_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const AIDER_MAX_DIR_DEPTH: usize = 2;
pub const HOUR_MS: i64 = 3_600_000;
pub const ROLLING_HOURS: i64 = 24;
pub const HALF_HOUR_MS: i64 = HOUR_MS / 2;
pub const HALF_HOURS: usize = 48;

/// Truncates a Unix millisecond timestamp to the start of its local clock hour.
pub fn current_hour_start_ms(now_ms: i64) -> Option<i64> {
    let now = Local.timestamp_millis_opt(now_ms).single()?;
    let elapsed_in_hour_ms = i64::from(now.minute()) * 60_000
        + i64::from(now.second()) * 1_000
        + i64::from(now.timestamp_subsec_millis());
    Some(now_ms - elapsed_in_hour_ms)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectSummary {
    pub project: String,
    pub providers: Vec<String>,
    pub top_model: String,
    pub sessions: usize,
    pub requests: u64,
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub task_time_ms: Option<u64>,
    pub estimated_cost_usd: Option<f64>,
    #[serde(default)]
    pub cache_savings_usd: Option<f64>,
    #[serde(default)]
    pub cost_partial: bool,
    pub last_seen_ms: i64,
}

/// What one model used inside a single session.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelUsage {
    pub model: String,
    pub tokens: u64,
    pub estimated_cost_usd: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionSummary {
    pub provider: String,
    pub session_id: String,
    pub project: String,
    pub primary_model: String,
    pub effort: String,
    pub models: Vec<String>,
    pub started_at_ms: i64,
    pub last_seen_ms: i64,
    pub task_time_ms: Option<u64>,
    pub requests: u64,
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub estimated_cost_usd: Option<f64>,
    #[serde(default)]
    pub cache_savings_usd: Option<f64>,
    #[serde(default)]
    pub cost_partial: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_usage: Vec<ModelUsage>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveStatus {
    pub saved_sessions: usize,
    pub saved_only_sessions: usize,
    pub last_saved_at_ms: Option<i64>,
    #[serde(default)]
    pub archive_revision: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageSnapshot {
    pub rows: Vec<UsageRow>,
    pub daily: Vec<UsageDay>,
    pub daily_by_provider: BTreeMap<String, Vec<UsageDay>>,
    #[serde(default)]
    pub hourly: Vec<UsageHour>,
    #[serde(default)]
    pub hourly_by_provider: BTreeMap<String, Vec<UsageHour>>,
    #[serde(default)]
    pub weekday_hour: [[u64; 24]; 7],
    #[serde(default)]
    pub weekday_hour_by_provider: BTreeMap<String, [[u64; 24]; 7]>,
    /// Requests per half hour across the rolling 24-hour window. Slots an agent only
    /// spent working inside a longer task count as one. Empty for longer periods.
    #[serde(default)]
    pub half_hours_by_provider: BTreeMap<String, Vec<u32>>,
    #[serde(default)]
    pub projects: Vec<ProjectSummary>,
    #[serde(default)]
    pub sessions: Vec<SessionSummary>,
    #[serde(default)]
    pub archive: ArchiveStatus,
    pub pricing_checked_at: String,
    pub scanned_files: usize,
    pub warnings: Vec<String>,
    pub refreshed_at_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageBundle {
    pub last_24h: UsageSnapshot,
    pub week: UsageSnapshot,
    pub month: UsageSnapshot,
    pub all: UsageSnapshot,
    #[serde(default)]
    pub sources_fingerprint: Option<String>,
}

impl UsageBundle {
    /// Returns the snapshot for the requested period.
    pub fn for_period(&self, period: UsagePeriod) -> &UsageSnapshot {
        match period {
            UsagePeriod::Last24h => &self.last_24h,
            UsagePeriod::Week => &self.week,
            UsagePeriod::Month => &self.month,
            UsagePeriod::All => &self.all,
        }
    }

    /// Returns the timestamp at which this bundle was refreshed.
    pub fn refreshed_at_ms(&self) -> i64 {
        self.week.refreshed_at_ms
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageDay {
    pub date: String,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub estimated_cost_usd: Option<f64>,
    #[serde(default)]
    pub cost_partial: bool,
    pub requests: u64,
    #[serde(default)]
    pub task_time_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageHour {
    pub hour: u8,
    #[serde(default)]
    pub start_ms: Option<i64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub estimated_cost_usd: Option<f64>,
    #[serde(default)]
    pub cost_partial: bool,
    pub requests: u64,
    #[serde(default)]
    pub task_time_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UsagePeriod {
    Last24h,
    Week,
    Month,
    All,
}

impl UsagePeriod {
    pub fn since_ms(self, now_ms: i64) -> Option<i64> {
        let days = match self {
            Self::Last24h => {
                return current_hour_start_ms(now_ms)
                    .map(|hour_start| hour_start - (ROLLING_HOURS - 1) * HOUR_MS);
            }
            Self::Week => 6,
            Self::Month => 29,
            Self::All => return None,
        };
        let day = Local.timestamp_millis_opt(now_ms).single()?.date_naive();
        let midnight = day
            .checked_sub_days(Days::new(days))?
            .and_hms_opt(0, 0, 0)?;
        // Some time zones advance at midnight. Use the first valid local instant that day.
        (0..=180).find_map(|minutes| {
            Local
                .from_local_datetime(&(midnight + chrono::Duration::minutes(minutes)))
                .earliest()
                .map(|time| time.timestamp_millis())
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageRow {
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub task_time_ms: Option<u64>,
    pub estimated_cost_usd: Option<f64>,
    #[serde(default)]
    pub cache_savings_usd: Option<f64>,
    pub sessions: usize,
    pub requests: u64,
    pub last_seen_ms: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
}

impl TokenUsage {
    pub(crate) fn codex(value: &Value) -> Self {
        Self {
            input_tokens: number(value, "input_tokens"),
            cached_input_tokens: number(value, "cached_input_tokens"),
            output_tokens: number(value, "output_tokens"),
            reasoning_tokens: number(value, "reasoning_output_tokens"),
            cache_write_tokens: number(value, "cache_write_input_tokens"),
        }
    }

    pub(crate) fn claude(value: &Value) -> Self {
        let cached = number(value, "cache_read_input_tokens");
        let written = number(value, "cache_creation_input_tokens").or_else(|| {
            number(&value["cache_creation"], "ephemeral_5m_input_tokens")?.checked_add(number(
                &value["cache_creation"],
                "ephemeral_1h_input_tokens",
            )?)
        });
        Self {
            input_tokens: number(value, "input_tokens")
                .and_then(|n| n.checked_add(cached?))
                .and_then(|n| n.checked_add(written?)),
            cached_input_tokens: cached,
            cache_write_tokens: written,
            output_tokens: number(value, "output_tokens"),
            reasoning_tokens: number(value, "reasoning_output_tokens").or_else(|| {
                value
                    .pointer("/output_tokens_details/thinking_tokens")
                    .and_then(Value::as_u64)
            }),
        }
    }

    pub(crate) fn delta(self, previous: Self) -> Self {
        fn delta(current: Option<u64>, previous: Option<u64>) -> Option<u64> {
            current?.checked_sub(previous?)
        }
        Self {
            input_tokens: delta(self.input_tokens, previous.input_tokens),
            cached_input_tokens: delta(self.cached_input_tokens, previous.cached_input_tokens),
            cache_write_tokens: delta(self.cache_write_tokens, previous.cache_write_tokens),
            output_tokens: delta(self.output_tokens, previous.output_tokens),
            reasoning_tokens: delta(self.reasoning_tokens, previous.reasoning_tokens),
        }
    }

    pub(crate) fn add(self, other: Self) -> Self {
        fn add(a: Option<u64>, b: Option<u64>) -> Option<u64> {
            a?.checked_add(b?)
        }
        Self {
            input_tokens: add(self.input_tokens, other.input_tokens),
            cached_input_tokens: add(self.cached_input_tokens, other.cached_input_tokens),
            cache_write_tokens: add(self.cache_write_tokens, other.cache_write_tokens),
            output_tokens: add(self.output_tokens, other.output_tokens),
            reasoning_tokens: add(self.reasoning_tokens, other.reasoning_tokens),
        }
    }

    pub(crate) fn regresses(self, previous: Self) -> bool {
        [
            (self.input_tokens, previous.input_tokens),
            (self.cached_input_tokens, previous.cached_input_tokens),
            (self.cache_write_tokens, previous.cache_write_tokens),
            (self.output_tokens, previous.output_tokens),
            (self.reasoning_tokens, previous.reasoning_tokens),
        ]
        .iter()
        .any(|(a, b)| matches!((a,b), (Some(a),Some(b)) if a < b))
    }

    pub(crate) fn any(self) -> bool {
        self.input_tokens.is_some()
            || self.output_tokens.is_some()
            || self.cached_input_tokens.is_some()
            || self.cache_write_tokens.is_some()
            || self.reasoning_tokens.is_some()
    }

    pub(crate) fn valid(self) -> bool {
        !matches!((self.input_tokens,self.cached_input_tokens), (Some(i),Some(c)) if c > i)
            && !matches!((self.output_tokens,self.reasoning_tokens), (Some(o),Some(r)) if r > o)
            && !matches!((self.input_tokens,self.cached_input_tokens,self.cache_write_tokens),
                (Some(i),Some(c),Some(w)) if c.checked_add(w).is_none_or(|n| n > i))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct Context {
    pub(crate) model: String,
    pub(crate) effort: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum RecordKind {
    CodexUsage {
        total: Option<TokenUsage>,
        last: Option<TokenUsage>,
    },
    CodexBaseline(TokenUsage),
    ClaudeUsage {
        id: String,
        request_id: Option<String>,
        usage: TokenUsage,
        write_1h: Option<u64>,
    },
    MessageUsage {
        id: String,
        usage: TokenUsage,
        write_1h: Option<u64>,
    },
    Start {
        id: String,
    },
    Complete {
        id: String,
    },
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ClaudeResponseId<'a> {
    Request(&'a str, &'a str),
    Session(&'a str, &'a str),
}

pub(crate) struct ClaudeResponse<'a> {
    pub(crate) first: &'a Record,
    pub(crate) revision: &'a Record,
}

impl<'a> ClaudeResponse<'a> {
    pub(crate) fn observe(&mut self, record: &'a Record) {
        if record.time > 0 && (self.first.time <= 0 || record.time < self.first.time) {
            self.first = record;
        }
        let RecordKind::ClaudeUsage {
            usage, write_1h, ..
        } = &record.kind
        else {
            return;
        };
        let RecordKind::ClaudeUsage {
            usage: previous,
            write_1h: previous_write_1h,
            ..
        } = &self.revision.kind
        else {
            return;
        };
        let quality = |usage: TokenUsage, write_1h: Option<u64>| {
            (
                usage.any() && usage.valid(),
                [
                    usage.input_tokens,
                    usage.cached_input_tokens,
                    usage.cache_write_tokens,
                    usage.output_tokens,
                    usage.reasoning_tokens,
                    write_1h,
                ]
                .iter()
                .filter(|value| value.is_some())
                .count(),
            )
        };
        let current_quality = quality(*usage, *write_1h);
        let previous_quality = quality(*previous, *previous_write_1h);
        let order = current_quality.cmp(&previous_quality);
        let replace = if current_quality.0 != previous_quality.0 {
            current_quality.0
        } else if usage.regresses(*previous) != previous.regresses(*usage) {
            previous.regresses(*usage)
        } else {
            order.is_gt()
                || (order.is_eq()
                    && (record.time, record.sequence)
                        > (self.revision.time, self.revision.sequence))
        };
        if replace {
            self.revision = record;
        }
    }

    pub(crate) fn canonical_record(self) -> Record {
        Record {
            session: self.first.session.clone(),
            time: self.first.time,
            ..self.revision.clone()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Record {
    pub(crate) session: String,
    pub(crate) context: Context,
    pub(crate) time: i64,
    pub(crate) sequence: usize,
    pub(crate) forked: bool,
    pub(crate) kind: RecordKind,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub(crate) struct ParsedFile {
    pub(crate) records: Vec<Record>,
    pub(crate) warnings: BTreeSet<String>,
    #[serde(default)]
    pub(crate) session_projects: BTreeMap<String, String>,
}

impl ParsedFile {
    pub(crate) fn record_project_label(&mut self, session: &str, label: Option<String>) {
        if let Some(project) = label
            && !session.is_empty()
        {
            self.session_projects
                .entry(session.to_owned())
                .or_insert(project);
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Fingerprint {
    pub(crate) bytes: u64,
    pub(crate) modified: Option<SystemTime>,
    pub(crate) extra_bytes: u64,
    pub(crate) extra_modified: Option<SystemTime>,
}

impl Fingerprint {
    pub(crate) fn latest_modified(&self) -> Option<SystemTime> {
        match (self.modified, self.extra_modified) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }
}

pub(crate) struct DiscoveredSource {
    pub(crate) fingerprint: Fingerprint,
    pub(crate) root: PathBuf,
    pub(crate) store: SessionStore,
}

pub(crate) struct CachedFile {
    pub(crate) fingerprint: Fingerprint,
    pub(crate) parsed: ParsedFile,
}
