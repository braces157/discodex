//! Lightweight Win32 top-edge dwell sensor for the Dynamic Island HUD.
//!
//! When the HUD is enabled, this background thread watches cursor position every
//! ~40ms with negligible CPU cost and spawns `discodex --hud` once the cursor
//! rests in the top-center bezel (`~280px × 6px` on the active monitor) for
//! `hover_delay_ms`. Automatically suppresses during fullscreen apps/games and
//! while a mouse button is held (e.g., Windows Snap window dragging).

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use windows::Win32::{
    Foundation::POINT,
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON},
        Shell::{
            QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
            SHQueryUserNotificationState,
        },
        WindowsAndMessaging::GetCursorPos,
    },
};

use crate::config::HudSettings;

const POLL_ENABLED_MS: u64 = 40;
const POLL_DISABLED_MS: u64 = 250;
const HOT_ZONE_HALF_WIDTH_PX: i32 = 140;
const HOT_ZONE_HEIGHT_PX: i32 = 6;
const MIN_DWELL_MS: u64 = 120;
const MAX_DWELL_MS: u64 = 2_000;
const RETRIGGER_COOLDOWN_MS: i64 = 1_200;

struct SharedHudConfig {
    enabled: AtomicBool,
    hover_delay_ms: AtomicU64,
    auto_peek: AtomicBool,
    stop: AtomicBool,
}

impl SharedHudConfig {
    fn from_settings(settings: &HudSettings) -> Self {
        Self {
            enabled: AtomicBool::new(settings.enabled),
            hover_delay_ms: AtomicU64::new(settings.hover_delay_ms),
            auto_peek: AtomicBool::new(settings.auto_peek),
            stop: AtomicBool::new(false),
        }
    }

    fn update(&self, settings: &HudSettings) {
        self.enabled.store(settings.enabled, Ordering::Relaxed);
        self.hover_delay_ms
            .store(settings.hover_delay_ms, Ordering::Relaxed);
        self.auto_peek.store(settings.auto_peek, Ordering::Relaxed);
    }
}

/// Handle to the background top-edge dwell sensor owned by `worker_loop`.
pub struct HudSensor {
    shared: Arc<SharedHudConfig>,
    thread: Option<JoinHandle<()>>,
}

impl HudSensor {
    pub fn start(settings: &HudSettings) -> Self {
        let shared = Arc::new(SharedHudConfig::from_settings(settings));
        let worker_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("discodex-hud-sensor".into())
            .spawn(move || sensor_loop(&worker_shared))
            .ok();
        Self { shared, thread }
    }

    pub fn update(&self, settings: &HudSettings) {
        self.shared.update(settings);
    }

    /// Triggers a non-activating brief HUD peek when an agent finishes or needs user input.
    pub fn trigger_auto_peek(&self) {
        if !self.shared.enabled.load(Ordering::Relaxed)
            || !self.shared.auto_peek.load(Ordering::Relaxed)
        {
            return;
        }
        if is_suppressed() || crate::dashboard::is_hud_open() {
            return;
        }
        if let Err(error) = crate::dashboard::show_hud(true) {
            crate::log_line(&format!("Could not show HUD auto-peek: {error}"));
        }
    }
}

impl Drop for HudSensor {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn sensor_loop(shared: &SharedHudConfig) {
    let mut tracker = EdgeDwellTracker::new();
    while !shared.stop.load(Ordering::Relaxed) {
        if !shared.enabled.load(Ordering::Relaxed) {
            tracker.reset();
            thread::sleep(Duration::from_millis(POLL_DISABLED_MS));
            continue;
        }

        let delay_ms = shared.hover_delay_ms.load(Ordering::Relaxed);
        let hud_open = crate::dashboard::is_hud_open();
        let suppressed = is_suppressed();
        let in_zone = !suppressed && !hud_open && cursor_in_top_center_hot_zone();

        if tracker.tick(in_zone, suppressed, hud_open, crate::now_ms(), delay_ms)
            && let Err(error) = crate::dashboard::show_hud(false)
        {
            crate::log_line(&format!("Could not show top-edge HUD: {error}"));
        }

        thread::sleep(Duration::from_millis(POLL_ENABLED_MS));
    }
}

fn is_suppressed() -> bool {
    unsafe {
        if GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 || GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0 {
            return true;
        }
        if let Ok(state) = SHQueryUserNotificationState()
            && matches!(
                state,
                QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE
            )
        {
            return true;
        }
    }
    false
}

fn cursor_in_top_center_hot_zone() -> bool {
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_err() {
        return false;
    }
    let monitor = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_invalid() {
        return false;
    }
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return false;
    }
    let rc = info.rcMonitor;
    is_in_hot_zone(pt.x, pt.y, rc.left, rc.top, rc.right)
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

    pub(crate) fn reset(&mut self) {
        self.dwell_start_ms = None;
        self.armed = true;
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
        assert!(!tracker.tick(false, false, false, 1_350, 480));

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
