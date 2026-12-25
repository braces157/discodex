use super::{
    discovery::t3_claude_roots,
    parsers::label,
    pricing::{RateFile, load_rates},
    *,
};
use crate::provider::{Provider, SessionStore};
use chrono::{Datelike, Local, TimeZone};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "discodex-usage-{}-{}-{}",
            std::process::id(),
            now_ms(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn write(&self, name: &str, values: &[Value]) {
        let text = values
            .iter()
            .map(|v| serde_json::to_string(v).unwrap() + "\n")
            .collect::<String>();
        self.write_text(name, &text);
    }
    fn write_text(&self, rel: &str, text: &str) {
        self.write_bytes(rel, text.as_bytes());
    }
    fn write_bytes(&self, rel: &str, bytes: &[u8]) {
        let full = self.0.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(full, bytes).unwrap();
    }
    fn scanner(&self, provider: Provider) -> UsageScanner {
        self.scanner_store(provider, SessionStore::LogFiles)
    }
    fn scanner_store(&self, provider: Provider, store: SessionStore) -> UsageScanner {
        UsageScanner::new(
            vec![SessionSource {
                provider,
                root: self.0.clone(),
                store,
            }],
            self.0.join("rates.toml"),
        )
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn context(model: &str, effort: &str) -> Value {
    json!({"type":"turn_context","payload":{"model":model,"effort":effort}})
}
fn total(time: &str, input: u64, output: u64) -> Value {
    json!({"timestamp":time,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":input,"cached_input_tokens":input/2,"cache_write_input_tokens":0,"output_tokens":output,"reasoning_output_tokens":output/2}}}})
}
fn meta() -> Value {
    json!({"type":"session_meta","payload":{"id":"synthetic-session"}})
}
fn claude(id: &str, output: u64) -> Value {
    json!({"type":"assistant","sessionId":"synthetic-claude","timestamp":"2026-01-01T00:00:00Z","message":{"id":id,"model":"test-model","usage":{"input_tokens":100,"cache_read_input_tokens":200,"cache_creation_input_tokens":50,"output_tokens":output}}})
}

#[test]
fn cumulative_deltas_dedup_and_model_switch_survive_refresh_restart_and_deletion() {
    let f = Fixture::new();
    let values = vec![
        meta(),
        context("model-a", "high"),
        total("2026-01-01T00:00:01Z", 100, 20),
        total("2026-01-01T00:00:02Z", 100, 20),
        context("model-b", "low"),
        total("2026-01-01T00:00:03Z", 160, 40),
    ];
    f.write("one.jsonl", &values);
    f.write("duplicate.jsonl", &values);
    let mut scanner = f.scanner(Provider::Codex);
    for snapshot in [
        scanner.scan(),
        scanner.scan(),
        f.scanner(Provider::Codex).scan(),
    ] {
        assert_eq!(snapshot.scanned_files, 2);
        assert_eq!(snapshot.rows.len(), 2);
        assert_eq!(snapshot.rows[0].input_tokens, Some(100));
        assert_eq!(snapshot.rows[0].output_tokens, Some(20));
        assert_eq!(snapshot.rows[1].input_tokens, Some(60));
        assert_eq!(snapshot.rows[1].output_tokens, Some(20));
        assert_eq!(snapshot.rows[1].sessions, 1);
    }
    fs::remove_file(f.0.join("one.jsonl")).unwrap();
    fs::remove_file(f.0.join("duplicate.jsonl")).unwrap();
    assert!(scanner.scan().rows.is_empty());
}

#[test]
fn claude_message_revisions_replace_instead_of_add_and_normalize_cache_input() {
    let f = Fixture::new();
    f.write(
        "one.jsonl",
        &[
            claude("message-a", 1),
            claude("message-a", 30),
            claude("message-b", 20),
        ],
    );
    let snapshot = f.scanner(Provider::ClaudeCode).scan();
    let row = &snapshot.rows[0];
    assert_eq!(row.input_tokens, Some(700));
    assert_eq!(row.cached_input_tokens, Some(400));
    assert_eq!(row.cache_write_tokens, Some(100));
    assert_eq!(row.output_tokens, Some(50));
    assert_eq!(row.reasoning_tokens, None);
    assert_eq!(row.task_time_ms, None);
}

#[test]
fn only_matched_explicit_intervals_measure_task_time() {
    let f = Fixture::new();
    f.write("one.jsonl",&[meta(),
        json!({"timestamp":"2026-01-01T00:00:00Z","type":"event_msg","payload":{"type":"task_started","turn_id":"one"}}),
        context("test-model","high"),
        json!({"timestamp":"2026-01-01T00:00:05Z","type":"event_msg","payload":{"type":"task_complete","turn_id":"wrong"}}),
        json!({"timestamp":"2026-01-01T00:00:07Z","type":"event_msg","payload":{"type":"task_complete","turn_id":"one"}}),
        json!({"timestamp":"2026-01-01T00:00:09Z","type":"event_msg","payload":{"type":"task_started","turn_id":"unfinished"}}),
    ]);
    let snapshot = f.scanner(Provider::Codex).scan();
    assert_eq!(snapshot.rows[0].task_time_ms, Some(7000));
    assert!(
        snapshot
            .warnings
            .iter()
            .any(|w| w.contains("Incomplete task"))
    );
}

#[test]
fn unknown_fields_and_malformed_records_stay_unknown_without_prose() {
    let f = Fixture::new();
    f.write("one.jsonl",&[meta(),context("not a model containing private prose","high"),
        json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"output_tokens":10}}}})]);
    let mut file = File::options()
        .append(true)
        .open(f.0.join("one.jsonl"))
        .unwrap();
    file.write_all(b"{unfinished\n").unwrap();
    let snapshot = f.scanner(Provider::Codex).scan();
    assert_eq!(snapshot.rows[0].input_tokens, None);
    assert_eq!(snapshot.rows[0].output_tokens, Some(10));
    assert!(snapshot.rows[0].model.is_empty());
    assert_eq!(snapshot.rows[0].estimated_cost_usd, None);
    assert!(snapshot.warnings.iter().any(|w| w.contains("malformed")));
    assert!(!format!("{snapshot:?}").contains("private prose"));
    assert!(!format!("{snapshot:?}").contains(&f.0.to_string_lossy().to_string()));
}

#[test]
fn path_and_url_shaped_model_metadata_never_reaches_the_snapshot() {
    let fixture = Fixture::new();
    for model in [
        "/home/test-user/private-project",
        "C:/Users/test-user/private-project",
        "//server/private-project",
        "https://private.example/project",
    ] {
        fixture.write(
            "one.jsonl",
            &[
                meta(),
                context(model, "high"),
                total("2026-01-01T00:00:01Z", 100, 20),
            ],
        );
        let snapshot = fixture.scanner(Provider::Codex).scan();
        assert!(snapshot.rows[0].model.is_empty(), "{model}");
        assert!(!format!("{snapshot:?}").contains(model));
    }
    assert_eq!(label(&json!("openai/gpt-test"), 128), "openai/gpt-test");
}

#[test]
fn custom_rates_are_exact_and_math_excludes_cache_subsets() {
    let f = Fixture::new();
    f.write("one.jsonl", &[claude("a", 100)]);
    fs::write(f.0.join("rates.toml"),"[[rates]]\nprovider='claude-code'\nmodel='test-model'\ninput_per_million=2.0\ncached_input_per_million=0.5\ncache_write_per_million=3.0\noutput_per_million=10.0\n").unwrap();
    let mut scanner = f.scanner(Provider::ClaudeCode);
    assert!((scanner.scan().rows[0].estimated_cost_usd.unwrap() - 0.00145).abs() < 1e-12);
    fs::write(f.0.join("rates.toml"),"[[rates]]\nprovider='claude-code'\nmodel='other-model'\ninput_per_million=2.0\ncached_input_per_million=0.5\noutput_per_million=10.0\n").unwrap();
    assert_eq!(scanner.scan().rows[0].estimated_cost_usd, None);
}

#[test]
fn invalid_prices_and_duplicate_rates_never_produce_costs() {
    let f = Fixture::new();
    f.write(
        "one.jsonl",
        &[
            meta(),
            context("test-model", ""),
            total("2026-01-01T00:00:01Z", 100, 20),
        ],
    );
    let mut scanner = f.scanner(Provider::Codex);
    for price in ["-1.0", "nan", "inf"] {
        fs::write(f.0.join("rates.toml"),format!("[[rates]]\nprovider='codex'\nmodel='test-model'\ninput_per_million={price}\ncached_input_per_million=0.0\noutput_per_million=0.0\n")).unwrap();
        assert_eq!(scanner.scan().rows[0].estimated_cost_usd, None);
    }
    let rate = "[[rates]]\nprovider='codex'\nmodel='test-model'\ninput_per_million=1.0\ncached_input_per_million=0.0\noutput_per_million=0.0\n";
    fs::write(f.0.join("rates.toml"), format!("{rate}{rate}")).unwrap();
    assert_eq!(scanner.scan().rows[0].estimated_cost_usd, None);
}

#[test]
fn counter_reset_uses_explicit_last_usage_and_does_not_invent_delta() {
    let f = Fixture::new();
    let mut reset = total("2026-01-01T00:00:03Z", 10, 4);
    reset["payload"]["info"]["last_token_usage"] = json!({"input_tokens":10,"cached_input_tokens":5,"output_tokens":4,"reasoning_output_tokens":2});
    f.write(
        "one.jsonl",
        &[
            meta(),
            context("test-model", "high"),
            total("2026-01-01T00:00:01Z", 100, 20),
            reset,
        ],
    );
    assert_eq!(
        f.scanner(Provider::Codex).scan().rows[0].input_tokens,
        Some(110)
    );
}

#[test]
fn rates_template_is_valid_empty_toml_and_never_overwrites() {
    let f = Fixture::new();
    let path = f.0.join("rates.toml");
    ensure_rates_file(&path).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(toml::from_str::<RateFile>(&text).unwrap().rates.is_empty());
    fs::write(&path, "# retained").unwrap();
    ensure_rates_file(&path).unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), "# retained");
}

#[test]
fn forks_exclude_inherited_counters_and_use_their_baseline() {
    let f = Fixture::new();
    let mut fork = meta();
    fork["payload"]["forked_from_id"] = json!("synthetic-parent");
    fork["payload"]["timestamp"] = json!("2026-01-01T00:00:02Z");
    f.write(
        "one.jsonl",
        &[
            fork.clone(),
            context("test-model", "high"),
            total("2026-01-01T00:00:01Z", 100, 20),
            total("2026-01-01T00:00:03Z", 160, 40),
        ],
    );
    let row = &f.scanner(Provider::Codex).scan().rows[0];
    assert_eq!(row.input_tokens, Some(60));
    assert_eq!(row.output_tokens, Some(20));
    let mut first = total("2026-01-01T00:00:03Z", 160, 40);
    first["payload"]["info"]["last_token_usage"] = json!({"input_tokens":10,"cached_input_tokens":5,"cache_write_input_tokens":0,"output_tokens":4,"reasoning_output_tokens":2});
    f.write("one.jsonl", &[fork, context("test-model", "high"), first]);
    assert_eq!(
        f.scanner(Provider::Codex).scan().rows[0].input_tokens,
        Some(10)
    );
}

#[test]
fn repeated_counter_values_after_a_reset_still_count_new_usage() {
    let f = Fixture::new();
    let mut reset = total("2026-01-01T00:00:02Z", 10, 4);
    reset["payload"]["info"]["last_token_usage"] = json!({"input_tokens":10,"cached_input_tokens":5,"cache_write_input_tokens":0,"output_tokens":4,"reasoning_output_tokens":2});
    f.write(
        "one.jsonl",
        &[
            meta(),
            context("test-model", "high"),
            total("2026-01-01T00:00:01Z", 100, 20),
            reset,
            total("2026-01-01T00:00:03Z", 100, 20),
        ],
    );
    assert_eq!(
        f.scanner(Provider::Codex).scan().rows[0].input_tokens,
        Some(200)
    );
}

#[test]
fn missing_writes_allow_disclosed_base_estimates_but_missing_basic_categories_do_not() {
    let f = Fixture::new();
    let mut legacy = total("2026-01-01T00:00:01Z", 100, 20);
    legacy["payload"]["info"]["total_token_usage"]
        .as_object_mut()
        .unwrap()
        .remove("cache_write_input_tokens");
    f.write(
        "one.jsonl",
        &[meta(), context("test-model", "high"), legacy],
    );
    fs::write(f.0.join("rates.toml"),"[[rates]]\nprovider='codex'\nmodel='test-model'\ninput_per_million=2.0\ncached_input_per_million=0.5\noutput_per_million=10.0\n").unwrap();
    let snapshot = f.scanner(Provider::Codex).scan();
    let row = &snapshot.rows[0];
    assert_eq!(row.input_tokens, Some(100));
    assert_eq!(row.output_tokens, Some(20));
    assert_eq!(row.cache_write_tokens, None);
    assert!((row.estimated_cost_usd.unwrap() - 0.000325).abs() < 1e-12);
    assert!(
        snapshot
            .warnings
            .iter()
            .any(|w| w.contains("cache-write counts are missing"))
    );
    let mut incomplete = claude("a", 10);
    incomplete["message"]["usage"]
        .as_object_mut()
        .unwrap()
        .remove("cache_read_input_tokens");
    f.write("one.jsonl", &[claude("b", 20), incomplete]);
    let snapshot = f.scanner(Provider::ClaudeCode).scan();
    assert_eq!(snapshot.rows[0].input_tokens, None);
    assert_eq!(snapshot.rows[0].output_tokens, Some(30));
    assert_eq!(snapshot.rows[0].estimated_cost_usd, None);
}

#[test]
fn oversized_lines_skip_to_the_next_record_without_leaking_content() {
    let f = Fixture::new();
    f.write("one.jsonl", &[meta(), context("test-model", "high")]);
    let mut file = File::options()
        .append(true)
        .open(f.0.join("one.jsonl"))
        .unwrap();
    file.write_all(&vec![b'x'; MAX_LINE_BYTES + 10]).unwrap();
    file.write_all(b"\n").unwrap();
    writeln!(file, "{}", total("2026-01-01T00:00:01Z", 100, 20)).unwrap();
    let snapshot = f.scanner(Provider::Codex).scan();
    assert_eq!(snapshot.rows[0].input_tokens, Some(100));
    assert!(
        snapshot
            .warnings
            .iter()
            .any(|w| w.contains("larger than 2 MiB"))
    );
}

#[test]
fn archive_sources_are_scanned_and_changed_content_is_rebuilt() {
    let f = Fixture::new();
    fs::create_dir(f.0.join("sessions")).unwrap();
    fs::create_dir(f.0.join("archived_sessions")).unwrap();
    f.write(
        "archived_sessions/one.jsonl",
        &[
            meta(),
            context("test-model", "high"),
            total("2026-01-01T00:00:01Z", 100, 20),
        ],
    );
    let mut scanner = UsageScanner::new(
        vec![SessionSource {
            provider: Provider::Codex,
            root: f.0.join("sessions"),
            store: SessionStore::LogFiles,
        }],
        f.0.join("rates.toml"),
    );
    assert_eq!(scanner.scan().rows[0].input_tokens, Some(100));
    let mut file = File::options()
        .append(true)
        .open(f.0.join("archived_sessions/one.jsonl"))
        .unwrap();
    writeln!(file, "{}", total("2026-01-01T00:00:02Z", 180, 40)).unwrap();
    assert_eq!(scanner.scan().rows[0].input_tokens, Some(180));
}

#[test]
fn records_without_session_ids_do_not_invent_session_counts() {
    let f = Fixture::new();
    f.write(
        "one.jsonl",
        &[
            context("test-model", "high"),
            total("2026-01-01T00:00:01Z", 100, 20),
        ],
    );
    let snapshot = f.scanner(Provider::Codex).scan();
    assert!(snapshot.rows.is_empty());
    assert!(
        snapshot
            .warnings
            .iter()
            .any(|w| w.contains("without a session ID"))
    );
}

#[test]
fn last_request_only_events_and_later_cumulative_counters_do_not_double_count() {
    let f = Fixture::new();
    let mut last_only = total("2026-01-01T00:00:01Z", 100, 20);
    let usage = last_only["payload"]["info"]["total_token_usage"].take();
    last_only["payload"]["info"]["last_token_usage"] = usage;
    f.write(
        "one.jsonl",
        &[
            meta(),
            context("test-model", "high"),
            last_only,
            total("2026-01-01T00:00:02Z", 160, 40),
        ],
    );
    let row = &f.scanner(Provider::Codex).scan().rows[0];
    assert_eq!(row.input_tokens, Some(160));
    assert_eq!(row.output_tokens, Some(40));
}

fn local_ms(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> i64 {
    Local
        .with_ymd_and_hms(year, month, day, hour, minute, 0)
        .single()
        .unwrap()
        .timestamp_millis()
}

fn at_ms(mut event: Value, time: i64) -> Value {
    event["timestamp"] = json!(time);
    event
}

#[test]
fn periods_use_rolling_last_24h_and_inclusive_local_calendar_days() {
    let now = local_ms(2026, 1, 8, 0, 1);
    assert_eq!(
        UsagePeriod::Last24h.since_ms(now),
        Some(local_ms(2026, 1, 7, 1, 0))
    );
    assert_eq!(
        UsagePeriod::Week.since_ms(now),
        Some(local_ms(2026, 1, 2, 0, 0))
    );
    assert_eq!(
        UsagePeriod::Month.since_ms(now),
        Some(local_ms(2025, 12, 10, 0, 0))
    );
    assert_eq!(UsagePeriod::All.since_ms(now), None);
    assert_eq!(
        UsagePeriod::Last24h.since_ms(local_ms(2026, 1, 7, 23, 59)),
        Some(local_ms(2026, 1, 7, 0, 0))
    );
}

#[test]
fn period_selection_reconciles_baselines_before_cutoff_and_clips_intervals() {
    let f = Fixture::new();
    let before = local_ms(2026, 1, 7, 0, 59);
    let after = local_ms(2026, 1, 7, 1, 1);
    let now = local_ms(2026, 1, 8, 0, 1);
    let values = vec![
        meta(),
        context("gpt-6.1-sol", "high"),
        at_ms(total("", 100, 20), before),
        json!({"timestamp":before,"type":"event_msg","payload":{"type":"task_started","turn_id":"a"}}),
        at_ms(total("", 160, 40), after),
        json!({"timestamp":after,"type":"event_msg","payload":{"type":"task_complete","turn_id":"a"}}),
    ];
    f.write("one.jsonl", &values);
    f.write("duplicate.jsonl", &values);
    let mut scanner = f.scanner(Provider::Codex);
    let last_24h = scanner.scan_at(UsagePeriod::Last24h, now);
    assert_eq!(last_24h.rows.len(), 1);
    assert_eq!(last_24h.rows[0].input_tokens, Some(60));
    assert_eq!(last_24h.rows[0].output_tokens, Some(20));
    assert_eq!(last_24h.rows[0].task_time_ms, Some(60_000));
    assert_eq!(last_24h.rows[0].requests, 1);
    assert_eq!(last_24h.daily.len(), 1);
    assert_eq!(last_24h.daily[0].date, "2026-01-07");
    assert_eq!(last_24h.daily[0].input_tokens, Some(60));
    assert_eq!(last_24h.hourly.len(), 1);
    assert_eq!(last_24h.hourly[0].hour, 1);
    assert_eq!(
        last_24h.hourly[0].start_ms,
        Some(local_ms(2026, 1, 7, 1, 0))
    );
    let all = scanner.scan();
    assert_eq!(all.rows[0].requests, 2);
    assert_eq!(all.rows[0].input_tokens, Some(160));
    assert_eq!(all.daily.len(), 1);
    assert_eq!(all.rows[0].task_time_ms, Some(120_000));
}

#[test]
fn t3_code_claude_accounts_are_found_in_its_settings() {
    let f = Fixture::new();
    let settings = f.0.join("settings.json");
    let home = f.0.join("home");
    let work = f.0.join("work");
    assert!(t3_claude_roots(&settings, &home).is_empty());

    let instances = json!({"providerInstances": {
        "claudeAgent": {"driver": "claudeAgent"},
        "work": {
            "driver": "claudeAgent",
            "environment": [{"name": "TOKEN", "value": "secret"}],
            "config": {"homePath": work}
        },
        "personal": {"driver": "claudeAgent", "config": {"homePath": "~/.claude-personal"}},
        "blank": {"driver": "claudeAgent", "config": {"homePath": " "}},
        "relative": {"driver": "claudeAgent", "config": {"homePath": "claude"}},
        "codex": {"driver": "codex", "config": {"homePath": f.0.join("codex")}},
        "odd": 5
    }});
    fs::write(&settings, instances.to_string()).unwrap();
    assert_eq!(
        t3_claude_roots(&settings, &home),
        [
            home.join(".claude-personal").join("projects"),
            work.join("projects")
        ]
    );

    fs::write(&settings, "{broken").unwrap();
    assert!(t3_claude_roots(&settings, &home).is_empty());
}

#[test]
fn long_tasks_fill_every_half_hour_and_day_they_covered() {
    let f = Fixture::new();
    let started = local_ms(2026, 1, 7, 22, 40);
    let finished = local_ms(2026, 1, 8, 1, 10);
    let now = local_ms(2026, 1, 8, 2, 5);
    f.write(
        "one.jsonl",
        &[
            meta(),
            context("gpt-6.1-sol", "high"),
            json!({"timestamp":started,"type":"event_msg","payload":{"type":"task_started","turn_id":"a"}}),
            at_ms(total("", 100, 20), local_ms(2026, 1, 7, 22, 45)),
            context("made-up-model", "high"),
            at_ms(total("", 160, 40), local_ms(2026, 1, 7, 22, 50)),
            json!({"timestamp":finished,"type":"event_msg","payload":{"type":"task_complete","turn_id":"a"}}),
        ],
    );
    let mut scanner = f.scanner(Provider::Codex);
    let day = scanner.scan_at(UsagePeriod::Last24h, now);

    // The window starts at 3 AM the day before, so 22:30 is half hour 39.
    let slots = &day.half_hours_by_provider["codex"];
    assert_eq!(slots.len(), HALF_HOURS);
    let busy: Vec<_> = slots
        .iter()
        .enumerate()
        .filter(|(_, requests)| **requests > 0)
        .map(|(slot, requests)| (slot, *requests))
        .collect();
    assert_eq!(busy, [(39, 2), (40, 1), (41, 1), (42, 1), (43, 1), (44, 1)]);

    let minutes = |time: Option<u64>| time.unwrap_or_default() / 60_000;
    let days: Vec<_> = day
        .daily
        .iter()
        .map(|day| (day.date.as_str(), minutes(day.task_time_ms)))
        .collect();
    assert_eq!(days, [("2026-01-07", 80), ("2026-01-08", 70)]);
    let hours: Vec<_> = day
        .hourly
        .iter()
        .map(|hour| (hour.hour, minutes(hour.task_time_ms)))
        .filter(|(_, minutes)| *minutes > 0)
        .collect();
    assert_eq!(hours, [(22, 20), (23, 60), (0, 60), (1, 10)]);

    // Each model keeps its own share, and a model without a price says so.
    let models = &day.sessions[0].model_usage;
    let tokens = |name: &str| models.iter().find(|model| model.model == name).unwrap();
    assert_eq!(tokens("gpt-6.1-sol").tokens, 120);
    assert!(tokens("gpt-6.1-sol").estimated_cost_usd.is_some());
    assert_eq!(tokens("made-up-model").tokens, 80);
    assert_eq!(tokens("made-up-model").estimated_cost_usd, None);

    let week = scanner.scan_at(UsagePeriod::Week, now);
    assert!(week.half_hours_by_provider.is_empty());
}

#[test]
fn models_and_days_share_observations_and_cost_without_double_counting_subsets() {
    let f = Fixture::new();
    f.write(
        "one.jsonl",
        &[
            meta(),
            context("gpt-6.1-sol", "high"),
            at_ms(total("", 100, 20), local_ms(2026, 1, 1, 12, 0)),
            context("gpt-6.1-terra", "low"),
            at_ms(total("", 160, 40), local_ms(2026, 1, 2, 12, 0)),
        ],
    );
    let snapshot = f.scanner(Provider::Codex).scan();
    assert_eq!(snapshot.rows.len(), 2);
    assert_eq!(snapshot.rows.iter().map(|r| r.requests).sum::<u64>(), 2);
    assert_eq!(snapshot.daily.iter().map(|d| d.requests).sum::<u64>(), 2);
    assert_eq!(snapshot.daily[0].input_tokens, Some(100));
    assert_eq!(snapshot.daily[1].input_tokens, Some(60));
    let cost: f64 = snapshot
        .rows
        .iter()
        .map(|r| r.estimated_cost_usd.unwrap())
        .sum();
    assert!((cost - 0.0004365).abs() < 1e-12);
    assert!(
        (snapshot
            .daily
            .iter()
            .map(|d| d.estimated_cost_usd.unwrap())
            .sum::<f64>()
            - cost)
            .abs()
            < 1e-12
    );
    assert_eq!(snapshot.pricing_checked_at, "2026-11-19");
}

#[test]
fn official_prices_missing_writes_old_models_exact_overrides_and_unknown_ids() {
    let f = Fixture::new();
    let mut event = total("2026-01-01T00:00:01Z", 100, 20);
    event["payload"]["info"]["total_token_usage"]
        .as_object_mut()
        .unwrap()
        .remove("cache_write_input_tokens");
    f.write(
        "one.jsonl",
        &[meta(), context("gpt-6.1-sol", ""), event.clone()],
    );
    let mut scanner = f.scanner(Provider::Codex);
    let snapshot = scanner.scan();
    assert!((snapshot.rows[0].estimated_cost_usd.unwrap() - 0.000305).abs() < 1e-12);
    assert!(
        snapshot
            .warnings
            .iter()
            .any(|w| w.contains("unrecorded write premiums"))
    );
    fs::write(f.0.join("rates.toml"), "[[rates]]\nprovider='codex'\nmodel='gpt-6.1-sol'\ninput_per_million=1.0\ncached_input_per_million=0.0\noutput_per_million=0.0\n").unwrap();
    assert!((scanner.scan().rows[0].estimated_cost_usd.unwrap() - 0.00005).abs() < 1e-12);
    f.write(
        "one.jsonl",
        &[meta(), context("gpt-6.1-sol-unverified", ""), event.clone()],
    );
    assert_eq!(scanner.scan().rows[0].estimated_cost_usd, None);
    f.write(
        "one.jsonl",
        &[meta(), context("gpt-5.4", ""), event.clone()],
    );
    let old = scanner.scan();
    assert!((old.rows[0].estimated_cost_usd.unwrap() - 0.0004375).abs() < 1e-12);
    assert!(
        !old.warnings
            .iter()
            .any(|w| w.contains("Codex cache-write counts"))
    );
    f.write(
        "one.jsonl",
        &[meta(), context("gpt-6.3-astra", ""), event.clone()],
    );
    let astra = scanner.scan();
    assert!((astra.rows[0].estimated_cost_usd.unwrap() - 0.00122).abs() < 1e-12);
    f.write(
        "one.jsonl",
        &[meta(), context("codex/gpt-6.2-sol", ""), event.clone()],
    );
    let sol_62 = scanner.scan();
    assert!((sol_62.rows[0].estimated_cost_usd.unwrap() - 0.000305).abs() < 1e-12);
    f.write("one.jsonl", &[meta(), context("gpt-5.5", ""), event]);
    let gpt_55 = scanner.scan();
    assert!((gpt_55.rows[0].estimated_cost_usd.unwrap() - 0.000875).abs() < 1e-12);
    assert!(
        !gpt_55
            .warnings
            .iter()
            .any(|w| w.contains("Codex cache-write counts"))
    );
}

#[test]
fn writes_are_charged_once_and_claude_recorded_ttls_beat_default_but_not_custom_rates() {
    let f = Fixture::new();
    let mut event = total("2026-01-01T00:00:01Z", 100, 20);
    event["payload"]["info"]["total_token_usage"]["cache_write_input_tokens"] = json!(20);
    f.write("one.jsonl", &[meta(), context("gpt-6.1-sol", ""), event]);
    assert!(
        (f.scanner(Provider::Codex).scan().rows[0]
            .estimated_cost_usd
            .unwrap()
            - 0.000315)
            .abs()
            < 1e-12
    );
    let mut event = claude("one", 100);
    event["message"]["model"] = json!("claude-sonnet-4-6");
    event["message"]["usage"]["cache_creation"] =
        json!({"ephemeral_5m_input_tokens":20,"ephemeral_1h_input_tokens":30});
    f.write("one.jsonl", &[event.clone()]);
    let mut scanner = f.scanner(Provider::ClaudeCode);
    let snapshot = scanner.scan();
    assert!((snapshot.rows[0].estimated_cost_usd.unwrap() - 0.002115).abs() < 1e-12);
    assert_eq!(snapshot.rows[0].requests, 1);
    fs::write(f.0.join("rates.toml"), "[[rates]]\nprovider='claude-code'\nmodel='claude-sonnet-4-6'\ninput_per_million=3.0\ncached_input_per_million=0.3\noutput_per_million=15.0\ncache_write_per_million=4.0\n").unwrap();
    assert!((scanner.scan().rows[0].estimated_cost_usd.unwrap() - 0.00206).abs() < 1e-12);
    fs::remove_file(f.0.join("rates.toml")).unwrap();
    event["message"]["usage"]
        .as_object_mut()
        .unwrap()
        .remove("cache_creation");
    f.write("one.jsonl", &[event]);
    let default = scanner.scan();
    assert!((default.rows[0].estimated_cost_usd.unwrap() - 0.0020475).abs() < 1e-12);
    assert!(
        default
            .warnings
            .iter()
            .any(|w| w.contains("uses 5-minute writes"))
    );
}

#[test]
fn missing_timestamps_are_not_assigned_to_last_24h_or_daily_charts() {
    let f = Fixture::new();
    let mut event = total("", 100, 20);
    event.as_object_mut().unwrap().remove("timestamp");
    f.write("one.jsonl", &[meta(), context("gpt-6.1-sol", ""), event]);
    let mut scanner = f.scanner(Provider::Codex);
    let last_24h = scanner.scan_at(UsagePeriod::Last24h, local_ms(2026, 1, 8, 12, 0));
    assert!(last_24h.rows.is_empty());
    assert!(last_24h.daily.is_empty());
    let all = scanner.scan();
    assert_eq!(all.rows[0].requests, 1);
    assert!(all.daily.is_empty());
    assert!(
        all.warnings
            .iter()
            .any(|w| w.contains("without a reliable timestamp"))
    );
}

#[test]
fn codex_zst_archives_and_claude_api_request_effort_and_thinking_tokens_are_parsed() {
    let f = Fixture::new();
    let codex_lines = [
        meta(),
        context("gpt-6.1-terra", "medium"),
        total("2026-11-10T10:00:00Z", 200, 40),
    ]
    .iter()
    .map(|v| serde_json::to_string(v).unwrap() + "\n")
    .collect::<String>();
    let compressed = zstd::stream::encode_all(codex_lines.as_bytes(), 0).unwrap();
    f.write_bytes("rollout-2026-11-10-test.jsonl.zst", &compressed);
    let codex_snap = f.scanner(Provider::Codex).scan();
    assert_eq!(codex_snap.rows.len(), 1);
    assert_eq!(codex_snap.rows[0].provider, "codex");
    assert_eq!(codex_snap.rows[0].model, "gpt-6.1-terra");
    assert_eq!(codex_snap.rows[0].input_tokens, Some(200));
    assert_eq!(codex_snap.rows[0].output_tokens, Some(40));

    let f2 = Fixture::new();
    f2.write(
        "claude.jsonl",
        &[
            json!({
                "type": "api-request",
                "sessionId": "claude-eff",
                "timestamp": "2026-11-02T02:57:34Z",
                "params": {"model": "claude-opus-5-5", "output_config": {"effort": "high"}}
            }),
            json!({
                "type": "assistant",
                "sessionId": "claude-eff",
                "timestamp": "2026-11-02T02:57:36Z",
                "message": {
                    "id": "msg-1",
                    "model": "claude-opus-5-5",
                    "usage": {
                        "input_tokens": 100,
                        "cache_read_input_tokens": 200,
                        "cache_creation_input_tokens": 50,
                        "output_tokens": 80,
                        "output_tokens_details": {"thinking_tokens": 25}
                    }
                }
            }),
        ],
    );
    let claude_snap = f2.scanner(Provider::ClaudeCode).scan();
    assert_eq!(claude_snap.rows.len(), 1);
    assert_eq!(claude_snap.rows[0].effort, "high");
    assert_eq!(claude_snap.rows[0].input_tokens, Some(350));
    assert_eq!(claude_snap.rows[0].reasoning_tokens, Some(25));
}

#[test]
fn antigravity_transcripts_normalize_cache_carry_model_and_dedup_steps() {
    let f = Fixture::new();
    f.write(
        "conv-1/.system_generated/logs/transcript.jsonl",
        &[
            json!({
                "step_index": 0,
                "type": "USER_INPUT",
                "content": "PRIVATE_USER_PROMPT",
                "created_at": "2026-11-19T10:00:00Z"
            }),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "model": "gemini-pro-orchestrator-neon",
                "content": "PRIVATE_MODEL_REPLY",
                "created_at": "2026-11-19T10:00:10Z",
                "input_tokens": 300,
                "cache_read_tokens": 700,
                "output_tokens": 50
            }),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "model": "gemini-pro-orchestrator-neon",
                "created_at": "2026-11-19T10:00:10Z",
                "input_tokens": 300,
                "cache_read_tokens": 700,
                "output_tokens": 50
            }),
            json!({
                "step_index": 2,
                "type": "CHECKPOINT",
                "created_at": "2026-11-19T10:01:00Z",
                "input_tokens": 100,
                "cache_read_tokens": 400,
                "output_tokens": 30
            }),
        ],
    );
    f.write(
        "conv-1/.system_generated/logs/browser_sandbox/transcript.jsonl",
        &[json!({
            "step_index": 0,
            "type": "PLANNER_RESPONSE",
            "model": "should-be-skipped",
            "created_at": "2026-11-19T10:02:00Z",
            "input_tokens": 9999,
            "cache_read_tokens": 0,
            "output_tokens": 999
        })],
    );
    let snap = f.scanner(Provider::Antigravity).scan();
    assert_eq!(snap.rows.len(), 1);
    let row = &snap.rows[0];
    assert_eq!(row.provider, "antigravity");
    assert_eq!(row.model, "gemini-pro-orchestrator-neon");
    assert_eq!(row.input_tokens, Some(1500));
    assert_eq!(row.cached_input_tokens, Some(1100));
    assert_eq!(row.output_tokens, Some(80));
    assert_eq!(row.requests, 2);
    assert_eq!(row.sessions, 1);
    let debug = format!("{snap:?}");
    assert!(!debug.contains("PRIVATE_USER_PROMPT"));
    assert!(!debug.contains("PRIVATE_MODEL_REPLY"));
    assert!(!debug.contains("conv-1"));
}

#[test]
fn deepseek_harness_zstd_frames_seed_filtering_turn_time_and_official_pricing() {
    let f = Fixture::new();
    let make_frame = |vals: &[Value]| {
        let text = vals
            .iter()
            .map(|v| serde_json::to_string(v).unwrap() + "\n")
            .collect::<String>();
        zstd::stream::encode_all(text.as_bytes(), 0).unwrap()
    };
    let frame1 = make_frame(&[
        json!({"type": "session", "version": 4, "id": "dsh-sess-1", "isSeeded": false}),
        json!({"type": "request/header", "time": 1_793_589_111_000i64, "data": {"header": {"config": {"model": "deepseek-flash", "reasoningEffort": "max"}}}}),
        json!({"type": "turn/start", "time": 1_793_589_111_000i64, "data": {"turn": 1}}),
        json!({"type": "assistant/message", "seq": 10, "time": 1_793_589_112_000i64, "data": {"message": {"id": "m-1", "source": {"model": "deepseek-flash"}}, "usage": {"inputTokens": 400_000, "cacheReadTokens": 600_000, "outputTokens": 100_000, "reasoningTokens": 20_000, "totalTokens": 1_100_000}}}),
    ]);
    let frame2 = make_frame(&[
        json!({"type": "session/end-seed", "time": 1_793_589_113_000i64}),
        json!({"type": "turn/end", "time": 1_793_589_116_000i64, "data": {"turn": 1}}),
    ]);
    let mut combined = frame1;
    combined.extend_from_slice(&frame2);
    f.write_bytes("s1/session.v4.jsonl.zstd", &combined);

    let seeded_frame = make_frame(&[
        json!({"type": "session", "version": 4, "id": "dsh-seeded", "isSeeded": true}),
        json!({"type": "assistant/message", "seq": 1, "time": 1_793_589_200_000i64, "data": {"message": {"id": "seed-m", "source": {"model": "deepseek-flash"}}, "usage": {"inputTokens": 9999, "outputTokens": 999}}}),
        json!({"type": "session/end-seed", "time": 1_793_589_201_000i64}),
        json!({"type": "assistant/message", "seq": 2, "time": 1_793_589_202_000i64, "data": {"message": {"id": "post-seed", "source": {"model": "deepseek-flash"}}, "usage": {"inputTokens": 100, "outputTokens": 50}}}),
    ]);
    f.write_bytes("s2/session.v4.jsonl.zstd", &seeded_frame);

    let snap = f.scanner(Provider::DeepSeekHarness).scan();
    assert_eq!(snap.rows.len(), 2);
    let maxed = snap.rows.iter().find(|r| r.effort == "max").unwrap();
    assert_eq!(maxed.provider, "deepseek-harness");
    assert_eq!(maxed.input_tokens, Some(1_000_000));
    assert_eq!(maxed.cached_input_tokens, Some(600_000));
    assert_eq!(maxed.output_tokens, Some(100_000));
    assert_eq!(maxed.reasoning_tokens, Some(20_000));
    assert_eq!(maxed.task_time_ms, Some(5_000));
    assert!((maxed.estimated_cost_usd.unwrap() - 0.2436).abs() < 1e-12);

    let post = snap.rows.iter().find(|r| r.effort.is_empty()).unwrap();
    assert_eq!(post.input_tokens, Some(100));
    assert_eq!(post.output_tokens, Some(50));
}

#[test]
fn deepseek_harness_tracks_model_selection_cwd_change_and_gateway_rates() {
    let f = Fixture::new();
    let repo_dir = f.0.join("PBAVN");
    fs::create_dir_all(&repo_dir).unwrap();
    let default_dir = f.0.join("default-workspace");
    fs::create_dir_all(&default_dir).unwrap();

    f.write(
        "s1/session.v4.jsonl",
        &[
            json!({"type": "session", "version": 4, "id": "dsh-gw-1", "cwd": default_dir, "isSeeded": false}),
            json!({"type": "model/selection", "time": 1_793_589_100_000i64, "data": {"provider": "magpie", "model": "workbuddy-ai/deepseek-v4.1-flash-sg"}}),
            json!({"type": "working-directory/change", "time": 1_793_589_105_000i64, "data": {"cwd": repo_dir}}),
            json!({"type": "turn/start", "time": 1_793_589_110_000i64, "data": {"turn": 1}}),
            json!({"type": "assistant/message", "seq": 10, "time": 1_793_589_112_000i64, "data": {
                "message": {"id": "m-1", "source": {"model": "workbuddy-ai/deepseek-v4.1-flash-sg"}},
                "usage": {"inputTokens": 400_000, "cacheReadTokens": 600_000, "outputTokens": 100_000, "totalTokens": 1_100_000}
            }}),
            json!({"type": "turn/end", "time": 1_793_589_115_000i64, "data": {"turn": 1}}),
        ],
    );

    let snap = f.scanner(Provider::DeepSeekHarness).scan();
    assert_eq!(snap.rows.len(), 1);
    let row = &snap.rows[0];
    assert_eq!(row.model, "workbuddy-ai/deepseek-v4.1-flash-sg");
    assert_eq!(row.task_time_ms, Some(5_000));
    assert!((row.estimated_cost_usd.unwrap() - 0.2436).abs() < 1e-12);
    assert_eq!(snap.sessions.len(), 1);
    assert_eq!(snap.sessions[0].project, "PBAVN");

    let mut warnings = BTreeSet::new();
    let (_, rates) = load_rates(&f.0.join("missing.toml"), &mut warnings);
    for (model, expected_in) in [
        ("DeepSeek-V4-Pro", 1.32),
        ("DeepSeek-V4-Flash", 0.30),
        ("deepseek-v4.1-flash", 0.30),
        ("workbuddy-ai/deepseek-v4.1-flash-sg", 0.30),
        ("GLM-5.3-Flash", 0.15),
        ("auto/gpt-6.1-sol", 2.0),
        ("codex/gpt-6.1-terra", 1.0),
        ("minimax/minimax-m3.1-flash:free", 0.15),
        ("workbuddy-ai/kimi-k3.1-pro", 2.0),
        ("kimi-k3-1-pro-fast", 4.0),
        ("deepseek-v4-1-flash-1214-fast", 0.5),
        ("glm-5-4", 1.4),
        ("GLM-5.4", 1.4),
        ("claude-opus-5-6", 4.0),
        ("claude-sonnet-5-6", 2.0),
        ("system.ai.claude-opus-5-6", 4.0),
        ("system.ai.claude-sonnet-5-6", 2.0),
    ] {
        let rate = rates
            .resolve("deepseek-harness", model)
            .unwrap_or_else(|| panic!("expected bundled rate for {model}"));
        assert_eq!(rate.input_per_million, expected_in, "model {model}");
    }
    for unknown in [
        "qoder/dfmodel",
        "workbuddy-ai/hy4flash-free",
        "unknown-v9",
        "system.ai.unknown-v9",
        "claude-opus-5-6-fast",
    ] {
        assert!(
            rates.resolve("deepseek-harness", unknown).is_none(),
            "unknown model {unknown} must stay unpriced"
        );
    }
}

#[test]
fn gemini_cli_json_and_jsonl_snapshots_normalize_thoughts_and_official_rates() {
    let f = Fixture::new();
    let json_doc = json!({
        "sessionId": "gem-json-1",
        "messages": [
            {
                "id": "g-1",
                "timestamp": "2026-03-26T20:49:36Z",
                "type": "gemini",
                "model": "gemini-3-flash-preview",
                "tokens": {"input": 1_000_000, "cached": 500_000, "output": 80_000, "thoughts": 20_000, "tool": 0, "total": 1_100_000}
            }
        ]
    });
    f.write_text(
        "proj1/chats/session-1.json",
        &serde_json::to_string(&json_doc).unwrap(),
    );
    f.write(
        "proj2/chats/session-2.jsonl",
        &[
            json!({"sessionId": "gem-jsonl-1", "projectHash": "abc"}),
            json!({"$set": {"messages": [
                {"id": "g-2", "timestamp": "2026-03-27T10:00:00Z", "type": "gemini", "model": "gemini-2.5-pro", "tokens": {"input": 1_000, "cached": 0, "output": 100, "thoughts": 50}}
            ]}}),
            json!({"$set": {"messages": [
                {"id": "g-2", "timestamp": "2026-03-27T10:00:00Z", "type": "gemini", "model": "gemini-2.5-pro", "tokens": {"input": 1_000, "cached": 200, "output": 150, "thoughts": 50}}
            ]}}),
        ],
    );
    let snap = f
        .scanner_store(Provider::GeminiCli, SessionStore::JsonLineSnapshot)
        .scan();
    assert_eq!(snap.rows.len(), 2);
    let flash = snap
        .rows
        .iter()
        .find(|r| r.model == "gemini-3-flash-preview")
        .unwrap();
    assert_eq!(flash.input_tokens, Some(1_000_000));
    assert_eq!(flash.cached_input_tokens, Some(500_000));
    assert_eq!(flash.output_tokens, Some(100_000));
    assert_eq!(flash.reasoning_tokens, Some(20_000));
    assert!((flash.estimated_cost_usd.unwrap() - 0.575).abs() < 1e-12);

    let pro = snap
        .rows
        .iter()
        .find(|r| r.model == "gemini-2.5-pro")
        .unwrap();
    assert_eq!(pro.requests, 1);
    assert_eq!(pro.cached_input_tokens, Some(200));
    assert_eq!(pro.output_tokens, Some(200));
}

#[test]
fn qwen_warns_only_when_the_selected_stream_drops_records() {
    let f = Fixture::new();
    let parse = |values: &[Value]| {
        f.write("qwen.jsonl", values);
        parsers::parse_qwen_file::<2>(&f.0.join("qwen.jsonl")).unwrap()
    };
    let fallback =
        json!({"type":"assistant","sessionId":"s","usageMetadata":{"promptTokenCount":1}});
    let telemetry = json!({"type":"system","subtype":"ui_telemetry","sessionId":"s",
        "systemPayload":{"uiEvent":{"event.name":"qwen-code.api_response","input_token_count":2}}});
    let mut values = vec![fallback.clone(), fallback.clone()];
    let full = parse(&values);
    assert_eq!(full.records.len(), 2);
    assert!(full.warnings.is_empty());
    values.push(fallback);
    let capped = parse(&values);
    assert_eq!(capped.records.len(), 2);
    assert_eq!(capped.warnings.len(), 1);
    assert!(
        capped
            .warnings
            .contains("qwen-code metadata records capped at 2 per file; coverage is incomplete.")
    );

    values.push(telemetry.clone());
    let preferred = parse(&values);
    assert!(preferred.warnings.is_empty());
    assert_eq!(preferred.records.len(), 1);
    assert_eq!(preferred.records[0].sequence, 4);
    values.extend([telemetry.clone(), telemetry]);
    assert_eq!(parse(&values).warnings, capped.warnings);
}

#[test]
fn copilot_caps_turns_and_combined_usage_in_task_first_order() {
    let f = Fixture::new();
    let parse = |values: &[Value]| {
        f.write("events.jsonl", values);
        parsers::parse_copilot_file::<2>(&f.0.join("events.jsonl")).unwrap()
    };
    let start = json!({"type":"assistant.turn_start","data":{"turnId":"t","model":"first"}});
    let end = json!({"type":"assistant.turn_end","data":{"turnId":"t","model":"ignored"}});
    let mut values = vec![
        start.clone(),
        json!({"type":"assistant.turn_end","ephemeral":true}),
        end,
    ];
    let full = parse(&values);
    assert!(full.warnings.is_empty());
    assert_eq!(full.records.len(), 2);
    assert_eq!(full.records[1].context.model, "first");
    assert_eq!(full.records[1].sequence, 3);

    values.push(start);
    let overflow = parse(&values);
    assert_eq!(overflow.records.len(), 2);
    assert_eq!(overflow.warnings.len(), 1);
    assert!(
        overflow
            .warnings
            .contains("copilot-cli metadata records capped at 2 per file; coverage is incomplete.")
    );
    values.pop();
    values.insert(
        0,
        json!({"type":"assistant.usage","data":{"inputTokens":1}}),
    );
    let combined = parse(&values);
    assert_eq!(combined.warnings, overflow.warnings);
    assert_eq!(combined.records.len(), 2);
    assert_eq!(combined.records[0].sequence, 2);
    assert_eq!(combined.records[1].sequence, 4);
}

#[test]
fn copilot_prefers_assistant_usage_over_the_last_nonempty_checkpoint() {
    let f = Fixture::new();
    let parse = |values: &[Value]| {
        f.write("events.jsonl", values);
        parsers::parse_copilot_file::<1>(&f.0.join("events.jsonl")).unwrap()
    };
    let mut values = vec![
        json!({"type":"session.usage_checkpoint","data":{"inputTokens":1}}),
        json!({"type":"session.shutdown","data":{"modelMetrics":{"a":{"inputTokens":1},"b":{"inputTokens":2}}}}),
        json!({"type":"session.shutdown","data":{"modelMetrics":{}}}),
    ];
    let fallback = parse(&values);
    assert_eq!(fallback.warnings.len(), 1);
    assert_eq!(fallback.records[0].sequence, 2);
    assert!(
        matches!(&fallback.records[0].kind, types::RecordKind::MessageUsage { id, .. } if id == "shutdown:0")
    );
    values.push(json!({"type":"assistant.usage","data":{"inputTokens":3}}));
    values.push(json!({"type":"assistant.usage","data":{}}));
    let preferred = parse(&values);
    assert!(preferred.warnings.is_empty());
    assert_eq!(preferred.records.len(), 1);
    assert_eq!(preferred.records[0].sequence, 4);
}

#[test]
fn zcode_projects_fall_back_to_workspace_path_when_cwd_is_null() {
    let f = Fixture::new();
    let db = f.0.join("db.sqlite");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("CREATE TABLE sessions (id TEXT, cwd TEXT, workspace_path TEXT);")
        .unwrap();
    let project = f.0.join("Workspace");
    fs::create_dir_all(project.join(".git")).unwrap();
    conn.execute(
        "INSERT INTO sessions VALUES ('s', NULL, ?1)",
        [project.to_str().unwrap()],
    )
    .unwrap();
    drop(conn);
    let parsed = parse_source(&db, &f.0, "zcode", SessionStore::Sqlite).unwrap();
    assert_eq!(parsed.session_projects["s"], "Workspace");
}

#[test]
fn qwen_code_prefers_ui_telemetry_and_falls_back_to_assistant_usage() {
    let f = Fixture::new();
    f.write(
        "proj1/chats/both.jsonl",
        &[
            json!({
                "sessionId": "qwen-1",
                "uuid": "u-1",
                "timestamp": "2026-03-26T15:19:27Z",
                "type": "system",
                "subtype": "ui_telemetry",
                "systemPayload": {"uiEvent": {
                    "event.name": "qwen-code.api_response",
                    "event.timestamp": "2026-03-26T15:19:27Z",
                    "response_id": "resp-1",
                    "model": "coder-model",
                    "input_token_count": 500,
                    "cached_content_token_count": 200,
                    "output_token_count": 60,
                    "thoughts_token_count": 10
                }}
            }),
            json!({
                "sessionId": "qwen-1",
                "uuid": "u-2",
                "timestamp": "2026-03-26T15:19:27Z",
                "type": "assistant",
                "model": "coder-model",
                "usageMetadata": {
                    "promptTokenCount": 500,
                    "cachedContentTokenCount": 200,
                    "candidatesTokenCount": 60,
                    "thoughtsTokenCount": 10
                }
            }),
        ],
    );
    f.write(
        "proj2/chats/fallback.jsonl",
        &[json!({
            "sessionId": "qwen-2",
            "uuid": "u-3",
            "timestamp": "2026-03-26T16:00:00Z",
            "type": "assistant",
            "model": "coder-model",
            "usageMetadata": {
                "promptTokenCount": 300,
                "cachedContentTokenCount": 100,
                "candidatesTokenCount": 40,
                "thoughtsTokenCount": 5
            }
        })],
    );
    let snap = f.scanner(Provider::QwenCode).scan();
    assert_eq!(snap.rows.len(), 1);
    let row = &snap.rows[0];
    assert_eq!(row.provider, "qwen-code");
    assert_eq!(row.input_tokens, Some(800));
    assert_eq!(row.cached_input_tokens, Some(300));
    assert_eq!(row.output_tokens, Some(115));
    assert_eq!(row.reasoning_tokens, Some(15));
    assert_eq!(row.requests, 2);
    assert_eq!(row.sessions, 2);
}

#[test]
fn opencode_and_kilo_sqlite_deduplicate_v1_v2_skip_aborted_and_invalidate_wal() {
    let f = Fixture::new();
    let db_path = f.0.join("opencode.db");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, time_created INTEGER, data TEXT);
         CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);",
    )
    .unwrap();
    let v2_data = json!({
        "time": {"created": 1_793_044_661_000i64, "completed": 1_793_044_663_000i64},
        "model": {"id": "claude-sonnet-4-5", "providerID": "anthropic", "variant": "medium"},
        "tokens": {"input": 100, "output": 40, "reasoning": 10, "cache": {"read": 200, "write": 50}}
    });
    let v1_dup = json!({
        "role": "assistant",
        "time": {"created": 1_793_044_661_000i64},
        "modelID": "claude-sonnet-4-5",
        "variant": "medium",
        "tokens": {"input": 100, "output": 40, "reasoning": 10, "cache": {"read": 200, "write": 50}}
    });
    let v1_aborted = json!({
        "role": "assistant",
        "time": {"created": 1_793_044_670_000i64},
        "modelID": "claude-sonnet-4-5",
        "tokens": {"input": 0, "output": 0, "reasoning": 0, "cache": {"read": 0, "write": 0}}
    });
    conn.execute(
        "INSERT INTO session_message (id, session_id, type, time_created, data) VALUES (?1, ?2, 'assistant', ?3, ?4)",
        rusqlite::params!["m-1", "ses-1", 1_793_044_661_000i64, v2_data.to_string()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO message (id, session_id, time_created, data) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params!["m-1", "ses-1", 1_793_044_661_000i64, v1_dup.to_string()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO message (id, session_id, time_created, data) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![
            "m-zero",
            "ses-1",
            1_793_044_670_000i64,
            v1_aborted.to_string()
        ],
    )
    .unwrap();

    let mut scanner = f.scanner_store(Provider::OpenCode, SessionStore::Sqlite);
    let snap1 = scanner.scan();
    assert_eq!(snap1.rows.len(), 1);
    assert_eq!(snap1.rows[0].provider, "opencode");
    assert_eq!(snap1.rows[0].effort, "medium");
    assert_eq!(snap1.rows[0].input_tokens, Some(350));
    assert_eq!(snap1.rows[0].cached_input_tokens, Some(200));
    assert_eq!(snap1.rows[0].cache_write_tokens, Some(50));
    assert_eq!(snap1.rows[0].output_tokens, Some(50));
    assert_eq!(snap1.rows[0].reasoning_tokens, Some(10));
    assert_eq!(snap1.rows[0].requests, 1);
    assert!(snap1.rows[0].estimated_cost_usd.is_some());

    // Write a new message without checkpointing WAL; cache must notice -wal changes while writer is open.
    let main_meta_before = fs::metadata(&db_path).unwrap();
    let v2_more = json!({
        "time": {"created": 1_793_044_700_000i64},
        "model": {"id": "claude-sonnet-4-5", "variant": "medium"},
        "tokens": {"input": 50, "output": 20, "reasoning": 0, "cache": {"read": 100, "write": 0}}
    });
    conn.execute(
        "INSERT INTO session_message (id, session_id, type, time_created, data) VALUES (?1, ?2, 'assistant', ?3, ?4)",
        rusqlite::params!["m-2", "ses-1", 1_793_044_700_000i64, v2_more.to_string()],
    )
    .unwrap();
    let main_meta_after = fs::metadata(&db_path).unwrap();
    assert_eq!(main_meta_before.len(), main_meta_after.len());
    let snap2 = scanner.scan();
    assert_eq!(snap2.rows[0].requests, 2);
    assert_eq!(snap2.rows[0].input_tokens, Some(500));
    drop(conn);

    fs::copy(&db_path, f.0.join("kilo.db")).unwrap();
    let kilo_snap = f
        .scanner_store(Provider::KiloCode, SessionStore::Sqlite)
        .scan();
    assert_eq!(kilo_snap.rows.len(), 1);
    assert_eq!(kilo_snap.rows[0].provider, "kilo-code");
}

#[test]
fn factory_droid_copilot_junie_cline_roo_zed_crush_and_aider_parse_correctly() {
    let f_droid = Fixture::new();
    f_droid.write_text(
        "proj/sess-1.settings.json",
        &json!({
            "model": "custom:sub2api-opus-5-5",
            "reasoningEffort": "high",
            "assistantActiveTimeMs": 99_999,
            "tokenUsage": {"inputTokens": 100, "outputTokens": 40, "cacheCreationTokens": 20, "cacheReadTokens": 80, "thinkingTokens": 10},
            "inclusiveTokenUsage": {"inputTokens": 999_999, "outputTokens": 999_999, "cacheCreationTokens": 0, "cacheReadTokens": 0}
        })
        .to_string(),
    );
    f_droid.write(
        "proj/sess-1.jsonl",
        &[json!({"type": "message", "timestamp": "2026-10-31T06:00:00Z"})],
    );
    f_droid.write_text(
        "proj/sess-1.settings.json.bak",
        &json!({"tokenUsage": {"inputTokens": 5000, "outputTokens": 5000, "cacheCreationTokens": 0, "cacheReadTokens": 0}}).to_string(),
    );
    let droid_snap = f_droid.scanner(Provider::FactoryDroid).scan();
    assert_eq!(droid_snap.rows.len(), 1);
    assert_eq!(droid_snap.rows[0].input_tokens, Some(200));
    assert_eq!(droid_snap.rows[0].output_tokens, Some(40));
    assert_eq!(droid_snap.rows[0].task_time_ms, None);

    let f_cop = Fixture::new();
    f_cop.write(
        "sess-abc/events.jsonl",
        &[
            json!({"id": "e1", "type": "session.start", "timestamp": "2026-11-01T10:00:00Z", "data": {"sessionId": "cop-1", "selectedModel": "gpt-5.4"}}),
            json!({"id": "e2", "type": "assistant.turn_start", "timestamp": "2026-11-01T10:00:01Z", "data": {"turnId": "t1"}}),
            json!({"id": "e3", "type": "assistant.usage", "timestamp": "2026-11-01T10:00:05Z", "data": {"inputTokens": 1000, "outputTokens": 100, "cacheReadTokens": 400, "cacheWriteTokens": 0}}),
            json!({"id": "e4", "type": "assistant.turn_end", "timestamp": "2026-11-01T10:00:06Z", "data": {"turnId": "t1"}}),
        ],
    );
    let cop_snap = f_cop.scanner(Provider::CopilotCli).scan();
    assert_eq!(cop_snap.rows.len(), 1);
    assert_eq!(cop_snap.rows[0].input_tokens, Some(1000));
    assert_eq!(cop_snap.rows[0].task_time_ms, Some(5000));
    assert!(cop_snap.rows[0].estimated_cost_usd.is_some());

    let f_junie = Fixture::new();
    f_junie.write(
        "j1/events.jsonl",
        &[
            json!({"kind": "SessionA2uxEvent", "taskId": "task-1", "timestampMs": 1_788_257_705_100i64, "event": {"state": "IN_PROGRESS", "agentEvent": {"kind": "LlmResponseMetadataEvent", "modelUsage": [{"model": "claude-sonnet-4-5", "inputTokens": 1200, "outputTokens": 80}]}}}),
            json!({"kind": "SessionA2uxEvent", "taskId": "task-1", "timestampMs": 1_788_257_709_200i64, "event": {"state": "COMPLETED", "agentEvent": {"kind": "LlmResponseMetadataEvent", "modelUsage": [{"model": "claude-sonnet-4-5", "inputTokens": 1200, "outputTokens": 80}]}}}),
        ],
    );
    let junie_snap = f_junie.scanner(Provider::JetBrains).scan();
    assert_eq!(junie_snap.rows.len(), 1);
    assert_eq!(junie_snap.rows[0].input_tokens, Some(1200));
    assert_eq!(junie_snap.rows[0].requests, 1);

    let f_cline = Fixture::new();
    f_cline.write_text(
        "tasks/t1/history_item.json",
        &json!({"modelId": "claude-sonnet-4-6"}).to_string(),
    );
    f_cline.write_text(
        "tasks/t1/ui_messages.json",
        &json!([
            {"ts": 1_755_906_774_129i64, "type": "say", "say": "api_req_started", "text": json!({"request": "SECRET_PROMPT_TEXT", "tokensIn": 100, "tokensOut": 50, "cacheWrites": 20, "cacheReads": 80}).to_string()}
        ]).to_string(),
    );
    let cline_snap = f_cline
        .scanner_store(Provider::Cline, SessionStore::JsonFiles)
        .scan();
    assert_eq!(cline_snap.rows.len(), 1);
    assert_eq!(cline_snap.rows[0].model, "claude-sonnet-4-6");
    assert_eq!(cline_snap.rows[0].input_tokens, Some(200));
    assert!(!format!("{cline_snap:?}").contains("SECRET_PROMPT_TEXT"));

    let f_zed = Fixture::new();
    let zed_db = f_zed.0.join("threads.db");
    let zconn = rusqlite::Connection::open(&zed_db).unwrap();
    zconn
        .execute_batch(
            "CREATE TABLE threads (id TEXT PRIMARY KEY, summary TEXT, updated_at TEXT, created_at TEXT, data_type TEXT, data BLOB);",
        )
        .unwrap();
    let zed_blob = json!({
        "version": "0.3.0",
        "model": {"provider": "anthropic", "model": "claude-sonnet-4-5"},
        "request_token_usage": {
            "msg-1": {"input_tokens": 50, "output_tokens": 25, "cache_read_input_tokens": 100, "cache_creation_input_tokens": 10}
        }
    });
    let zed_zst = zstd::stream::encode_all(zed_blob.to_string().as_bytes(), 0).unwrap();
    zconn
        .execute(
            "INSERT INTO threads (id, summary, updated_at, created_at, data_type, data) VALUES ('th-1', 'SECRET', '2026-10-21T07:12:33Z', '2026-10-21T07:12:00Z', 'zstd', ?1)",
            rusqlite::params![zed_zst],
        )
        .unwrap();
    drop(zconn);
    let zed_snap = f_zed
        .scanner_store(Provider::Zed, SessionStore::Sqlite)
        .scan();
    assert_eq!(zed_snap.rows.len(), 1);
    assert_eq!(zed_snap.rows[0].input_tokens, Some(160));
    assert_eq!(zed_snap.rows[0].output_tokens, Some(25));

    let f_crush = Fixture::new();
    let crush_db = f_crush.0.join("crush.db");
    let cconn = rusqlite::Connection::open(&crush_db).unwrap();
    cconn
        .execute_batch(
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, created_at INTEGER, updated_at INTEGER, prompt_tokens INTEGER, completion_tokens INTEGER);
             CREATE TABLE messages (id TEXT PRIMARY KEY, session_id TEXT, role TEXT, model TEXT, created_at INTEGER);
             INSERT INTO sessions VALUES ('c1', 1789189700, 1789189720, 420, 80);
             INSERT INTO messages VALUES ('m1', 'c1', 'assistant', 'gpt-5.4', 1789189710);",
        )
        .unwrap();
    drop(cconn);
    let crush_snap = f_crush
        .scanner_store(Provider::Crush, SessionStore::Sqlite)
        .scan();
    assert_eq!(crush_snap.rows.len(), 1);
    assert_eq!(crush_snap.rows[0].input_tokens, Some(420));
    assert_eq!(crush_snap.rows[0].output_tokens, Some(80));

    let f_aider = Fixture::new();
    f_aider.write_text(
        "repo/.aider.chat.history.md",
        "# aider chat started at 2026-10-21 08:13:45\n\
         #### SECRET_USER_PROMPT\n\
         > Main model: gpt-5.4 with diff edit format\n\
         > Tokens: 5,244 sent, 604 received. Cost: $0.02 request, $0.02 session.\n\
         > Tokens: 5.2k sent, 1.1k received, 200 cache write, 4.0k cache read.\n",
    );
    let aider_snap = f_aider.scanner(Provider::Aider).scan();
    assert_eq!(aider_snap.rows.len(), 1);
    assert_eq!(aider_snap.rows[0].model, "gpt-5.4");
    assert_eq!(aider_snap.rows[0].input_tokens, Some(10_444));
    assert_eq!(aider_snap.rows[0].output_tokens, Some(1_704));
    assert_eq!(aider_snap.rows[0].requests, 2);
    assert!(!format!("{aider_snap:?}").contains("SECRET_USER_PROMPT"));
}

#[test]
fn cross_harness_official_pricing_custom_overrides_daily_by_provider_and_missing_dirs() {
    let f = Fixture::new();
    let db_path = f.0.join("opencode.db");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, time_created INTEGER, data TEXT);",
    )
    .unwrap();
    let oc_data = json!({
        "time": {"created": local_ms(2026, 11, 10, 12, 0)},
        "model": {"id": "claude-sonnet-4-5"},
        "tokens": {"input": 100, "output": 50, "reasoning": 0, "cache": {"read": 200, "write": 100}}
    });
    conn.execute(
        "INSERT INTO session_message VALUES ('oc-1', 's1', 'assistant', ?1, ?2)",
        rusqlite::params![local_ms(2026, 11, 10, 12, 0), oc_data.to_string()],
    )
    .unwrap();
    drop(conn);

    f.write_text(
        "chats/gem.json",
        &json!({
            "sessionId": "g-1",
            "messages": [{
                "id": "gm-1",
                "timestamp": "2026-11-11T12:00:00Z",
                "type": "gemini",
                "model": "custom-gemini-id",
                "tokens": {"input": 1_000_000, "cached": 0, "output": 1_000_000, "thoughts": 0}
            }]
        })
        .to_string(),
    );
    fs::write(
        f.0.join("rates.toml"),
        "[[rates]]\nprovider='gemini-cli'\nmodel='custom-gemini-id'\ninput_per_million=2.0\ncached_input_per_million=0.2\noutput_per_million=8.0\n",
    )
    .unwrap();

    let missing = f.0.join("does-not-exist");
    let mut scanner = UsageScanner::new(
        vec![
            SessionSource {
                provider: Provider::OpenCode,
                root: f.0.clone(),
                store: SessionStore::Sqlite,
            },
            SessionSource {
                provider: Provider::GeminiCli,
                root: f.0.clone(),
                store: SessionStore::JsonLineSnapshot,
            },
            SessionSource {
                provider: Provider::Goose,
                root: missing,
                store: SessionStore::Sqlite,
            },
        ],
        f.0.join("rates.toml"),
    );
    let snap = scanner.scan();
    assert_eq!(snap.rows.len(), 2);
    assert!(!snap.warnings.iter().any(|w| w.contains("is missing")));
    let oc_row = snap.rows.iter().find(|r| r.provider == "opencode").unwrap();
    assert!(oc_row.estimated_cost_usd.is_some());
    let gem_row = snap
        .rows
        .iter()
        .find(|r| r.provider == "gemini-cli")
        .unwrap();
    assert!((gem_row.estimated_cost_usd.unwrap() - 10.0).abs() < 1e-12);
    assert_eq!(snap.daily_by_provider["opencode"].len(), 1);
    assert_eq!(snap.daily_by_provider["gemini-cli"].len(), 1);
}

#[test]
fn claude_without_request_ids_deduplicates_messages_only_within_a_session() {
    let f = Fixture::new();
    let first = claude("shared-message", 20);
    let revision = claude("shared-message", 30);
    let mut another_session = revision.clone();
    another_session["sessionId"] = json!("another-session");
    f.write("one.jsonl", &[first, revision]);
    f.write("two.jsonl", &[another_session]);

    let snapshot = f.scanner(Provider::ClaudeCode).scan();
    assert_eq!(snapshot.rows[0].input_tokens, Some(700));
    assert_eq!(snapshot.rows[0].output_tokens, Some(60));
    assert_eq!(snapshot.rows[0].requests, 2);
    assert_eq!(snapshot.rows[0].sessions, 2);
}

#[test]
fn copied_claude_response_uses_its_original_session_and_day_before_period_filtering() {
    let f = Fixture::new();
    let mut original = at_ms(claude("shared-message", 1), local_ms(2026, 1, 1, 12, 0));
    original["requestId"] = json!("shared-request");
    let mut copied = original.clone();
    copied["sessionId"] = json!("resumed-session");
    copied["timestamp"] = json!(local_ms(2026, 1, 2, 12, 0));
    copied["message"]["usage"]["output_tokens"] = json!(30);
    let original_session_only = at_ms(claude("other-message", 10), local_ms(2026, 1, 1, 13, 0));
    f.write("original.jsonl", &[original, original_session_only]);
    f.write("resumed.jsonl", &[copied]);

    let mut scanner = f.scanner(Provider::ClaudeCode);
    let all = scanner.scan();
    assert_eq!(all.rows[0].input_tokens, Some(700));
    assert_eq!(all.rows[0].output_tokens, Some(40));
    assert_eq!(all.rows[0].requests, 2);
    assert_eq!(all.rows[0].sessions, 1);
    assert_eq!(all.daily.len(), 1);
    assert_eq!(all.daily[0].date, "2026-01-01");
    assert_eq!(all.daily[0].output_tokens, Some(40));
    let last_24h = scanner.scan_at(UsagePeriod::Last24h, local_ms(2026, 1, 2, 13, 0));
    assert!(last_24h.rows.is_empty());
    assert!(last_24h.daily.is_empty());
}

#[test]
fn claude_distinct_request_ids_with_same_message_id_and_invalid_revisions() {
    let f = Fixture::new();
    let mut req_a = claude("message-a", 30);
    req_a["requestId"] = json!("request-a");
    let mut req_a_invalid = req_a.clone();
    req_a_invalid["timestamp"] = json!("2026-01-02T00:00:00Z");
    req_a_invalid["message"]["usage"]["reasoning_output_tokens"] = json!(31);
    let mut req_b = claude("message-a", 15);
    req_b["requestId"] = json!("request-b");
    f.write("one.jsonl", &[req_a, req_a_invalid, req_b]);

    let snapshot = f.scanner(Provider::ClaudeCode).scan();
    assert_eq!(snapshot.rows[0].output_tokens, Some(45));
    assert_eq!(snapshot.rows[0].requests, 2);
}

#[test]
fn zstd_skippable_frame_resumes_decoding() {
    let f = Fixture::new();
    let mut bytes = Vec::new();
    // Valid Zstandard skippable frame (magic 0x184D2A50 + 4-byte payload).
    bytes.extend_from_slice(&[0x50, 0x2a, 0x4d, 0x18]);
    bytes.extend_from_slice(&4u32.to_le_bytes());
    bytes.extend_from_slice(b"meta");
    let payload = format!(
        "{}\n{}\n{}\n",
        meta(),
        context("gpt-5.4", "medium"),
        total("2026-10-30T10:00:00Z", 1000, 100)
    );
    let data_frame = zstd::stream::encode_all(payload.as_bytes(), 0).unwrap();
    bytes.extend_from_slice(&data_frame);
    let path = f.0.join("skippable.jsonl.zst");
    fs::write(&path, bytes).unwrap();

    let snap = f.scanner(Provider::Codex).scan();
    assert_eq!(snap.rows.len(), 1);
    assert_eq!(snap.rows[0].input_tokens, Some(1000));
    assert!(!snap.warnings.iter().any(|w| w.contains("compressed frame")));
}

#[test]
fn opencode_zero_v2_falls_back_to_usable_v1_and_qwen4_max_cache_write_prices() {
    let f = Fixture::new();
    let db_path = f.0.join("opencode.db");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, time_created INTEGER, data TEXT);
         CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);",
    )
    .unwrap();
    let zero_v2 = json!({
        "time": {"created": 1_793_044_661_000i64},
        "model": {"id": "qwen4-max"},
        "tokens": {"input": 0, "output": 0, "reasoning": 0, "cache": {"read": 0, "write": 0}}
    });
    let usable_v1 = json!({
        "role": "assistant",
        "time": {"created": 1_793_044_661_000i64},
        "modelID": "qwen4-max",
        "tokens": {"input": 100, "output": 50, "reasoning": 0, "cache": {"read": 200, "write": 100}}
    });
    conn.execute(
        "INSERT INTO session_message VALUES ('m-1', 's-1', 'assistant', 1793044661000, ?1)",
        rusqlite::params![zero_v2.to_string()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO message VALUES ('m-1', 's-1', 1793044661000, ?1)",
        rusqlite::params![usable_v1.to_string()],
    )
    .unwrap();
    drop(conn);

    let snap = f
        .scanner_store(Provider::OpenCode, SessionStore::Sqlite)
        .scan();
    assert_eq!(snap.rows.len(), 1);
    assert_eq!(snap.rows[0].input_tokens, Some(400));
    assert_eq!(snap.rows[0].cache_write_tokens, Some(100));
    assert!(snap.rows[0].estimated_cost_usd.is_some());
}

#[test]
fn crush_mixed_models_and_zed_undated_and_aider_cache_hit_and_overlong_lines() {
    let f_crush = Fixture::new();
    let crush_db = f_crush.0.join("crush.db");
    let cconn = rusqlite::Connection::open(&crush_db).unwrap();
    cconn
        .execute_batch(
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, created_at INTEGER, updated_at INTEGER, prompt_tokens INTEGER, completion_tokens INTEGER);
             CREATE TABLE messages (id TEXT PRIMARY KEY, session_id TEXT, role TEXT, model TEXT, created_at INTEGER);
             INSERT INTO sessions VALUES ('c1', 1789189700, 1789189720, 420, 80);
             INSERT INTO messages VALUES ('m1', 'c1', 'assistant', 'gpt-5.4', 1789189710);
             INSERT INTO messages VALUES ('m2', 'c1', 'assistant', 'claude-sonnet-4-5', 1789189715);",
        )
        .unwrap();
    drop(cconn);
    let crush_snap = f_crush
        .scanner_store(Provider::Crush, SessionStore::Sqlite)
        .scan();
    assert_eq!(crush_snap.rows.len(), 1);
    assert_eq!(crush_snap.rows[0].model, "");

    let f_zed = Fixture::new();
    let zed_db = f_zed.0.join("threads.db");
    let zconn = rusqlite::Connection::open(&zed_db).unwrap();
    zconn
        .execute_batch(
            "CREATE TABLE threads (id TEXT PRIMARY KEY, updated_at TEXT, created_at TEXT, data_type TEXT, data BLOB);",
        )
        .unwrap();
    let zed_blob = json!({
        "model": {"model": "claude-sonnet-4-5"},
        "request_token_usage": {
            "msg-1": {"input_tokens": 50, "output_tokens": 25, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}
        }
    });
    zconn
        .execute(
            "INSERT INTO threads VALUES ('th-1', '2026-10-21T07:12:33Z', '2026-10-20T07:12:00Z', 'json', ?1)",
            rusqlite::params![zed_blob.to_string()],
        )
        .unwrap();
    drop(zconn);
    let zed_snap = f_zed
        .scanner_store(Provider::Zed, SessionStore::Sqlite)
        .scan();
    assert_eq!(zed_snap.rows.len(), 1);
    assert!(zed_snap.daily.is_empty());

    let f_aider = Fixture::new();
    let malformed = format!("> Tokens: {}\n", "foo,".repeat(200));
    f_aider.write_text(
        "repo/.aider.chat.history.md",
        &format!(
            "# aider chat started at 2026-10-21 08:13:45\n\
             > Main model: gpt-5.4\n\
             > Tokens: 100 sent, 20 cache hit, 5 received.\n\
             {malformed}"
        ),
    );
    let aider_snap = f_aider.scanner(Provider::Aider).scan();
    assert_eq!(aider_snap.rows.len(), 1);
    assert_eq!(aider_snap.rows[0].input_tokens, Some(100));
    assert_eq!(aider_snap.rows[0].cached_input_tokens, Some(20));
    assert_eq!(aider_snap.rows[0].output_tokens, Some(5));
    assert!(aider_snap.daily.is_empty());
}

fn assert_snapshot_eq(actual: &UsageSnapshot, expected: &UsageSnapshot) {
    assert_eq!(actual.pricing_checked_at, expected.pricing_checked_at);
    assert_eq!(actual.scanned_files, expected.scanned_files);
    assert_eq!(actual.warnings, expected.warnings);
    assert_eq!(actual.refreshed_at_ms, expected.refreshed_at_ms);
    assert_eq!(actual.rows.len(), expected.rows.len());
    for (a, e) in actual.rows.iter().zip(&expected.rows) {
        assert_eq!(a.provider, e.provider);
        assert_eq!(a.model, e.model);
        assert_eq!(a.effort, e.effort);
        assert_eq!(a.input_tokens, e.input_tokens);
        assert_eq!(a.cached_input_tokens, e.cached_input_tokens);
        assert_eq!(a.cache_write_tokens, e.cache_write_tokens);
        assert_eq!(a.output_tokens, e.output_tokens);
        assert_eq!(a.reasoning_tokens, e.reasoning_tokens);
        assert_eq!(a.task_time_ms, e.task_time_ms);
        assert_eq!(a.estimated_cost_usd, e.estimated_cost_usd);
        assert_eq!(a.cache_savings_usd, e.cache_savings_usd);
        assert_eq!(a.sessions, e.sessions);
        assert_eq!(a.requests, e.requests);
        assert_eq!(a.last_seen_ms, e.last_seen_ms);
    }
    let assert_days = |a_days: &[UsageDay], e_days: &[UsageDay]| {
        assert_eq!(a_days.len(), e_days.len());
        for (a, e) in a_days.iter().zip(e_days) {
            assert_eq!(a.date, e.date);
            assert_eq!(a.input_tokens, e.input_tokens);
            assert_eq!(a.output_tokens, e.output_tokens);
            assert_eq!(a.cached_input_tokens, e.cached_input_tokens);
            assert_eq!(a.estimated_cost_usd, e.estimated_cost_usd);
            assert_eq!(a.cost_partial, e.cost_partial);
            assert_eq!(a.requests, e.requests);
        }
    };
    assert_days(&actual.daily, &expected.daily);
    assert_eq!(
        actual.daily_by_provider.keys().collect::<Vec<_>>(),
        expected.daily_by_provider.keys().collect::<Vec<_>>()
    );
    for (provider, a_days) in &actual.daily_by_provider {
        assert_days(a_days, &expected.daily_by_provider[provider]);
    }
    let assert_hours = |a_hours: &[UsageHour], e_hours: &[UsageHour]| {
        assert_eq!(a_hours.len(), e_hours.len());
        for (a, e) in a_hours.iter().zip(e_hours) {
            assert_eq!(a.hour, e.hour);
            assert_eq!(a.start_ms, e.start_ms);
            assert_eq!(a.input_tokens, e.input_tokens);
            assert_eq!(a.output_tokens, e.output_tokens);
            assert_eq!(a.cached_input_tokens, e.cached_input_tokens);
            assert_eq!(a.estimated_cost_usd, e.estimated_cost_usd);
            assert_eq!(a.cost_partial, e.cost_partial);
            assert_eq!(a.requests, e.requests);
        }
    };
    assert_hours(&actual.hourly, &expected.hourly);
    assert_eq!(
        actual.hourly_by_provider.keys().collect::<Vec<_>>(),
        expected.hourly_by_provider.keys().collect::<Vec<_>>()
    );
    for (provider, a_hours) in &actual.hourly_by_provider {
        assert_hours(a_hours, &expected.hourly_by_provider[provider]);
    }
    assert_eq!(actual.weekday_hour, expected.weekday_hour);
    assert_eq!(
        actual.weekday_hour_by_provider,
        expected.weekday_hour_by_provider
    );
}

#[test]
fn scan_all_periods_matches_individual_period_scans() {
    let f = Fixture::new();
    let now_dt = Local
        .with_ymd_and_hms(2026, 2, 15, 14, 0, 0)
        .single()
        .unwrap();
    let now = now_dt.timestamp_millis();
    let day_ms = 86_400_000_i64;
    let ts = |days_ago: i64, hour: u32| {
        let dt = Local
            .with_ymd_and_hms(2026, 2, 15, hour, 0, 0)
            .single()
            .unwrap()
            .timestamp_millis()
            - days_ago * day_ms;
        chrono::DateTime::from_timestamp_millis(dt)
            .unwrap()
            .to_rfc3339()
    };
    f.write(
        "multi.jsonl",
        &[
            meta(),
            context("gpt-5.2", "high"),
            total(&ts(45, 10), 1_000, 100),
            total(&ts(15, 11), 2_500, 250),
            total(&ts(3, 12), 4_000, 400),
            total(&ts(0, 9), 5_500, 550),
        ],
    );

    let mut single = f.scanner(Provider::Codex);
    let expected_last_24h = single.scan_at(UsagePeriod::Last24h, now);
    let expected_week = single.scan_at(UsagePeriod::Week, now);
    let expected_month = single.scan_at(UsagePeriod::Month, now);
    let expected_all = single.scan_at(UsagePeriod::All, now);

    let mut multi = f.scanner(Provider::Codex);
    let bundle = multi.scan_all_periods_at(now, None).unwrap();

    assert_snapshot_eq(bundle.for_period(UsagePeriod::Last24h), &expected_last_24h);
    assert_snapshot_eq(bundle.for_period(UsagePeriod::Week), &expected_week);
    assert_snapshot_eq(bundle.for_period(UsagePeriod::Month), &expected_month);
    assert_snapshot_eq(bundle.for_period(UsagePeriod::All), &expected_all);
    assert_eq!(bundle.refreshed_at_ms(), now);
}

#[test]
fn scan_all_periods_cancellable_stops_when_cancelled() {
    let f = Fixture::new();
    f.write(
        "one.jsonl",
        &[
            meta(),
            context("gpt-5.2", "medium"),
            total("2026-01-01T00:00:01Z", 100, 20),
        ],
    );
    let mut scanner = f.scanner(Provider::Codex);
    let cancel = AtomicBool::new(true);
    assert!(scanner.scan_all_periods_cancellable(&cancel).is_none());
    cancel.store(false, Ordering::Relaxed);
    let bundle = scanner.scan_all_periods_cancellable(&cancel).unwrap();
    assert_eq!(bundle.all.rows.len(), 1);
}

#[test]
fn usage_scope_key_is_deterministic_opaque_and_sensitive_to_roots_and_rates() {
    let sources_a = vec![SessionSource {
        provider: Provider::Codex,
        root: PathBuf::from(r"C:\Users\Alice\.codex\sessions"),
        store: SessionStore::LogFiles,
    }];
    let sources_a_alt = vec![SessionSource {
        provider: Provider::Codex,
        root: PathBuf::from("c:/users/alice/.codex/sessions"),
        store: SessionStore::LogFiles,
    }];
    let sources_b = vec![SessionSource {
        provider: Provider::Codex,
        root: PathBuf::from(r"C:\Users\Bob\.codex\sessions"),
        store: SessionStore::LogFiles,
    }];
    let rates_a = PathBuf::from(r"C:\Users\Alice\AppData\Roaming\Discodex\usage-rates.toml");
    let rates_b = PathBuf::from(r"C:\Users\Bob\AppData\Roaming\Discodex\usage-rates.toml");

    let k1 = usage_scope_key(&sources_a, &rates_a);
    let k1_alt = usage_scope_key(&sources_a_alt, &rates_a);
    let k2 = usage_scope_key(&sources_b, &rates_a);
    let k3 = usage_scope_key(&sources_a, &rates_b);

    assert_eq!(k1.len(), 32);
    assert!(k1.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(k1, k1_alt);
    assert_ne!(k1, k2);
    assert_ne!(k1, k3);
    assert!(!k1.to_ascii_lowercase().contains("alice"));
}

#[test]
fn usage_scope_key_resolves_relative_roots_against_base_dir() {
    let rel_sources = vec![SessionSource {
        provider: Provider::Codex,
        root: PathBuf::from(r".\codex\sessions"),
        store: SessionStore::LogFiles,
    }];
    let abs_sources_alpha = vec![SessionSource {
        provider: Provider::Codex,
        root: PathBuf::from(r"C:\Work\Alpha\codex\sessions"),
        store: SessionStore::LogFiles,
    }];
    let base_alpha = Path::new(r"C:\Work\Alpha");
    let base_beta = Path::new(r"C:\Work\Beta");
    let rel_rates = Path::new(r".\cfg\..\usage-rates.toml");
    let abs_rates_alpha = Path::new(r"C:\Work\Alpha\usage-rates.toml");

    let k_rel_alpha = usage_scope_key_with_base(&rel_sources, rel_rates, Some(base_alpha));
    let k_abs_alpha =
        usage_scope_key_with_base(&abs_sources_alpha, abs_rates_alpha, Some(base_alpha));
    let k_rel_beta = usage_scope_key_with_base(&rel_sources, rel_rates, Some(base_beta));

    assert_eq!(k_rel_alpha, k_abs_alpha);
    assert_ne!(k_rel_alpha, k_rel_beta);
}

#[test]
fn extra_usage_watch_roots_includes_codex_archive_and_excludes_aider() {
    let sources = vec![
        SessionSource {
            provider: Provider::Codex,
            root: PathBuf::from(r"C:\Work\CustomCodex\sessions"),
            store: SessionStore::LogFiles,
        },
        SessionSource {
            provider: Provider::Aider,
            root: PathBuf::from(r"C:\Work\Repo"),
            store: SessionStore::LogFiles,
        },
    ];
    let extras = extra_usage_watch_roots_with_base(&sources, None);
    assert_eq!(
        extras,
        vec![PathBuf::from(r"C:\Work\CustomCodex\archived_sessions")]
    );
}

#[test]
fn extra_usage_watch_roots_expands_default_antigravity_to_t3_code_provider_store() {
    let Some(home) = dirs::home_dir() else {
        return;
    };
    let sources = vec![SessionSource {
        provider: Provider::Antigravity,
        root: home.join(".gemini").join("antigravity").join("brain"),
        store: SessionStore::LogFiles,
    }];
    let extras = extra_usage_watch_roots_with_base(&sources, None);
    assert_eq!(
        extras,
        vec![
            home.join(".t3")
                .join("userdata")
                .join("providers")
                .join("antigravity")
        ]
    );
}

#[test]
fn usage_bundle_round_trips_through_json() {
    let f = Fixture::new();
    f.write(
        "one.jsonl",
        &[
            meta(),
            context("gpt-5.2", "low"),
            total("2026-01-01T00:00:01Z", 100, 20),
        ],
    );
    let mut scanner = f.scanner(Provider::Codex);
    let bundle = scanner.scan_all_periods();
    let encoded = serde_json::to_string(&bundle).unwrap();
    let decoded: UsageBundle = serde_json::from_str(&encoded).unwrap();
    assert_snapshot_eq(&decoded.last_24h, &bundle.last_24h);
    assert_snapshot_eq(&decoded.week, &bundle.week);
    assert_snapshot_eq(&decoded.month, &bundle.month);
    assert_snapshot_eq(&decoded.all, &bundle.all);
}

#[test]
fn effort_suffixed_models_resolve_to_base_rates_without_overriding_exact_ids() {
    let f = Fixture::new();
    let mut warnings = BTreeSet::new();
    let (_, rates) = load_rates(&f.0.join("missing.toml"), &mut warnings);

    let hydrogen_xhigh = rates
        .resolve("antigravity", "gemini-4-hydrogen-xhigh")
        .unwrap();
    assert_eq!(hydrogen_xhigh.model, "gemini-4-hydrogen");
    assert_eq!(hydrogen_xhigh.input_per_million, 1.5);
    assert_eq!(hydrogen_xhigh.cached_input_per_million, 0.075);
    assert_eq!(hydrogen_xhigh.output_per_million, 7.5);

    for model in ["gemini-helium-high", "gemini-helium-xhigh"] {
        let helium = rates.resolve("antigravity", model).unwrap();
        assert_eq!(helium.model, "gemini-helium");
        assert_eq!(helium.input_per_million, 1.5);
        assert_eq!(helium.cached_input_per_million, 0.075);
        assert_eq!(helium.output_per_million, 7.5);
    }

    let neon_med = rates
        .resolve("antigravity", "gemini-4-neon-medium")
        .unwrap();
    assert_eq!(neon_med.model, "gemini-4-neon");
    assert_eq!(neon_med.input_per_million, 3.0);
    assert_eq!(neon_med.cached_input_per_million, 0.15);
    assert_eq!(neon_med.output_per_million, 15.0);

    let neon_xhigh = rates.resolve("antigravity", "gemini-4-neon-xhigh").unwrap();
    assert_eq!(neon_xhigh.model, "gemini-4-neon");

    let argon_high = rates.resolve("antigravity", "gemini-4-argon-high").unwrap();
    assert_eq!(argon_high.model, "gemini-4-argon");
    assert_eq!(argon_high.input_per_million, 2.0);

    let opus_med = rates
        .resolve("antigravity", "claude-opus-5-5-medium")
        .unwrap();
    assert_eq!(opus_med.model, "claude-opus-5-5");
    assert_eq!(opus_med.input_per_million, 4.0);
    assert_eq!(opus_med.output_per_million, 20.0);

    let qwen_max = rates.resolve("qwen-code", "qwen4-max").unwrap();
    assert_eq!(qwen_max.model, "qwen4-max");
    assert!(
        rates
            .resolve("antigravity", "unknown-model-medium")
            .is_none()
    );

    fs::write(
        f.0.join("rates.toml"),
        "[[rates]]\nprovider='antigravity'\nmodel='gemini-4-neon-high'\ninput_per_million=9.0\ncached_input_per_million=1.0\noutput_per_million=29.0\n",
    )
    .unwrap();
    let (_, custom_rates) = load_rates(&f.0.join("rates.toml"), &mut warnings);
    assert_eq!(
        custom_rates
            .resolve("antigravity", "gemini-4-neon-high")
            .unwrap()
            .input_per_million,
        9.0
    );
    assert_eq!(
        custom_rates
            .resolve("antigravity", "gemini-4-neon-medium")
            .unwrap()
            .input_per_million,
        3.0
    );
}

#[test]
fn cache_savings_computes_priced_and_effort_suffixed_models_and_keeps_unpriced_none() {
    let f = Fixture::new();
    f.write(
        "priced.jsonl",
        &[
            meta(),
            context("gpt-5.4", "high"),
            total("2026-02-15T10:00:00Z", 2_000_000, 100_000),
        ],
    );
    f.write(
        "suffixed.jsonl",
        &[
            json!({"type":"session_meta","payload":{"id":"s-suffixed"}}),
            context("gemini-4-neon-medium", "medium"),
            total("2026-02-15T11:00:00Z", 2_000_000, 100_000),
        ],
    );
    f.write(
        "unpriced.jsonl",
        &[
            json!({"type":"session_meta","payload":{"id":"s-unpriced"}}),
            context("unknown-local-model", "low"),
            total("2026-02-15T12:00:00Z", 2_000_000, 100_000),
        ],
    );

    let mut scanner = f.scanner(Provider::Codex);
    let snap = scanner.scan();

    let priced = snap.rows.iter().find(|r| r.model == "gpt-5.4").unwrap();
    assert!((priced.cache_savings_usd.unwrap() - 2.25).abs() < 1e-6);

    let suffixed = snap
        .rows
        .iter()
        .find(|r| r.model == "gemini-4-neon-medium")
        .unwrap();
    assert!((suffixed.cache_savings_usd.unwrap() - 2.85).abs() < 1e-6);

    let unpriced = snap
        .rows
        .iter()
        .find(|r| r.model == "unknown-local-model")
        .unwrap();
    assert!(unpriced.estimated_cost_usd.is_none());
    assert!(unpriced.cache_savings_usd.is_none());
}

#[test]
fn hourly_and_weekday_hour_aggregate_across_local_buckets_and_providers() {
    let f = Fixture::new();
    let dt1 = Local
        .with_ymd_and_hms(2026, 2, 15, 9, 30, 0)
        .single()
        .unwrap();
    let dt2 = Local
        .with_ymd_and_hms(2026, 2, 16, 14, 15, 0)
        .single()
        .unwrap();
    f.write(
        "one.jsonl",
        &[
            meta(),
            context("gpt-5.4", "high"),
            total(&dt1.to_rfc3339(), 1_000, 200),
            total(&dt2.to_rfc3339(), 2_500, 700),
        ],
    );

    let mut scanner = f.scanner(Provider::Codex);
    let snap = scanner.scan();

    assert_eq!(snap.hourly.len(), 2);
    let h9 = snap.hourly.iter().find(|h| h.hour == 9).unwrap();
    assert_eq!(h9.input_tokens, Some(1_000));
    assert_eq!(h9.output_tokens, Some(200));
    assert_eq!(h9.requests, 1);

    let h14 = snap.hourly.iter().find(|h| h.hour == 14).unwrap();
    assert_eq!(h14.input_tokens, Some(1_500));
    assert_eq!(h14.output_tokens, Some(500));
    assert_eq!(h14.requests, 1);

    assert_eq!(snap.hourly_by_provider["codex"].len(), 2);

    let dow1 = dt1.weekday().num_days_from_sunday() as usize;
    let dow2 = dt2.weekday().num_days_from_sunday() as usize;
    assert_eq!(snap.weekday_hour[dow1][9], 1_200);
    assert_eq!(snap.weekday_hour[dow2][14], 2_000);
    assert_eq!(snap.weekday_hour_by_provider["codex"], snap.weekday_hour);
}

#[test]
fn zcode_sqlite_parses_tokens_cache_savings_task_time_and_official_glm_pricing() {
    let f = Fixture::new();
    let db_path = f.0.join("db.sqlite");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        r#"
        CREATE TABLE model_usage (
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            model_id TEXT NOT NULL,
            variant TEXT,
            status TEXT NOT NULL,
            started_at INTEGER NOT NULL,
            completed_at INTEGER,
            input_tokens INTEGER NOT NULL DEFAULT 0,
            output_tokens INTEGER NOT NULL DEFAULT 0,
            reasoning_tokens INTEGER NOT NULL DEFAULT 0,
            cache_creation_input_tokens INTEGER NOT NULL DEFAULT 0,
            cache_read_input_tokens INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE turn_usage (
            session_id TEXT NOT NULL,
            turn_id TEXT NOT NULL,
            status TEXT NOT NULL,
            started_at INTEGER NOT NULL,
            completed_at INTEGER,
            PRIMARY KEY (session_id, turn_id)
        );
        "#,
    )
    .unwrap();
    let ts = 1_795_920_000_000_i64;
    conn.execute(
        "INSERT INTO model_usage VALUES ('req-1', 's1', 'GLM-5.3-Flash', 'max', 'completed', ?1, ?2, 1000000, 100000, 0, 100000, 800000)",
        [ts, ts + 10_000],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO model_usage VALUES ('req-2', 's1', 'GLM-5.3-Flash', 'max', 'cancelled', ?1, ?2, 0, 0, 0, 0, 0)",
        [ts + 11_000, ts + 12_000],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO turn_usage VALUES ('s1', 'turn-1', 'completed', ?1, ?2)",
        [ts, ts + 15_000],
    )
    .unwrap();
    drop(conn);

    let snap = f
        .scanner_store(Provider::ZCode, SessionStore::Sqlite)
        .scan();
    assert_eq!(snap.rows.len(), 1);
    let row = &snap.rows[0];
    assert_eq!(row.provider, "zcode");
    assert_eq!(row.model, "glm-5.3-flash");
    assert_eq!(row.effort, "max");
    assert_eq!(row.requests, 1);
    assert_eq!(row.input_tokens, Some(1_000_000));
    assert_eq!(row.cached_input_tokens, Some(800_000));
    assert_eq!(row.cache_write_tokens, Some(100_000));
    assert_eq!(row.output_tokens, Some(100_000));
    assert_eq!(row.task_time_ms, Some(15_000));
    let cost = row.estimated_cost_usd.expect("official GLM-5.3-Flash rate");
    assert!((cost - 0.104).abs() < 1e-6, "unexpected cost {cost}");
    assert!(row.cache_savings_usd.is_some_and(|s| s > 0.09));
}

#[test]
fn mixed_priced_and_unpriced_calls_preserve_bucket_spend_with_partial_flag() {
    let f = Fixture::new();
    f.write(
        "mixed.jsonl",
        &[
            meta(),
            context("gpt-6.1-sol", "high"),
            at_ms(total("", 100, 20), local_ms(2026, 1, 1, 12, 10)),
            context("unknown-unpriced-model-xyz", "high"),
            at_ms(total("", 160, 40), local_ms(2026, 1, 1, 12, 20)),
            at_ms(total("", 220, 60), local_ms(2026, 1, 1, 13, 15)),
        ],
    );
    let snapshot = f.scanner(Provider::Codex).scan();
    let priced_row = snapshot
        .rows
        .iter()
        .find(|r| r.model == "gpt-6.1-sol")
        .expect("priced model row");
    let unpriced_row = snapshot
        .rows
        .iter()
        .find(|r| r.model == "unknown-unpriced-model-xyz")
        .expect("unpriced model row");
    let expected_cost = priced_row.estimated_cost_usd.expect("priced cost");
    assert_eq!(unpriced_row.estimated_cost_usd, None);

    assert_eq!(snapshot.daily.len(), 1);
    assert!(
        (snapshot.daily[0]
            .estimated_cost_usd
            .expect("partial day cost")
            - expected_cost)
            .abs()
            < 1e-12
    );
    assert!(snapshot.daily[0].cost_partial);

    let mixed_hour = snapshot
        .hourly
        .iter()
        .find(|h| h.hour == 12)
        .expect("mixed hour 12");
    assert!(
        (mixed_hour.estimated_cost_usd.expect("partial hour cost") - expected_cost).abs() < 1e-12
    );
    assert!(mixed_hour.cost_partial);

    let unpriced_only_hour = snapshot
        .hourly
        .iter()
        .find(|h| h.hour == 13)
        .expect("unpriced hour 13");
    assert_eq!(unpriced_only_hour.estimated_cost_usd, None);
    assert!(unpriced_only_hour.cost_partial);
}

#[test]
#[ignore = "depends on local session logs on this machine"]
fn live_usage_scan_detects_local_providers() {
    let temp_rates =
        std::env::temp_dir().join(format!("discodex-live-rates-{}.toml", std::process::id()));
    let mut scanner = UsageScanner::new(crate::provider::session_sources(), temp_rates);
    let snap = scanner.scan();
    let mut by_provider: BTreeMap<String, (usize, u64)> = BTreeMap::new();
    for row in &snap.rows {
        let entry = by_provider.entry(row.provider.clone()).or_default();
        entry.0 += 1;
        entry.1 = entry.1.saturating_add(
            row.input_tokens
                .unwrap_or_default()
                .saturating_add(row.output_tokens.unwrap_or_default()),
        );
    }
    println!(
        "scanned_files={} rows={}",
        snap.scanned_files,
        snap.rows.len()
    );
    for (provider, (rows, tokens)) in &by_provider {
        println!("provider={provider} rows={rows} total_tokens={tokens}");
    }
    println!("warnings={}", snap.warnings.len());
    for warning in &snap.warnings {
        println!("  warning: {warning}");
    }
    assert!(by_provider.len() >= 2);
}

#[test]
fn sqlite_store_hydrates_without_disk_reparse_and_never_stores_raw_paths() {
    let fixture = Fixture::new();
    let repo = fixture.0.join("secret-parent-folder").join("Discodex");
    fs::create_dir_all(repo.join(".git")).unwrap();
    let now = now_ms();
    fixture.write(
        "rollout-1.jsonl",
        &[
            json!({"timestamp": now - 2_000, "type": "session_meta", "payload": {"id": "sess-1", "cwd": repo.to_string_lossy()}}),
            json!({"timestamp": now - 1_500, "type": "turn_context", "payload": {"model": "gpt-5.4", "effort": "high"}}),
            json!({"timestamp": now - 1_000, "type": "event_msg", "payload": {"type": "token_count", "info": {"total_token_usage": {"input_tokens": 1000, "cached_input_tokens": 400, "output_tokens": 250, "reasoning_output_tokens": 50}}}}),
        ],
    );

    let mut first = fixture.scanner(Provider::Codex);
    let bundle1 = first.scan_all_periods();
    assert_eq!(first.last_disk_parses, 1);
    assert_eq!(bundle1.all.projects.len(), 1);
    assert_eq!(bundle1.all.projects[0].project, "Discodex");
    assert_eq!(bundle1.all.sessions.len(), 1);
    assert_eq!(bundle1.all.sessions[0].project, "Discodex");
    assert!(!bundle1.all.sessions[0].archived);

    let mut second = fixture.scanner(Provider::Codex);
    let bundle2 = second.scan_all_periods();
    assert_eq!(
        second.last_disk_parses, 0,
        "second cold start must hydrate from discodex.db"
    );
    assert_eq!(bundle2.all.rows.len(), bundle1.all.rows.len());
    assert_eq!(
        bundle2.all.rows[0].input_tokens,
        bundle1.all.rows[0].input_tokens
    );
    assert_eq!(
        bundle2.all.rows[0].output_tokens,
        bundle1.all.rows[0].output_tokens
    );
    assert_eq!(bundle2.all.projects[0].project, "Discodex");

    let db_bytes = fs::read(second.db_path()).expect("read discodex.db");
    let db_lossy = String::from_utf8_lossy(&db_bytes);
    assert!(
        !db_lossy.contains("secret-parent-folder"),
        "raw parent path leaked into discodex.db"
    );
    assert!(
        !db_lossy.contains("rollout-1.jsonl"),
        "raw filename leaked into discodex.db"
    );
}

#[test]
fn worktree_sessions_roll_up_to_single_git_repo_project() {
    let fixture = Fixture::new();
    let repo = fixture.0.join("Discodex");
    let wt_gitdir = repo.join(".git").join("worktrees").join("feat-wt");
    let wt_dir = fixture.0.join(".t3").join("worktrees").join("feat-wt");
    fs::create_dir_all(&wt_gitdir).unwrap();
    fs::create_dir_all(&wt_dir).unwrap();
    fs::write(wt_gitdir.join("commondir"), "../..\n").unwrap();
    fs::write(
        wt_dir.join(".git"),
        format!("gitdir: {}\n", wt_gitdir.display()),
    )
    .unwrap();

    let now = now_ms();
    fixture.write(
        "rollout-main.jsonl",
        &[
            json!({"timestamp": now - 4_000, "type": "session_meta", "payload": {"id": "s-main", "cwd": repo.to_string_lossy()}}),
            json!({"timestamp": now - 3_500, "type": "turn_context", "payload": {"model": "gpt-5.4"}}),
            json!({"timestamp": now - 3_000, "type": "event_msg", "payload": {"type": "token_count", "info": {"total_token_usage": {"input_tokens": 2000, "cached_input_tokens": 500, "output_tokens": 400}}}}),
        ],
    );
    fixture.write(
        "rollout-wt.jsonl",
        &[
            json!({"timestamp": now - 2_000, "type": "session_meta", "payload": {"id": "s-wt", "cwd": wt_dir.to_string_lossy()}}),
            json!({"timestamp": now - 1_500, "type": "turn_context", "payload": {"model": "gpt-5.4"}}),
            json!({"timestamp": now - 1_000, "type": "event_msg", "payload": {"type": "token_count", "info": {"total_token_usage": {"input_tokens": 3000, "cached_input_tokens": 1000, "output_tokens": 600}}}}),
        ],
    );

    let mut scanner = fixture.scanner(Provider::Codex);
    let snap = scanner.scan();
    assert_eq!(snap.projects.len(), 1);
    assert_eq!(snap.projects[0].project, "Discodex");
    assert_eq!(snap.projects[0].sessions, 2);
    assert_eq!(snap.projects[0].input_tokens, Some(5_000));
    assert_eq!(snap.projects[0].output_tokens, Some(1_000));
    assert_eq!(snap.sessions.len(), 2);
    assert!(snap.sessions.iter().all(|s| s.project == "Discodex"));
}

#[test]
fn save_snapshot_retains_deleted_logs_without_double_counting_live_and_purge_clears() {
    let fixture = Fixture::new();
    let repo = fixture.0.join("MyApp");
    fs::create_dir_all(&repo).unwrap();
    let now = now_ms();
    fixture.write(
        "rollout-a.jsonl",
        &[
            json!({"timestamp": now - 3_000, "type": "session_meta", "payload": {"id": "s-a", "cwd": repo.to_string_lossy()}}),
            json!({"timestamp": now - 2_500, "type": "turn_context", "payload": {"model": "gpt-5.4"}}),
            json!({"timestamp": now - 2_000, "type": "event_msg", "payload": {"type": "token_count", "info": {"total_token_usage": {"input_tokens": 1000, "cached_input_tokens": 200, "output_tokens": 300}}}}),
        ],
    );

    let mut scanner = fixture.scanner(Provider::Codex);
    let live = scanner.scan_all_periods();
    assert_eq!(live.all.rows[0].input_tokens, Some(1_000));
    assert_eq!(live.all.archive.saved_sessions, 0);

    let saved = scanner.save_snapshot().expect("save snapshot");
    assert_eq!(saved.all.rows[0].input_tokens, Some(1_000));
    assert_eq!(saved.all.sessions.len(), 1);
    assert!(!saved.all.sessions[0].archived);
    assert_eq!(saved.all.archive.saved_sessions, 1);
    assert_eq!(saved.all.archive.saved_only_sessions, 0);

    fs::remove_file(fixture.0.join("rollout-a.jsonl")).unwrap();
    let after_delete = scanner.scan_all_periods();
    assert_eq!(after_delete.all.rows.len(), 1);
    assert_eq!(after_delete.all.rows[0].input_tokens, Some(1_000));
    assert_eq!(after_delete.all.sessions.len(), 1);
    assert!(after_delete.all.sessions[0].archived);
    assert_eq!(after_delete.all.archive.saved_sessions, 1);
    assert_eq!(after_delete.all.archive.saved_only_sessions, 1);
    assert_eq!(after_delete.all.projects[0].project, "MyApp");

    let purged = scanner.purge_archive().expect("purge archive");
    assert!(purged.all.rows.is_empty());
    assert!(purged.all.sessions.is_empty());
    assert!(purged.all.projects.is_empty());
    assert_eq!(purged.all.archive.saved_sessions, 0);
}

#[test]
fn corrupt_sqlite_db_auto_recovers_cleanly() {
    let fixture = Fixture::new();
    let now = now_ms();
    fixture.write(
        "rollout-c.jsonl",
        &[
            json!({"timestamp": now - 2_000, "type": "session_meta", "payload": {"id": "s-c"}}),
            json!({"timestamp": now - 1_500, "type": "turn_context", "payload": {"model": "gpt-5.4"}}),
            json!({"timestamp": now - 1_000, "type": "event_msg", "payload": {"type": "token_count", "info": {"total_token_usage": {"input_tokens": 500, "cached_input_tokens": 100, "output_tokens": 100}}}}),
        ],
    );
    let db_path = fixture.0.join("discodex.db");
    fs::write(&db_path, b"not a valid sqlite database!!!").unwrap();

    let mut scanner = fixture.scanner(Provider::Codex);
    let snap = scanner.scan();
    assert_eq!(snap.rows.len(), 1);
    assert_eq!(snap.rows[0].input_tokens, Some(500));
    assert!(
        snap.warnings
            .iter()
            .any(|w| w.contains("rebuilt from source logs")),
        "expected recovery notice in warnings: {:?}",
        snap.warnings
    );
}

#[test]
fn antigravity_and_deepseek_extract_project_labels_from_real_schemas() {
    let fixture = Fixture::new();
    let repo_a = fixture.0.join("PBAVN");
    let repo_b = fixture.0.join("Discodex");
    fs::create_dir_all(repo_a.join(".git")).unwrap();
    fs::create_dir_all(repo_b.join(".git")).unwrap();

    let now = now_ms();
    let uri = format!("file:///{}", repo_a.to_string_lossy().replace('\\', "/"));
    fixture.write(
        "conv-ag/transcript.jsonl",
        &[
            json!({
                "type": "GENERIC",
                "content": format!("{{\"workspaceUris\": [\"{uri}\"]}}"),
                "created_at": now - 3_000
            }),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "model": "gemini-4-neon-high",
                "created_at": now - 2_000,
                "input_tokens": 1000,
                "cache_read_tokens": 500,
                "output_tokens": 200
            }),
        ],
    );
    let ag_snap = fixture.scanner(Provider::Antigravity).scan();
    assert_eq!(ag_snap.projects.len(), 1);
    assert_eq!(ag_snap.projects[0].project, "PBAVN");
    assert_eq!(ag_snap.sessions[0].project, "PBAVN");

    let ds_fixture = Fixture::new();
    ds_fixture.write(
        "sess-ds/session.v4.jsonl",
        &[
            json!({"type": "session", "version": 4, "id": "ds-1", "cwd": repo_b.to_string_lossy(), "time": now - 3_000}),
            json!({"type": "request/header", "time": now - 2_500, "data": {"header": {"config": {"model": "deepseek-flash"}}}}),
            json!({"type": "assistant/message", "seq": 1, "time": now - 2_000, "data": {"message": {"id": "m-1", "source": {"model": "deepseek-flash"}}, "usage": {"inputTokens": 400, "cacheReadTokens": 400, "outputTokens": 150}}}),
        ],
    );
    let ds_snap = ds_fixture.scanner(Provider::DeepSeekHarness).scan();
    assert_eq!(ds_snap.projects.len(), 1);
    assert_eq!(ds_snap.projects[0].project, "Discodex");
    assert_eq!(ds_snap.sessions[0].project, "Discodex");
}

#[test]
fn persisted_sqlite_blobs_contain_zero_raw_conversation_ids() {
    let fixture = Fixture::new();
    let now = now_ms();
    fixture.write(
        "rollout-privacy.jsonl",
        &[
            json!({"timestamp": now - 2_000, "type": "session_meta", "payload": {"id": "raw-secret-conv-id-999"}}),
            json!({"timestamp": now - 1_500, "type": "turn_context", "payload": {"model": "gpt-5.4"}}),
            json!({"timestamp": now - 1_000, "type": "event_msg", "payload": {"type": "token_count", "info": {"total_token_usage": {"input_tokens": 500, "cached_input_tokens": 100, "output_tokens": 100}}}}),
        ],
    );
    let mut scanner = fixture.scanner(Provider::Codex);
    scanner.save_snapshot().expect("save snapshot");

    let conn = rusqlite::Connection::open(scanner.db_path()).expect("open db");
    let mut stmt = conn
        .prepare("SELECT parsed_blob FROM source_files")
        .unwrap();
    let blobs: Vec<Vec<u8>> = stmt
        .query_map([], |row| row.get::<_, Vec<u8>>(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(blobs.len(), 1);
    let decoded = zstd::stream::decode_all(std::io::Cursor::new(&blobs[0])).unwrap();
    let text = String::from_utf8_lossy(&decoded);
    assert!(
        !text.contains("raw-secret-conv-id-999"),
        "raw conversation ID leaked into decompressed parsed_blob: {text}"
    );
}

#[test]
fn claude_resumed_session_deduplicates_against_archived_original_and_zcode_singular_session_table()
{
    let fixture = Fixture::new();
    let now = now_ms();
    fixture.write(
        "orig.jsonl",
        &[json!({
            "type": "assistant",
            "sessionId": "claude-orig",
            "requestId": "req-shared-1",
            "timestamp": now - 3_000,
            "message": {
                "id": "msg-shared-1",
                "model": "claude-sonnet-4-6",
                "usage": {"input_tokens": 100, "cache_read_input_tokens": 200, "cache_creation_input_tokens": 0, "output_tokens": 50}
            }
        })],
    );
    let mut scanner = fixture.scanner(Provider::ClaudeCode);
    scanner.save_snapshot().expect("save original claude");

    fs::remove_file(fixture.0.join("orig.jsonl")).unwrap();
    fixture.write(
        "resumed.jsonl",
        &[json!({
            "type": "assistant",
            "sessionId": "claude-resumed",
            "requestId": "req-shared-1",
            "timestamp": now - 1_000,
            "message": {
                "id": "msg-shared-1",
                "model": "claude-sonnet-4-6",
                "usage": {"input_tokens": 100, "cache_read_input_tokens": 200, "cache_creation_input_tokens": 0, "output_tokens": 50}
            }
        })],
    );
    let snap = scanner.scan();
    assert_eq!(snap.rows.len(), 1);
    assert_eq!(
        snap.rows[0].requests, 1,
        "shared Claude request must not double-count across archived original and live resumed log"
    );
    assert_eq!(snap.rows[0].input_tokens, Some(300));

    let zf = Fixture::new();
    let repo = zf.0.join("ZRepo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    let db_path = zf.0.join("db.sqlite");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(&format!(
        "CREATE TABLE session (id TEXT PRIMARY KEY, directory TEXT);
         INSERT INTO session VALUES ('z-1', '{}');
         CREATE TABLE model_usage (
             id TEXT, session_id TEXT, model_id TEXT, variant TEXT,
             started_at INTEGER, completed_at INTEGER,
             input_tokens INTEGER, output_tokens INTEGER, reasoning_tokens INTEGER,
             cache_creation_input_tokens INTEGER, cache_read_input_tokens INTEGER
         );
         INSERT INTO model_usage VALUES ('u-1', 'z-1', 'glm-5', '', {}, {}, 500, 100, 0, 0, 200);",
        repo.to_string_lossy().replace('\'', "''"),
        now - 2_000,
        now - 1_000
    ))
    .unwrap();
    drop(conn);
    let zsnap = zf
        .scanner_store(Provider::ZCode, SessionStore::Sqlite)
        .scan();
    assert_eq!(zsnap.projects.len(), 1);
    assert_eq!(zsnap.projects[0].project, "ZRepo");
}

#[test]
fn codex_forked_subagent_with_inherited_parent_session_meta_does_not_collide_with_parent() {
    let f = Fixture::new();
    let repo = f.0.join("MotionWM");
    fs::create_dir_all(repo.join(".git")).unwrap();
    let cwd = repo.to_string_lossy().into_owned();

    let parent_meta = json!({
        "timestamp": "2026-12-13T12:41:15.883Z",
        "type": "session_meta",
        "payload": {
            "id": "parent-session-1",
            "timestamp": "2026-12-13T12:41:15.665Z",
            "cwd": cwd,
            "source": "vscode"
        }
    });
    let mut parent_turn_1 = total("2026-12-13T12:41:23.000Z", 1_000_000, 1_000);
    parent_turn_1["payload"]["info"]["last_token_usage"] =
        parent_turn_1["payload"]["info"]["total_token_usage"].clone();
    let mut parent_turn_2 = total("2026-12-13T12:43:00.000Z", 1_050_000, 1_100);
    parent_turn_2["payload"]["info"]["last_token_usage"] = json!({
        "input_tokens": 50_000, "cached_input_tokens": 25_000,
        "cache_write_input_tokens": 0, "output_tokens": 100, "reasoning_output_tokens": 50
    });
    let mut parent_turn_3 = total("2026-12-13T12:45:00.000Z", 1_100_000, 1_200);
    parent_turn_3["payload"]["info"]["last_token_usage"] = json!({
        "input_tokens": 50_000, "cached_input_tokens": 25_000,
        "cache_write_input_tokens": 0, "output_tokens": 100, "reasoning_output_tokens": 50
    });
    f.write(
        "rollout-parent.jsonl",
        &[
            parent_meta.clone(),
            context("codex/gpt-6.3-astra", "high"),
            parent_turn_1,
            parent_turn_2,
            parent_turn_3,
        ],
    );

    // Forked Codex subagent rollouts include line 1 (child session_meta with forked_from_id)
    // followed immediately by line 2 (copied parent session_meta without forked_from_id).
    let child_meta = json!({
        "timestamp": "2026-12-13T12:42:30.229Z",
        "type": "session_meta",
        "payload": {
            "id": "subagent-session-1",
            "forked_from_id": "parent-session-1",
            "timestamp": "2026-12-13T12:42:30.228Z",
            "cwd": cwd,
            "source": {"subagent": {"thread_spawn": {"parent_thread_id": "parent-session-1"}}}
        }
    });
    let mut child_turn_1 = total("2026-12-13T12:42:35.000Z", 20_000, 200);
    child_turn_1["payload"]["info"]["last_token_usage"] =
        child_turn_1["payload"]["info"]["total_token_usage"].clone();
    let mut child_turn_2 = total("2026-12-13T12:44:00.000Z", 45_000, 350);
    child_turn_2["payload"]["info"]["last_token_usage"] = json!({
        "input_tokens": 25_000, "cached_input_tokens": 12_500,
        "cache_write_input_tokens": 0, "output_tokens": 150, "reasoning_output_tokens": 75
    });
    f.write(
        "rollout-subagent.jsonl",
        &[
            child_meta,
            parent_meta,
            context("codex/gpt-6.3-astra", "high"),
            child_turn_1,
            child_turn_2,
        ],
    );

    let snapshot = f.scanner(Provider::Codex).scan();
    assert_eq!(snapshot.rows.len(), 1);
    assert_eq!(snapshot.sessions.len(), 2);
    let row = &snapshot.rows[0];
    assert_eq!(row.sessions, 2);
    assert_eq!(row.input_tokens, Some(1_145_000));
    assert_eq!(row.output_tokens, Some(1_550));
    assert!(
        !snapshot
            .warnings
            .iter()
            .any(|w| w.contains("cumulative counters decreased")),
        "interleaved parent and forked subagent must not trigger cumulative counter regression: {:?}",
        snapshot.warnings
    );
}

#[test]
fn codex_forked_subagent_preserves_fork_boundary_and_falls_back_to_parent_cwd() {
    let f = Fixture::new();
    let repo = f.0.join("InheritedRepo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    let cwd = repo.to_string_lossy().into_owned();

    let child_meta_no_cwd = json!({
        "timestamp": "2026-12-13T12:42:30.229Z",
        "type": "session_meta",
        "payload": {
            "id": "subagent-session-2",
            "forked_from_id": "parent-session-2",
            "timestamp": "2026-12-13T12:42:30.228Z"
        }
    });
    let parent_meta_with_cwd = json!({
        "timestamp": "2026-12-13T12:42:30.229Z",
        "type": "session_meta",
        "payload": {
            "id": "parent-session-2",
            "timestamp": "2026-12-13T12:41:15.665Z",
            "cwd": cwd
        }
    });
    let inherited_pre_fork = total("2026-12-13T12:41:50.000Z", 500_000, 500);
    let post_fork = total("2026-12-13T12:42:40.000Z", 520_000, 540);
    f.write(
        "rollout-subagent.jsonl",
        &[
            child_meta_no_cwd,
            parent_meta_with_cwd,
            context("codex/gpt-6.3-astra", "high"),
            inherited_pre_fork,
            post_fork,
        ],
    );

    let snapshot = f.scanner(Provider::Codex).scan();
    assert_eq!(snapshot.rows.len(), 1);
    assert_eq!(snapshot.rows[0].input_tokens, Some(20_000));
    assert_eq!(snapshot.rows[0].output_tokens, Some(40));
    assert_eq!(snapshot.projects.len(), 1);
    assert_eq!(snapshot.projects[0].project, "InheritedRepo");
}

#[test]
fn store_v4_to_v5_clears_live_cache_and_preserves_archives() {
    let f = Fixture::new();
    let db_path = f.0.join("discodex.db");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE schema_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         INSERT INTO schema_meta (key, value) VALUES ('schema_version', '4');
         CREATE TABLE source_files (
             source_key TEXT PRIMARY KEY,
             scope_key TEXT NOT NULL,
             provider TEXT NOT NULL,
             bytes INTEGER NOT NULL,
             modified_ns INTEGER,
             extra_bytes INTEGER NOT NULL DEFAULT 0,
             extra_mod_ns INTEGER,
             parsed_blob BLOB NOT NULL,
             updated_at_ms INTEGER NOT NULL
         );
         INSERT INTO source_files VALUES ('src-1', 'scope', 'codex', 100, 1, 0, NULL, X'00', 1);
         CREATE TABLE archived_sessions (
             provider TEXT NOT NULL,
             session_id TEXT NOT NULL,
             project_label TEXT NOT NULL,
             records_blob BLOB NOT NULL,
             archived_at_ms INTEGER NOT NULL,
             PRIMARY KEY (provider, session_id)
         );
         INSERT INTO archived_sessions VALUES ('codex', 'arch-1', 'Proj', X'00', 1);
         CREATE TABLE session_summaries (
             origin TEXT NOT NULL CHECK (origin IN ('live', 'archived')),
             provider TEXT NOT NULL,
             session_id TEXT NOT NULL,
             project_label TEXT NOT NULL,
             primary_model TEXT NOT NULL,
             effort TEXT NOT NULL,
             started_at_ms INTEGER NOT NULL,
             last_seen_ms INTEGER NOT NULL,
             task_time_ms INTEGER,
             requests INTEGER NOT NULL,
             input_tokens INTEGER,
             cached_input_tokens INTEGER,
             cache_write_tokens INTEGER,
             output_tokens INTEGER,
             reasoning_tokens INTEGER,
             estimated_cost_usd REAL,
             cache_savings_usd REAL,
             cost_partial INTEGER NOT NULL DEFAULT 0,
             archived_at_ms INTEGER,
             PRIMARY KEY (origin, provider, session_id)
         );
         INSERT INTO session_summaries VALUES ('live', 'codex', 'live-1', 'Proj', 'm', '', 1, 2, NULL, 1, 999, 0, 0, 1, 0, NULL, NULL, 0, NULL);
         INSERT INTO session_summaries VALUES ('archived', 'codex', 'arch-1', 'Proj', 'm', '', 1, 2, NULL, 1, 100, 0, 0, 1, 0, NULL, NULL, 0, 1);",
    )
    .unwrap();
    drop(conn);

    let _store = UsageStore::open(&db_path).expect("v4 DB should migrate cleanly to v5");

    let verify = rusqlite::Connection::open(&db_path).unwrap();
    let version: String = verify
        .query_row(
            "SELECT value FROM schema_meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let source_count: i64 = verify
        .query_row("SELECT COUNT(*) FROM source_files", [], |r| r.get(0))
        .unwrap();
    let live_summaries: i64 = verify
        .query_row(
            "SELECT COUNT(*) FROM session_summaries WHERE origin = 'live'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let archived_summaries: i64 = verify
        .query_row(
            "SELECT COUNT(*) FROM session_summaries WHERE origin = 'archived'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let archived_blobs: i64 = verify
        .query_row("SELECT COUNT(*) FROM archived_sessions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, "5");
    assert_eq!(source_count, 0);
    assert_eq!(live_summaries, 0);
    assert_eq!(archived_summaries, 1);
    assert_eq!(archived_blobs, 1);
}

#[test]
fn ordered_candidates_prioritizes_newest_modified_across_providers_and_wal() {
    use std::time::Duration;

    let t1 = UNIX_EPOCH + Duration::from_secs(1_000);
    let t2 = UNIX_EPOCH + Duration::from_secs(2_000);
    let t3 = UNIX_EPOCH + Duration::from_secs(3_000);
    let t4 = UNIX_EPOCH + Duration::from_secs(4_000);

    let mut files = BTreeMap::new();
    let insert = |files: &mut BTreeMap<(String, PathBuf), DiscoveredSource>,
                  provider: &str,
                  path: &str,
                  store: SessionStore,
                  modified: Option<SystemTime>,
                  extra_modified: Option<SystemTime>| {
        files.insert(
            (provider.to_owned(), PathBuf::from(path)),
            DiscoveredSource {
                fingerprint: types::Fingerprint {
                    bytes: 128,
                    modified,
                    extra_bytes: 0,
                    extra_modified,
                },
                root: PathBuf::from("root"),
                store,
            },
        );
    };

    insert(
        &mut files,
        "antigravity",
        "a/old.jsonl",
        SessionStore::LogFiles,
        Some(t1),
        None,
    );
    insert(
        &mut files,
        "codex",
        "2026/04/old.jsonl",
        SessionStore::LogFiles,
        Some(t1),
        None,
    );
    insert(
        &mut files,
        "codex",
        "2026/12/today.jsonl",
        SessionStore::LogFiles,
        Some(t3),
        None,
    );
    insert(
        &mut files,
        "t3-code",
        "recent/transcript.jsonl",
        SessionStore::LogFiles,
        Some(t4),
        None,
    );
    insert(
        &mut files,
        "zcode",
        "db/zcode.sqlite",
        SessionStore::Sqlite,
        Some(t1),
        Some(t2),
    );
    insert(
        &mut files,
        "codex",
        "2026/01/no-mtime.jsonl",
        SessionStore::LogFiles,
        None,
        None,
    );

    let ordered: Vec<(String, PathBuf)> = ordered_candidates(files)
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert_eq!(
        ordered,
        vec![
            (
                "t3-code".to_owned(),
                PathBuf::from("recent/transcript.jsonl")
            ),
            ("codex".to_owned(), PathBuf::from("2026/12/today.jsonl")),
            ("zcode".to_owned(), PathBuf::from("db/zcode.sqlite")),
            ("antigravity".to_owned(), PathBuf::from("a/old.jsonl")),
            ("codex".to_owned(), PathBuf::from("2026/04/old.jsonl")),
            ("codex".to_owned(), PathBuf::from("2026/01/no-mtime.jsonl")),
        ]
    );
}

#[test]
fn streaming_file_size_limit_exceeds_buffered_limit_for_plain_jsonl_and_sqlite() {
    assert_eq!(
        max_file_bytes_for(
            "codex",
            Path::new("rollout-2026-12-13.jsonl"),
            SessionStore::LogFiles,
        ),
        MAX_STREAMING_FILE_BYTES
    );
    assert_eq!(
        max_file_bytes_for("zcode", Path::new("zcode.sqlite"), SessionStore::Sqlite,),
        MAX_STREAMING_FILE_BYTES
    );
    assert_eq!(
        max_file_bytes_for(
            "codex",
            Path::new("rollout-2026-12-13.jsonl.zstd"),
            SessionStore::LogFiles,
        ),
        MAX_FILE_BYTES
    );
    assert_eq!(
        max_file_bytes_for(
            "gemini-cli",
            Path::new("chats/session.json"),
            SessionStore::JsonLineSnapshot,
        ),
        MAX_FILE_BYTES
    );
    assert_eq!(
        max_file_bytes_for(
            "gemini-cli",
            Path::new("chats/session.jsonl"),
            SessionStore::JsonLineSnapshot,
        ),
        MAX_STREAMING_FILE_BYTES
    );
    const { assert!(MAX_STREAMING_FILE_BYTES > MAX_FILE_BYTES) };
    const { assert!(MAX_SCAN_BYTES >= 16 * 1024 * 1024 * 1024) };
}

#[test]
fn codex_prefilter_skips_response_items_and_preserves_usage_and_malformed_warnings() {
    let f = Fixture::new();
    let path = f.0.join("rollout-prefilter.jsonl");
    let mut file = fs::File::create(&path).unwrap();
    writeln!(
        file,
        r#"{{"timestamp":"2026-12-19T01:00:00Z","type":"session_meta","payload":{{"id":"sess-pre","timestamp":"2026-12-19T01:00:00Z"}}}}"#
    )
    .unwrap();
    writeln!(
        file,
        r#"{{"timestamp":"2026-12-19T01:00:01Z","type":"turn_context","payload":{{"model":"codex/gpt-6.3-astra","effort":"high"}}}}"#
    )
    .unwrap();
    writeln!(
        file,
        r#"{{"timestamp":"2026-12-19T01:00:02Z","type":"response_item","payload":{{"type":"function_call_output","output":"mentioning token_count in stdout"}}}}"#
    )
    .unwrap();
    writeln!(
        file,
        r#"{{"timestamp":"2026-12-19T01:00:03Z","type":"event_msg","payload":{{"type":"agent_message","message":"irrelevant chatter"}}}}"#
    )
    .unwrap();
    // Alphabetical key ordering (as produced by serde_json::json!) still matches
    writeln!(file, "{}", total("2026-12-19T01:00:04Z", 12_000, 345)).unwrap();
    writeln!(
        file,
        r#"{{"timestamp":"2026-12-19T01:00:05Z","type":"event_msg""#
    )
    .unwrap();

    let snapshot = f.scanner(Provider::Codex).scan();
    assert_eq!(snapshot.rows.len(), 1);
    assert_eq!(snapshot.rows[0].model, "codex/gpt-6.3-astra");
    assert_eq!(snapshot.rows[0].input_tokens, Some(12_000));
    assert_eq!(snapshot.rows[0].output_tokens, Some(345));
    assert!(
        snapshot.warnings.iter().any(|w| w.contains("malformed")),
        "expected malformed warning for truncated trailing line: {:?}",
        snapshot.warnings
    );
}

#[test]
fn antigravity_prefilter_preserves_project_and_planner_usage() {
    let f = Fixture::new();
    let repo = f.0.join("MyAgProject");
    fs::create_dir_all(repo.join(".git")).unwrap();
    let transcript =
        f.0.join("conv-pre")
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    let mut file = fs::File::create(&transcript).unwrap();
    writeln!(
        file,
        "{}",
        json!({
            "type": "USER_INPUT",
            "cwd": repo.to_string_lossy(),
            "created_at": "2026-12-19T01:00:00Z"
        })
    )
    .unwrap();
    writeln!(
        file,
        "{}",
        json!({
            "type": "GENERIC",
            "payload": "huge tool output skipped after project resolved",
            "created_at": "2026-12-19T01:00:01Z"
        })
    )
    .unwrap();
    writeln!(
        file,
        "{}",
        json!({
            "type": "PLANNER_RESPONSE",
            "step_index": 1,
            "model": "gemini-4-neon-high",
            "input_tokens": 500,
            "cache_read_tokens": 1_500,
            "output_tokens": 200,
            "created_at": "2026-12-19T01:00:02Z"
        })
    )
    .unwrap();

    let snapshot = f.scanner(Provider::Antigravity).scan();
    assert_eq!(snapshot.rows.len(), 1);
    assert_eq!(snapshot.rows[0].model, "gemini-4-neon-high");
    assert_eq!(snapshot.rows[0].input_tokens, Some(2_000));
    assert_eq!(snapshot.rows[0].cached_input_tokens, Some(1_500));
    assert_eq!(snapshot.rows[0].output_tokens, Some(200));
    assert_eq!(snapshot.projects.len(), 1);
    assert_eq!(snapshot.projects[0].project, "MyAgProject");
}
