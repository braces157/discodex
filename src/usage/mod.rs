mod aggregate;
mod discovery;
mod parsers;
mod pricing;
mod project;
mod store;
mod types;

#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::provider::SessionSource;

use self::{
    aggregate::{
        aggregate_period, collect_sorted_sessions, reconcile_claude, snapshot_live_sessions,
    },
    discovery::{collect_source, expand_sources, supported},
    parsers::parse_source,
    pricing::{RateIndex, load_rates},
    store::{UsageStore, anonymize_parsed_file, db_path_from_rates, opaque_source_key},
    types::{CachedFile, MAX_FILE_BYTES, MAX_FILES, MAX_SCAN_BYTES, MAX_SCAN_RECORDS},
};

pub use self::{
    aggregate::projects_from_sessions,
    discovery::{extra_usage_watch_roots, usage_scope_key},
    pricing::ensure_rates_file,
    types::{
        ArchiveStatus, HOUR_MS, ProjectSummary, ROLLING_HOURS, SessionSummary, UsageBundle,
        UsageDay, UsageHour, UsagePeriod, UsageRow, UsageSnapshot, current_hour_start_ms,
    },
};

/// Computes a deterministic 128-bit digest of all currently discovered usage sources'
/// full fingerprints (`bytes`, `modified`, `extra_bytes`, `extra_modified`) under the same
/// deterministic candidate limits used by [`UsageScanner`].
///
/// Returns `None` if any candidate lacks a reliable modification timestamp so callers fall back
/// to a fresh scan rather than risking stale cache reuse.
pub fn compute_sources_fingerprint(sources: &[SessionSource]) -> Option<String> {
    let expanded = expand_sources(sources.to_vec());
    let mut files = BTreeMap::new();
    let mut entries = 0usize;
    let mut warnings = BTreeSet::new();
    for source in &expanded {
        let Some(provider) = supported(source.provider) else {
            continue;
        };
        collect_source(source, provider, &mut files, &mut entries, &mut warnings);
    }

    let mut current = BTreeMap::new();
    let mut used_bytes = 0u64;
    for (key, discovered) in files.into_iter().take(MAX_FILES) {
        let fp = discovered.fingerprint;
        if fp.bytes > MAX_FILE_BYTES {
            continue;
        }
        used_bytes = used_bytes.saturating_add(fp.bytes);
        if used_bytes > MAX_SCAN_BYTES {
            break;
        }
        current.insert(opaque_source_key(&key.0, &key.1), fp);
    }
    digest_source_fingerprints(&current)
}

/// Returns the current local archive revision from `discodex.db` (`Some(0)` if the DB does not
/// exist yet, or `None` if the DB is corrupt/unreadable so callers rescan cleanly).
pub fn store_archive_revision(rates_path: &Path) -> Option<u64> {
    let db_path = db_path_from_rates(rates_path);
    if !db_path.exists() {
        return Some(0);
    }
    let mut store = UsageStore::open(&db_path).ok()?;
    if store.take_recovered_corrupt() {
        return None;
    }
    Some(store.archive_revision())
}

fn digest_source_fingerprints(
    fingerprints: &BTreeMap<String, types::Fingerprint>,
) -> Option<String> {
    fn mix(hi: &mut u64, lo: &mut u64, bytes: &[u8]) {
        for &b in bytes {
            *hi ^= u64::from(b);
            *hi = hi.wrapping_mul(0x0000_0100_0000_01b3);
            *lo ^= u64::from(b);
            *lo = lo.wrapping_mul(0x0000_0100_0000_01b3);
        }
        *lo ^= 0xfd;
        *lo = lo.wrapping_mul(0x0000_0100_0000_01b3);
    }
    fn time_nanos(t: SystemTime) -> u128 {
        t.duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    }

    let mut hi: u64 = 0xcbf2_9ce4_8422_2325;
    let mut lo: u64 = 0xaf63_dc4c_8601_ec8c;
    mix(&mut hi, &mut lo, &(fingerprints.len() as u64).to_le_bytes());
    for (key, fp) in fingerprints {
        let modified = fp.modified?;
        mix(&mut hi, &mut lo, key.as_bytes());
        mix(&mut hi, &mut lo, &fp.bytes.to_le_bytes());
        mix(&mut hi, &mut lo, &time_nanos(modified).to_le_bytes());
        mix(&mut hi, &mut lo, &fp.extra_bytes.to_le_bytes());
        let extra_ns = fp.extra_modified.map_or(u128::MAX, time_nanos);
        mix(&mut hi, &mut lo, &extra_ns.to_le_bytes());
    }
    Some(format!("{hi:016x}{lo:016x}"))
}

#[cfg(test)]
use self::{
    discovery::{extra_usage_watch_roots_with_base, usage_scope_key_with_base},
    types::MAX_LINE_BYTES,
};

pub struct UsageScanner {
    sources: Vec<SessionSource>,
    rates_path: PathBuf,
    db_path: PathBuf,
    scope_key: String,
    cache: BTreeMap<(String, PathBuf), CachedFile>,
    store: Option<UsageStore>,
    #[cfg(test)]
    last_disk_parses: usize,
}

struct PreparedScan {
    base_warnings: BTreeSet<String>,
    scanned_files: usize,
    pricing_checked_at: String,
    rates: RateIndex,
    sources_fingerprint: Option<String>,
}

impl UsageScanner {
    pub fn new(sources: Vec<SessionSource>, rates_path: PathBuf) -> Self {
        let db_path = db_path_from_rates(&rates_path);
        Self::with_db(sources, rates_path, db_path)
    }

    pub fn with_db(sources: Vec<SessionSource>, rates_path: PathBuf, db_path: PathBuf) -> Self {
        let expanded = expand_sources(sources);
        let scope_key = usage_scope_key(&expanded, &rates_path);
        let store = UsageStore::open(&db_path).ok();
        Self {
            sources: expanded,
            rates_path,
            db_path,
            scope_key,
            cache: BTreeMap::new(),
            store,
            #[cfg(test)]
            last_disk_parses: 0,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn db_path(&self) -> &Path {
        &self.db_path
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

    /// Snapshots all currently live sessions into the local SQLite archive so they
    /// survive future harness log deletion, then returns the refreshed bundle.
    pub fn save_snapshot(&mut self) -> io::Result<UsageBundle> {
        let refreshed_at_ms = now_ms();
        let prepared = self
            .prepare_scan(None)
            .expect("uncancelled usage scan must prepare");
        let claude_live = reconcile_claude(&self.cache, &[]);
        let (live_only, _) = collect_sorted_sessions(&self.cache, &claude_live, &[]);
        let to_archive = snapshot_live_sessions(&live_only, refreshed_at_ms);

        let store = self.ensure_store()?;
        store.save_snapshot(&to_archive, refreshed_at_ms)?;

        let (archived, last_saved_at_ms, archive_revision) = store.load_archive_snapshot();
        let claude_records = reconcile_claude(&self.cache, &archived);
        let (sessions, saved_only_sessions) =
            collect_sorted_sessions(&self.cache, &claude_records, &archived);
        let archive = ArchiveStatus {
            saved_sessions: archived.len(),
            saved_only_sessions,
            last_saved_at_ms,
            archive_revision,
        };
        let bundle = build_bundle(&sessions, refreshed_at_ms, &prepared, &archive, None)
            .expect("uncancelled bundle build must succeed");
        if let Some(store) = self.store.as_mut() {
            let _ = store.replace_session_summaries(&bundle.all.sessions);
        }
        Ok(bundle)
    }

    /// Permanently deletes all user-saved archived sessions from `discodex.db` and
    /// returns the refreshed live-only bundle.
    pub fn purge_archive(&mut self) -> io::Result<UsageBundle> {
        let store = self.ensure_store()?;
        store.purge_archive()?;
        Ok(self.scan_all_periods())
    }

    fn ensure_store(&mut self) -> io::Result<&mut UsageStore> {
        if self.store.is_none() {
            self.store = Some(UsageStore::open(&self.db_path)?);
        }
        Ok(self.store.as_mut().expect("store initialized"))
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn scan_at(&mut self, period: UsagePeriod, refreshed_at_ms: i64) -> UsageSnapshot {
        let prepared = self
            .prepare_scan(None)
            .expect("uncancelled usage scan must prepare");
        let (archived, last_saved_at_ms, archive_revision) = self.load_archive_state();
        let claude_records = reconcile_claude(&self.cache, &archived);
        let (sessions, saved_only_sessions) =
            collect_sorted_sessions(&self.cache, &claude_records, &archived);
        let archive = ArchiveStatus {
            saved_sessions: archived.len(),
            saved_only_sessions,
            last_saved_at_ms,
            archive_revision,
        };
        aggregate_period(
            &sessions,
            period,
            refreshed_at_ms,
            prepared.scanned_files,
            &prepared.pricing_checked_at,
            &prepared.rates,
            prepared.base_warnings,
            archive,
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
        let (archived, last_saved_at_ms, archive_revision) = self.load_archive_state();
        let claude_records = reconcile_claude(&self.cache, &archived);
        let (sessions, saved_only_sessions) =
            collect_sorted_sessions(&self.cache, &claude_records, &archived);
        let archive = ArchiveStatus {
            saved_sessions: archived.len(),
            saved_only_sessions,
            last_saved_at_ms,
            archive_revision,
        };
        let bundle = build_bundle(&sessions, refreshed_at_ms, &prepared, &archive, cancel)?;
        if let Some(store) = self.store.as_mut() {
            let _ = store.replace_session_summaries(&bundle.all.sessions);
        }
        Some(bundle)
    }

    fn load_archive_state(&self) -> (Vec<store::ArchivedSession>, Option<i64>, u64) {
        match self.store.as_ref() {
            Some(store) => store.load_archive_snapshot(),
            None => (Vec::new(), None, 0),
        }
    }

    fn prepare_scan(&mut self, cancel: Option<&AtomicBool>) -> Option<PreparedScan> {
        let mut base_warnings = BTreeSet::from([
            "Coverage includes local session logs and databases for supported coding harnesses only. Deleted logs, remote history, and focused-window-only apps are not included unless archived locally.".to_owned(),
            "Task time includes matched explicit task/turn starts and completions only; it is not active work time. Message-only stores do not measure task time.".to_owned(),
            "Costs are approximate standard API base-rate estimates, not subscription bills. Missing basic token categories and unknown model IDs remain unpriced. Long-context, speed/service-tier, time-of-day, region and unrecorded cache-write premiums are excluded.".to_owned(),
        ]);
        if self
            .store
            .as_mut()
            .is_some_and(UsageStore::take_recovered_corrupt)
        {
            base_warnings.insert(
                "Local usage index was rebuilt from source logs after a corrupted database file."
                    .to_owned(),
            );
        }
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

        // Hydrate matching sources lazily in candidate order after byte/cancellation checks
        // so scan limits and cancellation stop SQLite decoding immediately.
        let candidates: Vec<_> = files.into_iter().take(MAX_FILES).collect();

        let mut used_bytes = 0u64;
        let mut retained = BTreeSet::new();
        let mut live_opaque_keys = BTreeSet::new();
        let mut scanned_fingerprints = BTreeMap::new();
        let mut newly_parsed_keys = Vec::new();
        let mut scanned_files = 0;
        let mut retained_records = 0usize;
        #[cfg(test)]
        let mut disk_parses = 0usize;

        for (key, discovered) in candidates {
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
            let opaque_key = opaque_source_key(&key.0, &key.1);
            scanned_fingerprints.insert(opaque_key.clone(), fingerprint.clone());
            if !self.cache.get(&key).is_some_and(|cached| {
                fingerprint.modified.is_some() && cached.fingerprint == fingerprint
            }) {
                let hydrated = self.store.as_ref().and_then(|store| {
                    store.load_matching_source(&self.scope_key, &opaque_key, &fingerprint)
                });
                if let Some(parsed) = hydrated {
                    self.cache.insert(
                        key.clone(),
                        CachedFile {
                            fingerprint,
                            parsed,
                        },
                    );
                } else {
                    match parse_source(&key.1, &discovered.root, &key.0, discovered.store) {
                        Ok(mut parsed) => {
                            anonymize_parsed_file(&key.0, &mut parsed);
                            #[cfg(test)]
                            {
                                disk_parses += 1;
                            }
                            self.cache.insert(
                                key.clone(),
                                CachedFile {
                                    fingerprint,
                                    parsed,
                                },
                            );
                            newly_parsed_keys.push((key.clone(), opaque_key.clone()));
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
            }
            retained_records =
                retained_records.saturating_add(self.cache[&key].parsed.records.len());
            if retained_records > MAX_SCAN_RECORDS {
                base_warnings.insert(format!("Coverage capped at {MAX_SCAN_RECORDS} usage/task metadata records in deterministic file order."));
                break;
            }
            retained.insert(key);
            live_opaque_keys.insert(opaque_key);
            scanned_files += 1;
        }
        #[cfg(test)]
        {
            self.last_disk_parses = disk_parses;
        }
        self.cache.retain(|key, _| retained.contains(key));

        if let Some(store) = self.store.as_mut() {
            let upserts: Vec<_> = newly_parsed_keys
                .into_iter()
                .filter_map(|(key, opaque_key)| {
                    let cached = self.cache.get(&key)?;
                    Some((
                        opaque_key,
                        key.0,
                        cached.fingerprint.clone(),
                        &cached.parsed,
                    ))
                })
                .collect();
            let _ = store.sync_sources(&self.scope_key, &live_opaque_keys, &upserts, now_ms());
        }

        for cached in self.cache.values() {
            base_warnings.extend(cached.parsed.warnings.iter().cloned());
        }
        let (pricing_checked_at, rates) = load_rates(&self.rates_path, &mut base_warnings);
        Some(PreparedScan {
            base_warnings,
            scanned_files,
            pricing_checked_at,
            rates,
            sources_fingerprint: digest_source_fingerprints(&scanned_fingerprints),
        })
    }
}

fn build_bundle(
    sessions: &[aggregate::CollectedSession<'_>],
    refreshed_at_ms: i64,
    prepared: &PreparedScan,
    archive: &ArchiveStatus,
    cancel: Option<&AtomicBool>,
) -> Option<UsageBundle> {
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
            sessions,
            period,
            refreshed_at_ms,
            prepared.scanned_files,
            &prepared.pricing_checked_at,
            &prepared.rates,
            prepared.base_warnings.clone(),
            archive.clone(),
        ));
    }
    let mut iter = snapshots.into_iter();
    Some(UsageBundle {
        last_24h: iter.next().unwrap_or_default(),
        week: iter.next().unwrap_or_default(),
        month: iter.next().unwrap_or_default(),
        all: iter.next().unwrap_or_default(),
        sources_fingerprint: prepared.sources_fingerprint.clone(),
    })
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
