//! Lifecycle manager and dwell geometry for the Top-Edge Dynamic Island HUD.
//!
//! When `hud.enabled` is true, keeps a single warm, click-through `--hud`
//! process alive so the top-center status bar is immediately responsive
//! with zero cold-start latency. Signals `Local\Discodex.Hud.Peek` for brief
//! auto-peeks when an agent finishes or waits on user input, and closes the HUD
//! cleanly when disabled or when the tray exits.

use std::{
    process::Child,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::config::HudSettings;

const SUPERVISOR_POLL_MS: u64 = 1_500;
const HOT_ZONE_HALF_WIDTH_PX: i32 = 140;
const HOT_ZONE_HEIGHT_PX: i32 = 6;
const MIN_DWELL_MS: u64 = 120;
const MAX_DWELL_MS: u64 = 2_000;
const RETRIGGER_COOLDOWN_MS: i64 = 1_200;

struct SharedHudConfig {
    enabled: AtomicBool,
    resume: AtomicBool,
    peek: AtomicBool,
    auto_peek: AtomicBool,
    stop: AtomicBool,
}

impl SharedHudConfig {
    fn from_settings(settings: &HudSettings) -> Self {
        Self {
            enabled: AtomicBool::new(settings.enabled),
            resume: AtomicBool::new(false),
            peek: AtomicBool::new(false),
            auto_peek: AtomicBool::new(settings.auto_peek),
            stop: AtomicBool::new(false),
        }
    }

    fn update(&self, settings: &HudSettings) {
        self.enabled.store(settings.enabled, Ordering::Relaxed);
        self.auto_peek.store(settings.auto_peek, Ordering::Relaxed);
    }
}

/// Handle to the background HUD supervisor owned by `worker_loop`.
pub struct HudSensor {
    shared: Arc<SharedHudConfig>,
    thread: Option<JoinHandle<()>>,
}

impl HudSensor {
    pub fn start(settings: &HudSettings) -> Self {
        let shared = Arc::new(SharedHudConfig::from_settings(settings));
        let worker_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("discodex-hud-supervisor".into())
            .spawn(move || supervisor_loop(&worker_shared))
            .map_err(|error| crate::log_line(&format!("HUD supervisor failed to start: {error}")))
            .ok();
        Self { shared, thread }
    }

    pub fn update(&self, settings: &HudSettings) {
        self.shared.update(settings);
        self.wake();
    }

    fn wake(&self) {
        if let Some(thread) = &self.thread {
            thread.thread().unpark();
        }
    }

    pub fn resume(&self) {
        self.shared.resume.store(true, Ordering::Release);
        self.wake();
    }

    /// Triggers a non-activating brief HUD peek when an agent finishes or needs user input.
    pub fn trigger_auto_peek(&self) {
        if !self.shared.enabled.load(Ordering::Relaxed)
            || !self.shared.auto_peek.load(Ordering::Relaxed)
        {
            return;
        }
        self.shared.peek.store(true, Ordering::Release);
        self.wake();
    }
}

impl Drop for HudSensor {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.wake();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

const STABLE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(SUPERVISOR_POLL_MS);

fn retry_delay(failures: u32) -> Duration {
    (POLL * (1 << failures.saturating_sub(1).min(5))).min(STABLE)
}

fn should_resume(message: bool, since_poll: Duration, since_resume: Duration) -> bool {
    // Modern Standby can pause desktop threads without a power broadcast.
    (message || since_poll >= STABLE) && since_resume >= Duration::from_secs(10)
}

fn stop_child(mut child: Child) {
    // Only terminate the process we spawned, even if its window disappeared
    // or the graphics thread stopped pumping WM_CLOSE.
    let start = Instant::now();
    loop {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        crate::dashboard::close_hud_window(Some(child.id()));
        if start.elapsed() >= Duration::from_secs(3) {
            crate::log_line(&format!(
                "HUD pid={} did not close, stopping it",
                child.id()
            ));
            if child.kill().is_ok() {
                let _ = child.wait();
            }
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn supervisor_loop(shared: &SharedHudConfig) {
    let mut child: Option<Child> = None;
    let mut last_poll = Instant::now();
    let mut last_resume: Option<Instant> = None;
    let mut launched = last_poll;
    let mut retry_at = last_poll;
    let mut failures = 0;
    loop {
        let now = Instant::now();
        let resume = should_resume(
            shared.resume.swap(false, Ordering::AcqRel),
            now.duration_since(last_poll),
            last_resume.map_or(Duration::MAX, |t| now.duration_since(t)),
        );
        last_poll = now;
        let stop = shared.stop.load(Ordering::Relaxed);
        let enabled = shared.enabled.load(Ordering::Relaxed);
        if resume || stop || !enabled {
            if resume {
                last_resume = Some(now);
                crate::log_line(&format!(
                    "resume detected, refreshing HUD (enabled={enabled})"
                ));
            }
            if let Some(process) = child.take() {
                stop_child(process);
            } else if stop || !enabled {
                crate::dashboard::close_hud_window(None);
            }
            failures = 0;
            retry_at = now;
        }
        if stop {
            return;
        }
        if !enabled {
            shared.peek.store(false, Ordering::Relaxed);
        } else {
            let open = crate::dashboard::is_hud_open();
            if let Some(process) = &mut child {
                let age = now.duration_since(launched);
                let failure = match process.try_wait() {
                    Ok(Some(status)) => Some(format!("exited ({status})")),
                    Err(error) => Some(format!("status unavailable ({error})")),
                    Ok(None) if !open && age >= STABLE => Some("has no window".into()),
                    Ok(None) => None,
                };
                if let Some(reason) = failure {
                    if age >= STABLE {
                        failures = 0;
                    }
                    failures += 1;
                    let delay = retry_delay(failures);
                    crate::log_line(&format!(
                        "HUD pid={} {reason}, retry in {delay:?}",
                        process.id()
                    ));
                    if let Some(process) = child.take() {
                        stop_child(process);
                    }
                    retry_at = now + delay;
                }
            }
            if open {
                if shared.peek.swap(false, Ordering::AcqRel) {
                    crate::dashboard::signal_hud_peek();
                }
            } else if child.is_none() && now >= retry_at {
                let peek = shared.peek.swap(false, Ordering::AcqRel);
                match crate::dashboard::spawn_hud(peek) {
                    Ok(process) => {
                        crate::log_line(&format!("HUD launched pid={}", process.id()));
                        launched = now;
                        child = Some(process);
                    }
                    Err(error) => {
                        failures += 1;
                        retry_at = now + retry_delay(failures);
                        crate::log_line(&format!("Could not start top-edge HUD: {error}"));
                    }
                }
            }
        }
        thread::park_timeout(POLL);
    }
}

pub(crate) fn is_in_hot_zone(x: i32, y: i32, left: i32, top: i32, right: i32) -> bool {
    if y < top || y > top + HOT_ZONE_HEIGHT_PX {
        return false;
    }
    let center_x = left + (right - left) / 2;
    (x - center_x).abs() <= HOT_ZONE_HALF_WIDTH_PX
}

#[derive(Debug, Default)]
pub(crate) struct EdgeDwellTracker {
    dwell_start_ms: Option<i64>,
    last_trigger_ms: i64,
    armed: bool,
}

impl EdgeDwellTracker {
    pub(crate) fn new() -> Self {
        Self {
            dwell_start_ms: None,
            last_trigger_ms: i64::MIN / 4,
            armed: true,
        }
    }

    pub(crate) fn progress(&self, now_ms: i64, delay_ms: u64) -> f32 {
        let Some(start) = self.dwell_start_ms else {
            return 0.0;
        };
        let threshold = delay_ms.clamp(MIN_DWELL_MS, MAX_DWELL_MS) as f32;
        (now_ms.saturating_sub(start).max(0) as f32 / threshold).clamp(0.0, 1.0)
    }

    pub(crate) fn tick(
        &mut self,
        in_hot_zone: bool,
        suppressed: bool,
        hud_open: bool,
        now_ms: i64,
        delay_ms: u64,
    ) -> bool {
        if hud_open {
            self.dwell_start_ms = None;
            self.armed = false;
            return false;
        }
        if suppressed {
            self.dwell_start_ms = None;
            return false;
        }
        if !in_hot_zone {
            self.dwell_start_ms = None;
            self.armed = true;
            return false;
        }
        if !self.armed {
            return false;
        }
        let start = *self.dwell_start_ms.get_or_insert(now_ms);
        let threshold = delay_ms.clamp(MIN_DWELL_MS, MAX_DWELL_MS) as i64;
        if now_ms.saturating_sub(start) >= threshold
            && now_ms.saturating_sub(self.last_trigger_ms) >= RETRIGGER_COOLDOWN_MS
        {
            self.armed = false;
            self.dwell_start_ms = None;
            self.last_trigger_ms = now_ms;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_handles_standby_and_merges_paired_power_broadcasts() {
        assert!(!should_resume(false, POLL, Duration::MAX));
        assert!(should_resume(true, POLL, Duration::MAX));
        assert!(!should_resume(true, POLL, Duration::from_secs(2)));
        assert!(should_resume(
            false,
            Duration::from_secs(3600),
            Duration::MAX
        ));
    }

    #[test]
    fn crash_retries_back_off_and_remain_bounded() {
        assert_eq!(retry_delay(1), POLL);
        assert_eq!(retry_delay(2), POLL * 2);
        assert_eq!(retry_delay(100), Duration::from_secs(30));
    }

    #[test]
    fn hot_zone_matches_top_center_bezel_only() {
        // 1920x1080 primary monitor: center x = 960, hot zone x in [820, 1100], y in [0, 6]
        assert!(is_in_hot_zone(960, 0, 0, 0, 1920));
        assert!(is_in_hot_zone(820, 6, 0, 0, 1920));
        assert!(is_in_hot_zone(1100, 3, 0, 0, 1920));
        assert!(!is_in_hot_zone(819, 0, 0, 0, 1920));
        assert!(!is_in_hot_zone(1101, 0, 0, 0, 1920));
        assert!(!is_in_hot_zone(960, 7, 0, 0, 1920));
        // Secondary monitor shifted right: [1920, 3840), top = 0 -> center = 2880
        assert!(is_in_hot_zone(2880, 2, 1920, 0, 3840));
        assert!(!is_in_hot_zone(2000, 2, 1920, 0, 3840));
    }

    #[test]
    fn dwell_ignores_flybys_and_requires_exit_before_rearm() {
        let mut tracker = EdgeDwellTracker::new();
        // Quick fly-by (300ms < 480ms): never fires.
        assert!(!tracker.tick(true, false, false, 1_000, 480));
        assert!(!tracker.tick(true, false, false, 1_300, 480));
        assert!(tracker.progress(1_300, 480) > 0.5);
        assert!(!tracker.tick(false, false, false, 1_350, 480));
        assert_eq!(tracker.progress(1_350, 480), 0.0);

        // Sustained dwell (480ms): fires once.
        assert!(!tracker.tick(true, false, false, 2_000, 480));
        assert!(!tracker.tick(true, false, false, 2_479, 480));
        assert!(tracker.tick(true, false, false, 2_480, 480));

        // Staying in zone does not re-trigger while disarmed.
        assert!(!tracker.tick(true, false, false, 4_000, 480));

        // Leaving the zone rearms, and once past cooldown a fresh dwell triggers again.
        assert!(!tracker.tick(false, false, false, 4_100, 480));
        assert!(!tracker.tick(true, false, false, 4_200, 480));
        assert!(tracker.tick(true, false, false, 4_680, 480));
    }

    #[test]
    fn suppression_and_open_hud_prevent_triggers() {
        let mut tracker = EdgeDwellTracker::new();
        assert!(!tracker.tick(true, false, false, 1_000, 480));
        // Mouse drag / fullscreen resets dwell.
        assert!(!tracker.tick(true, true, false, 1_400, 480));
        assert!(!tracker.tick(true, false, false, 1_600, 480));
        assert!(tracker.tick(true, false, false, 2_080, 480));

        // Open HUD disarms until user leaves edge.
        assert!(!tracker.tick(true, false, true, 5_000, 480));
        assert!(!tracker.tick(true, false, false, 6_000, 480));
        assert!(!tracker.tick(false, false, false, 6_100, 480));
        assert!(!tracker.tick(true, false, false, 6_200, 480));
        assert!(tracker.tick(true, false, false, 6_680, 480));
    }
}
