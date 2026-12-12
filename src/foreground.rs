use std::path::Path;

use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM},
        System::Threading::{
            AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        },
        UI::WindowsAndMessaging::{
            BringWindowToTop, EnumWindows, GetForegroundWindow, GetWindowTextW,
            GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_RESTORE, SetForegroundWindow,
            ShowWindow,
        },
    },
    core::{BOOL, PWSTR},
};

use crate::provider::Provider;

pub fn active_provider() -> Option<Provider> {
    let window = unsafe { GetForegroundWindow() };
    if window.is_invalid() {
        return None;
    }
    let executable = foreground_executable(window)?;
    if let Some(provider) = Provider::from_executable(&executable) {
        // Log-backed providers are independent of focus. Skip reading their titles.
        return (!provider.has_session_tracking()).then_some(provider);
    }
    let title = foreground_title(window);
    Provider::from_window(&executable, &title).filter(|provider| !provider.has_session_tracking())
}

fn foreground_executable(window: windows::Win32::Foundation::HWND) -> Option<String> {
    unsafe {
        let mut process_id = 0_u32;
        GetWindowThreadProcessId(window, Some(&mut process_id));
        if process_id == 0 {
            return None;
        }

        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id).ok()?;
        let mut stack_buf = [0_u16; 512];
        let mut length = stack_buf.len() as u32;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(stack_buf.as_mut_ptr()),
            &mut length,
        );
        let path = if result.is_ok() {
            let _ = CloseHandle(process);
            String::from_utf16_lossy(&stack_buf[..length as usize])
        } else {
            let mut heap_buf = vec![0_u16; 32_768];
            let mut heap_len = heap_buf.len() as u32;
            let retry = QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(heap_buf.as_mut_ptr()),
                &mut heap_len,
            );
            let _ = CloseHandle(process);
            retry.ok()?;
            String::from_utf16_lossy(&heap_buf[..heap_len as usize])
        };
        Path::new(&path)
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_string)
    }
}

fn foreground_title(window: windows::Win32::Foundation::HWND) -> String {
    let mut buffer = vec![0_u16; 1024];
    let length = unsafe { GetWindowTextW(window, &mut buffer) };
    if length <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buffer[..length as usize])
    }
}

/// Finds and brings the most relevant open window for `provider_slug` (and optional `project`)
/// to the foreground, restoring it if minimized. Returns `true` if a matching window was focused.
pub fn focus_provider_window(provider_slug: &str, project: &str) -> bool {
    let target_provider = Provider::from_config_key(provider_slug);
    let own_pid = std::process::id();

    struct SearchState<'a> {
        provider: Option<Provider>,
        provider_slug: &'a str,
        project: &'a str,
        own_pid: u32,
        best: Option<(u32, HWND)>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let state = unsafe { &mut *(lparam.0 as *mut SearchState<'_>) };
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let mut pid = 0_u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == 0 || pid == state.own_pid {
            return BOOL(1);
        }
        let title = foreground_title(hwnd);
        if title.trim().is_empty() {
            return BOOL(1);
        }
        let Some(exe) = foreground_executable(hwnd) else {
            return BOOL(1);
        };
        let score = score_candidate_window(
            state.provider,
            state.provider_slug,
            state.project,
            &exe,
            &title,
        );
        if score > 0 && state.best.is_none_or(|(best_score, _)| score > best_score) {
            state.best = Some((score, hwnd));
        }
        BOOL(1)
    }

    let mut state = SearchState {
        provider: target_provider,
        provider_slug,
        project,
        own_pid,
        best: None,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut state as *mut _ as isize));
    }

    let Some((_, target_hwnd)) = state.best else {
        return false;
    };
    focus_hwnd(target_hwnd);
    true
}

fn focus_hwnd(target: HWND) {
    unsafe {
        if IsIconic(target).as_bool() {
            let _ = ShowWindow(target, SW_RESTORE);
        }
        let fg = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if !fg.is_invalid() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let target_tid = GetWindowThreadProcessId(target, None);
        let attached_fg =
            fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
        let attached_target = target_tid != 0
            && target_tid != cur_tid
            && target_tid != fg_tid
            && AttachThreadInput(cur_tid, target_tid, true).as_bool();

        let _ = BringWindowToTop(target);
        let _ = SetForegroundWindow(target);

        if attached_target {
            let _ = AttachThreadInput(cur_tid, target_tid, false);
        }
        if attached_fg {
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }
    }
}

fn score_candidate_window(
    provider: Option<Provider>,
    provider_slug: &str,
    project: &str,
    exe: &str,
    title: &str,
) -> u32 {
    let exe_lower = exe.to_ascii_lowercase();
    let title_lower = title.to_ascii_lowercase();
    let project_clean = project.trim().to_ascii_lowercase();
    let has_specific_project = !project_clean.is_empty()
        && project_clean != "ai session"
        && project_clean != "private workspace";
    let title_has_project = has_specific_project && title_lower.contains(&project_clean);

    if let Some(target) = provider
        && (Provider::from_executable(exe) == Some(target)
            || Provider::from_window(exe, title) == Some(target)
            || (target == Provider::ClaudeCode
                && Provider::from_executable(exe) == Some(Provider::Claude)))
    {
        return if title_has_project { 100 } else { 85 };
    }

    let is_host_app = matches!(
        exe_lower.as_str(),
        "windowsterminal.exe"
            | "wt.exe"
            | "wezterm-gui.exe"
            | "alacritty.exe"
            | "pwsh.exe"
            | "powershell.exe"
            | "cmd.exe"
            | "code.exe"
            | "code - insiders.exe"
            | "cursor.exe"
            | "windsurf.exe"
            | "zed.exe"
            | "idea64.exe"
            | "rider64.exe"
            | "pycharm64.exe"
            | "webstorm64.exe"
            | "rustrover64.exe"
    );

    let slug_token = provider_slug.split('-').next().unwrap_or("");
    let title_has_provider = !slug_token.is_empty() && title_lower.contains(slug_token);

    if is_host_app && title_has_provider && title_has_project {
        return 75;
    }
    if is_host_app && title_has_project {
        return 60;
    }
    if is_host_app && title_has_provider {
        return 50;
    }
    if title_has_project {
        return 35;
    }
    if is_host_app && matches!(exe_lower.as_str(), "windowsterminal.exe" | "code.exe") {
        return 15;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_exact_app_window_with_matching_project() {
        let t3_exact = score_candidate_window(
            Some(Provider::T3Code),
            "t3-code",
            "Discodex",
            "T3 Code.exe",
            "Discodex — T3 Code",
        );
        let t3_other = score_candidate_window(
            Some(Provider::T3Code),
            "t3-code",
            "Discodex",
            "T3 Code.exe",
            "OtherRepo — T3 Code",
        );
        let browser = score_candidate_window(
            Some(Provider::T3Code),
            "t3-code",
            "Discodex",
            "chrome.exe",
            "Discodex PR - Google Chrome",
        );
        assert!(t3_exact > t3_other);
        assert!(t3_other > browser);
    }

    #[test]
    fn routes_cli_agents_to_matching_terminal_or_ide_window() {
        let wt_match = score_candidate_window(
            Some(Provider::ClaudeCode),
            "claude-code",
            "Discodex",
            "WindowsTerminal.exe",
            "claude · Discodex",
        );
        let code_match = score_candidate_window(
            Some(Provider::ClaudeCode),
            "claude-code",
            "Discodex",
            "Code.exe",
            "hud.rs - Discodex - Visual Studio Code",
        );
        let unrelated = score_candidate_window(
            Some(Provider::ClaudeCode),
            "claude-code",
            "Discodex",
            "notepad.exe",
            "notes.txt - Notepad",
        );
        assert!(wt_match > code_match);
        assert!(code_match > 0);
        assert_eq!(unrelated, 0);
    }

    #[test]
    fn focuses_dsh_next_desktop_window_for_deepseek_harness() {
        let dsh_exact = score_candidate_window(
            Some(Provider::DeepSeekHarness),
            "deepseek-harness",
            "Discodex",
            "DSH NEXT.exe",
            "Discodex — DSH NEXT",
        );
        let dsh_other = score_candidate_window(
            Some(Provider::DeepSeekHarness),
            "deepseek-harness",
            "Discodex",
            "DSH NEXT.exe",
            "DSH NEXT",
        );
        let term = score_candidate_window(
            Some(Provider::DeepSeekHarness),
            "deepseek-harness",
            "Discodex",
            "WindowsTerminal.exe",
            "Discodex",
        );
        assert_eq!(dsh_exact, 100);
        assert_eq!(dsh_other, 85);
        assert!(dsh_other > term);
    }

    #[test]
    fn focuses_claude_desktop_window_for_claude_code() {
        let claude_exact = score_candidate_window(
            Some(Provider::ClaudeCode),
            "claude-code",
            "Discodex",
            "claude.exe",
            "Discodex — Claude",
        );
        let claude_plain = score_candidate_window(
            Some(Provider::ClaudeCode),
            "claude-code",
            "Discodex",
            "claude.exe",
            "Claude",
        );
        let code_same_project = score_candidate_window(
            Some(Provider::ClaudeCode),
            "claude-code",
            "Discodex",
            "Code.exe",
            "hud.rs - Discodex - Visual Studio Code",
        );
        assert_eq!(claude_exact, 100);
        assert_eq!(claude_plain, 85);
        assert!(claude_plain > code_same_project);
    }
}
