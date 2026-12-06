mod aggregate;
mod discovery;
mod parsers;
mod pricing;
mod types;

#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::provider::SessionSource;

use self::{
    aggregate::{aggregate_period, collect_sorted_sessions, reconcile_claude},
    discovery::{collect_source, expand_sources, supported},
    parsers::parse_source,
    pricing::{RateIndex, load_rates},
    types::{CachedFile, MAX_FILE_BYTES, MAX_FILES, MAX_SCAN_BYTES, MAX_SCAN_RECORDS},
};

pub use self::{
    discovery::{extra_usage_watch_roots, usage_scope_key},
    pricing::ensure_rates_file,
    types::{
        HOUR_MS, ROLLING_HOURS, UsageBundle, UsageDay, UsageHour, UsagePeriod, UsageRow,
        UsageSnapshot, current_hour_start_ms,
    },
};

#[cfg(test)]
use self::{
    discovery::{extra_usage_watch_roots_with_base, usage_scope_key_with_base},
    types::MAX_LINE_BYTES,
};

pub struct UsageScanner {
    sources: Vec<SessionSource>,
    rates_path: PathBuf,
    cache: BTreeMap<(String, PathBuf), CachedFile>,
}

struct PreparedScan {
    base_warnings: BTreeSet<String>,
    scanned_files: usize,
    pricing_checked_at: String,
    rates: RateIndex,
}

impl UsageScanner {
    pub fn new(sources: Vec<SessionSource>, rates_path: PathBuf) -> Self {
        Self {
            sources: expand_sources(sources),
            rates_path,
            cache: BTreeMap::new(),
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn scan(&mut self) -> UsageSnapshot {
        self.scan_period(UsagePeriod::All)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn scan_period(&mut self, period: UsagePeriod) -> UsageSnapshot {
        self.scan_at(period, now_ms())
    }

    /// Scans all four usage periods (`Last24h`, `Week`, `Month`, `All`) in a single pass.
    pub fn scan_all_periods(&mut self) -> UsageBundle {
        self.scan_all_periods_at(now_ms(), None)
            .expect("uncancelled usage scan must produce a bundle")
    }

    /// Scans all four usage periods in a single pass, aborting early if `cancel` is set.
    pub fn scan_all_periods_cancellable(&mut self, cancel: &AtomicBool) -> Option<UsageBundle> {
        self.scan_all_periods_at(now_ms(), Some(cancel))
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn scan_at(&mut self, period: UsagePeriod, refreshed_at_ms: i64) -> UsageSnapshot {
        let prepared = self
            .prepare_scan(None)
            .expect("uncancelled usage scan must prepare");
        let claude_records = reconcile_claude(&self.cache);
        let sessions = collect_sorted_sessions(&self.cache, &claude_records);
        aggregate_period(
            &sessions,
            period,
            refreshed_at_ms,
            prepared.scanned_files,
            &prepared.pricing_checked_at,
            &prepared.rates,
            prepared.base_warnings,
        )
    }

    fn scan_all_periods_at(
        &mut self,
        refreshed_at_ms: i64,
        cancel: Option<&AtomicBool>,
    ) -> Option<UsageBundle> {
        let prepared = self.prepare_scan(cancel)?;
        if is_cancelled(cancel) {
            return None;
        }
        let claude_records = reconcile_claude(&self.cache);
        let sessions = collect_sorted_sessions(&self.cache, &claude_records);
        let periods = [
            UsagePeriod::Last24h,
            UsagePeriod::Week,
            UsagePeriod::Month,
            UsagePeriod::All,
        ];
        let mut snapshots = Vec::with_capacity(periods.len());
        for period in periods {
            if is_cancelled(cancel) {
                return None;
            }
            snapshots.push(aggregate_period(
                &sessions,
                period,
                refreshed_at_ms,
                prepared.scanned_files,
                &prepared.pricing_checked_at,
                &prepared.rates,
                prepared.base_warnings.clone(),
            ));
        }
        let mut iter = snapshots.into_iter();
        Some(UsageBundle {
            last_24h: iter.next().unwrap_or_default(),
            week: iter.next().unwrap_or_default(),
            month: iter.next().unwrap_or_default(),
            all: iter.next().unwrap_or_default(),
        })
    }

    fn prepare_scan(&mut self, cancel: Option<&AtomicBool>) -> Option<PreparedScan> {
        let mut base_warnings = BTreeSet::from([
            "Coverage includes local session logs and databases for supported coding harnesses only. Deleted logs, remote history, and focused-window-only apps are not included.".to_owned(),
            "Task time includes matched explicit task/turn starts and completions only; it is not active work time. Message-only stores do not measure task time.".to_owned(),
            "Costs are approximate standard API base-rate estimates, not subscription bills. Missing basic token categories and unknown model IDs remain unpriced. Long-context, speed/service-tier, time-of-day, region and unrecorded cache-write premiums are excluded.".to_owned(),
        ]);
        let mut files = BTreeMap::new();
        let mut entries = 0;
        for source in &self.sources {
            if is_cancelled(cancel) {
                return None;
            }
            let Some(provider) = supported(source.provider) else {
                continue;
            };
            collect_source(
                source,
                provider,
                &mut files,
                &mut entries,
                &mut base_warnings,
            );
        }
        if files.len() > MAX_FILES {
            base_warnings.insert(format!(
                "Coverage capped at {MAX_FILES} files in deterministic path order."
            ));
        }
        let mut used_bytes = 0u64;
        let mut retained = BTreeSet::new();
        let mut scanned_files = 0;
        let mut retained_records = 0usize;
        for (key, discovered) in files.into_iter().take(MAX_FILES) {
            if is_cancelled(cancel) {
                return None;
            }
            let fingerprint = discovered.fingerprint;
            if fingerprint.bytes > MAX_FILE_BYTES {
                base_warnings.insert(format!(
                    "Coverage excludes files larger than {} MiB.",
                    MAX_FILE_BYTES / 1024 / 1024
                ));
                continue;
            }
            used_bytes = used_bytes.saturating_add(fingerprint.bytes);
            if used_bytes > MAX_SCAN_BYTES {
                base_warnings.insert(
                    "Coverage capped at 2 GiB of source files in deterministic path order."
                        .to_owned(),
                );
                break;
            }
            if !self.cache.get(&key).is_some_and(|cached| {
                fingerprint.modified.is_some() && cached.fingerprint == fingerprint
            }) {
                match parse_source(&key.1, &discovered.root, &key.0, discovered.store) {
                    Ok(parsed) => {
                        self.cache.insert(
                            key.clone(),
                            CachedFile {
                                fingerprint,
                                parsed,
                            },
                        );
                    }
                    Err(_) => {
                        base_warnings.insert(format!(
                            "{} source files could not be read; coverage is incomplete.",
                            key.0
                        ));
                        continue;
                    }
                }
            }
            retained_records =
                retained_records.saturating_add(self.cache[&key].parsed.records.len());
            if retained_records > MAX_SCAN_RECORDS {
                base_warnings.insert(format!("Coverage capped at {MAX_SCAN_RECORDS} usage/task metadata records in deterministic file order."));
                break;
            }
            retained.insert(key);
            scanned_files += 1;
        }
        self.cache.retain(|key, _| retained.contains(key));
        for cached in self.cache.values() {
            base_warnings.extend(cached.parsed.warnings.iter().cloned());
        }
        let (pricing_checked_at, rates) = load_rates(&self.rates_path, &mut base_warnings);
        Some(PreparedScan {
            base_warnings,
            scanned_files,
            pricing_checked_at,
            rates,
        })
    }
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}
