use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use serde::{Deserialize, Serialize};

use crate::config::PrivacySettings;

pub const LIVE_AGENTS_FILE_NAME: &str = "live-agents.json";
const MAX_RECENT_COMPLETED: usize = 20;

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
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveAgentSnapshot {
    pub updated_at_ms: i64,
    #[serde(default)]
    pub active: Vec<LiveAgentEntry>,
    #[serde(default)]
    pub recent_completed: Vec<CompletedAgentEntry>,
}

/// Tracks active local AI agent sessions across ticks, detects long-run completions
/// for desktop notifications, and produces privacy-filtered snapshots for the UI & CLI.
#[derive(Default)]
pub struct LiveAgentTracker {
    prev_active: HashMap<String, LiveAgentEntry>,
    recent_completed: Vec<CompletedAgentEntry>,
    last_published_active: Vec<LiveAgentEntry>,
    has_published: bool,
}

impl LiveAgentTracker {
    /// Updates tracker state from the current active session list.
    ///
    /// Returns `(snapshot_if_changed, newly_completed_notifiable_runs)`.
    pub fn sync(
        &mut self,
        active: Vec<LiveAgentEntry>,
        now_ms: i64,
        min_notify_secs: u64,
    ) -> (Option<LiveAgentSnapshot>, Vec<CompletedAgentEntry>) {
        let mut current_map: BTreeMap<String, LiveAgentEntry> = BTreeMap::new();
        for entry in active {
            current_map.insert(entry.id.clone(), entry);
        }

        let min_notify_ms = min_notify_secs.saturating_mul(1_000);
        let mut notify = Vec::new();
        let mut newly_completed = Vec::new();

        for (id, prev) in &self.prev_active {
            if !current_map.contains_key(id) {
                let start = if prev.started_at_ms > 0 {
                    prev.started_at_ms
                } else {
                    prev.last_activity_ms
                };
                let duration_ms = now_ms.saturating_sub(start).max(0) as u64;
                let completed = CompletedAgentEntry {
                    id: prev.id.clone(),
                    provider_slug: prev.provider_slug.clone(),
                    provider_name: prev.provider_name.clone(),
                    project: prev.project.clone(),
                    agent: prev.agent.clone(),
                    started_at_ms: start,
                    completed_at_ms: now_ms,
                    duration_ms,
                };
                if duration_ms >= min_notify_ms {
                    notify.push(completed.clone());
                }
                newly_completed.push(completed);
            }
        }

        let completed_changed = !newly_completed.is_empty();
        if completed_changed {
            newly_completed.sort_by_key(|b| std::cmp::Reverse(b.duration_ms));
            for item in newly_completed {
                self.recent_completed.insert(0, item);
            }
            self.recent_completed.truncate(MAX_RECENT_COMPLETED);
        }

        let mut next_active: Vec<LiveAgentEntry> = current_map.values().cloned().collect();
        next_active.sort_by(|a, b| {
            let a_running = a.phase == "Running tools";
            let b_running = b.phase == "Running tools";
            b_running
                .cmp(&a_running)
                .then_with(|| b.last_activity_ms.cmp(&a.last_activity_ms))
                .then_with(|| a.provider_slug.cmp(&b.provider_slug))
                .then_with(|| a.id.cmp(&b.id))
        });

        self.prev_active = current_map.into_iter().collect();

        let changed =
            !self.has_published || next_active != self.last_published_active || completed_changed;

        let snapshot = if changed {
            self.has_published = true;
            self.last_published_active = next_active.clone();
            Some(LiveAgentSnapshot {
                updated_at_ms: now_ms,
                active: next_active,
                recent_completed: self.recent_completed.clone(),
            })
        } else {
            None
        };

        (snapshot, notify)
    }

    pub fn cleared_snapshot(&self, now_ms: i64) -> LiveAgentSnapshot {
        LiveAgentSnapshot {
            updated_at_ms: now_ms,
            active: Vec::new(),
            recent_completed: self.recent_completed.clone(),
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
        }
    }

    #[test]
    fn tracker_detects_long_run_completion_and_ignores_short_blips() {
        let mut tracker = LiveAgentTracker::default();
        let (snap1, notify1) = tracker.sync(
            vec![
                sample("a-long", 1_000, 2_000),
                sample("a-short", 35_000, 36_000),
            ],
            40_000,
            30,
        );
        assert!(snap1.is_some());
        assert!(notify1.is_empty());

        // Same active state -> no duplicate write.
        let (snap_same, notify_same) = tracker.sync(
            vec![
                sample("a-long", 1_000, 2_000),
                sample("a-short", 35_000, 36_000),
            ],
            41_000,
            30,
        );
        assert!(snap_same.is_none());
        assert!(notify_same.is_empty());

        // Both complete at 45_000: a-long ran 44s (>=30s -> notify), a-short ran 10s (<30s -> no notify).
        let (snap2, notify2) = tracker.sync(Vec::new(), 45_000, 30);
        let snap2 = snap2.expect("completion produces snapshot");
        assert!(snap2.active.is_empty());
        assert_eq!(snap2.recent_completed.len(), 2);
        assert_eq!(notify2.len(), 1);
        assert_eq!(notify2[0].id, "a-long");
        assert_eq!(notify2[0].duration_ms, 44_000);
    }

    #[test]
    fn redaction_hides_project_and_file_names_when_disabled() {
        let entry = sample("a-1", 1_000, 2_000);
        let redacted = entry.redacted(&PrivacySettings {
            share_reasoning: false,
            show_project_names: false,
            show_file_names: false,
        });
        assert_eq!(redacted.project, "Private workspace");
        assert_eq!(redacted.current_file, None);
    }
}
