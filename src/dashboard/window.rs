use std::{
    io,
    os::windows::process::CommandExt,
    process::{Child, Command as ProcessCommand},
    sync::{Mutex, OnceLock},
};

use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, POINT, RECT,
            WAIT_OBJECT_0, WPARAM,
        },
        Graphics::{
            Dwm::{
                DWM_WINDOW_CORNER_PREFERENCE, DWMNCRP_DISABLED, DWMWA_BORDER_COLOR,
                DWMWA_COLOR_NONE, DWMWA_NCRENDERING_POLICY, DWMWA_WINDOW_CORNER_PREFERENCE,
                DWMWCP_DONOTROUND, DWMWCP_ROUND, DwmSetWindowAttribute,
            },
            Gdi::{
                GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
                MonitorFromRect,
            },
        },
        System::Threading::{CreateEventW, CreateMutexW, SetEvent, WaitForSingleObject},
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON},
            Shell::{
                QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
                SHQueryUserNotificationState,
            },
            WindowsAndMessaging::{
                FindWindowW, GWL_EXSTYLE, GWL_STYLE, GetCursorPos, GetWindowLongW, GetWindowRect,
                HWND_TOPMOST, PostMessageW, SW_HIDE, SW_RESTORE, SW_SHOWNOACTIVATE,
                SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
                SetForegroundWindow, SetWindowLongW, SetWindowPos, ShowWindow, WM_CLOSE,
                WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
                WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
            },
        },
    },
    core::w,
};

pub fn show() -> io::Result<()> {
    show_with_args(&["--usage"])
}

pub fn show_presence() -> io::Result<()> {
    show_with_args(&["--usage", "--presence"])
}

pub fn show_workbench() -> io::Result<()> {
    crate::usage_cache::nudge_local_preloader();
    if focus_window_title(w!("Discodex Workbench")) {
        return Ok(());
    }
    ProcessCommand::new(std::env::current_exe()?)
        .args(["--workbench"])
        .creation_flags(0x08000000)
        .spawn()?;
    Ok(())
}

pub fn is_hud_open() -> bool {
    // SAFETY: Static null-terminated UTF-16 title passed to Win32 `FindWindowW`.
    unsafe { FindWindowW(None, w!("Discodex HUD")).is_ok() }
}

pub fn show_hud(peek: bool) -> io::Result<()> {
    if is_hud_open() {
        return Ok(());
    }
    let mut cmd = ProcessCommand::new(std::env::current_exe()?);
    cmd.arg("--hud");
    if peek {
        cmd.arg("--peek");
    }
    cmd.creation_flags(0x08000000).spawn()?;
    Ok(())
}

pub fn acquire_hud_mutex() -> windows::core::Result<Option<UsageMutex>> {
    // SAFETY: `CreateMutexW` takes a static null-terminated UTF-16 name and returns an owned handle.
    unsafe {
        let handle = CreateMutexW(None, false, w!("Local\\Discodex.Hud"))?;
        let guard = UsageMutex(handle);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(None);
        }
        Ok(Some(guard))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct HudMonitor {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub scale: f32,
}

impl HudMonitor {
    /// Captures monitor bounds and DPI scale for the monitor currently under the cursor.
    pub fn for_cursor() -> Self {
        unsafe {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return Self {
                    left: 0,
                    top: 0,
                    right: 1920,
                    scale: 1.0,
                };
            }
            let (mut dx, mut dy) = (96, 96);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let scale = dx.max(96) as f32 / 96.0;
            let rc = info.rcMonitor;
            Self {
                left: rc.left,
                top: rc.top,
                right: rc.right,
                scale,
            }
        }
    }

    pub fn top_center_rect(
        &self,
        logical_w: f32,
        logical_h: f32,
        top_offset_y: f32,
    ) -> (i32, i32, i32, i32) {
        let w = (logical_w * self.scale).round().max(1.0) as i32;
        let h = (logical_h * self.scale).round().max(1.0) as i32;
        let x = self.left + ((self.right - self.left) - w) / 2;
        let y = self.top + (top_offset_y * self.scale).round() as i32;
        (x, y, w, h)
    }
}

pub fn close_hud_window() {
    unsafe {
        if let Ok(hwnd) = FindWindowW(None, w!("Discodex HUD")) {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

pub struct HudPeekEvent(HANDLE);

impl HudPeekEvent {
    pub fn open_or_create() -> Option<Self> {
        unsafe { CreateEventW(None, false, false, w!("Local\\Discodex.Hud.Peek")).ok() }.map(Self)
    }

    pub fn poll_signaled(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
    }
}

impl Drop for HudPeekEvent {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub fn signal_hud_peek() {
    unsafe {
        if let Ok(handle) = CreateEventW(None, false, false, w!("Local\\Discodex.Hud.Peek")) {
            let _ = SetEvent(handle);
            let _ = CloseHandle(handle);
        }
    }
}

/// Applies non-activating, topmost, tool-window styles and borderless pure-alpha DWM attributes
/// to the `Discodex HUD` window so it composites with zero rectangular DWM shadow or backdrop.
pub fn configure_hud_window(
    monitor: &HudMonitor,
    logical_w: f32,
    logical_h: f32,
    top_offset_y: f32,
    click_through: bool,
) {
    unsafe {
        let Ok(hwnd) = FindWindowW(None, w!("Discodex HUD")) else {
            return;
        };
        // Strip WS_OVERLAPPED frame/caption bits so Windows 11 renders zero non-client box.
        let _ = SetWindowLongW(hwnd, GWL_STYLE, (WS_POPUP | WS_VISIBLE).0 as i32);

        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let mut desired = (ex_style | WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0)
            & !WS_EX_APPWINDOW.0;
        if click_through {
            desired |= WS_EX_TRANSPARENT.0;
        } else {
            desired &= !WS_EX_TRANSPARENT.0;
        }
        let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, desired as i32);

        let nc_disabled: i32 = DWMNCRP_DISABLED.0;
        let no_round: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_DONOTROUND;
        let no_border: u32 = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY,
            (&nc_disabled as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&no_round as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&no_border as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );

        let (x, y, w, h) = monitor.top_center_rect(logical_w, logical_h, top_offset_y);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            w,
            h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
        );
    }
}

/// Repositions, resizes, and updates click-through state of the HUD without stealing focus.
pub fn position_hud_window(
    monitor: &HudMonitor,
    logical_w: f32,
    logical_h: f32,
    top_offset_y: f32,
    click_through: bool,
) {
    unsafe {
        let Ok(hwnd) = FindWindowW(None, w!("Discodex HUD")) else {
            return;
        };
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let desired = if click_through {
            ex_style | WS_EX_TRANSPARENT.0
        } else {
            ex_style & !WS_EX_TRANSPARENT.0
        };
        if desired != ex_style {
            let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, desired as i32);
        }
        let (x, y, w, h) = monitor.top_center_rect(logical_w, logical_h, top_offset_y);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            w,
            h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

pub fn set_hud_visible(visible: bool) {
    unsafe {
        let Ok(hwnd) = FindWindowW(None, w!("Discodex HUD")) else {
            return;
        };
        let _ = ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
    }
}

/// Returns true when a fullscreen app/game/presentation is active or a mouse button is held
/// (e.g., Windows Snap window dragging) so the HUD stays out of the way.
pub fn is_hud_suppressed() -> bool {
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

/// Returns the monitor under the cursor and whether the cursor currently rests inside that
/// monitor's top-center bezel hot-zone (`center ± 140px`, `y <= top + 6px`).
pub fn cursor_bezel_state() -> (HudMonitor, bool) {
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_err() {
            return (HudMonitor::for_cursor(), false);
        }
        let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return (HudMonitor::for_cursor(), false);
        }
        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let scale = dx.max(96) as f32 / 96.0;
        let rc = info.rcMonitor;
        let hm = HudMonitor {
            left: rc.left,
            top: rc.top,
            right: rc.right,
            scale,
        };
        let in_zone = crate::hud_sensor::is_in_hot_zone(pt.x, pt.y, rc.left, rc.top, rc.right);
        (hm, in_zone)
    }
}

/// Ensures the HUD remains topmost without stealing focus.
#[allow(dead_code)]
pub fn keep_hud_topmost() {
    unsafe {
        let Ok(hwnd) = FindWindowW(None, w!("Discodex HUD")) else {
            return;
        };
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        );
    }
}

/// Returns true if the cursor is inside the visible island bounds (plus generous hover cushion)
/// or resting inside the top-center bezel strip above it.
pub fn is_cursor_near_island(
    monitor: &HudMonitor,
    island_w: f32,
    island_y: f32,
    island_h: f32,
    pad_logical: f32,
) -> bool {
    unsafe {
        let mut cursor = POINT::default();
        if GetCursorPos(&mut cursor).is_err() {
            return false;
        }
        let center_x = monitor.left + (monitor.right - monitor.left) / 2;
        let half_w = ((island_w * 0.5 + pad_logical) * monitor.scale).round() as i32;
        let bottom_y =
            monitor.top + ((island_y + island_h + pad_logical) * monitor.scale).round() as i32;
        cursor.x >= center_x - half_w
            && cursor.x <= center_x + half_w
            && cursor.y >= monitor.top
            && cursor.y <= bottom_y
    }
}

/// Returns true if the left mouse button is currently pressed (used to dismiss an expanded
/// non-activating HUD when the user clicks outside it).
pub fn is_primary_mouse_down() -> bool {
    unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 }
}

fn show_with_args(args: &[&str]) -> io::Result<()> {
    crate::usage_cache::nudge_local_preloader();
    static CHILD: OnceLock<Mutex<Option<Child>>> = OnceLock::new();
    let mut child = CHILD
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if focus_existing() {
        return Ok(());
    }
    if let Some(process) = child.as_mut()
        && process.try_wait()?.is_none()
    {
        return Ok(());
    }
    *child = Some(
        ProcessCommand::new(std::env::current_exe()?)
            .args(args)
            .creation_flags(0x08000000)
            .spawn()?,
    );
    Ok(())
}

pub fn focus_existing() -> bool {
    focus_window_title(w!("Discodex Usage"))
}

fn focus_window_title(title: windows::core::PCWSTR) -> bool {
    // SAFETY: Win32 window lookup and foreground focus on a null-terminated literal title.
    unsafe {
        if let Ok(hwnd) = FindWindowW(None, title) {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
            return true;
        }
    }
    false
}

unsafe fn apply_rounded_corners(hwnd: HWND) {
    let pref: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
    let border_color: u32 = 0x002F2D2B; // COLORREF 0x00BBGGRR matching BORDER_OUTER over BG_CANVAS
    // SAFETY: Caller passes a valid HWND; older Windows 10 builds cleanly return an ignored Err.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&pref as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&border_color as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

pub struct UsageMutex(HANDLE);

impl Drop for UsageMutex {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid mutex handle owned by this guard.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub fn acquire_usage_mutex(workbench: bool) -> windows::core::Result<Option<UsageMutex>> {
    let mutex_name = if workbench {
        w!("Local\\Discodex.Workbench")
    } else {
        w!("Local\\Discodex.Usage.Popup")
    };
    let window_title = if workbench {
        w!("Discodex Workbench")
    } else {
        w!("Discodex Usage")
    };
    // SAFETY: `CreateMutexW` takes a static null-terminated UTF-16 name and returns an owned handle.
    unsafe {
        let handle = CreateMutexW(None, false, mutex_name)?;
        let guard = UsageMutex(handle);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            focus_window_title(window_title);
            return Ok(None);
        }
        Ok(Some(guard))
    }
}

pub struct Placement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f32,
}

impl Placement {
    /// Computes initial window placement clamped to monitor work area (centered in Wide mode,
    /// near the mouse cursor in Compact mode).
    pub fn initial_for(logical_w: f32, logical_h: f32, center: bool) -> Self {
        // SAFETY: Win32 monitor/DPI queries using initialized structs and stack output variables.
        unsafe {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return Self {
                    x: 40,
                    y: 40,
                    width: logical_w as i32,
                    height: logical_h as i32,
                    scale: 1.0,
                };
            }
            let (mut dx, mut dy) = (96, 96);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let scale = dx.max(96) as f32 / 96.0;
            let work = info.rcWork;
            let margin = (10.0 * scale) as i32;
            let width =
                ((logical_w * scale) as i32).min((work.right - work.left - 2 * margin).max(1));
            let height =
                ((logical_h * scale) as i32).min((work.bottom - work.top - 2 * margin).max(1));
            let (raw_x, raw_y) = if center {
                (
                    work.left + ((work.right - work.left) - width) / 2,
                    work.top + ((work.bottom - work.top) - height) / 2,
                )
            } else {
                let mid_y = (work.top + work.bottom) / 2;
                (
                    cursor.x - width + (24.0 * scale) as i32,
                    if cursor.y < mid_y {
                        cursor.y + margin
                    } else {
                        cursor.y - height - margin
                    },
                )
            };
            let x = raw_x.clamp(
                work.left + margin,
                (work.right - width - margin).max(work.left + margin),
            );
            let y = raw_y.clamp(
                work.top + margin,
                (work.bottom - height - margin).max(work.top + margin),
            );
            Self {
                x,
                y,
                width,
                height,
                scale,
            }
        }
    }

    pub fn apply(&self) {
        // SAFETY: Repositions the existing Discodex Usage window using validated monitor coordinates.
        unsafe {
            if let Ok(hwnd) = FindWindowW(None, w!("Discodex Usage")) {
                apply_rounded_corners(hwnd);
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    self.x,
                    self.y,
                    self.width,
                    self.height,
                    SWP_SHOWWINDOW,
                );
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }

    /// Resizes the active popup via Win32 `SetWindowPos`, centering on the monitor work area when
    /// expanding to Wide mode and edge-clamping when returning to Compact mode.
    pub fn resize_active_window(logical_w: f32, logical_h: f32, center: bool) {
        // SAFETY: Queries current HWND rect/monitor info and resizes `Discodex Usage`.
        unsafe {
            let Ok(hwnd) = FindWindowW(None, w!("Discodex Usage")) else {
                return;
            };
            let mut rect = RECT::default();
            if GetWindowRect(hwnd, &mut rect).is_err() {
                return;
            }
            let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return;
            }
            let (mut dx, mut dy) = (96, 96);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let scale = dx.max(96) as f32 / 96.0;
            let work = info.rcWork;
            let margin = (10.0 * scale) as i32;
            let width =
                ((logical_w * scale) as i32).min((work.right - work.left - 2 * margin).max(1));
            let height =
                ((logical_h * scale) as i32).min((work.bottom - work.top - 2 * margin).max(1));

            let max_x = (work.right - width - margin).max(work.left + margin);
            let max_y = (work.bottom - height - margin).max(work.top + margin);
            let (preferred_x, preferred_y) = if center {
                (
                    work.left + ((work.right - work.left) - width) / 2,
                    work.top + ((work.bottom - work.top) - height) / 2,
                )
            } else {
                (
                    if rect.left + width > work.right - margin {
                        rect.right - width
                    } else {
                        rect.left
                    },
                    if rect.top + height > work.bottom - margin {
                        rect.bottom - height
                    } else {
                        rect.top
                    },
                )
            };
            let x = preferred_x.clamp(work.left + margin, max_x);
            let y = preferred_y.clamp(work.top + margin, max_y);

            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_SHOWWINDOW,
            );
        }
    }
}
