use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
};

use chrono::{Datelike, Local, TimeZone, Timelike};

use super::{
    pricing::{RateIndex, estimate_cache_savings, estimate_usage},
    types::{
        CachedFile, ClaudeResponse, ClaudeResponseId, Context, HOUR_MS, Record, RecordKind,
        TokenUsage, UsageDay, UsageHour, UsagePeriod, UsageRow, UsageSnapshot,
        current_hour_start_ms,
    },
};

pub(crate) fn reconcile_claude(cache: &BTreeMap<(String, PathBuf), CachedFile>) -> Vec<Record> {
    let mut claude = BTreeMap::<ClaudeResponseId<'_>, ClaudeResponse<'_>>::new();
    for cached in cache.values() {
        for record in &cached.parsed.records {
            if let RecordKind::ClaudeUsage { id, request_id, .. } = &record.kind {
                let identity = match request_id {
                    Some(request) => ClaudeResponseId::Request(id, request),
                    None => ClaudeResponseId::Session(&record.session, id),
                };
                claude
                    .entry(identity)
                    .or_insert(ClaudeResponse {
                        first: record,
                        revision: record,
                    })
                    .observe(record);
            }
        }
    }
    claude
        .into_values()
        .map(ClaudeResponse::canonical_record)
        .collect()
}

pub(crate) fn collect_sorted_sessions<'a>(
    cache: &'a BTreeMap<(String, PathBuf), CachedFile>,
    claude_records: &'a [Record],
) -> Vec<(String, Vec<(&'a str, &'a Record)>)> {
    let mut records = BTreeMap::<String, Vec<(&'a str, &'a Record)>>::new();
    for ((provider, _), cached) in cache {
        for record in &cached.parsed.records {
            if matches!(record.kind, RecordKind::ClaudeUsage { .. }) {
                continue;
            }
            records
                .entry(format!("{provider}/{}", record.session))
                .or_default()
                .push((provider, record));
        }
    }
    for record in claude_records {
        records
            .entry(format!("claude-code/{}", record.session))
            .or_default()
            .push(("claude-code", record));
    }
    records
        .into_iter()
        .map(|(session, mut recs)| {
            recs.sort_by_key(|(_, r)| (r.time, r.sequence));
            (session, recs)
        })
        .collect()
}

pub(crate) fn aggregate_period(
    sessions: &[(String, Vec<(&str, &Record)>)],
    period: UsagePeriod,
    refreshed_at_ms: i64,
    scanned_files: usize,
    pricing_checked_at: &str,
    rates: &RateIndex,
    mut warnings: BTreeSet<String>,
) -> UsageSnapshot {
    let mut totals = Totals {
        rows: BTreeMap::new(),
        daily: BTreeMap::new(),
        daily_by_provider: BTreeMap::new(),
        hourly: BTreeMap::new(),
        hourly_by_provider: BTreeMap::new(),
        weekday_hour: [[0; 24]; 7],
        weekday_hour_by_provider: BTreeMap::new(),
        rolling_hourly: period == UsagePeriod::Last24h,
        since: period.since_ms(refreshed_at_ms),
        rates,
    };
    for (session, records) in sessions {
        aggregate_session(session, records, &mut totals, &mut warnings);
    }
    let rows = totals
        .rows
        .into_values()
        .map(|mut aggregate: Aggregate| {
            aggregate.row.sessions = aggregate.sessions.len();
            aggregate.row
        })
        .collect();
    let daily_by_provider = totals
        .daily_by_provider
        .into_iter()
        .map(|(provider, map)| (provider, map.into_values().collect()))
        .collect();
    let hourly_by_provider = totals
        .hourly_by_provider
        .into_iter()
        .map(|(provider, map)| (provider, map.into_values().collect()))
        .collect();
    UsageSnapshot {
        rows,
        daily: totals.daily.into_values().collect(),
        daily_by_provider,
        hourly: totals.hourly.into_values().collect(),
        hourly_by_provider,
        weekday_hour: totals.weekday_hour,
        weekday_hour_by_provider: totals.weekday_hour_by_provider,
        pricing_checked_at: pricing_checked_at.to_owned(),
        scanned_files,
        warnings: warnings.into_iter().collect(),
        refreshed_at_ms,
    }
}

#[derive(Default)]
struct Aggregate {
    row: UsageRow,
    sessions: BTreeSet<String>,
    has_usage: bool,
}

type Rows = BTreeMap<(String, String, String), Aggregate>;

struct Totals<'a> {
    rows: Rows,
    daily: BTreeMap<String, UsageDay>,
    daily_by_provider: BTreeMap<String, BTreeMap<String, UsageDay>>,
    hourly: BTreeMap<i64, UsageHour>,
    hourly_by_provider: BTreeMap<String, BTreeMap<i64, UsageHour>>,
    weekday_hour: [[u64; 24]; 7],
    weekday_hour_by_provider: BTreeMap<String, [[u64; 24]; 7]>,
    rolling_hourly: bool,
    since: Option<i64>,
    rates: &'a RateIndex,
}

fn aggregate_session(
    session: &str,
    records: &[(&str, &Record)],
    totals: &mut Totals<'_>,
    warnings: &mut BTreeSet<String>,
) {
    let mut previous = None;
    let mut seen_totals = BTreeSet::new();
    let mut seen_last = BTreeSet::new();
    let mut messages = BTreeMap::new();
    let mut pending = HashMap::<String, &Record>::new();
    let mut seen_tasks = BTreeSet::new();
    for &(provider, record) in records {
        match &record.kind {
            RecordKind::CodexUsage { total, last } => {
                let usage = if let Some(total) = total.filter(|t| t.any()) {
                    if let Some(last) = last {
                        seen_last.insert((record.time, *last));
                    }
                    if !seen_totals.insert((record.time, total)) || previous == Some(total) {
                        continue;
                    }
                    let usage = match previous {
                        Some(before) if total.regresses(before) => {
                            warnings.insert("codex cumulative counters decreased. Only explicit last-request usage was counted for that reset; missing categories remain unknown.".to_owned());
                            last.unwrap_or_default()
                        }
                        Some(before) => total.delta(before),
                        None if record.forked => last.unwrap_or_default(),
                        None => total,
                    };
                    previous = Some(total);
                    usage
                } else if let Some(last) = last {
                    if record.time == 0 || !seen_last.insert((record.time, *last)) {
                        warnings.insert("codex last-request usage without a distinct timestamp could not be deduplicated safely.".to_owned());
                        continue;
                    }
                    previous = Some(previous.map_or(*last, |before| before.add(*last)));
                    *last
                } else {
                    continue;
                };
                add_usage(totals, provider, session, record, usage, None, warnings);
            }
            RecordKind::CodexBaseline(total) => {
                previous = Some(*total);
            }
            RecordKind::ClaudeUsage {
                usage, write_1h, ..
            } => {
                add_usage(
                    totals, provider, session, record, *usage, *write_1h, warnings,
                );
            }
            RecordKind::MessageUsage {
                id,
                usage,
                write_1h,
            } => {
                messages.insert(id, (provider, record, *usage, *write_1h));
            }
            RecordKind::Start { id } => {
                if record.time > 0
                    && pending
                        .insert(id.clone(), record)
                        .is_some_and(|old| old.time != record.time)
                {
                    warnings.insert(
                        "Superseded incomplete task/turn starts were excluded from task time."
                            .to_owned(),
                    );
                }
            }
            RecordKind::Complete { id } => {
                if let Some(start) = pending.remove(id)
                    && record.time >= start.time
                    && seen_tasks.insert((id.clone(), start.time, record.time))
                {
                    let start_time = start.time.max(totals.since.unwrap_or(start.time));
                    if record.time < start_time {
                        continue;
                    }
                    let context = &record.context;
                    let aggregate =
                        row_for(&mut totals.rows, provider, session, context, record.time);
                    aggregate.row.task_time_ms = aggregate
                        .row
                        .task_time_ms
                        .unwrap_or(0)
                        .checked_add((record.time - start_time) as u64);
                }
            }
        }
    }
    if !pending.is_empty() {
        warnings.insert("Incomplete task/turn intervals were excluded from task time.".to_owned());
    }
    for (_, (provider, record, usage, write_1h)) in messages {
        add_usage(totals, provider, session, record, usage, write_1h, warnings);
    }
}

fn row_for<'a>(
    rows: &'a mut Rows,
    provider: &str,
    session: &str,
    context: &Context,
    time: i64,
) -> &'a mut Aggregate {
    let key = (
        provider.to_owned(),
        context.model.clone(),
        context.effort.clone(),
    );
    let aggregate = rows.entry(key).or_insert_with(|| Aggregate {
        row: UsageRow {
            provider: provider.to_owned(),
            model: context.model.clone(),
            effort: context.effort.clone(),
            ..UsageRow::default()
        },
        ..Aggregate::default()
    });
    aggregate.sessions.insert(session.to_owned());
    aggregate.row.last_seen_ms = aggregate.row.last_seen_ms.max(time);
    aggregate
}

fn sum_opt(target: &mut Option<u64>, value: Option<u64>, first: bool) {
    *target = if first {
        value
    } else {
        target.and_then(|a| a.checked_add(value?))
    };
}

fn add_day_usage(
    days: &mut BTreeMap<String, UsageDay>,
    date: String,
    usage: TokenUsage,
    cost: Option<f64>,
) {
    let day = days.entry(date.clone()).or_insert_with(|| UsageDay {
        date,
        ..UsageDay::default()
    });
    let first = day.requests == 0;
    sum_opt(&mut day.input_tokens, usage.input_tokens, first);
    sum_opt(&mut day.output_tokens, usage.output_tokens, first);
    sum_opt(
        &mut day.cached_input_tokens,
        usage.cached_input_tokens,
        first,
    );
    accumulate_bucket_cost(&mut day.estimated_cost_usd, &mut day.cost_partial, cost);
    day.requests = day.requests.saturating_add(1);
}

fn add_hour_usage(
    hours: &mut BTreeMap<i64, UsageHour>,
    key: i64,
    hour: u8,
    start_ms: Option<i64>,
    usage: TokenUsage,
    cost: Option<f64>,
) {
    let entry = hours.entry(key).or_insert_with(|| UsageHour {
        hour,
        start_ms,
        ..UsageHour::default()
    });
    let first = entry.requests == 0;
    sum_opt(&mut entry.input_tokens, usage.input_tokens, first);
    sum_opt(&mut entry.output_tokens, usage.output_tokens, first);
    sum_opt(
        &mut entry.cached_input_tokens,
        usage.cached_input_tokens,
        first,
    );
    accumulate_bucket_cost(&mut entry.estimated_cost_usd, &mut entry.cost_partial, cost);
    entry.requests = entry.requests.saturating_add(1);
}

fn add_usage(
    totals: &mut Totals<'_>,
    provider: &str,
    session: &str,
    record: &Record,
    usage: TokenUsage,
    write_1h: Option<u64>,
    warnings: &mut BTreeSet<String>,
) {
    if record.time <= 0 {
        warnings.insert(
            "Usage without a reliable timestamp is excluded from bounded periods and daily charts."
                .to_owned(),
        );
        if totals.since.is_some() {
            return;
        }
    }
    if totals.since.is_some_and(|since| record.time < since) {
        return;
    }
    if !usage.valid() {
        warnings.insert(format!(
            "{provider} invalid token subsets were skipped; coverage is incomplete."
        ));
        return;
    }
    if usage.input_tokens.is_none()
        || usage.output_tokens.is_none()
        || usage.cached_input_tokens.is_none()
    {
        warnings.insert(format!("{provider} records have incomplete token categories; affected totals and estimates remain unknown."));
    }
    let resolved_rate = totals.rates.resolve(provider, &record.context.model);
    let cost =
        resolved_rate.and_then(|rate| estimate_usage(provider, usage, write_1h, rate, warnings));
    let savings =
        cost.and_then(|_| resolved_rate.and_then(|rate| estimate_cache_savings(usage, rate)));
    let aggregate = row_for(
        &mut totals.rows,
        provider,
        session,
        &record.context,
        record.time,
    );
    let first = !aggregate.has_usage;
    sum_opt(&mut aggregate.row.input_tokens, usage.input_tokens, first);
    sum_opt(
        &mut aggregate.row.cached_input_tokens,
        usage.cached_input_tokens,
        first,
    );
    sum_opt(
        &mut aggregate.row.cache_write_tokens,
        usage.cache_write_tokens,
        first,
    );
    sum_opt(&mut aggregate.row.output_tokens, usage.output_tokens, first);
    sum_opt(
        &mut aggregate.row.reasoning_tokens,
        usage.reasoning_tokens,
        first,
    );
    aggregate.row.estimated_cost_usd = sum_cost(aggregate.row.estimated_cost_usd, cost, first);
    aggregate.row.cache_savings_usd = sum_cost(aggregate.row.cache_savings_usd, savings, first);
    aggregate.row.requests = aggregate.row.requests.saturating_add(1);
    aggregate.has_usage = true;
    if record.time > 0
        && let Some(dt) = Local.timestamp_millis_opt(record.time).single()
    {
        let date = dt.format("%Y-%m-%d").to_string();
        add_day_usage(&mut totals.daily, date.clone(), usage, cost);
        add_day_usage(
            totals
                .daily_by_provider
                .entry(provider.to_owned())
                .or_default(),
            date,
            usage,
            cost,
        );
        let hour = dt.hour() as u8;
        let (hour_key, hour_start) = if totals.rolling_hourly {
            let aligned_start = totals
                .since
                .map(|window_start| {
                    let slot = (record.time - window_start).div_euclid(HOUR_MS);
                    window_start + slot * HOUR_MS
                })
                .or_else(|| current_hour_start_ms(record.time));
            match aligned_start {
                Some(start_ms) => (start_ms, Some(start_ms)),
                None => (i64::from(hour), None),
            }
        } else {
            (i64::from(hour), None)
        };
        add_hour_usage(&mut totals.hourly, hour_key, hour, hour_start, usage, cost);
        add_hour_usage(
            totals
                .hourly_by_provider
                .entry(provider.to_owned())
                .or_default(),
            hour_key,
            hour,
            hour_start,
            usage,
            cost,
        );
        let dow = dt.weekday().num_days_from_sunday() as usize;
        let hour_idx = hour as usize;
        let tok = usage
            .input_tokens
            .unwrap_or(0)
            .saturating_add(usage.output_tokens.unwrap_or(0));
        totals.weekday_hour[dow][hour_idx] = totals.weekday_hour[dow][hour_idx].saturating_add(tok);
        let provider_grid = totals
            .weekday_hour_by_provider
            .entry(provider.to_owned())
            .or_insert([[0; 24]; 7]);
        provider_grid[dow][hour_idx] = provider_grid[dow][hour_idx].saturating_add(tok);
    }
}

fn sum_cost(previous: Option<f64>, cost: Option<f64>, first: bool) -> Option<f64> {
    let sum = if first { cost? } else { previous? + cost? };
    sum.is_finite().then_some(sum)
}

fn accumulate_bucket_cost(previous: &mut Option<f64>, partial: &mut bool, cost: Option<f64>) {
    match cost {
        Some(value) if value.is_finite() => {
            let sum = previous.unwrap_or(0.0) + value;
            if sum.is_finite() {
                *previous = Some(sum);
            } else {
                *partial = true;
            }
        }
        _ => {
            *partial = true;
        }
    }
}
