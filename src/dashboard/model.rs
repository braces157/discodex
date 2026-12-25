//! Numbers behind the main window, worked out once per usage refresh.
use std::{collections::BTreeMap, rc::Rc};

use chrono::{DateTime, Datelike, Days, Local, NaiveDate, TimeZone, Timelike};

use super::{format::model_name, theme::provider_display};
use crate::usage::{
    HALF_HOURS, HOUR_MS, ROLLING_HOURS, SessionSummary, UsageBundle, UsageDay, UsageHour,
    UsagePeriod, UsageRow, UsageSnapshot,
};

/// Eight hues checked together for color blindness on the dark window background.
/// Neighbours in this order stay apart, so stacks must keep it.
const AGENT_HUES: [u32; 8] = [
    0x338CED, 0xE76624, 0x00A888, 0xD28E05, 0xE24D8B, 0x9A78F0, 0x7F9A1E, 0x1F9FC0,
];
pub const OTHER_HUE: u32 = 0x9A9AA6;
pub const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const CALENDAR_DAYS: usize = 84;
const MAX_LONG_BUCKETS: i64 = 26;
const FLOW_MODELS: usize = 7;
const FLOW_PROJECTS: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metric {
    Cost,
    Tokens,
}

/// Cost and tokens for the same slice of work.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Amount {
    pub cost: f64,
    pub tokens: u64,
}

impl Amount {
    pub fn get(self, metric: Metric) -> f64 {
        match metric {
            Metric::Cost => self.cost,
            Metric::Tokens => self.tokens as f64,
        }
    }

    fn add(&mut self, other: Self) {
        self.cost += other.cost;
        self.tokens = self.tokens.saturating_add(other.tokens);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Agent {
    /// Empty for the combined "Other agents" entry.
    pub slug: String,
    pub name: String,
    pub color: u32,
}

/// The user's agents in fixed stacking order. Built from all-time usage so a color
/// never changes when the period does.
#[derive(Clone, Debug, Default)]
pub struct Agents {
    pub list: Vec<Agent>,
}

fn preferred_hue(slug: &str) -> Option<usize> {
    match slug {
        "codex" => Some(0),
        "claude-code" => Some(1),
        "t3-code" => Some(2),
        "deepseek-harness" => Some(3),
        "antigravity" => Some(4),
        _ => None,
    }
}

impl Agents {
    pub fn from_rows(rows: &[UsageRow]) -> Self {
        let mut totals = BTreeMap::<&str, u64>::new();
        for row in rows {
            let total = totals.entry(&row.provider).or_default();
            *total = total.saturating_add(row_tokens(row));
        }
        let mut ranked: Vec<_> = totals.into_iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let other = ranked.len() > AGENT_HUES.len();
        if other {
            ranked.truncate(AGENT_HUES.len() - 1);
        }

        let mut slots: [Option<&str>; AGENT_HUES.len()] = Default::default();
        for (slug, _) in &ranked {
            if let Some(slot) = preferred_hue(slug) {
                slots[slot] = Some(slug);
            }
        }
        // Agents without their own hue take the spare ones first.
        for (slug, _) in &ranked {
            if preferred_hue(slug).is_none()
                && let Some(free) = (5..8).chain(0..5).find(|&slot| slots[slot].is_none())
            {
                slots[free] = Some(slug);
            }
        }
        let mut list: Vec<Agent> = slots
            .iter()
            .zip(AGENT_HUES)
            .filter_map(|(slug, color)| {
                slug.map(|slug| Agent {
                    slug: slug.to_owned(),
                    name: provider_display(slug),
                    color,
                })
            })
            .collect();
        if other {
            list.push(Agent {
                slug: String::new(),
                name: "Other agents".into(),
                color: OTHER_HUE,
            });
        }
        Self { list }
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn index(&self, slug: &str) -> Option<usize> {
        self.list
            .iter()
            .position(|agent| agent.slug == slug)
            .or_else(|| self.list.iter().position(|agent| agent.slug.is_empty()))
    }

    pub fn color(&self, slug: &str) -> u32 {
        self.index(slug)
            .map_or(OTHER_HUE, |index| self.list[index].color)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Bucket {
    pub label: String,
    pub title: String,
    pub total: Amount,
    pub by_agent: Vec<Amount>,
    pub requests: u64,
    pub task_ms: u64,
}

#[derive(Clone, Debug, Default)]
pub struct ModelRow {
    pub provider: String,
    pub model: String,
    pub amount: Amount,
    pub priced: bool,
    pub input: Option<u64>,
    pub cached: Option<u64>,
    pub output: Option<u64>,
    pub reasoning: Option<u64>,
    pub requests: u64,
    pub task_ms: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct ProjectRow {
    pub name: String,
    pub total: Amount,
    pub by_agent: Vec<Amount>,
    pub sessions: Vec<SessionSummary>,
    pub last_seen_ms: i64,
    pub task_ms: u64,
}

impl ProjectRow {
    pub fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        query.is_empty()
            || self.name.to_lowercase().contains(&query)
            || self.sessions.iter().any(|s| session_matches(s, &query))
    }
}

pub fn session_matches(session: &SessionSummary, lowercase_query: &str) -> bool {
    session
        .models
        .iter()
        .chain([&session.primary_model])
        .any(|model| model.to_lowercase().contains(lowercase_query))
        || provider_display(&session.provider)
            .to_lowercase()
            .contains(lowercase_query)
}

#[derive(Clone, Debug, PartialEq)]
pub struct FlowModel {
    pub name: String,
    /// `None` when small models from several agents share one node.
    pub agent: Option<usize>,
}

/// Agent to model to project amounts for one metric.
#[derive(Clone, Debug, Default)]
pub struct Flow {
    pub models: Vec<FlowModel>,
    pub projects: Vec<String>,
    /// `(agent, model, amount)`.
    pub into_models: Vec<(usize, usize, f64)>,
    /// `(model, project, amount)`.
    pub into_projects: Vec<(usize, usize, f64)>,
    pub total: f64,
}

/// Everything the Usage and Projects pages show for one period.
#[derive(Clone, Debug, Default)]
pub struct UsageView {
    pub agents: Rc<Agents>,
    pub buckets: Vec<Bucket>,
    pub label_every: usize,
    pub by_agent: Vec<Amount>,
    pub total: Amount,
    pub requests: u64,
    pub task_ms: u64,
    pub cached: u64,
    pub input: u64,
    pub savings: f64,
    /// Mean per day over the last 30 days, or since the first use if that is shorter.
    pub usual_day: Amount,
    pub week_day: Amount,
    pub unpriced: Vec<String>,
    pub models: Vec<ModelRow>,
    pub projects: Vec<ProjectRow>,
    pub first_day: Option<NaiveDate>,
}

pub fn row_tokens(row: &UsageRow) -> u64 {
    tokens(row.input_tokens, row.output_tokens)
}

fn tokens(input: Option<u64>, output: Option<u64>) -> u64 {
    input
        .unwrap_or_default()
        .saturating_add(output.unwrap_or_default())
}

fn day_amount(day: &UsageDay) -> Amount {
    Amount {
        cost: day.estimated_cost_usd.unwrap_or_default(),
        tokens: tokens(day.input_tokens, day.output_tokens),
    }
}

fn hour_amount(hour: &UsageHour) -> Amount {
    Amount {
        cost: hour.estimated_cost_usd.unwrap_or_default(),
        tokens: tokens(hour.input_tokens, hour.output_tokens),
    }
}

fn parse_day(date: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()
}

fn local(ms: i64) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(ms).single()
}

fn snapshot_day(snapshot: &UsageSnapshot) -> NaiveDate {
    local(snapshot.refreshed_at_ms)
        .unwrap_or_else(Local::now)
        .date_naive()
}

fn first_day(days: &[UsageDay]) -> Option<NaiveDate> {
    days.iter()
        .filter(|day| day.requests > 0)
        .filter_map(|day| parse_day(&day.date))
        .min()
}

pub fn clock_hour(hour: u32) -> String {
    let hour = hour % 24;
    let shown = if hour.is_multiple_of(12) {
        12
    } else {
        hour % 12
    };
    format!("{shown} {}", if hour < 12 { "AM" } else { "PM" })
}

fn short_date(date: NaiveDate) -> String {
    date.format("%b %-d").to_string()
}

/// Splits `count` whole blocks between weights so the parts always add up to `count`.
pub fn share_blocks(weights: &[f64], count: usize) -> Vec<usize> {
    let total: f64 = weights.iter().sum();
    if total <= 0.0 {
        return vec![0; weights.len()];
    }
    let exact: Vec<f64> = weights
        .iter()
        .map(|weight| weight / total * count as f64)
        .collect();
    let mut shares: Vec<usize> = exact.iter().map(|value| value.floor() as usize).collect();
    let mut order: Vec<usize> = (0..weights.len()).collect();
    order.sort_by(|&a, &b| exact[b].fract().total_cmp(&exact[a].fract()));
    let missing = count.saturating_sub(shares.iter().sum());
    for &index in order.iter().take(missing) {
        shares[index] += 1;
    }
    shares
}

/// Smallest round amount per block that lets `max` fit into `rows` rows of `width` blocks.
pub fn block_unit(max: f64, width: usize, rows: usize) -> f64 {
    const STEPS: [f64; 10] = [1.0, 1.2, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0];
    let (width, rows) = (width.max(1), rows.max(1));
    if !max.is_finite() || max <= 0.0 {
        return 1.0;
    }
    let mut scale = 10f64.powi((max / (width * rows) as f64).log10().floor() as i32);
    loop {
        for step in STEPS {
            let unit = step * scale;
            if ((max / unit).round() / width as f64).ceil() <= rows as f64 {
                return unit;
            }
        }
        scale *= 10.0;
    }
}

impl UsageView {
    pub fn build(
        bundle: &UsageBundle,
        agents: Rc<Agents>,
        period: UsagePeriod,
        hours_per_bucket: usize,
    ) -> Self {
        let snapshot = bundle.for_period(period);
        let today = snapshot_day(snapshot);
        let first = first_day(&bundle.all.daily);
        let mut buckets = match period {
            UsagePeriod::Last24h => hour_buckets(snapshot, &agents, hours_per_bucket),
            UsagePeriod::Week => day_buckets(snapshot, &agents, today, 7, 1),
            UsagePeriod::Month => day_buckets(snapshot, &agents, today, 30, 1),
            UsagePeriod::All => {
                let span = first.map_or(1, |first| (today - first).num_days() + 1);
                if span <= 31 {
                    day_buckets(snapshot, &agents, today, span.max(7), 1)
                } else {
                    let weeks = (span + 6) / 7;
                    let step = 7 * ((weeks + MAX_LONG_BUCKETS - 1) / MAX_LONG_BUCKETS);
                    day_buckets(snapshot, &agents, today, span, step)
                }
            }
        };
        if period == UsagePeriod::Week {
            for (bucket, back) in buckets.iter_mut().zip((0..7).rev()) {
                bucket.label = match today.checked_sub_days(Days::new(back)) {
                    Some(date) if back > 0 => date.format("%a").to_string(),
                    _ => "Today".into(),
                };
            }
        }

        let mut by_agent = vec![Amount::default(); agents.len()];
        let mut total = Amount::default();
        for bucket in &buckets {
            total.add(bucket.total);
            for (sum, part) in by_agent.iter_mut().zip(&bucket.by_agent) {
                sum.add(*part);
            }
        }
        let mean = |snapshot: &UsageSnapshot, days: i64| {
            let sum = snapshot
                .daily
                .iter()
                .fold(Amount::default(), |mut sum, day| {
                    sum.add(day_amount(day));
                    sum
                });
            let span = first.map_or(days, |first| {
                ((today - first).num_days() + 1).clamp(1, days)
            });
            Amount {
                cost: sum.cost / span as f64,
                tokens: sum.tokens / span as u64,
            }
        };
        let rows = &snapshot.rows;
        let mut unpriced: Vec<(&str, u64)> = Vec::new();
        for row in rows {
            let used = row_tokens(row);
            if row.estimated_cost_usd.is_none() && used > 0 {
                match unpriced.iter_mut().find(|(model, _)| *model == row.model) {
                    Some(entry) => entry.1 = entry.1.saturating_add(used),
                    None => unpriced.push((&row.model, used)),
                }
            }
        }
        unpriced.sort_by_key(|(_, used)| std::cmp::Reverse(*used));
        Self {
            label_every: match (period, buckets.len()) {
                (UsagePeriod::Week, _) => 1,
                (UsagePeriod::Month, _) => 7,
                (_, n) if n > 16 => 4,
                (_, n) if n > 8 => 2,
                _ => 1,
            },
            requests: buckets.iter().map(|bucket| bucket.requests).sum(),
            task_ms: rows.iter().filter_map(|row| row.task_time_ms).sum(),
            cached: rows
                .iter()
                .filter(|row| row.input_tokens.is_some())
                .filter_map(|row| row.cached_input_tokens)
                .sum(),
            input: rows
                .iter()
                .filter(|row| row.cached_input_tokens.is_some())
                .filter_map(|row| row.input_tokens)
                .sum(),
            savings: snapshot
                .sessions
                .iter()
                .filter_map(|session| session.cache_savings_usd)
                .sum(),
            usual_day: mean(&bundle.month, 30),
            week_day: mean(&bundle.week, 7),
            unpriced: unpriced
                .into_iter()
                .map(|(model, _)| {
                    if model.is_empty() {
                        "an unnamed model".to_owned()
                    } else {
                        model.to_owned()
                    }
                })
                .collect(),
            models: model_rows(snapshot),
            projects: project_rows(snapshot, &agents),
            first_day: first,
            agents,
            buckets,
            by_agent,
            total,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.requests == 0 && self.projects.is_empty()
    }

    pub fn projects_by(&self, metric: Metric) -> Vec<&ProjectRow> {
        let mut projects: Vec<_> = self.projects.iter().collect();
        projects.sort_by(|a, b| {
            (b.total.get(metric).total_cmp(&a.total.get(metric)))
                .then(b.last_seen_ms.cmp(&a.last_seen_ms))
        });
        projects
    }

    pub fn flow(&self, metric: Metric) -> Flow {
        let mut cells = BTreeMap::<(usize, String, String), f64>::new();
        for project in &self.projects {
            for session in &project.sessions {
                let Some(agent) = self.agents.index(&session.provider) else {
                    continue;
                };
                for (model, amount) in session_models(session) {
                    let amount = amount.get(metric);
                    if amount > 0.0 {
                        *cells
                            .entry((agent, model.to_owned(), project.name.clone()))
                            .or_default() += amount;
                    }
                }
            }
        }
        let mut model_totals = BTreeMap::<(usize, &str), f64>::new();
        let mut project_totals = BTreeMap::<&str, f64>::new();
        for ((agent, model, project), amount) in &cells {
            *model_totals.entry((*agent, model)).or_default() += amount;
            *project_totals.entry(project).or_default() += amount;
        }
        let (mut models, more_models) = largest(model_totals, FLOW_MODELS);
        let (projects, more_projects) = largest(project_totals, FLOW_PROJECTS);
        // Keep each agent's models together so ribbons cross as little as possible.
        models.sort_by_key(|(agent, _)| *agent);

        let mut flow = Flow {
            models: models
                .iter()
                .map(|(agent, model)| FlowModel {
                    name: if model.is_empty() {
                        "Unnamed model".into()
                    } else {
                        (*model).to_owned()
                    },
                    agent: Some(*agent),
                })
                .collect(),
            projects: projects.iter().map(|name| (*name).to_owned()).collect(),
            ..Flow::default()
        };
        if more_models > 0 {
            flow.models.push(FlowModel {
                name: format!("{more_models} more models"),
                agent: None,
            });
        }
        if more_projects > 0 {
            flow.projects.push(format!("{more_projects} more"));
        }
        let mut into_models = BTreeMap::<(usize, usize), f64>::new();
        let mut into_projects = BTreeMap::<(usize, usize), f64>::new();
        for ((agent, model, project), amount) in &cells {
            let model = models
                .iter()
                .position(|(a, name)| a == agent && name == model)
                .unwrap_or(models.len());
            let project = projects
                .iter()
                .position(|name| name == project)
                .unwrap_or(projects.len());
            *into_models.entry((*agent, model)).or_default() += amount;
            *into_projects.entry((model, project)).or_default() += amount;
            flow.total += amount;
        }
        flow.into_models = into_models
            .into_iter()
            .map(|((a, m), v)| (a, m, v))
            .collect();
        flow.into_projects = into_projects
            .into_iter()
            .map(|((m, p), v)| (m, p, v))
            .collect();
        flow
    }
}

/// The `keep` biggest keys, and how many were left out. One extra key is kept rather
/// than hidden behind a "1 more".
fn largest<K: Ord + Clone>(totals: BTreeMap<K, f64>, keep: usize) -> (Vec<K>, usize) {
    let mut ranked: Vec<_> = totals.into_iter().collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    let keep = if ranked.len() == keep + 1 {
        keep + 1
    } else {
        keep
    };
    let more = ranked.len().saturating_sub(keep);
    ranked.truncate(keep);
    (ranked.into_iter().map(|(key, _)| key).collect(), more)
}

/// Per-model amounts, or the whole session under its main model for older caches.
fn session_models(session: &SessionSummary) -> Vec<(&str, Amount)> {
    if session.model_usage.is_empty() {
        return vec![(&session.primary_model, session_amount(session))];
    }
    session
        .model_usage
        .iter()
        .map(|usage| {
            let amount = Amount {
                cost: usage.estimated_cost_usd.unwrap_or_default(),
                tokens: usage.tokens,
            };
            (usage.model.as_str(), amount)
        })
        .collect()
}

pub fn session_amount(session: &SessionSummary) -> Amount {
    Amount {
        cost: session.estimated_cost_usd.unwrap_or_default(),
        tokens: tokens(session.input_tokens, session.output_tokens),
    }
}

fn project_rows(snapshot: &UsageSnapshot, agents: &Agents) -> Vec<ProjectRow> {
    let mut rows = BTreeMap::<&str, ProjectRow>::new();
    for session in &snapshot.sessions {
        let row = rows.entry(&session.project).or_insert_with(|| ProjectRow {
            name: session.project.clone(),
            total: Amount::default(),
            by_agent: vec![Amount::default(); agents.len()],
            sessions: Vec::new(),
            last_seen_ms: 0,
            task_ms: 0,
        });
        let amount = session_amount(session);
        row.total.add(amount);
        if let Some(agent) = agents.index(&session.provider) {
            row.by_agent[agent].add(amount);
        }
        row.last_seen_ms = row.last_seen_ms.max(session.last_seen_ms);
        row.task_ms = row
            .task_ms
            .saturating_add(session.task_time_ms.unwrap_or_default());
        row.sessions.push(session.clone());
    }
    let mut rows: Vec<_> = rows.into_values().collect();
    for row in &mut rows {
        row.sessions
            .sort_by_key(|session| std::cmp::Reverse(session.last_seen_ms));
    }
    rows
}

fn model_rows(snapshot: &UsageSnapshot) -> Vec<ModelRow> {
    let mut models = BTreeMap::<(&str, &str), ModelRow>::new();
    let add = |total: &mut Option<u64>, value: Option<u64>| {
        if let Some(value) = value {
            *total = Some(total.unwrap_or_default().saturating_add(value));
        }
    };
    for row in &snapshot.rows {
        let entry = models
            .entry((&row.provider, &row.model))
            .or_insert_with(|| ModelRow {
                provider: row.provider.clone(),
                model: row.model.clone(),
                priced: true,
                ..ModelRow::default()
            });
        entry.amount.add(Amount {
            cost: row.estimated_cost_usd.unwrap_or_default(),
            tokens: row_tokens(row),
        });
        entry.priced &= row.estimated_cost_usd.is_some() || row_tokens(row) == 0;
        entry.requests = entry.requests.saturating_add(row.requests);
        add(&mut entry.input, row.input_tokens);
        add(&mut entry.cached, row.cached_input_tokens);
        add(&mut entry.output, row.output_tokens);
        add(&mut entry.reasoning, row.reasoning_tokens);
        add(&mut entry.task_ms, row.task_time_ms);
    }
    models.into_values().collect()
}

fn hour_buckets(snapshot: &UsageSnapshot, agents: &Agents, hours: usize) -> Vec<Bucket> {
    let hours = hours.clamp(1, 6);
    let Some(start) = UsagePeriod::Last24h.since_ms(snapshot.refreshed_at_ms) else {
        return Vec::new();
    };
    let count = ROLLING_HOURS as usize / hours;
    let mut buckets: Vec<Bucket> = (0..count)
        .map(|index| {
            let at = |offset: usize| {
                local(start + (offset * hours) as i64 * HOUR_MS).map_or(0, |time| time.hour())
            };
            Bucket {
                label: clock_hour(at(index)),
                title: format!("{} to {}", clock_hour(at(index)), clock_hour(at(index + 1))),
                by_agent: vec![Amount::default(); agents.len()],
                ..Bucket::default()
            }
        })
        .collect();
    let slot = |hour: &UsageHour| {
        let offset = match hour.start_ms {
            Some(at) => (at - start).div_euclid(HOUR_MS),
            None => (0..ROLLING_HOURS).find(|offset| {
                local(start + offset * HOUR_MS)
                    .is_some_and(|time| time.hour() == u32::from(hour.hour))
            })?,
        };
        usize::try_from(offset)
            .ok()
            .map(|offset| offset / hours)
            .filter(|index| *index < count)
    };
    for (provider, list) in &snapshot.hourly_by_provider {
        for hour in list {
            let Some(index) = slot(hour) else { continue };
            fill_bucket(
                &mut buckets[index],
                agents.index(provider),
                hour_amount(hour),
                hour.requests,
                hour.task_time_ms,
            );
        }
    }
    buckets
}

fn day_buckets(
    snapshot: &UsageSnapshot,
    agents: &Agents,
    today: NaiveDate,
    span: i64,
    step: i64,
) -> Vec<Bucket> {
    let count = (span + step - 1) / step;
    let day = |back: i64| {
        today
            .checked_sub_days(Days::new(back.max(0) as u64))
            .unwrap_or(today)
    };
    let mut buckets: Vec<Bucket> = (0..count)
        .rev()
        .map(|index| {
            let (from, to) = (day((index + 1) * step - 1), day(index * step));
            Bucket {
                label: short_date(from),
                title: if step > 1 {
                    format!("{} to {}", short_date(from), short_date(to))
                } else if index == 0 {
                    "Today, so far".into()
                } else {
                    from.format("%A, %b %-d").to_string()
                },
                by_agent: vec![Amount::default(); agents.len()],
                ..Bucket::default()
            }
        })
        .collect();
    for (provider, list) in &snapshot.daily_by_provider {
        for usage in list {
            let Some(back) = parse_day(&usage.date).map(|date| (today - date).num_days()) else {
                continue;
            };
            let Ok(index) = usize::try_from(count - 1 - back.div_euclid(step)) else {
                continue;
            };
            if let Some(bucket) = buckets.get_mut(index) {
                fill_bucket(
                    bucket,
                    agents.index(provider),
                    day_amount(usage),
                    usage.requests,
                    usage.task_time_ms,
                );
            }
        }
    }
    buckets
}

fn fill_bucket(
    bucket: &mut Bucket,
    agent: Option<usize>,
    amount: Amount,
    requests: u64,
    task_ms: Option<u64>,
) {
    bucket.total.add(amount);
    if let Some(agent) = agent {
        bucket.by_agent[agent].add(amount);
    }
    bucket.requests = bucket.requests.saturating_add(requests);
    bucket.task_ms = bucket.task_ms.saturating_add(task_ms.unwrap_or_default());
}

#[derive(Clone, Debug, Default)]
pub struct CalendarDay {
    pub date: String,
    pub amount: Amount,
    pub requests: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub label: &'static str,
    pub detail: String,
    pub amount: Amount,
    pub task_ms: u64,
}

/// One agent's last 24 hours in half-hour slots.
#[derive(Clone, Debug, PartialEq)]
pub struct Shift {
    pub agent: usize,
    pub slots: Vec<u32>,
}

impl Shift {
    pub fn busy(&self) -> usize {
        self.slots.iter().filter(|count| **count > 0).count()
    }
}

/// All-time facts that do not depend on the selected period.
#[derive(Clone, Debug, Default)]
pub struct History {
    pub agents: Rc<Agents>,
    pub days: Vec<CalendarDay>,
    /// Weekday of the first calendar day, counted from Sunday.
    pub first_weekday: usize,
    pub streak: usize,
    pub active_days: usize,
    /// Tokens per weekday (from Sunday) and hour.
    pub weekday_hour: [[u64; 24]; 7],
    pub records: Vec<Record>,
    pub shifts: Vec<Shift>,
    pub shift_start_ms: i64,
    pub today: Amount,
}

impl History {
    pub fn build(bundle: &UsageBundle) -> Self {
        let agents = Rc::new(Agents::from_rows(&bundle.all.rows));
        let today = snapshot_day(&bundle.all);
        let by_date: BTreeMap<NaiveDate, &UsageDay> = bundle
            .all
            .daily
            .iter()
            .filter_map(|day| parse_day(&day.date).map(|date| (date, day)))
            .collect();
        let start = today
            .checked_sub_days(Days::new(CALENDAR_DAYS as u64 - 1))
            .unwrap_or(today);
        let days: Vec<CalendarDay> = start
            .iter_days()
            .take(CALENDAR_DAYS)
            .map(|date| {
                let day = by_date.get(&date);
                CalendarDay {
                    date: date.format("%A, %b %-d").to_string(),
                    amount: day.map_or_else(Amount::default, |day| day_amount(day)),
                    requests: day.map_or(0, |day| day.requests),
                }
            })
            .collect();
        let active_days = days.iter().filter(|day| day.requests > 0).count();
        // A quiet morning does not break a streak that ran through yesterday.
        let mut date = if by_date.get(&today).is_some_and(|day| day.requests > 0) {
            Some(today)
        } else {
            today.pred_opt()
        };
        let mut streak = 0;
        while let Some(day) = date
            && by_date.get(&day).is_some_and(|usage| usage.requests > 0)
        {
            streak += 1;
            date = day.pred_opt();
        }
        Self {
            first_weekday: start.weekday().num_days_from_sunday() as usize,
            streak,
            active_days,
            weekday_hour: bundle.all.weekday_hour,
            records: records(bundle),
            shifts: shifts(&bundle.last_24h, &agents),
            shift_start_ms: UsagePeriod::Last24h
                .since_ms(bundle.last_24h.refreshed_at_ms)
                .unwrap_or_default(),
            today: by_date
                .get(&today)
                .map_or_else(Amount::default, |day| day_amount(day)),
            agents,
            days,
        }
    }

    /// Total agent half hours, half hours with any agent, and the most agents at once.
    pub fn shift_totals(&self) -> (usize, usize, usize) {
        let at_once: Vec<usize> = (0..HALF_HOURS)
            .map(|slot| {
                self.shifts
                    .iter()
                    .filter(|shift| shift.slots.get(slot).is_some_and(|count| *count > 0))
                    .count()
            })
            .collect();
        (
            at_once.iter().sum(),
            at_once.iter().filter(|count| **count > 0).count(),
            at_once.iter().copied().max().unwrap_or_default(),
        )
    }

    /// Busiest weekday and hour, or `None` before there is any usage.
    pub fn peaks(&self) -> Option<(usize, usize)> {
        let day = (0..7).max_by_key(|&day| self.weekday_hour[day].iter().sum::<u64>())?;
        let hour = (0..24).max_by_key(|&hour| self.hour_total(hour))?;
        (self.hour_total(hour) > 0).then_some((day, hour))
    }

    pub fn hour_total(&self, hour: usize) -> u64 {
        self.weekday_hour.iter().map(|day| day[hour]).sum()
    }
}

fn shifts(snapshot: &UsageSnapshot, agents: &Agents) -> Vec<Shift> {
    let mut by_agent = BTreeMap::<usize, Vec<u32>>::new();
    let mut add = |provider: &str, slot: usize, count: u32| {
        if let Some(agent) = agents.index(provider)
            && slot < HALF_HOURS
            && count > 0
        {
            let slots = by_agent.entry(agent).or_insert_with(|| vec![0; HALF_HOURS]);
            slots[slot] = slots[slot].saturating_add(count);
        }
    };
    if snapshot.half_hours_by_provider.is_empty() {
        // Caches written by older versions only know whole hours.
        let start = UsagePeriod::Last24h
            .since_ms(snapshot.refreshed_at_ms)
            .unwrap_or_default();
        for (provider, hours) in &snapshot.hourly_by_provider {
            for hour in hours {
                if let Some(at) = hour.start_ms
                    && let Ok(slot) = usize::try_from((at - start).div_euclid(HOUR_MS) * 2)
                {
                    let count = u32::try_from(hour.requests).unwrap_or(u32::MAX);
                    add(provider, slot, count);
                    add(provider, slot + 1, count);
                }
            }
        }
    }
    for (provider, slots) in &snapshot.half_hours_by_provider {
        for (slot, count) in slots.iter().enumerate() {
            add(provider, slot, *count);
        }
    }
    by_agent
        .into_iter()
        .map(|(agent, slots)| Shift { agent, slots })
        .collect()
}

fn records(bundle: &UsageBundle) -> Vec<Record> {
    let mut records = Vec::new();
    let sessions = &bundle.all.sessions;
    let place = |session: &SessionSummary| {
        [session.project.as_str(), model_name(&session.primary_model)]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(", ")
    };
    if let Some(day) = bundle
        .all
        .daily
        .iter()
        .max_by(|a, b| day_amount(a).cost.total_cmp(&day_amount(b).cost))
        .filter(|day| day_amount(day).cost > 0.0)
    {
        records.push(Record {
            label: "Biggest day",
            detail: parse_day(&day.date)
                .map(|date| date.format("%A, %b %-d").to_string())
                .unwrap_or_default(),
            amount: day_amount(day),
            task_ms: 0,
        });
    }
    if let Some(session) = sessions
        .iter()
        .filter(|session| session.task_time_ms.is_some_and(|ms| ms > 0))
        .max_by_key(|session| session.task_time_ms)
    {
        records.push(Record {
            label: "Longest session",
            detail: place(session),
            amount: Amount::default(),
            task_ms: session.task_time_ms.unwrap_or_default(),
        });
    }
    if let Some(session) = sessions
        .iter()
        .max_by(|a, b| session_amount(a).cost.total_cmp(&session_amount(b).cost))
        .filter(|session| session_amount(session).cost > 0.0)
    {
        records.push(Record {
            label: "Priciest session",
            detail: place(session),
            amount: session_amount(session),
            task_ms: 0,
        });
    }
    records
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(date: NaiveDate, cost: f64, tokens: u64) -> UsageDay {
        UsageDay {
            date: date.format("%Y-%m-%d").to_string(),
            input_tokens: Some(tokens),
            output_tokens: Some(0),
            estimated_cost_usd: Some(cost),
            requests: 1,
            ..UsageDay::default()
        }
    }

    fn row(provider: &str, model: &str, tokens: u64, cost: Option<f64>) -> UsageRow {
        UsageRow {
            provider: provider.into(),
            model: model.into(),
            input_tokens: Some(tokens),
            output_tokens: Some(0),
            estimated_cost_usd: cost,
            ..UsageRow::default()
        }
    }

    fn session(provider: &str, project: &str, usage: &[(&str, f64)]) -> SessionSummary {
        SessionSummary {
            provider: provider.into(),
            project: project.into(),
            primary_model: usage[0].0.into(),
            estimated_cost_usd: Some(usage.iter().map(|(_, cost)| cost).sum()),
            models: usage.iter().map(|(model, _)| (*model).into()).collect(),
            model_usage: usage
                .iter()
                .map(|(model, cost)| crate::usage::ModelUsage {
                    model: (*model).into(),
                    tokens: (*cost * 100.0) as u64,
                    estimated_cost_usd: Some(*cost),
                })
                .collect(),
            ..SessionSummary::default()
        }
    }

    fn bundle_with_days(costs: &[f64]) -> (UsageBundle, NaiveDate) {
        let now = Local.with_ymd_and_hms(2026, 6, 18, 15, 20, 0).unwrap();
        let today = now.date_naive();
        let days: Vec<_> = costs
            .iter()
            .rev()
            .enumerate()
            .map(|(back, cost)| day(today - Days::new(back as u64), *cost, 10))
            .collect();
        let snapshot = |keep: usize| UsageSnapshot {
            daily: days.iter().take(keep).cloned().collect(),
            daily_by_provider: [("codex".into(), days.iter().take(keep).cloned().collect())].into(),
            rows: vec![row("codex", "gpt", 10, Some(1.0))],
            refreshed_at_ms: now.timestamp_millis(),
            ..UsageSnapshot::default()
        };
        let bundle = UsageBundle {
            last_24h: snapshot(1),
            week: snapshot(7),
            month: snapshot(30),
            all: snapshot(costs.len()),
            sources_fingerprint: None,
        };
        (bundle, today)
    }

    fn view(bundle: &UsageBundle, period: UsagePeriod) -> UsageView {
        let agents = Rc::new(Agents::from_rows(&bundle.all.rows));
        UsageView::build(bundle, agents, period, 1)
    }

    #[test]
    fn agents_keep_their_color_and_extra_agents_are_combined() {
        let agents = Agents::from_rows(&[
            row("aider", "a", 900, None),
            row("claude-code", "b", 5, None),
            row("codex", "c", 1, None),
        ]);
        let names: Vec<_> = agents.list.iter().map(|a| a.slug.as_str()).collect();
        assert_eq!(names, ["codex", "claude-code", "aider"]);
        assert_eq!(agents.color("codex"), AGENT_HUES[0]);
        assert_eq!(agents.color("aider"), AGENT_HUES[5]);
        assert_eq!(agents.color("never-used"), OTHER_HUE);

        let many: Vec<_> = (0..11)
            .map(|i| row(&format!("agent-{i}"), "m", 100 - i, None))
            .collect();
        let agents = Agents::from_rows(&many);
        assert_eq!(agents.len(), 8);
        assert_eq!(agents.list[7].name, "Other agents");
        assert_eq!(agents.index("agent-10"), Some(7));
        let mut colors: Vec<_> = agents.list.iter().map(|agent| agent.color).collect();
        colors.dedup();
        assert_eq!(colors.len(), 8);
    }

    #[test]
    fn every_period_covers_its_days_and_adds_up() {
        let costs: Vec<f64> = (1..=100).map(f64::from).collect();
        let (bundle, _) = bundle_with_days(&costs);
        let week = view(&bundle, UsagePeriod::Week);
        assert_eq!(week.buckets.len(), 7);
        assert_eq!(week.buckets[6].label, "Today");
        assert_eq!(week.buckets[6].total.cost, 100.0);
        assert_eq!(week.total.cost, (94..=100).map(f64::from).sum::<f64>());
        assert_eq!(week.by_agent[0], week.total);

        let month = view(&bundle, UsagePeriod::Month);
        assert_eq!(month.buckets.len(), 30);
        assert_eq!(month.total.cost, (71..=100).map(f64::from).sum::<f64>());
        assert_eq!(month.usual_day.cost, month.total.cost / 30.0);

        let all = view(&bundle, UsagePeriod::All);
        assert_eq!(all.buckets.len(), 15, "100 days fit into 15 weeks");
        assert_eq!(all.total.cost, costs.iter().sum::<f64>());
    }

    #[test]
    fn a_new_user_is_compared_against_days_since_first_use() {
        let (bundle, _) = bundle_with_days(&[10.0, 20.0]);
        let week = view(&bundle, UsagePeriod::Week);
        assert_eq!(week.buckets.len(), 7);
        assert_eq!(week.usual_day.cost, 15.0);
        assert_eq!(view(&bundle, UsagePeriod::All).buckets.len(), 7);
    }

    #[test]
    fn long_history_stays_within_the_column_limit() {
        let (bundle, _) = bundle_with_days(&vec![1.0; 700]);
        let all = view(&bundle, UsagePeriod::All);
        assert!(all.buckets.len() <= MAX_LONG_BUCKETS as usize);
        assert_eq!(all.total.cost, 700.0);
    }

    #[test]
    fn hours_land_in_the_right_slot_and_merge_when_narrow() {
        let now = Local.with_ymd_and_hms(2026, 6, 18, 15, 20, 0).unwrap();
        let start = UsagePeriod::Last24h
            .since_ms(now.timestamp_millis())
            .unwrap();
        let hour = |offset: i64, requests| UsageHour {
            hour: local(start + offset * HOUR_MS).unwrap().hour() as u8,
            start_ms: Some(start + offset * HOUR_MS),
            input_tokens: Some(5),
            output_tokens: Some(0),
            requests,
            task_time_ms: Some(1_000),
            ..UsageHour::default()
        };
        let snapshot = UsageSnapshot {
            hourly_by_provider: [("codex".into(), vec![hour(0, 2), hour(1, 3), hour(23, 4)])]
                .into(),
            refreshed_at_ms: now.timestamp_millis(),
            ..UsageSnapshot::default()
        };
        let agents = Agents::from_rows(&[row("codex", "m", 1, None)]);
        let hourly = hour_buckets(&snapshot, &agents, 1);
        assert_eq!(hourly.len(), 24);
        assert_eq!((hourly[0].requests, hourly[23].requests), (2, 4));
        assert_eq!(hourly[23].label, "3 PM");
        assert_eq!(hourly[23].title, "3 PM to 4 PM");
        let merged = hour_buckets(&snapshot, &agents, 2);
        assert_eq!(merged.len(), 12);
        assert_eq!((merged[0].requests, merged[0].task_ms), (5, 2_000));

        let shifts = shifts(&snapshot, &agents);
        assert_eq!(
            shifts[0].busy(),
            6,
            "older caches fill both halves of an hour"
        );
    }

    #[test]
    fn blocks_always_add_up_and_never_overflow_the_plot() {
        assert_eq!(share_blocks(&[1.0, 1.0, 1.0], 10).iter().sum::<usize>(), 10);
        assert_eq!(share_blocks(&[0.0, 0.0], 5), [0, 0]);
        assert_eq!(share_blocks(&[99.0, 1.0], 3), [3, 0]);
        for max in [0.004, 0.7, 3.0, 241.8, 9_999.0, 4.1e9] {
            for width in [1, 2, 6] {
                let unit = block_unit(max, width, 19);
                let rows = ((max / unit).round() / width as f64).ceil();
                assert!(rows <= 19.0, "{max} with width {width} needs {rows} rows");
                assert!(
                    rows >= 8.0,
                    "{max} with width {width} only fills {rows} rows"
                );
            }
        }
    }

    #[test]
    fn money_flow_keeps_every_amount_on_both_sides() {
        let sessions = vec![
            session("codex", "one", &[("gpt", 5.0), ("mini", 2.0)]),
            session("claude-code", "two", &[("opus", 8.0)]),
            session("claude-code", "one", &[("opus", 1.0)]),
        ];
        let agents = Rc::new(Agents::from_rows(&[
            row("codex", "", 1, None),
            row("claude-code", "", 1, None),
        ]));
        let snapshot = UsageSnapshot {
            sessions,
            ..UsageSnapshot::default()
        };
        let view = UsageView {
            projects: project_rows(&snapshot, &agents),
            agents,
            ..UsageView::default()
        };
        let flow = view.flow(Metric::Cost);
        assert_eq!(flow.total, 16.0);
        let into_models: f64 = flow.into_models.iter().map(|(_, _, v)| v).sum();
        let into_projects: f64 = flow.into_projects.iter().map(|(_, _, v)| v).sum();
        assert_eq!((into_models, into_projects), (16.0, 16.0));
        for (index, model) in flow.models.iter().enumerate() {
            let sum = |links: &[(usize, usize, f64)], first: bool| -> f64 {
                links
                    .iter()
                    .filter(|(a, b, _)| if first { *a == index } else { *b == index })
                    .map(|(_, _, v)| v)
                    .sum()
            };
            assert_eq!(
                sum(&flow.into_models, false),
                sum(&flow.into_projects, true),
                "{}",
                model.name
            );
        }
        assert_eq!(view.projects_by(Metric::Cost)[0].name, "one");
        assert!(view.projects[0].matches("MINI"));
        assert!(!view.projects[1].matches("mini"));
    }

    #[test]
    fn small_models_and_projects_share_one_node() {
        let sessions: Vec<_> = (0..12)
            .map(|i| {
                session(
                    if i % 2 == 0 { "codex" } else { "claude-code" },
                    &format!("project-{i}"),
                    &[(&format!("model-{i}"), 1.0 + f64::from(i))],
                )
            })
            .collect();
        let agents = Rc::new(Agents::from_rows(&[
            row("codex", "", 1, None),
            row("claude-code", "", 1, None),
        ]));
        let snapshot = UsageSnapshot {
            sessions,
            ..UsageSnapshot::default()
        };
        let view = UsageView {
            projects: project_rows(&snapshot, &agents),
            agents,
            ..UsageView::default()
        };
        let flow = view.flow(Metric::Cost);
        assert_eq!(flow.models.last().unwrap().name, "5 more models");
        assert_eq!(flow.models.last().unwrap().agent, None);
        assert_eq!(flow.projects.last().unwrap(), "6 more");
        let shown: f64 = flow.into_projects.iter().map(|(_, _, v)| v).sum();
        assert_eq!(shown, flow.total);
    }

    #[test]
    fn unpriced_models_are_named_once_from_biggest_to_smallest() {
        let (mut bundle, _) = bundle_with_days(&[1.0]);
        bundle.week.rows = vec![
            row("codex", "small", 5, None),
            row("codex", "big", 50, None),
            row("t3-code", "big", 50, None),
            row("codex", "known", 500, Some(2.0)),
        ];
        assert_eq!(view(&bundle, UsagePeriod::Week).unpriced, ["big", "small"]);
    }

    #[test]
    fn streak_survives_a_quiet_morning_and_stops_at_a_gap() {
        let (mut bundle, today) = bundle_with_days(&[1.0, 1.0, 1.0, 1.0]);
        assert_eq!(History::build(&bundle).streak, 4);
        bundle
            .all
            .daily
            .retain(|day| parse_day(&day.date) != Some(today));
        assert_eq!(History::build(&bundle).streak, 3);
        let gap = today - Days::new(2);
        bundle
            .all
            .daily
            .retain(|day| parse_day(&day.date) != Some(gap));
        let history = History::build(&bundle);
        assert_eq!((history.streak, history.active_days), (1, 2));
        assert_eq!(history.days.len(), CALENDAR_DAYS);
    }
}
