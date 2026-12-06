use std::io;

use serde::Serialize;

use crate::{
    live_agents,
    provider::session_sources,
    usage::{
        ProjectSummary, SessionSummary, UsagePeriod, UsageScanner, UsageSnapshot, usage_scope_key,
    },
    usage_cache,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatsTarget {
    Overview,
    Projects,
    Sessions,
    Live,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatsCliOptions {
    pub target: StatsTarget,
    pub period: UsagePeriod,
    pub json: bool,
}

#[derive(Serialize)]
struct StatsOverviewJson<'a> {
    period: &'static str,
    refreshed_at_ms: i64,
    scanned_files: usize,
    total_input_tokens: u64,
    total_cached_input_tokens: u64,
    total_output_tokens: u64,
    total_requests: u64,
    estimated_cost_usd: f64,
    cache_savings_usd: f64,
    projects: &'a [ProjectSummary],
    top_sessions: &'a [SessionSummary],
}

pub fn parse_period_arg(raw: &str) -> Option<UsagePeriod> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "24h" | "last24h" | "last-24h" | "day" => Some(UsagePeriod::Last24h),
        "7d" | "week" => Some(UsagePeriod::Week),
        "30d" | "month" => Some(UsagePeriod::Month),
        "all" => Some(UsagePeriod::All),
        _ => None,
    }
}

fn period_label(period: UsagePeriod) -> &'static str {
    match period {
        UsagePeriod::Last24h => "24h",
        UsagePeriod::Week => "7d",
        UsagePeriod::Month => "30d",
        UsagePeriod::All => "all",
    }
}

pub fn run_stats_cli(opts: StatsCliOptions) -> Result<String, Box<dyn std::error::Error>> {
    if opts.target == StatsTarget::Live {
        let path = live_agents::resolve_default_live_path()?;
        let snapshot = live_agents::load_live_snapshot_checked(&path).unwrap_or_default();
        if opts.json {
            return Ok(serde_json::to_string_pretty(&snapshot)?);
        }
        let mut out = format!("Discodex live agents ({} active)\n", snapshot.active.len());
        for a in &snapshot.active {
            out.push_str(&format!(
                "  - {} | {} | {} | {}\n",
                a.provider_name, a.project, a.phase, a.activity
            ));
        }
        return Ok(out);
    }

    let (rates_path, cache_path) = usage_cache::resolve_default_paths()?;
    let sources = session_sources();
    let scope_key = usage_scope_key(&sources, &rates_path);
    let bundle = match usage_cache::load_cache(&cache_path, &scope_key) {
        Some(cached) => cached.bundle,
        None => {
            let mut scanner = UsageScanner::new(sources, rates_path);
            scanner.scan_all_periods()
        }
    };
    let snap = bundle.for_period(opts.period);
    format_snapshot_output(snap, opts)
}

fn format_snapshot_output(
    snap: &UsageSnapshot,
    opts: StatsCliOptions,
) -> Result<String, Box<dyn std::error::Error>> {
    match opts.target {
        StatsTarget::Projects => {
            if opts.json {
                return Ok(serde_json::to_string_pretty(&snap.projects)?);
            }
            let mut out = format!(
                "Discodex projects ({}, {} repos)\n",
                period_label(opts.period),
                snap.projects.len()
            );
            for p in snap.projects.iter().take(20) {
                let cost = p
                    .estimated_cost_usd
                    .map(|c| format!("${c:.2}"))
                    .unwrap_or_else(|| "Unpriced".to_owned());
                let tok = p
                    .input_tokens
                    .unwrap_or(0)
                    .saturating_add(p.output_tokens.unwrap_or(0));
                out.push_str(&format!(
                    "  {:24} {:>10}  {:>4} sessions  {:>12} tok\n",
                    p.project, cost, p.sessions, tok
                ));
            }
            Ok(out)
        }
        StatsTarget::Sessions => {
            if opts.json {
                return Ok(serde_json::to_string_pretty(&snap.sessions)?);
            }
            let mut out = format!(
                "Discodex sessions ({}, {} total)\n",
                period_label(opts.period),
                snap.sessions.len()
            );
            for s in snap.sessions.iter().take(20) {
                let cost = s
                    .estimated_cost_usd
                    .map(|c| format!("${c:.2}"))
                    .unwrap_or_else(|| "Unpriced".to_owned());
                out.push_str(&format!(
                    "  {:12} {:18} {:20} {:>9}  {} calls\n",
                    s.provider, s.project, s.primary_model, cost, s.requests
                ));
            }
            Ok(out)
        }
        StatsTarget::Overview => {
            let total_in: u64 = snap
                .rows
                .iter()
                .filter_map(|r| r.input_tokens)
                .fold(0u64, u64::saturating_add);
            let total_cached: u64 = snap
                .rows
                .iter()
                .filter_map(|r| r.cached_input_tokens)
                .fold(0u64, u64::saturating_add);
            let total_out: u64 = snap
                .rows
                .iter()
                .filter_map(|r| r.output_tokens)
                .fold(0u64, u64::saturating_add);
            let total_reqs: u64 = snap
                .rows
                .iter()
                .map(|r| r.requests)
                .fold(0u64, u64::saturating_add);
            let total_cost: f64 = snap.rows.iter().filter_map(|r| r.estimated_cost_usd).sum();
            let total_saved: f64 = snap.rows.iter().filter_map(|r| r.cache_savings_usd).sum();
            if opts.json {
                let payload = StatsOverviewJson {
                    period: period_label(opts.period),
                    refreshed_at_ms: snap.refreshed_at_ms,
                    scanned_files: snap.scanned_files,
                    total_input_tokens: total_in,
                    total_cached_input_tokens: total_cached,
                    total_output_tokens: total_out,
                    total_requests: total_reqs,
                    estimated_cost_usd: (total_cost * 100.0).round() / 100.0,
                    cache_savings_usd: (total_saved * 100.0).round() / 100.0,
                    projects: &snap.projects,
                    top_sessions: &snap.sessions[..snap.sessions.len().min(20)],
                };
                return Ok(serde_json::to_string_pretty(&payload)?);
            }
            Ok(format!(
                "Discodex usage ({})\n  Tokens: {} in ({} cached) / {} out\n  Calls: {}\n  Est. API Cost: ${:.2} (Cache Saved: ${:.2})\n  Projects: {} | Sessions: {}\n",
                period_label(opts.period),
                total_in,
                total_cached,
                total_out,
                total_reqs,
                total_cost,
                total_saved,
                snap.projects.len(),
                snap.sessions.len()
            ))
        }
        StatsTarget::Live => Err(io::Error::other("live handled earlier").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_period_aliases_cleanly() {
        assert_eq!(parse_period_arg("24h"), Some(UsagePeriod::Last24h));
        assert_eq!(parse_period_arg("7d"), Some(UsagePeriod::Week));
        assert_eq!(parse_period_arg("30d"), Some(UsagePeriod::Month));
        assert_eq!(parse_period_arg("all"), Some(UsagePeriod::All));
        assert_eq!(parse_period_arg("invalid"), None);
    }

    #[test]
    fn formats_overview_json_cleanly() {
        let snap = UsageSnapshot::default();
        let text = format_snapshot_output(
            &snap,
            StatsCliOptions {
                target: StatsTarget::Overview,
                period: UsagePeriod::Week,
                json: true,
            },
        )
        .expect("json format");
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
        assert_eq!(parsed["period"], "7d");
        assert_eq!(parsed["total_requests"], 0);
    }
}
