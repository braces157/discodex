use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use serde::{Deserialize, Serialize};

use crate::{
    config::{AlertKind, PrivacySettings},
    events::StepItem,
};

pub const LIVE_AGENTS_FILE_NAME: &str = "live-agents.json";
const MAX_RECENT_COMPLETED: usize = 20;
const MAX_ALERTS: usize = 200;
const ALERT_HISTORY_MS: i64 = 48 * 60 * 60 * 1_000;
const HUD_MIN_PEEK_MS: u64 = 3_000;

pub fn phase_priority(phase: &str) -> u8 {
    match phase {
        "Needs input" => 3,
        "Running tools" => 2,
        "Thinking" => 1,
        "Waiting" => 0,
        _ => 0,
    }
}

pub fn redact_activity_for_privacy(activity: &str, show_project_names: bool) -> String {
    if !show_project_names && activity.starts_with("Watching PR #") {
        return "Watching pull request".to_owned();
    }
    activity.to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveAgentEntry {
    pub id: String,
    pub provider_slug: String,
    pub provider_name: String,
    pub project: String,
    pub project_stack: Option<String>,
    pub current_file: Option<String>,
    pub current_language: Option<String>,
    pub activity: String,
    pub phase: String,
    pub agent: Option<String>,
    pub started_at_ms: i64,
    pub last_activity_ms: i64,
    pub active_tools_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<StepItem>,
}

fn redact_steps(steps: &[StepItem], show_project_names: bool) -> Vec<StepItem> {
    if show_project_names {
        return steps.to_vec();
    }
    steps
        .iter()
        .enumerate()
        .map(|(index, step)| StepItem {
            title: format!("Step {}", index + 1),
            status: step.status,
        })
        .collect()
}

impl LiveAgentEntry {
    pub fn redacted(&self, privacy: &PrivacySettings) -> Self {
        Self {
            project: if privacy.show_project_names {
                self.project.clone()
            } else {
                "Private workspace".to_owned()
            },
            current_file: if privacy.show_file_names {
                self.current_file.clone()
            } else {
                None
            },
            activity: redact_activity_for_privacy(&self.activity, privacy.show_project_names),
            steps: redact_steps(&self.steps, privacy.show_project_names),
            ..self.clone()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletedAgentEntry {
    pub id: String,
    pub provider_slug: String,
    pub provider_name: String,
    pub project: String,
    pub agent: Option<String>,
    pub started_at_ms: i64,
    pub completed_at_ms: i64,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<StepItem>,
}

impl CompletedAgentEntry {
    pub fn redacted(&self, privacy: &PrivacySettings) -> Self {
        Self {
            project: if privacy.show_project_names {
                self.project.clone()
            } else {
                "Private workspace".to_owned()
            },
            steps: redact_steps(&self.steps, privacy.show_project_names),
            ..self.clone()
        }
    }
}

/// One moment an agent finished or needed the user, whether or not it was shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertEvent {
    pub at_ms: i64,
    pub kind: AlertKind,
    pub provider_slug: String,
    pub project: String,
    pub duration_ms: u64,
}

impl AlertEvent {
    fn finished(entry: &CompletedAgentEntry) -> Self {
        Self {
            at_ms: entry.completed_at_ms,
            kind: AlertKind::Finished,
            provider_slug: entry.provider_slug.clone(),
            project: entry.project.clone(),
            duration_ms: entry.duration_ms,
        }
    }

    fn needs_input(entry: &LiveAgentEntry, now_ms: i64) -> Self {
        Self {
            at_ms: now_ms,
            kind: AlertKind::NeedsInput,
            provider_slug: entry.provider_slug.clone(),
            project: entry.project.clone(),
            duration_ms: now_ms.saturating_sub(entry.started_at_ms).max(0) as u64,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveAgentSnapshot {
    pub updated_at_ms: i64,
    #[serde(default)]
    pub active: Vec<LiveAgentEntry>,
    #[serde(default)]
    pub recent_completed: Vec<CompletedAgentEntry>,
    /// Oldest first, trimmed to the last two days.
    #[serde(default)]
    pub alerts: Vec<AlertEvent>,
}

impl LiveAgentSnapshot {
    /// Alert history, falling back to finished runs for files written before it existed.
    pub fn alert_history(&self) -> Vec<AlertEvent> {
        if !self.alerts.is_empty() {
            return self.alerts.clone();
        }
        let mut events: Vec<_> = self
            .recent_completed
            .iter()
            .map(AlertEvent::finished)
            .collect();
        events.sort_by_key(|event| event.at_ms);
        events
    }
}

/// Tracks active local AI agent sessions across ticks, records explicit completions
/// for desktop notifications under current privacy rules, and retries failed snapshot saves
/// without duplicating completion alerts.
#[derive(Default)]
pub struct LiveAgentTracker {
    recent_completed: Vec<CompletedAgentEntry>,
    alerts: Vec<AlertEvent>,
    last_published_active: Vec<LiveAgentEntry>,
    last_waiting_ids: BTreeSet<String>,
    newly_waiting: Vec<LiveAgentEntry>,
    newly_completed_for_peek: bool,
    has_published: bool,
    pending_publish: bool,
}

impl LiveAgentTracker {
    /// Seeds `recent_completed` from an existing `live-agents.json` on disk so
    /// tray restarts preserve recent completed runs without resurrecting stale actives.
    pub fn from_existing(path: &Path) -> Self {
        let snapshot = load_live_snapshot(path).unwrap_or_default();
        let alerts = snapshot.alert_history();
        let mut recent_completed = snapshot.recent_completed;
        recent_completed.truncate(MAX_RECENT_COMPLETED);
        Self {
            recent_completed,
            alerts,
            ..Self::default()
        }
    }

    /// Merges historical completed runs (e.g. cold-start T3 Code history) into
    /// `recent_completed` under current privacy rules without emitting alerts.
    pub fn seed_history(&mut self, entries: Vec<CompletedAgentEntry>, privacy: &PrivacySettings) {
        if entries.is_empty() {
            return;
        }
        let mut changed = false;
        for entry in entries {
            let redacted = entry.redacted(privacy);
            let duplicate = self.recent_completed.iter().any(|existing| {
                existing.provider_slug == redacted.provider_slug
                    && existing.project == redacted.project
                    && existing.completed_at_ms.abs_diff(redacted.completed_at_ms) < 5_000
            });
            if !duplicate {
                self.recent_completed.push(redacted);
                changed = true;
            }
        }
        if changed {
            self.recent_completed
                .sort_by_key(|b| std::cmp::Reverse(b.completed_at_ms));
            self.recent_completed.truncate(MAX_RECENT_COMPLETED);
            self.pending_publish = true;
        }
    }

    /// Updates tracker state from the current active list and explicit completion transitions.
    ///
    /// Callers must call [`Self::mark_published`] after persisting the returned snapshot so
    /// failed writes are retried on the next tick without re-sending completion alerts.
    pub fn sync(
        &mut self,
        active: Vec<LiveAgentEntry>,
        completed: Vec<CompletedAgentEntry>,
        now_ms: i64,
        min_notify_secs: u64,
        privacy: &PrivacySettings,
    ) -> (Option<LiveAgentSnapshot>, Vec<CompletedAgentEntry>) {
        let mut current_map: BTreeMap<String, LiveAgentEntry> = BTreeMap::new();
        for entry in active {
            let redacted = entry.redacted(privacy);
            current_map.insert(redacted.id.clone(), redacted);
        }

        let min_notify_ms = min_notify_secs.saturating_mul(1_000);
        let mut notify = Vec::new();
        let mut newly_completed: Vec<CompletedAgentEntry> = completed
            .into_iter()
            .map(|entry| entry.redacted(privacy))
            .collect();

        for item in &newly_completed {
            if item.duration_ms >= min_notify_ms {
                notify.push(item.clone());
            }
            if item.duration_ms >= HUD_MIN_PEEK_MS.max(min_notify_ms) {
                self.newly_completed_for_peek = true;
            }
            self.alerts.push(AlertEvent::finished(item));
        }

        let completed_changed = !newly_completed.is_empty();
        if completed_changed {
            newly_completed.sort_by_key(|b| std::cmp::Reverse(b.duration_ms));
            for item in newly_completed {
                self.recent_completed.insert(0, item);
            }
            self.recent_completed.truncate(MAX_RECENT_COMPLETED);
        }

        let mut next_active: Vec<LiveAgentEntry> = current_map.into_values().collect();
        next_active.sort_by(|a, b| {
            phase_priority(&b.phase)
                .cmp(&phase_priority(&a.phase))
                .then_with(|| b.last_activity_ms.cmp(&a.last_activity_ms))
                .then_with(|| a.provider_slug.cmp(&b.provider_slug))
                .then_with(|| a.id.cmp(&b.id))
        });

        let mut next_waiting_ids = BTreeSet::new();
        for entry in &next_active {
            if entry.phase == "Needs input" {
                next_waiting_ids.insert(entry.id.clone());
                if self.has_published && !self.last_waiting_ids.contains(&entry.id) {
                    self.newly_waiting.push(entry.clone());
                    self.alerts.push(AlertEvent::needs_input(entry, now_ms));
                }
            }
        }
        self.last_waiting_ids = next_waiting_ids;
        self.alerts
            .retain(|event| now_ms.saturating_sub(event.at_ms) < ALERT_HISTORY_MS);
        let overflow = self.alerts.len().saturating_sub(MAX_ALERTS);
        self.alerts.drain(..overflow);

        let changed = !self.has_published
            || self.pending_publish
            || next_active != self.last_published_active
            || completed_changed;

        let snapshot = if changed {
            self.pending_publish = true;
            Some(LiveAgentSnapshot {
                updated_at_ms: now_ms,
                active: next_active,
                recent_completed: self.recent_completed.clone(),
                alerts: self.alerts.clone(),
            })
        } else {
            None
        };

        (snapshot, notify)
    }

    pub fn mark_published(&mut self, snapshot: &LiveAgentSnapshot) {
        self.has_published = true;
        self.pending_publish = false;
        self.last_published_active = snapshot.active.clone();
    }

    pub fn take_newly_waiting(&mut self) -> Vec<LiveAgentEntry> {
        std::mem::take(&mut self.newly_waiting)
    }

    pub fn take_completed_for_peek(&mut self) -> bool {
        std::mem::take(&mut self.newly_completed_for_peek)
    }

    pub fn cleared_snapshot(&self, now_ms: i64) -> LiveAgentSnapshot {
        LiveAgentSnapshot {
            updated_at_ms: now_ms,
            active: Vec::new(),
            recent_completed: self.recent_completed.clone(),
            alerts: self.alerts.clone(),
        }
    }
}

pub fn live_snapshot_path(config_path: &Path) -> PathBuf {
    config_path.with_file_name(LIVE_AGENTS_FILE_NAME)
}

pub fn resolve_default_live_path() -> io::Result<PathBuf> {
    crate::config::AppConfig::path().map(|p| live_snapshot_path(&p))
}

pub fn save_live_snapshot(path: &Path, snapshot: &LiveAgentSnapshot) -> io::Result<()> {
    static NEXT_TMP: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let encoded = serde_json::to_vec(snapshot)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let tmp_id = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let tmp_path = path.with_file_name(format!("live-agents.{}.{tmp_id}.tmp", std::process::id()));
    if let Err(err) = fs::write(&tmp_path, encoded) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    for attempt in 0..4 {
        match fs::rename(&tmp_path, path) {
            Ok(()) => return Ok(()),
            Err(err)
                if (err.kind() == io::ErrorKind::PermissionDenied
                    || err.raw_os_error() == Some(32))
                    && attempt < 3 =>
            {
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            Err(err) => {
                let _ = fs::remove_file(&tmp_path);
                return Err(err);
            }
        }
    }
    let _ = fs::remove_file(&tmp_path);
    Ok(())
}

pub fn load_live_snapshot(path: &Path) -> Option<LiveAgentSnapshot> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Loads `live-agents.json` and strips `active` entries when the tray worker is not running,
/// preventing stale active rows after an abrupt termination.
pub fn load_live_snapshot_checked(path: &Path) -> Option<LiveAgentSnapshot> {
    let mut snapshot = load_live_snapshot(path)?;
    if !crate::instance::is_running() {
        snapshot.active.clear();
    }
    Some(snapshot)
}

/// Loads `live-agents.json` for CLI callers, treating a missing file as an empty snapshot while
/// propagating read and JSON parse errors so automation can detect corrupt or unreadable files.
pub fn try_load_live_snapshot_checked(
    path: &Path,
) -> Result<LiveAgentSnapshot, Box<dyn std::error::Error>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(LiveAgentSnapshot::default());
        }
        Err(err) => return Err(err.into()),
    };
    let mut snapshot: LiveAgentSnapshot = serde_json::from_slice(&bytes)?;
    if !crate::instance::is_running() {
        snapshot.active.clear();
    }
    Ok(snapshot)
}

pub fn format_duration_short(ms: u64) -> String {
    let total_secs = ms / 1_000;
    let hours = total_secs / 3_600;
    let mins = (total_secs % 3_600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}h {mins:02}m")
    } else if mins > 0 {
        format!("{mins}m {secs:02}s")
    } else {
        format!("{secs}s")
    }
}

pub fn opaque_live_id(provider_slug: &str, raw_key: &str) -> String {
    let mut hi: u64 = 0xcbf2_9ce4_8422_2325;
    let mut lo: u64 = 0xaf63_dc4c_8601_ec8c;
    for chunk in [provider_slug.as_bytes(), b"\0", raw_key.as_bytes()] {
        for &b in chunk {
            hi ^= u64::from(b);
            hi = hi.wrapping_mul(0x0000_0100_0000_01b3);
            lo ^= u64::from(b);
            lo = lo.wrapping_mul(0x0000_0100_0000_01b3);
        }
        lo ^= 0xfd;
        lo = lo.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("a-{hi:08x}{:04x}", (lo & 0xffff))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: &str, started: i64, last: i64) -> LiveAgentEntry {
        LiveAgentEntry {
            id: id.to_owned(),
            provider_slug: "codex".to_owned(),
            provider_name: "Codex".to_owned(),
            project: "Discodex".to_owned(),
            project_stack: Some("Rust".to_owned()),
            current_file: Some("main.rs".to_owned()),
            current_language: Some("Rust".to_owned()),
            activity: "Editing files".to_owned(),
            phase: "Running tools".to_owned(),
            agent: Some("gpt-5.4".to_owned()),
            started_at_ms: started,
            last_activity_ms: last,
            active_tools_count: 1,
            steps: Vec::new(),
        }
    }

    fn sample_completed(
        id: &str,
        project: &str,
        started: i64,
        completed: i64,
    ) -> CompletedAgentEntry {
        CompletedAgentEntry {
            id: id.to_owned(),
            provider_slug: "codex".to_owned(),
            provider_name: "Codex".to_owned(),
            project: project.to_owned(),
            agent: Some("gpt-5.4".to_owned()),
            started_at_ms: started,
            completed_at_ms: completed,
            duration_ms: completed.saturating_sub(started).max(0) as u64,
            steps: Vec::new(),
        }
    }

    #[test]
    fn tracker_detects_long_run_completion_retries_failed_save_and_redacts_privacy() {
        let mut tracker = LiveAgentTracker::default();
        let open_privacy = PrivacySettings::default();
        let (snap1, notify1) = tracker.sync(
            vec![
                sample("a-long", 1_000, 2_000),
                sample("a-short", 35_000, 36_000),
            ],
            Vec::new(),
            40_000,
            30,
            &open_privacy,
        );
        let snap1 = snap1.expect("initial snapshot");
        assert!(notify1.is_empty());
        tracker.mark_published(&snap1);

        // Same active state -> no duplicate write.
        let (snap_same, notify_same) = tracker.sync(
            vec![
                sample("a-long", 1_000, 2_000),
                sample("a-short", 35_000, 36_000),
            ],
            Vec::new(),
            41_000,
            30,
            &open_privacy,
        );
        assert!(snap_same.is_none());
        assert!(notify_same.is_empty());

        // Inactivity expiry (active drops without explicit completion) records no completion or alert.
        let (snap_stale, notify_stale) = tracker.sync(
            vec![sample("a-long", 1_000, 2_000)],
            Vec::new(),
            42_000,
            30,
            &open_privacy,
        );
        let snap_stale = snap_stale.expect("active change emits snapshot");
        assert!(notify_stale.is_empty());
        assert!(snap_stale.recent_completed.is_empty());
        tracker.mark_published(&snap_stale);

        // Privacy opt-out applies immediately to completions, and a same-ID back-to-back run
        // preserves run A's completion while keeping run B active.
        let private = PrivacySettings {
            show_project_names: false,
            ..PrivacySettings::default()
        };
        let (snap2, notify2) = tracker.sync(
            vec![sample("a-long", 45_000, 45_000)],
            vec![
                sample_completed("a-long", "SecretRepo", 1_000, 45_000),
                sample_completed("a-short", "SecretRepo", 35_000, 45_000),
            ],
            45_000,
            30,
            &private,
        );
        let snap2 = snap2.expect("completion produces snapshot");
        assert_eq!(snap2.active.len(), 1);
        assert_eq!(snap2.active[0].project, "Private workspace");
        assert_eq!(snap2.recent_completed.len(), 2);
        assert_eq!(snap2.recent_completed[0].project, "Private workspace");
        assert_eq!(notify2.len(), 1);
        assert_eq!(notify2[0].id, "a-long");
        assert_eq!(notify2[0].project, "Private workspace");
        assert_eq!(notify2[0].duration_ms, 44_000);

        // Simulate save failure (no mark_published): next sync retries persistence WITHOUT duplicate alerts.
        let (snap_retry, notify_retry) = tracker.sync(
            vec![sample("a-long", 45_000, 45_000)],
            Vec::new(),
            46_000,
            30,
            &private,
        );
        let snap_retry = snap_retry.expect("failed save retries snapshot");
        assert!(notify_retry.is_empty());
        tracker.mark_published(&snap_retry);

        // After acknowledging publication, identical state returns None.
        let (snap_done, _) = tracker.sync(
            vec![sample("a-long", 45_000, 45_000)],
            Vec::new(),
            47_000,
            30,
            &private,
        );
        assert!(snap_done.is_none());
    }

    #[test]
    fn alert_history_logs_waits_and_finishes_and_forgets_them_after_two_days() {
        let mut tracker = LiveAgentTracker::default();
        let privacy = PrivacySettings::default();
        let mut sync = |active, completed, now| {
            let (snapshot, _) = tracker.sync(active, completed, now, 30, &privacy);
            let snapshot = snapshot.expect("something changed");
            tracker.mark_published(&snapshot);
            snapshot
        };
        let mut waiting = sample("a", 1_000, 60_000);
        waiting.phase = "Needs input".to_owned();
        sync(vec![sample("a", 1_000, 2_000)], Vec::new(), 2_000);
        sync(vec![waiting], Vec::new(), 60_000);
        let last = sync(
            Vec::new(),
            vec![sample_completed("a", "Discodex", 1_000, 90_000)],
            90_000,
        );
        let log: Vec<_> = last
            .alert_history()
            .iter()
            .map(|event| (event.kind, event.at_ms))
            .collect();
        assert_eq!(
            log,
            [
                (AlertKind::NeedsInput, 60_000),
                (AlertKind::Finished, 90_000)
            ]
        );

        let later = ALERT_HISTORY_MS + 100_000;
        let last = sync(vec![sample("b", later, later)], Vec::new(), later);
        assert!(last.alerts.is_empty());
    }

    #[test]
    fn alert_history_uses_finished_runs_from_files_written_before_it_existed() {
        let snapshot: LiveAgentSnapshot = serde_json::from_value(serde_json::json!({
            "updated_at_ms": 9_000,
            "active": [],
            "recent_completed": [
                sample_completed("new", "Two", 5_000, 8_000),
                sample_completed("old", "One", 1_000, 4_000),
            ],
        }))
        .unwrap();
        let projects: Vec<_> = snapshot
            .alert_history()
            .into_iter()
            .map(|event| event.project)
            .collect();
        assert_eq!(projects, ["One", "Two"]);
    }

    #[test]
    fn redaction_hides_project_and_file_names_when_disabled() {
        use crate::events::StepStatus;

        let mut entry = sample("a-1", 1_000, 2_000);
        entry.steps = vec![
            StepItem {
                title: "Audit Witch Supply".to_owned(),
                status: StepStatus::Done,
            },
            StepItem {
                title: "Deploy online".to_owned(),
                status: StepStatus::InProgress,
            },
        ];
        let redacted = entry.redacted(&PrivacySettings {
            share_reasoning: false,
            show_project_names: false,
            show_file_names: false,
        });
        assert_eq!(redacted.project, "Private workspace");
        assert_eq!(redacted.current_file, None);
        assert_eq!(redacted.steps.len(), 2);
        assert_eq!(redacted.steps[0].title, "Step 1");
        assert_eq!(redacted.steps[0].status, StepStatus::Done);
        assert_eq!(redacted.steps[1].title, "Step 2");
        assert_eq!(redacted.steps[1].status, StepStatus::InProgress);

        // Default privacy preserves full local step titles.
        let open = entry.redacted(&PrivacySettings::default());
        assert_eq!(open.steps[0].title, "Audit Witch Supply");

        // Watching PR numbers are redacted when project names are hidden.
        let mut watching = sample("a-2", 1_000, 2_000);
        watching.phase = "Waiting".to_owned();
        watching.activity = "Watching PR #16".to_owned();
        assert_eq!(
            watching
                .redacted(&PrivacySettings {
                    show_project_names: false,
                    ..PrivacySettings::default()
                })
                .activity,
            "Watching pull request"
        );
        assert_eq!(
            watching.redacted(&PrivacySettings::default()).activity,
            "Watching PR #16"
        );
    }
}
