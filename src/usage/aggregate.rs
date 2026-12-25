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
        ArchiveStatus, CachedFile, ClaudeResponse, ClaudeResponseId, Context, HALF_HOUR_MS,
        HALF_HOURS, HOUR_MS, ModelUsage, ProjectSummary, Record, RecordKind, SessionSummary,
        TokenUsage, UsageDay, UsageHour, UsagePeriod, UsageRow, UsageSnapshot,
        current_hour_start_ms,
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
    let live = cache.values().flat_map(|file| &file.parsed.records);
    let archived = archived_sessions
        .iter()
        .filter(|session| session.provider == "claude-code")
        .flat_map(|session| &session.records);
    for record in live.chain(archived) {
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

    let mut live_keys: BTreeSet<_> = records.keys().cloned().collect();
    for sess_id in &live_claude_sessions {
        live_keys.insert(("claude-code".to_owned(), sess_id.clone()));
    }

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

pub(super) fn aggregate_period(
    sessions: &[CollectedSession<'_>],
    period: UsagePeriod,
    refreshed_at_ms: i64,
    prepared: &super::PreparedScan,
    archive: ArchiveStatus,
) -> UsageSnapshot {
    let mut warnings = prepared.base_warnings.clone();
    let mut totals = Totals {
        rows: BTreeMap::new(),
        charts: Charts::default(),
        by_provider: BTreeMap::new(),
        sessions: Vec::new(),
        projects: BTreeMap::new(),
        rolling_hourly: period == UsagePeriod::Last24h,
        since: period.since_ms(refreshed_at_ms),
        rates: &prepared.rates,
    };
    for session in sessions {
        aggregate_session(session, &mut totals, &mut warnings);
    }
    let rows = totals.rows.into_values().map(Aggregate::finish).collect();
    let mut daily_by_provider = BTreeMap::new();
    let mut hourly_by_provider = BTreeMap::new();
    let mut weekday_hour_by_provider = BTreeMap::new();
    let mut half_hours_by_provider = BTreeMap::new();
    for (provider, charts) in totals.by_provider {
        daily_by_provider.insert(provider.clone(), finish_days(charts.daily));
        hourly_by_provider.insert(provider.clone(), finish_hours(charts.hourly));
        if !charts.half_hours.is_empty() {
            half_hours_by_provider.insert(provider.clone(), charts.half_hours);
        }
        weekday_hour_by_provider.insert(provider, charts.weekday_hour);
    }

    let mut session_summaries = totals.sessions;
    session_summaries.sort_by(|a, b| {
        b.last_seen_ms
            .cmp(&a.last_seen_ms)
            .then_with(|| b.requests.cmp(&a.requests))
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });

    UsageSnapshot {
        rows,
        daily: finish_days(totals.charts.daily),
        daily_by_provider,
        hourly: finish_hours(totals.charts.hourly),
        hourly_by_provider,
        weekday_hour: totals.charts.weekday_hour,
        weekday_hour_by_provider,
        half_hours_by_provider,
        projects: finish_projects(totals.projects),
        sessions: session_summaries,
        archive,
        pricing_checked_at: prepared.pricing_checked_at.clone(),
        scanned_files: prepared.scanned_files,
        warnings: warnings.into_iter().collect(),
        refreshed_at_ms,
    }
}

#[derive(Default)]
struct Aggregate {
    row: UsageRow,
    sessions: BTreeSet<String>,
    tokens: TokenUsage,
}

impl Aggregate {
    fn add(&mut self, delta: UsageDelta) {
        let first = self.row.requests == 0;
        accumulate_tokens(&mut self.tokens, delta.tokens, first);
        self.row.estimated_cost_usd =
            sum_complete_cost(self.row.estimated_cost_usd, delta.cost, first);
        self.row.cache_savings_usd =
            sum_complete_cost(self.row.cache_savings_usd, delta.savings, first);
        self.row.requests = self.row.requests.saturating_add(1);
    }

    fn finish(self) -> UsageRow {
        UsageRow {
            sessions: self.sessions.len(),
            input_tokens: self.tokens.input_tokens,
            cached_input_tokens: self.tokens.cached_input_tokens,
            cache_write_tokens: self.tokens.cache_write_tokens,
            output_tokens: self.tokens.output_tokens,
            reasoning_tokens: self.tokens.reasoning_tokens,
            ..self.row
        }
    }
}

#[derive(Clone, Copy)]
struct UsageDelta {
    tokens: TokenUsage,
    cost: Option<f64>,
    savings: Option<f64>,
}

#[derive(Default)]
struct BucketTotals {
    requests: u64,
    tokens: TokenUsage,
    cost: Option<f64>,
    savings: Option<f64>,
    cost_partial: bool,
}

impl BucketTotals {
    fn add(&mut self, delta: UsageDelta, requests: u64) {
        accumulate_tokens(&mut self.tokens, delta.tokens, self.requests == 0);
        self.requests = self.requests.saturating_add(requests);
        accumulate_bucket_cost(&mut self.cost, &mut self.cost_partial, delta.cost);
        if let Some(savings) = delta.savings {
            let next = self.savings.unwrap_or(0.0) + savings;
            if next.is_finite() {
                self.savings = Some(next);
            }
        }
    }
}

fn accumulate_tokens(total: &mut TokenUsage, tokens: TokenUsage, first: bool) {
    *total = if first { tokens } else { total.add(tokens) };
}

fn token_weight(tokens: TokenUsage) -> u64 {
    tokens
        .input_tokens
        .unwrap_or(0)
        .saturating_add(tokens.output_tokens.unwrap_or(0))
}

#[derive(Default)]
struct SessionAccum<'a> {
    key: &'a str,
    provider: String,
    session_id: String,
    project: String,
    archived: bool,
    started_at_ms: i64,
    last_seen_ms: i64,
    task_time_ms: Option<u64>,
    usage: BucketTotals,
    model_weights: BTreeMap<(String, String), (u64, u64)>,
    model_costs: BTreeMap<String, f64>,
}

impl<'a> SessionAccum<'a> {
    fn new(session: &'a CollectedSession<'_>) -> Self {
        Self {
            key: &session.session_key,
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

    fn observe_usage(&mut self, context: &Context, time: i64, delta: UsageDelta) {
        self.observe_time(time);
        self.usage.add(delta, 1);
        let tok_weight = token_weight(delta.tokens);
        let entry = self
            .model_weights
            .entry((context.model.clone(), context.effort.clone()))
            .or_insert((0, 0));
        entry.0 = entry.0.saturating_add(tok_weight);
        entry.1 = entry.1.saturating_add(1);
        if let Some(cost) = delta.cost.filter(|cost| cost.is_finite()) {
            *self.model_costs.entry(context.model.clone()).or_default() += cost;
        }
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
        let model_usage = collapsed_models
            .iter()
            .map(|(model, (tokens, _))| ModelUsage {
                model: model.clone(),
                tokens: *tokens,
                estimated_cost_usd: self.model_costs.get(model).copied(),
            })
            .collect();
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
                requests: self.usage.requests,
                input_tokens: self.usage.tokens.input_tokens,
                cached_input_tokens: self.usage.tokens.cached_input_tokens,
                cache_write_tokens: self.usage.tokens.cache_write_tokens,
                output_tokens: self.usage.tokens.output_tokens,
                reasoning_tokens: self.usage.tokens.reasoning_tokens,
                estimated_cost_usd: self.usage.cost,
                cache_savings_usd: self.usage.savings,
                cost_partial: self.usage.cost_partial,
                archived: self.archived,
                model_usage,
            },
            collapsed_models,
        )
    }
}

#[derive(Default)]
struct ProjectAccum {
    providers: BTreeSet<String>,
    model_weights: BTreeMap<String, (u64, u64)>,
    sessions: usize,
    usage: BucketTotals,
    task_time_ms: Option<u64>,
    last_seen_ms: i64,
}

impl ProjectAccum {
    fn absorb(&mut self, s: &SessionSummary, model_weights: Option<&BTreeMap<String, (u64, u64)>>) {
        self.providers.insert(s.provider.clone());
        self.sessions = self.sessions.saturating_add(1);
        self.last_seen_ms = self.last_seen_ms.max(s.last_seen_ms);
        if let Some(tt) = s.task_time_ms {
            self.task_time_ms = self.task_time_ms.unwrap_or(0).checked_add(tt);
        }
        if s.requests == 0 {
            return;
        }
        let tokens = TokenUsage {
            input_tokens: s.input_tokens,
            cached_input_tokens: s.cached_input_tokens,
            cache_write_tokens: s.cache_write_tokens,
            output_tokens: s.output_tokens,
            reasoning_tokens: s.reasoning_tokens,
        };
        self.usage.cost_partial |= s.cost_partial;
        self.usage.add(
            UsageDelta {
                tokens,
                cost: s.estimated_cost_usd,
                savings: s.cache_savings_usd,
            },
            s.requests,
        );
        if let Some(weights) = model_weights {
            for (model, (tok, reqs)) in weights {
                let entry = self.model_weights.entry(model.clone()).or_insert((0, 0));
                entry.0 = entry.0.saturating_add(*tok);
                entry.1 = entry.1.saturating_add(*reqs);
            }
        } else if !s.primary_model.is_empty() {
            let tok = token_weight(tokens);
            let entry = self
                .model_weights
                .entry(s.primary_model.clone())
                .or_insert((0, 0));
            entry.0 = entry.0.saturating_add(tok);
            entry.1 = entry.1.saturating_add(s.requests);
        }
    }

    fn finish(self, project: String) -> ProjectSummary {
        let top_model = self
            .model_weights
            .into_iter()
            .max_by(|(m1, w1), (m2, w2)| w1.cmp(w2).then_with(|| m2.cmp(m1)))
            .map(|(m, _)| m)
            .unwrap_or_default();
        ProjectSummary {
            project,
            providers: self.providers.into_iter().collect(),
            top_model,
            sessions: self.sessions,
            requests: self.usage.requests,
            input_tokens: self.usage.tokens.input_tokens,
            cached_input_tokens: self.usage.tokens.cached_input_tokens,
            cache_write_tokens: self.usage.tokens.cache_write_tokens,
            output_tokens: self.usage.tokens.output_tokens,
            reasoning_tokens: self.usage.tokens.reasoning_tokens,
            task_time_ms: self.task_time_ms,
            estimated_cost_usd: self.usage.cost,
            cache_savings_usd: self.usage.savings,
            cost_partial: self.usage.cost_partial,
            last_seen_ms: self.last_seen_ms,
        }
    }
}

fn finish_projects(projects: BTreeMap<String, ProjectAccum>) -> Vec<ProjectSummary> {
    let mut out: Vec<ProjectSummary> = projects
        .into_iter()
        .map(|(name, totals)| totals.finish(name))
        .collect();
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
    charts: Charts,
    by_provider: BTreeMap<String, Charts>,
    sessions: Vec<SessionSummary>,
    projects: BTreeMap<String, ProjectAccum>,
    rolling_hourly: bool,
    since: Option<i64>,
    rates: &'a RateIndex,
}

#[derive(Default)]
struct CodexCounters {
    previous: Option<TokenUsage>,
    seen_totals: BTreeSet<(i64, TokenUsage)>,
    seen_last: BTreeSet<(i64, TokenUsage)>,
}

impl CodexCounters {
    fn next_usage(
        &mut self,
        record: &Record,
        total: Option<TokenUsage>,
        last: Option<TokenUsage>,
        warnings: &mut BTreeSet<String>,
    ) -> Option<TokenUsage> {
        if let Some(total) = total.filter(|t| t.any()) {
            if let Some(last) = last {
                self.seen_last.insert((record.time, last));
            }
            if !self.seen_totals.insert((record.time, total)) || self.previous == Some(total) {
                return None;
            }
            let usage = match self.previous {
                Some(before) if total.regresses(before) => {
                    warnings.insert("codex cumulative counters decreased. Only explicit last-request usage was counted for that reset; missing categories remain unknown.".to_owned());
                    last.unwrap_or_default()
                }
                Some(before) => total.delta(before),
                None if record.forked => last.unwrap_or_default(),
                None => total,
            };
            self.previous = Some(total);
            return Some(usage);
        }
        let last = last?;
        if record.time == 0 || !self.seen_last.insert((record.time, last)) {
            warnings.insert("codex last-request usage without a distinct timestamp could not be deduplicated safely.".to_owned());
            return None;
        }
        self.previous = Some(self.previous.map_or(last, |before| before.add(last)));
        Some(last)
    }
}

fn aggregate_session(
    collected: &CollectedSession<'_>,
    totals: &mut Totals<'_>,
    warnings: &mut BTreeSet<String>,
) {
    let session = collected.session_key.as_str();
    let mut sess_accum = SessionAccum::new(collected);
    let mut codex = CodexCounters::default();
    let mut messages = BTreeMap::new();
    let mut pending = HashMap::new();
    let mut seen_tasks = BTreeSet::new();
    for &(provider, record) in &collected.records {
        match &record.kind {
            RecordKind::CodexUsage { total, last } => {
                if let Some(usage) = codex.next_usage(record, *total, *last, warnings) {
                    totals.add_usage(&mut sess_accum, provider, record, usage, None, warnings);
                }
            }
            RecordKind::CodexBaseline(total) => codex.previous = Some(*total),
            RecordKind::ClaudeUsage {
                usage, write_1h, ..
            } => {
                totals.add_usage(
                    &mut sess_accum,
                    provider,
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
                        .insert(id, record.time)
                        .is_some_and(|old| old != record.time)
                {
                    warnings.insert(
                        "Superseded incomplete task/turn starts were excluded from task time."
                            .to_owned(),
                    );
                }
            }
            RecordKind::Complete { id } => {
                if let Some(start) = pending.remove(id)
                    && record.time >= start
                    && seen_tasks.insert((id, start, record.time))
                {
                    let start_time = start.max(totals.since.unwrap_or(start));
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
                    totals.add_task_time(provider, start_time, record.time);
                }
            }
        }
    }
    if !pending.is_empty() {
        warnings.insert("Incomplete task/turn intervals were excluded from task time.".to_owned());
    }
    for (provider, record, usage, write_1h) in messages.into_values() {
        totals.add_usage(&mut sess_accum, provider, record, usage, write_1h, warnings);
    }

    if sess_accum.usage.requests > 0 || sess_accum.task_time_ms.is_some() {
        let (summary, model_weights) = sess_accum.finish();
        totals
            .projects
            .entry(summary.project.clone())
            .or_default()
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

#[derive(Default)]
struct Charts {
    daily: BTreeMap<String, DayBucket>,
    hourly: BTreeMap<i64, HourBucket>,
    weekday_hour: [[u64; 24]; 7],
    half_hours: Vec<u32>,
}

struct HourBucket {
    hour: u8,
    start_ms: Option<i64>,
    totals: BucketTotals,
    task_time_ms: u64,
}

/// A day appears when it has usage or when a task that ran through it finished.
#[derive(Default)]
struct DayBucket {
    totals: BucketTotals,
    task_time_ms: u64,
}

impl Charts {
    fn add(
        &mut self,
        date: String,
        weekday: usize,
        hour: u8,
        start_ms: Option<i64>,
        delta: UsageDelta,
    ) {
        self.day(date).totals.add(delta, 1);
        self.hour(hour, start_ms).totals.add(delta, 1);
        let cell = &mut self.weekday_hour[weekday][hour as usize];
        *cell = cell.saturating_add(token_weight(delta.tokens));
    }

    fn day(&mut self, date: String) -> &mut DayBucket {
        self.daily.entry(date).or_default()
    }

    fn hour(&mut self, hour: u8, start_ms: Option<i64>) -> &mut HourBucket {
        self.hourly
            .entry(start_ms.unwrap_or(i64::from(hour)))
            .or_insert_with(|| HourBucket {
                hour,
                start_ms,
                totals: BucketTotals::default(),
                task_time_ms: 0,
            })
    }

    fn add_requests_to_half_hour(&mut self, slot: usize) {
        if let Some(cell) = self.half_hour(slot) {
            *cell = cell.saturating_add(1);
        }
    }

    fn mark_half_hour_busy(&mut self, slot: usize) {
        if let Some(cell) = self.half_hour(slot) {
            *cell = (*cell).max(1);
        }
    }

    fn half_hour(&mut self, slot: usize) -> Option<&mut u32> {
        if self.half_hours.is_empty() {
            self.half_hours = vec![0; HALF_HOURS];
        }
        self.half_hours.get_mut(slot)
    }
}

fn finish_days(days: BTreeMap<String, DayBucket>) -> Vec<UsageDay> {
    days.into_iter()
        .map(|(date, day)| UsageDay {
            date,
            input_tokens: day.totals.tokens.input_tokens,
            output_tokens: day.totals.tokens.output_tokens,
            cached_input_tokens: day.totals.tokens.cached_input_tokens,
            estimated_cost_usd: day.totals.cost,
            cost_partial: day.totals.cost_partial,
            requests: day.totals.requests,
            task_time_ms: (day.task_time_ms > 0).then_some(day.task_time_ms),
        })
        .collect()
}

fn finish_hours(hours: BTreeMap<i64, HourBucket>) -> Vec<UsageHour> {
    hours
        .into_values()
        .map(|hour| UsageHour {
            hour: hour.hour,
            start_ms: hour.start_ms,
            input_tokens: hour.totals.tokens.input_tokens,
            output_tokens: hour.totals.tokens.output_tokens,
            cached_input_tokens: hour.totals.tokens.cached_input_tokens,
            estimated_cost_usd: hour.totals.cost,
            cost_partial: hour.totals.cost_partial,
            requests: hour.totals.requests,
            task_time_ms: (hour.task_time_ms > 0).then_some(hour.task_time_ms),
        })
        .collect()
}

impl Totals<'_> {
    fn add_usage(
        &mut self,
        sess_accum: &mut SessionAccum<'_>,
        provider: &str,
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
            if self.since.is_some() {
                return;
            }
        }
        if self.since.is_some_and(|since| record.time < since) {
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
        let resolved_rate = self.rates.resolve(provider, &record.context.model);
        let cost = resolved_rate
            .and_then(|rate| estimate_usage(provider, usage, write_1h, rate, warnings));
        let savings =
            cost.and_then(|_| resolved_rate.and_then(|rate| estimate_cache_savings(usage, rate)));
        let delta = UsageDelta {
            tokens: usage,
            cost,
            savings,
        };
        sess_accum.observe_usage(&record.context, record.time, delta);
        row_for(
            &mut self.rows,
            provider,
            sess_accum.key,
            &record.context,
            record.time,
        )
        .add(delta);
        self.add_to_charts(provider, record.time, delta);
    }

    fn add_to_charts(&mut self, provider: &str, time: i64, delta: UsageDelta) {
        if time <= 0 {
            return;
        }
        let Some(dt) = Local.timestamp_millis_opt(time).single() else {
            return;
        };
        let date = dt.format("%Y-%m-%d").to_string();
        let weekday = dt.weekday().num_days_from_sunday() as usize;
        let hour = dt.hour() as u8;
        let start_ms = if !self.rolling_hourly {
            None
        } else if let Some(start) = self.since {
            Some(start + (time - start).div_euclid(HOUR_MS) * HOUR_MS)
        } else {
            current_hour_start_ms(time)
        };
        self.charts
            .add(date.clone(), weekday, hour, start_ms, delta);
        let slot = self.half_hour_slot(time);
        let provider_charts = self.by_provider.entry(provider.to_owned()).or_default();
        provider_charts.add(date, weekday, hour, start_ms, delta);
        if let Some(slot) = slot {
            provider_charts.add_requests_to_half_hour(slot);
        }
    }

    fn half_hour_slot(&self, time: i64) -> Option<usize> {
        let since = self.since.filter(|_| self.rolling_hourly)?;
        usize::try_from((time - since).div_euclid(HALF_HOUR_MS))
            .ok()
            .filter(|slot| *slot < HALF_HOURS)
    }

    /// Splits a finished task at local hour boundaries so a long run counts toward
    /// every hour and day it covered, not just the one it ended in.
    fn add_task_time(&mut self, provider: &str, start: i64, end: i64) {
        const MAX_SPAN_MS: i64 = 7 * 24 * HOUR_MS;
        let mut at = start.max(end - MAX_SPAN_MS);
        while at < end {
            let Some(hour_start) = current_hour_start_ms(at) else {
                return;
            };
            let next = (hour_start + HOUR_MS).clamp(at + 1, end);
            let spent = (next - at) as u64;
            let Some(dt) = Local.timestamp_millis_opt(at).single() else {
                return;
            };
            let date = dt.format("%Y-%m-%d").to_string();
            let hour = dt.hour() as u8;
            let start_ms = self
                .since
                .filter(|_| self.rolling_hourly)
                .map(|since| since + (at - since).div_euclid(HOUR_MS) * HOUR_MS);
            let slots = self
                .half_hour_slot(at)
                .zip(self.half_hour_slot(next - 1))
                .map(|(first, last)| first..=last);
            let slots = slots.into_iter().flatten();
            let provider_charts = self.by_provider.entry(provider.to_owned()).or_default();
            for charts in [&mut self.charts, provider_charts] {
                charts.day(date.clone()).task_time_ms += spent;
                charts.hour(hour, start_ms).task_time_ms += spent;
            }
            for slot in slots {
                provider_charts.mark_half_hour_busy(slot);
            }
            at = next;
        }
    }
}

fn sum_complete_cost(previous: Option<f64>, cost: Option<f64>, first: bool) -> Option<f64> {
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
