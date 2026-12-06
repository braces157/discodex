use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
};

use chrono::{Datelike, Local, TimeZone, Timelike};

use super::{
    pricing::{RateIndex, estimate_cache_savings, estimate_usage},
    project::UNASSIGNED_PROJECT,
    store::ArchivedSession,
    types::{
        ArchiveStatus, CachedFile, ClaudeResponse, ClaudeResponseId, Context, HOUR_MS,
        ProjectSummary, Record, RecordKind, SessionSummary, TokenUsage, UsageDay, UsageHour,
        UsagePeriod, UsageRow, UsageSnapshot, current_hour_start_ms,
    },
};

pub(crate) struct CollectedSession<'a> {
    pub(crate) provider: &'a str,
    pub(crate) opaque_id: String,
    pub(crate) session_key: String,
    pub(crate) project: String,
    pub(crate) archived: bool,
    pub(crate) records: Vec<(&'a str, &'a Record)>,
}

pub(crate) fn reconcile_claude(
    cache: &BTreeMap<(String, PathBuf), CachedFile>,
    archived_sessions: &[ArchivedSession],
) -> Vec<Record> {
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
    for archived in archived_sessions {
        if archived.provider != "claude-code" {
            continue;
        }
        for record in &archived.records {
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
    archived_sessions: &'a [ArchivedSession],
) -> (Vec<CollectedSession<'a>>, usize) {
    let mut records = BTreeMap::<(String, String), Vec<(&'a str, &'a Record)>>::new();
    let mut projects = BTreeMap::<(String, String), String>::new();
    let mut live_claude_sessions = BTreeSet::<String>::new();

    for ((provider, _), cached) in cache {
        for (sess_id, proj) in &cached.parsed.session_projects {
            projects
                .entry((provider.clone(), sess_id.clone()))
                .or_insert_with(|| proj.clone());
        }
        for record in &cached.parsed.records {
            if matches!(record.kind, RecordKind::ClaudeUsage { .. }) {
                live_claude_sessions.insert(record.session.clone());
                continue;
            }
            records
                .entry((provider.clone(), record.session.clone()))
                .or_default()
                .push((provider.as_str(), record));
        }
    }
    for archived in archived_sessions {
        projects
            .entry((archived.provider.clone(), archived.session_id.clone()))
            .or_insert_with(|| archived.project.clone());
    }

    let mut live_keys = BTreeSet::new();
    for (provider_key, session_id_key) in records.keys() {
        live_keys.insert((provider_key.clone(), session_id_key.clone()));
    }
    for sess_id in &live_claude_sessions {
        live_keys.insert(("claude-code".to_owned(), sess_id.clone()));
    }

    // Reconciled Claude records span both live and archived sources, so deduplicated
    // `(message_id, request_id)` pairs are never double-counted across rotation/resume.
    for record in claude_records {
        records
            .entry(("claude-code".to_owned(), record.session.clone()))
            .or_default()
            .push(("claude-code", record));
    }

    let mut collected = Vec::with_capacity(records.len() + archived_sessions.len());
    let mut saved_only = 0usize;
    for ((provider_key, session_id_key), mut recs) in records {
        recs.sort_by_key(|(_, r)| (r.time, r.sequence));
        let Some(&(provider, first_rec)) = recs.first() else {
            continue;
        };
        let opaque_id = first_rec.session.clone();
        let is_archived_only = !live_keys.contains(&(provider_key.clone(), session_id_key.clone()));
        if is_archived_only {
            saved_only += 1;
        }
        let project = projects
            .get(&(provider_key.clone(), session_id_key.clone()))
            .cloned()
            .unwrap_or_else(|| UNASSIGNED_PROJECT.to_owned());
        collected.push(CollectedSession {
            provider,
            opaque_id,
            session_key: format!("{provider_key}/{session_id_key}"),
            project,
            archived: is_archived_only,
            records: recs,
        });
    }

    for archived in archived_sessions {
        let key = (archived.provider.clone(), archived.session_id.clone());
        if live_keys.contains(&key) {
            continue;
        }
        let mut recs: Vec<(&'a str, &'a Record)> = archived
            .records
            .iter()
            .filter(|r| !matches!(r.kind, RecordKind::ClaudeUsage { .. }))
            .map(|r| (archived.provider.as_str(), r))
            .collect();
        if recs.is_empty() {
            continue;
        }
        recs.sort_by_key(|(_, r)| (r.time, r.sequence));
        saved_only += 1;
        collected.push(CollectedSession {
            provider: archived.provider.as_str(),
            opaque_id: archived.session_id.clone(),
            session_key: format!("{}/{}", archived.provider, archived.session_id),
            project: archived.project.clone(),
            archived: true,
            records: recs,
        });
    }

    (collected, saved_only)
}

/// Converts live collected sessions into canonical `ArchivedSession` payloads for `save_snapshot`.
pub(crate) fn snapshot_live_sessions(
    sessions: &[CollectedSession<'_>],
    archived_at_ms: i64,
) -> Vec<ArchivedSession> {
    sessions
        .iter()
        .filter(|s| !s.archived)
        .map(|s| ArchivedSession {
            provider: s.provider.to_owned(),
            session_id: s.opaque_id.clone(),
            project: s.project.clone(),
            records: s
                .records
                .iter()
                .map(|(_, r)| {
                    let mut cloned = (*r).clone();
                    cloned.session = s.opaque_id.clone();
                    cloned
                })
                .collect(),
            archived_at_ms,
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn aggregate_period(
    sessions: &[CollectedSession<'_>],
    period: UsagePeriod,
    refreshed_at_ms: i64,
    scanned_files: usize,
    pricing_checked_at: &str,
    rates: &RateIndex,
    mut warnings: BTreeSet<String>,
    archive: ArchiveStatus,
) -> UsageSnapshot {
    let mut totals = Totals {
        rows: BTreeMap::new(),
        daily: BTreeMap::new(),
        daily_by_provider: BTreeMap::new(),
        hourly: BTreeMap::new(),
        hourly_by_provider: BTreeMap::new(),
        weekday_hour: [[0; 24]; 7],
        weekday_hour_by_provider: BTreeMap::new(),
        sessions: Vec::new(),
        projects: BTreeMap::new(),
        rolling_hourly: period == UsagePeriod::Last24h,
        since: period.since_ms(refreshed_at_ms),
        rates,
    };
    for session in sessions {
        aggregate_session(session, &mut totals, &mut warnings);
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

    let mut session_summaries = totals.sessions;
    session_summaries.sort_by(|a, b| {
        b.last_seen_ms
            .cmp(&a.last_seen_ms)
            .then_with(|| b.requests.cmp(&a.requests))
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });

    let mut project_summaries: Vec<ProjectSummary> = totals
        .projects
        .into_values()
        .map(ProjectAccum::finish)
        .collect();
    project_summaries.sort_by(|a, b| {
        let a_cost = a.estimated_cost_usd.unwrap_or(-1.0);
        let b_cost = b.estimated_cost_usd.unwrap_or(-1.0);
        b_cost
            .partial_cmp(&a_cost)
            .unwrap_or(Ordering::Equal)
            .then_with(|| {
                let a_tok = a
                    .input_tokens
                    .unwrap_or(0)
                    .saturating_add(a.output_tokens.unwrap_or(0));
                let b_tok = b
                    .input_tokens
                    .unwrap_or(0)
                    .saturating_add(b.output_tokens.unwrap_or(0));
                b_tok.cmp(&a_tok)
            })
            .then_with(|| b.last_seen_ms.cmp(&a.last_seen_ms))
            .then_with(|| a.project.cmp(&b.project))
    });

    UsageSnapshot {
        rows,
        daily: totals.daily.into_values().collect(),
        daily_by_provider,
        hourly: totals.hourly.into_values().collect(),
        hourly_by_provider,
        weekday_hour: totals.weekday_hour,
        weekday_hour_by_provider: totals.weekday_hour_by_provider,
        projects: project_summaries,
        sessions: session_summaries,
        archive,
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

#[derive(Default)]
struct SessionAccum {
    provider: String,
    session_id: String,
    project: String,
    archived: bool,
    started_at_ms: i64,
    last_seen_ms: i64,
    task_time_ms: Option<u64>,
    requests: u64,
    input_tokens: Option<u64>,
    cached_input_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    output_tokens: Option<u64>,
    reasoning_tokens: Option<u64>,
    estimated_cost_usd: Option<f64>,
    cache_savings_usd: Option<f64>,
    cost_partial: bool,
    has_usage: bool,
    model_weights: BTreeMap<(String, String), (u64, u64)>,
}

impl SessionAccum {
    fn new(session: &CollectedSession<'_>) -> Self {
        Self {
            provider: session.provider.to_owned(),
            session_id: session.opaque_id.clone(),
            project: session.project.clone(),
            archived: session.archived,
            ..Self::default()
        }
    }

    fn observe_time(&mut self, time: i64) {
        if time > 0 {
            if self.started_at_ms == 0 || time < self.started_at_ms {
                self.started_at_ms = time;
            }
            self.last_seen_ms = self.last_seen_ms.max(time);
        }
    }

    fn observe_usage(
        &mut self,
        context: &Context,
        time: i64,
        usage: TokenUsage,
        cost: Option<f64>,
        savings: Option<f64>,
    ) {
        self.observe_time(time);
        let first = !self.has_usage;
        sum_opt(&mut self.input_tokens, usage.input_tokens, first);
        sum_opt(
            &mut self.cached_input_tokens,
            usage.cached_input_tokens,
            first,
        );
        sum_opt(
            &mut self.cache_write_tokens,
            usage.cache_write_tokens,
            first,
        );
        sum_opt(&mut self.output_tokens, usage.output_tokens, first);
        sum_opt(&mut self.reasoning_tokens, usage.reasoning_tokens, first);
        accumulate_bucket_cost(&mut self.estimated_cost_usd, &mut self.cost_partial, cost);
        if let Some(sav) = savings.filter(|v| v.is_finite()) {
            let next = self.cache_savings_usd.unwrap_or(0.0) + sav;
            if next.is_finite() {
                self.cache_savings_usd = Some(next);
            }
        }
        self.requests = self.requests.saturating_add(1);
        self.has_usage = true;

        let tok_weight = usage
            .input_tokens
            .unwrap_or(0)
            .saturating_add(usage.output_tokens.unwrap_or(0));
        let entry = self
            .model_weights
            .entry((context.model.clone(), context.effort.clone()))
            .or_insert((0, 0));
        entry.0 = entry.0.saturating_add(tok_weight);
        entry.1 = entry.1.saturating_add(1);
    }

    fn observe_task_time(&mut self, start_time: i64, end_time: i64, context: &Context) {
        self.observe_time(start_time);
        self.observe_time(end_time);
        let duration = (end_time - start_time) as u64;
        self.task_time_ms = self.task_time_ms.unwrap_or(0).checked_add(duration);
        if !context.model.is_empty() {
            self.model_weights
                .entry((context.model.clone(), context.effort.clone()))
                .or_insert((0, 0));
        }
    }

    fn finish(self) -> (SessionSummary, BTreeMap<String, (u64, u64)>) {
        let mut collapsed_models = BTreeMap::<String, (u64, u64)>::new();
        for ((model, _), (tok, reqs)) in &self.model_weights {
            if !model.is_empty() {
                let entry = collapsed_models.entry(model.clone()).or_insert((0, 0));
                entry.0 = entry.0.saturating_add(*tok);
                entry.1 = entry.1.saturating_add(*reqs);
            }
        }
        let (primary_model, effort) = self
            .model_weights
            .iter()
            .max_by(|((m1, e1), w1), ((m2, e2), w2)| {
                w1.cmp(w2).then_with(|| m2.cmp(m1)).then_with(|| e2.cmp(e1))
            })
            .map(|((m, e), _)| (m.clone(), e.clone()))
            .unwrap_or_default();
        let models: Vec<String> = collapsed_models.keys().cloned().collect();
        (
            SessionSummary {
                provider: self.provider,
                session_id: self.session_id,
                project: self.project,
                primary_model,
                effort,
                models,
                started_at_ms: self.started_at_ms,
                last_seen_ms: self.last_seen_ms,
                task_time_ms: self.task_time_ms,
                requests: self.requests,
                input_tokens: self.input_tokens,
                cached_input_tokens: self.cached_input_tokens,
                cache_write_tokens: self.cache_write_tokens,
                output_tokens: self.output_tokens,
                reasoning_tokens: self.reasoning_tokens,
                estimated_cost_usd: self.estimated_cost_usd,
                cache_savings_usd: self.cache_savings_usd,
                cost_partial: self.cost_partial,
                archived: self.archived,
            },
            collapsed_models,
        )
    }
}

#[derive(Default)]
struct ProjectAccum {
    project: String,
    providers: BTreeSet<String>,
    model_weights: BTreeMap<String, (u64, u64)>,
    sessions: usize,
    requests: u64,
    input_tokens: Option<u64>,
    cached_input_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    output_tokens: Option<u64>,
    reasoning_tokens: Option<u64>,
    task_time_ms: Option<u64>,
    estimated_cost_usd: Option<f64>,
    cache_savings_usd: Option<f64>,
    cost_partial: bool,
    has_usage: bool,
    last_seen_ms: i64,
}

impl ProjectAccum {
    fn absorb(&mut self, s: &SessionSummary, model_weights: Option<&BTreeMap<String, (u64, u64)>>) {
        self.providers.insert(s.provider.clone());
        self.sessions = self.sessions.saturating_add(1);
        self.requests = self.requests.saturating_add(s.requests);
        self.last_seen_ms = self.last_seen_ms.max(s.last_seen_ms);
        if let Some(tt) = s.task_time_ms {
            self.task_time_ms = self.task_time_ms.unwrap_or(0).checked_add(tt);
        }
        if s.requests > 0 {
            let first = !self.has_usage;
            sum_opt(&mut self.input_tokens, s.input_tokens, first);
            sum_opt(&mut self.cached_input_tokens, s.cached_input_tokens, first);
            sum_opt(&mut self.cache_write_tokens, s.cache_write_tokens, first);
            sum_opt(&mut self.output_tokens, s.output_tokens, first);
            sum_opt(&mut self.reasoning_tokens, s.reasoning_tokens, first);
            if s.cost_partial {
                self.cost_partial = true;
            }
            match s.estimated_cost_usd {
                Some(cost) if cost.is_finite() => {
                    let sum = self.estimated_cost_usd.unwrap_or(0.0) + cost;
                    if sum.is_finite() {
                        self.estimated_cost_usd = Some(sum);
                    } else {
                        self.cost_partial = true;
                    }
                }
                _ => {
                    self.cost_partial = true;
                }
            }
            if let Some(sav) = s.cache_savings_usd.filter(|v| v.is_finite()) {
                let next = self.cache_savings_usd.unwrap_or(0.0) + sav;
                if next.is_finite() {
                    self.cache_savings_usd = Some(next);
                }
            }
            self.has_usage = true;
            if let Some(weights) = model_weights {
                for (model, (tok, reqs)) in weights {
                    let entry = self.model_weights.entry(model.clone()).or_insert((0, 0));
                    entry.0 = entry.0.saturating_add(*tok);
                    entry.1 = entry.1.saturating_add(*reqs);
                }
            } else if !s.primary_model.is_empty() {
                let tok = s
                    .input_tokens
                    .unwrap_or(0)
                    .saturating_add(s.output_tokens.unwrap_or(0));
                let entry = self
                    .model_weights
                    .entry(s.primary_model.clone())
                    .or_insert((0, 0));
                entry.0 = entry.0.saturating_add(tok);
                entry.1 = entry.1.saturating_add(s.requests);
            }
        }
    }

    fn finish(self) -> ProjectSummary {
        let top_model = self
            .model_weights
            .into_iter()
            .max_by(|(m1, w1), (m2, w2)| w1.cmp(w2).then_with(|| m2.cmp(m1)))
            .map(|(m, _)| m)
            .unwrap_or_default();
        ProjectSummary {
            project: self.project,
            providers: self.providers.into_iter().collect(),
            top_model,
            sessions: self.sessions,
            requests: self.requests,
            input_tokens: self.input_tokens,
            cached_input_tokens: self.cached_input_tokens,
            cache_write_tokens: self.cache_write_tokens,
            output_tokens: self.output_tokens,
            reasoning_tokens: self.reasoning_tokens,
            task_time_ms: self.task_time_ms,
            estimated_cost_usd: self.estimated_cost_usd,
            cache_savings_usd: self.cache_savings_usd,
            cost_partial: self.cost_partial,
            last_seen_ms: self.last_seen_ms,
        }
    }
}

/// Builds project rollups directly from a filtered subset of sessions (e.g. when a single
/// provider chip is active in the dashboard so Projects totals match Sessions drill-down).
pub fn projects_from_sessions(sessions: &[SessionSummary]) -> Vec<ProjectSummary> {
    let mut projects = BTreeMap::<String, ProjectAccum>::new();
    for s in sessions {
        projects
            .entry(s.project.clone())
            .or_insert_with(|| ProjectAccum {
                project: s.project.clone(),
                ..ProjectAccum::default()
            })
            .absorb(s, None);
    }
    let mut out: Vec<ProjectSummary> = projects.into_values().map(ProjectAccum::finish).collect();
    out.sort_by(|a, b| {
        let a_cost = a.estimated_cost_usd.unwrap_or(-1.0);
        let b_cost = b.estimated_cost_usd.unwrap_or(-1.0);
        b_cost
            .partial_cmp(&a_cost)
            .unwrap_or(Ordering::Equal)
            .then_with(|| {
                let a_tok = a
                    .input_tokens
                    .unwrap_or(0)
                    .saturating_add(a.output_tokens.unwrap_or(0));
                let b_tok = b
                    .input_tokens
                    .unwrap_or(0)
                    .saturating_add(b.output_tokens.unwrap_or(0));
                b_tok.cmp(&a_tok)
            })
            .then_with(|| b.last_seen_ms.cmp(&a.last_seen_ms))
            .then_with(|| a.project.cmp(&b.project))
    });
    out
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
    sessions: Vec<SessionSummary>,
    projects: BTreeMap<String, ProjectAccum>,
    rolling_hourly: bool,
    since: Option<i64>,
    rates: &'a RateIndex,
}

fn aggregate_session(
    collected: &CollectedSession<'_>,
    totals: &mut Totals<'_>,
    warnings: &mut BTreeSet<String>,
) {
    let session = collected.session_key.as_str();
    let mut sess_accum = SessionAccum::new(collected);
    let mut previous = None;
    let mut seen_totals = BTreeSet::new();
    let mut seen_last = BTreeSet::new();
    let mut messages = BTreeMap::new();
    let mut pending = HashMap::<String, &Record>::new();
    let mut seen_tasks = BTreeSet::new();
    for &(provider, record) in &collected.records {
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
                add_usage(
                    totals,
                    &mut sess_accum,
                    provider,
                    session,
                    record,
                    usage,
                    None,
                    warnings,
                );
            }
            RecordKind::CodexBaseline(total) => {
                previous = Some(*total);
            }
            RecordKind::ClaudeUsage {
                usage, write_1h, ..
            } => {
                add_usage(
                    totals,
                    &mut sess_accum,
                    provider,
                    session,
                    record,
                    *usage,
                    *write_1h,
                    warnings,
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
                    sess_accum.observe_task_time(start_time, record.time, context);
                }
            }
        }
    }
    if !pending.is_empty() {
        warnings.insert("Incomplete task/turn intervals were excluded from task time.".to_owned());
    }
    for (_, (provider, record, usage, write_1h)) in messages {
        add_usage(
            totals,
            &mut sess_accum,
            provider,
            session,
            record,
            usage,
            write_1h,
            warnings,
        );
    }

    if sess_accum.requests > 0 || sess_accum.task_time_ms.is_some() {
        let (summary, model_weights) = sess_accum.finish();
        totals
            .projects
            .entry(summary.project.clone())
            .or_insert_with(|| ProjectAccum {
                project: summary.project.clone(),
                ..ProjectAccum::default()
            })
            .absorb(&summary, Some(&model_weights));
        totals.sessions.push(summary);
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
    let entry = days.entry(date.clone()).or_insert_with(|| UsageDay {
        date,
        ..UsageDay::default()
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

#[allow(clippy::too_many_arguments)]
fn add_usage(
    totals: &mut Totals<'_>,
    sess_accum: &mut SessionAccum,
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
    sess_accum.observe_usage(&record.context, record.time, usage, cost, savings);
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
