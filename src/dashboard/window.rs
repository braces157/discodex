use std::{
    collections::HashMap,
    io,
    os::windows::process::CommandExt,
    process::{Child, Command as ProcessCommand},
    sync::{Mutex, OnceLock},
};

use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, POINT,
            RECT, WAIT_OBJECT_0, WPARAM,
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
                QUERY_USER_NOTIFICATION_STATE, QUNS_BUSY, QUNS_PRESENTATION_MODE,
                QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
            },
            WindowsAndMessaging::{
                CallWindowProcW, DefWindowProcW, FindWindowW, GUI_INMOVESIZE, GUITHREADINFO,
                GWL_EXSTYLE, GWL_STYLE, GWLP_WNDPROC, GetCursorPos, GetGUIThreadInfo,
                GetSystemMetrics, GetWindowLongPtrW, GetWindowLongW, GetWindowRect,
                GetWindowThreadProcessId, HWND_TOPMOST, NCCALCSIZE_PARAMS, PostMessageW,
                SIZE_MINIMIZED, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SPI_GETCLIENTAREAANIMATION,
                SW_HIDE, SW_RESTORE, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE,
                SWP_SHOWWINDOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetForegroundWindow,
                SetWindowLongPtrW, SetWindowLongW, SetWindowPos, ShowWindow, SystemParametersInfoW,
                WM_CLOSE, WM_DPICHANGED, WM_NCCALCSIZE, WM_NCDESTROY, WM_SIZE, WNDPROC,
                WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
                WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
            },
        },
    },
    core::{BOOL, w},
};

/// Upper bound on sanitized GPUI swap-chain extents. GPUI 0.2.2 decodes `WM_SIZE` `lParam`
/// with unsigned `loword()`/`hiword()` and drops `DirectXRenderer`'s render target before
/// `ResizeBuffers`, so a wrapped negative extent (`-1i16` -> `65535`) or an absurdly large
/// allocation (`16384x16384` with 4x MSAA intermediates) fails `ResizeBuffers` and poisons
/// subsequent resizes.
const MAX_SAFE_SWAPCHAIN_DIM: i32 = 8_192;
const FALLBACK_MAX_SWAPCHAIN_DIM: i32 = 4_096;

fn max_safe_window_extents() -> (i32, i32) {
    // SAFETY: `GetSystemMetrics` reads read-only display metrics with no pointer arguments.
    unsafe {
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        let max_w = if vw > 0 {
            vw.clamp(1, MAX_SAFE_SWAPCHAIN_DIM)
        } else {
            FALLBACK_MAX_SWAPCHAIN_DIM
        };
        let max_h = if vh > 0 {
            vh.clamp(1, MAX_SAFE_SWAPCHAIN_DIM)
        } else {
            FALLBACK_MAX_SWAPCHAIN_DIM
        };
        (max_w, max_h)
    }
}

fn prev_wndprocs() -> &'static Mutex<HashMap<isize, isize>> {
    static MAP: OnceLock<Mutex<HashMap<isize, isize>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn sanitize_wm_size_lparam(lparam: isize, max_w: i32, max_h: i32) -> isize {
    let raw_w = (lparam as u16) as i16 as i32;
    let raw_h = ((lparam >> 16) as u16) as i16 as i32;
    let w = raw_w.clamp(1, max_w.max(1)) as u32;
    let h = raw_h.clamp(1, max_h.max(1)) as u32;
    (((h as usize) << 16) | (w as usize)) as isize
}

fn clamp_positive_rect(rect: RECT, max_w: i32, max_h: i32) -> RECT {
    let w = rect.right.saturating_sub(rect.left).clamp(1, max_w.max(1));
    let h = rect.bottom.saturating_sub(rect.top).clamp(1, max_h.max(1));
    RECT {
        left: rect.left,
        top: rect.top,
        right: rect.left.saturating_add(w),
        bottom: rect.top.saturating_add(h),
    }
}

unsafe extern "system" fn safe_resize_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let key = hwnd.0 as isize;
    let prev = {
        let mut map = prev_wndprocs()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if msg == WM_NCDESTROY {
            map.remove(&key)
        } else {
            map.get(&key).copied()
        }
    };
    let Some(prev_ptr) = prev.filter(|&ptr| ptr != 0) else {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };
    // SAFETY: `prev_ptr` was returned by `GetWindowLongPtrW`/`SetWindowLongPtrW(GWLP_WNDPROC)`.
    let prev_proc: WNDPROC = unsafe { std::mem::transmute(prev_ptr) };

    match msg {
        WM_SIZE if wparam.0 != SIZE_MINIMIZED as usize => {
            let (max_w, max_h) = max_safe_window_extents();
            let safe_lparam = LPARAM(sanitize_wm_size_lparam(lparam.0, max_w, max_h));
            unsafe { CallWindowProcW(prev_proc, hwnd, msg, wparam, safe_lparam) }
        }
        WM_DPICHANGED if lparam.0 != 0 => {
            let (max_w, max_h) = max_safe_window_extents();
            // SAFETY: Win32 passes a pointer to the suggested `RECT` in `WM_DPICHANGED`'s `lParam`.
            let mut clamped =
                unsafe { clamp_positive_rect(*(lparam.0 as *const RECT), max_w, max_h) };
            let safe_lparam = LPARAM((&mut clamped as *mut RECT) as isize);
            unsafe { CallWindowProcW(prev_proc, hwnd, msg, wparam, safe_lparam) }
        }
        WM_NCCALCSIZE if wparam.0 != 0 && lparam.0 != 0 => {
            let result = unsafe { CallWindowProcW(prev_proc, hwnd, msg, wparam, lparam) };
            let (max_w, max_h) = max_safe_window_extents();
            // SAFETY: When `wParam != 0`, Win32 passes a mutable `NCCALCSIZE_PARAMS` pointer.
            unsafe {
                let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                params.rgrc[0] = clamp_positive_rect(params.rgrc[0], max_w, max_h);
            }
            result
        }
        _ => unsafe { CallWindowProcW(prev_proc, hwnd, msg, wparam, lparam) },
    }
}

/// Subclasses a GPUI HWND to prevent negative or `> 16384` client extents from reaching GPUI
/// 0.2.2's `DirectXRenderer::resize`. Idempotent per HWND.
fn install_safe_resize_guard(hwnd: HWND) {
    let key = hwnd.0 as isize;
    let guard_ptr = safe_resize_wndproc as *const () as isize;
    let current = unsafe { GetWindowLongPtrW(hwnd, GWLP_WNDPROC) };
    if current == 0 || current == guard_ptr {
        return;
    }
    {
        let mut map = prev_wndprocs()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if map.contains_key(&key) {
            return;
        }
        map.insert(key, current);
    }
    let previous = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, guard_ptr) };
    let mut map = prev_wndprocs()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if previous == 0 {
        map.remove(&key);
    } else if previous != guard_ptr {
        map.insert(key, previous);
    }
}

pub fn install_workbench_resize_guard() {
    // SAFETY: Static null-terminated UTF-16 title passed to Win32 `FindWindowW`.
    unsafe {
        if let Ok(hwnd) = FindWindowW(None, w!("Discodex Workbench")) {
            install_safe_resize_guard(hwnd);
        }
    }
}

/// Whether "Animation effects" is on in Windows Settings.
pub fn animations_enabled() -> bool {
    let mut on = BOOL(1);
    // SAFETY: `SPI_GETCLIENTAREAANIMATION` writes one BOOL into the provided pointer.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut on).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_err() || on.as_bool()
}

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

pub fn spawn_hud(peek: bool) -> io::Result<Child> {
    let mut cmd = ProcessCommand::new(std::env::current_exe()?);
    cmd.arg("--hud");
    if peek {
        cmd.arg("--peek");
    }
    cmd.creation_flags(0x08000000).spawn()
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

pub fn close_hud_window(owner: Option<u32>) {
    unsafe {
        if let Ok(hwnd) = FindWindowW(None, w!("Discodex HUD")) {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if owner.is_some_and(|expected| pid != expected) {
                return;
            }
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
        install_safe_resize_guard(hwnd);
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

/// Instantaneous Win32 signals that indicate the top-edge HUD should stay out of the way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HudSuppressionSignal {
    /// Unambiguous fullscreen or presentation modes (`QUNS_RUNNING_D3D_FULL_SCREEN`,
    /// `QUNS_PRESENTATION_MODE`) that should hide the HUD immediately.
    pub immediate_fullscreen: bool,
    /// Signals that can fire briefly during normal desktop interaction (`QUNS_BUSY` or the
    /// foreground window entering Windows' move/size modal loop via `GUI_INMOVESIZE`) and
    /// require sustained onset before hiding the resting bar.
    pub transient_candidate: bool,
}

impl HudSuppressionSignal {
    pub const fn any(self) -> bool {
        self.immediate_fullscreen || self.transient_candidate
    }
}

fn classify_suppression_signal(
    in_move_size: bool,
    quns: Option<QUERY_USER_NOTIFICATION_STATE>,
) -> HudSuppressionSignal {
    let mut signal = HudSuppressionSignal {
        immediate_fullscreen: false,
        transient_candidate: in_move_size,
    };
    if let Some(state) = quns {
        match state {
            QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE => {
                signal.immediate_fullscreen = true;
            }
            QUNS_BUSY => {
                signal.transient_candidate = true;
            }
            _ => {}
        }
    }
    signal
}

/// Queries Win32 fullscreen/presentation state and whether the foreground thread is inside a
/// native window move/size modal loop (e.g., Windows Snap dragging). Ordinary clicks and
/// in-app drags do not set `GUI_INMOVESIZE`, so they never hide the resting bar.
pub fn hud_suppression_signal() -> HudSuppressionSignal {
    unsafe {
        let mut gui_info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let in_move_size = GetGUIThreadInfo(0, &mut gui_info).is_ok()
            && (gui_info.flags.contains(GUI_INMOVESIZE) || !gui_info.hwndMoveSize.0.is_null());
        let quns = SHQueryUserNotificationState().ok();
        classify_suppression_signal(in_move_size, quns)
    }
}

/// Returns true when a fullscreen app/game/presentation is active or a foreground window is
/// currently in a native move/size drag loop.
pub fn is_hud_suppressed() -> bool {
    hud_suppression_signal().any()
}

/// Returns true if either primary or secondary mouse button is currently held down.
/// Used to block top-edge hover-dwell unfurls during arbitrary drags without hiding the bar.
pub fn is_any_mouse_button_down() -> bool {
    unsafe {
        GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 || GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0
    }
}

/// Screen coordinates and scaling must come from the same cursor sample.
pub fn cursor_bezel_state() -> Option<(HudMonitor, i32, i32)> {
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_err() {
            return None;
        }
        let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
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
        Some((hm, pt.x, pt.y))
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
    let border_color: u32 = 0x002F2D2B; // COLORREF 0x00BBGGRR matching BORDER_OUTER over the window background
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
                install_safe_resize_guard(hwnd);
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

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Shell::{QUNS_ACCEPTS_NOTIFICATIONS, QUNS_APP, QUNS_QUIET_TIME};

    #[test]
    fn suppression_signal_classifies_move_size_and_quns_states() {
        assert_eq!(
            classify_suppression_signal(false, Some(QUNS_ACCEPTS_NOTIFICATIONS)),
            HudSuppressionSignal::default()
        );
        assert_eq!(
            classify_suppression_signal(false, Some(QUNS_APP)),
            HudSuppressionSignal::default()
        );
        assert_eq!(
            classify_suppression_signal(false, Some(QUNS_QUIET_TIME)),
            HudSuppressionSignal::default()
        );
        assert_eq!(
            classify_suppression_signal(false, None),
            HudSuppressionSignal::default()
        );

        let move_size = classify_suppression_signal(true, Some(QUNS_ACCEPTS_NOTIFICATIONS));
        assert!(!move_size.immediate_fullscreen);
        assert!(move_size.transient_candidate);
        assert!(move_size.any());

        let busy = classify_suppression_signal(false, Some(QUNS_BUSY));
        assert!(!busy.immediate_fullscreen);
        assert!(busy.transient_candidate);

        let d3d = classify_suppression_signal(false, Some(QUNS_RUNNING_D3D_FULL_SCREEN));
        assert!(d3d.immediate_fullscreen);
        assert!(!d3d.transient_candidate);

        let presentation = classify_suppression_signal(false, Some(QUNS_PRESENTATION_MODE));
        assert!(presentation.immediate_fullscreen);
        assert!(!presentation.transient_candidate);
    }

    #[test]
    fn sanitize_wm_size_clamps_wrapped_negative_and_oversized_dimensions() {
        // Exact lParam captured across all five HUD crash dumps (361 x -1i16 -> 65535).
        assert_eq!(
            sanitize_wm_size_lparam(0xffff_0169_u32 as isize, 3960, 1920),
            0x0001_0169
        );
        assert_eq!(
            sanitize_wm_size_lparam(0x0000_0000, 3960, 1920),
            0x0001_0001
        );
        assert_eq!(
            sanitize_wm_size_lparam(0xfffe_ffff_u32 as isize, 3960, 1920),
            0x0001_0001
        );
        assert_eq!(
            sanitize_wm_size_lparam(0x01f4_0169, 3960, 1920),
            0x01f4_0169
        );
        assert_eq!(
            sanitize_wm_size_lparam(((20_000_u32 << 16) | 18_000_u32) as isize, 3960, 1920),
            ((1920_u32 << 16) | 3960_u32) as isize
        );
    }

    #[test]
    fn clamp_positive_rect_repairs_inverted_and_oversized_bounds() {
        let inverted = clamp_positive_rect(
            RECT {
                left: -720,
                top: 0,
                right: -359,
                bottom: -1,
            },
            3960,
            1920,
        );
        assert_eq!(
            (inverted.left, inverted.top, inverted.right, inverted.bottom),
            (-720, 0, -359, 1)
        );

        let oversized = clamp_positive_rect(
            RECT {
                left: 100,
                top: 200,
                right: 25_000,
                bottom: 30_000,
            },
            3960,
            1920,
        );
        assert_eq!(oversized.right - oversized.left, 3960);
        assert_eq!(oversized.bottom - oversized.top, 1920);
    }
}
