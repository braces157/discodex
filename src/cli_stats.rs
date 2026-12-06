use std::io;

use serde::Serialize;

use crate::{
    events::{StepStatus, StepSummary},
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
    estimated_cost_usd: Option<f64>,
    cost_partial: bool,
    cache_savings_usd: Option<f64>,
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
        let snapshot = live_agents::try_load_live_snapshot_checked(&path)?;
        if opts.json {
            return Ok(serde_json::to_string_pretty(&snapshot)?);
        }
        let mut out = format!("Discodex live agents ({} active)\n", snapshot.active.len());
        for a in &snapshot.active {
            let step_suffix = StepSummary::from_steps(&a.steps)
                .map(|summary| format!(" | {}", summary.count_label()))
                .unwrap_or_default();
            out.push_str(&format!(
                "  - {} | {} | {} | {}{step_suffix}\n",
                a.provider_name, a.project, a.phase, a.activity
            ));
            for step in &a.steps {
                let marker = match step.status {
                    StepStatus::Done => "[x]",
                    StepStatus::InProgress => "[>]",
                    StepStatus::Pending => "[ ]",
                    StepStatus::Skipped => "[-]",
                    StepStatus::Failed => "[!]",
                };
                out.push_str(&format!("      {marker} {}\n", step.title));
            }
        }
        return Ok(out);
    }

    let (rates_path, cache_path) = usage_cache::resolve_default_paths()?;
    let sources = session_sources();
    let scope_key = usage_scope_key(&sources, &rates_path);
    let now_ms = crate::now_ms();
    let rates_fp = usage_cache::rates_fingerprint(&rates_path);
    let cached = usage_cache::load_cache(&cache_path, &scope_key)
        .filter(|c| is_cache_fresh_for_cli(c, &sources, &rates_path, &rates_fp, now_ms));
    let bundle = match cached {
        Some(cached) => cached.bundle,
        None => {
            let mut scanner = UsageScanner::new(sources, rates_path);
            let scanned = scanner.scan_all_periods();
            let _ =
                usage_cache::publish_cache(&cache_path, &scope_key, rates_fp, scanned.clone(), 0);
            scanned
        }
    };
    let snap = bundle.for_period(opts.period);
    format_snapshot_output(snap, opts)
}

fn is_cache_fresh_for_cli(
    cached: &usage_cache::CachedUsage,
    sources: &[crate::provider::SessionSource],
    rates_path: &std::path::Path,
    rates_fp: &usage_cache::RatesFingerprint,
    now_ms: i64,
) -> bool {
    if &cached.rates_fingerprint != rates_fp {
        return false;
    }
    if crate::usage::current_hour_start_ms(cached.bundle.refreshed_at_ms())
        != crate::usage::current_hour_start_ms(now_ms)
    {
        return false;
    }
    if now_ms.saturating_sub(cached.bundle.refreshed_at_ms()) > usage_cache::FRESH_CACHE_MAX_AGE_MS
    {
        return false;
    }
    if crate::usage::store_archive_revision(rates_path)
        != Some(cached.bundle.all.archive.archive_revision)
    {
        return false;
    }
    let Some(live_fp) = crate::usage::compute_sources_fingerprint(sources) else {
        return false;
    };
    cached.bundle.sources_fingerprint.as_deref() == Some(live_fp.as_str())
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
            let (total_cost, cost_partial) = if snap.rows.is_empty() {
                (Some(0.0), false)
            } else {
                let mut sum = 0.0f64;
                let mut any_priced = false;
                let mut any_unpriced = false;
                for row in &snap.rows {
                    match row.estimated_cost_usd {
                        Some(cost) => {
                            sum += cost;
                            any_priced = true;
                        }
                        None => any_unpriced = true,
                    }
                }
                if any_priced {
                    (Some(sum), any_unpriced)
                } else {
                    (None, true)
                }
            };
            let total_saved = if snap.rows.is_empty() {
                Some(0.0)
            } else {
                let mut sum = 0.0f64;
                let mut any = false;
                for row in &snap.rows {
                    if let Some(saved) = row.cache_savings_usd {
                        sum += saved;
                        any = true;
                    }
                }
                any.then_some(sum)
            };
            if opts.json {
                let payload = StatsOverviewJson {
                    period: period_label(opts.period),
                    refreshed_at_ms: snap.refreshed_at_ms,
                    scanned_files: snap.scanned_files,
                    total_input_tokens: total_in,
                    total_cached_input_tokens: total_cached,
                    total_output_tokens: total_out,
                    total_requests: total_reqs,
                    estimated_cost_usd: total_cost.map(|c| (c * 100.0).round() / 100.0),
                    cost_partial,
                    cache_savings_usd: total_saved.map(|s| (s * 100.0).round() / 100.0),
                    projects: &snap.projects,
                    top_sessions: &snap.sessions[..snap.sessions.len().min(20)],
                };
                return Ok(serde_json::to_string_pretty(&payload)?);
            }
            let cost_label = match (total_cost, cost_partial) {
                (Some(cost), true) => format!("${cost:.2}*"),
                (Some(cost), false) => format!("${cost:.2}"),
                (None, _) => "Unpriced".to_owned(),
            };
            let saved_label = match total_saved {
                Some(saved) => format!("${saved:.2}"),
                None => "Unknown".to_owned(),
            };
            Ok(format!(
                "Discodex usage ({})\n  Tokens: {} in ({} cached) / {} out\n  Calls: {}\n  Est. API Cost: {} (Cache Saved: {})\n  Projects: {} | Sessions: {}\n",
                period_label(opts.period),
                total_in,
                total_cached,
                total_out,
                total_reqs,
                cost_label,
                saved_label,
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
        assert_eq!(parsed["estimated_cost_usd"], 0.0);
        assert_eq!(parsed["cost_partial"], false);
    }

    #[test]
    fn overview_preserves_unknown_and_partial_costs_and_unreadable_live_errors() {
        let mut unpriced = UsageSnapshot::default();
        unpriced.rows.push(crate::usage::UsageRow {
            provider: "codex".to_owned(),
            model: "unknown-model".to_owned(),
            effort: String::new(),
            input_tokens: Some(1_000),
            cached_input_tokens: Some(0),
            cache_write_tokens: None,
            output_tokens: Some(500),
            reasoning_tokens: None,
            requests: 1,
            sessions: 1,
            task_time_ms: None,
            estimated_cost_usd: None,
            cache_savings_usd: None,
            last_seen_ms: 1_000,
        });
        let json_out = format_snapshot_output(
            &unpriced,
            StatsCliOptions {
                target: StatsTarget::Overview,
                period: UsagePeriod::Week,
                json: true,
            },
        )
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
        assert!(parsed["estimated_cost_usd"].is_null());
        assert_eq!(parsed["cost_partial"], true);

        let text_out = format_snapshot_output(
            &unpriced,
            StatsCliOptions {
                target: StatsTarget::Overview,
                period: UsagePeriod::Week,
                json: false,
            },
        )
        .unwrap();
        assert!(text_out.contains("Est. API Cost: Unpriced"));

        let dir =
            std::env::temp_dir().join(format!("discodex-cli-live-err-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("missing.json");
        assert!(
            live_agents::try_load_live_snapshot_checked(&missing)
                .unwrap()
                .active
                .is_empty()
        );
        let corrupt = dir.join("corrupt.json");
        std::fs::write(&corrupt, "{not valid json").unwrap();
        assert!(live_agents::try_load_live_snapshot_checked(&corrupt).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_cache_freshness_rejects_same_mtime_append_and_unpub_store_update() {
        let dir =
            std::env::temp_dir().join(format!("discodex-cli-fp-match-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sessions = dir.join("codex");
        std::fs::create_dir_all(&sessions).unwrap();
        let rates_path = dir.join("usage-rates.toml");
        let cache_path = dir.join("usage-cache.json");
        let log = sessions.join("rollout-1.jsonl");
        let line1 = r#"{"timestamp":"2026-12-06T08:00:00Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":0,"output_tokens":50}}}}"#;
        std::fs::write(&log, format!("{line1}\n")).unwrap();
        let fixed_mtime = std::fs::metadata(&log).unwrap().modified().unwrap();

        let sources = vec![crate::provider::SessionSource {
            provider: crate::provider::Provider::Codex,
            root: sessions.clone(),
            store: crate::provider::SessionStore::LogFiles,
        }];
        let scope_key = usage_scope_key(&sources, &rates_path);
        let rates_fp = usage_cache::rates_fingerprint(&rates_path);

        let mut scanner = UsageScanner::new(sources.clone(), rates_path.clone());
        let old_bundle = scanner.scan_all_periods();
        let now_ms = old_bundle.refreshed_at_ms();
        usage_cache::publish_cache(&cache_path, &scope_key, rates_fp.clone(), old_bundle, 0)
            .unwrap();
        let old_cached = usage_cache::load_cache(&cache_path, &scope_key).unwrap();
        assert!(is_cache_fresh_for_cli(
            &old_cached,
            &sources,
            &rates_path,
            &rates_fp,
            now_ms
        ));

        // Append more usage while restoring the exact same mtime AND run a new scan that updates
        // `discodex.db` WITHOUT publishing `usage-cache.json` yet.
        std::fs::write(&log, format!("{line1}\n{line1}\n")).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&log).unwrap();
        file.set_modified(fixed_mtime).unwrap();
        drop(file);

        let mut scanner2 = UsageScanner::new(sources.clone(), rates_path.clone());
        let _updated_in_db_only = scanner2.scan_all_periods();

        // Even though `discodex.db` now matches disk, `old_cached` is bound to the old source
        // fingerprint and MUST be rejected so CLI rescans cleanly.
        assert!(!is_cache_fresh_for_cli(
            &old_cached,
            &sources,
            &rates_path,
            &rates_fp,
            now_ms
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
