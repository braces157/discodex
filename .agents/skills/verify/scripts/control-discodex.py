#!/usr/bin/env python3
"""Verification driver for Discodex (Windows native CLI + GPUI windows).

Manages isolated APPDATA/fixture staging, health checks, CLI execution with
evidence capture, GPUI window lifecycle + screenshots, and PID-scoped cleanup
that preserves proof artifacts outside the disposable run directory.
"""

from __future__ import annotations

import argparse
import ctypes
import ctypes.wintypes as wintypes
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

REPO_ROOT = Path(__file__).resolve().parents[4]
RELEASE_EXE = REPO_ROOT / "target" / "release" / "discodex.exe"
VERIFY_DIAGNOSTICS_SCRIPT = REPO_ROOT / "tools" / "verify_release_diagnostics.py"

SYNCHRONIZE = 0x00100000
WM_CLOSE = 0x0010

MUTEX_BY_TITLE = {
    "Discodex Usage": r"Local\Discodex.Usage.Popup",
    "Discodex Workbench": r"Local\Discodex.Workbench",
    "Discodex HUD": r"Local\Discodex.Hud",
}

ALL_MUTEXES = {
    "tray": r"Local\Discodex.SingleInstance",
    "usage_popup": r"Local\Discodex.Usage.Popup",
    "workbench": r"Local\Discodex.Workbench",
    "hud": r"Local\Discodex.Hud",
}


def is_mutex_held(name: str) -> bool:
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.OpenMutexW.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.LPCWSTR]
    kernel32.OpenMutexW.restype = wintypes.HANDLE
    kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel32.CloseHandle.restype = wintypes.BOOL
    handle = kernel32.OpenMutexW(SYNCHRONIZE, False, name)
    if handle:
        kernel32.CloseHandle(handle)
        return True
    return False


def find_window_by_title(title: str) -> int:
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    user32.FindWindowW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR]
    user32.FindWindowW.restype = wintypes.HWND
    hwnd = user32.FindWindowW(None, title)
    return int(hwnd) if hwnd else 0


def window_pid(hwnd: int) -> int:
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
    user32.GetWindowThreadProcessId.restype = wintypes.DWORD
    pid = wintypes.DWORD(0)
    user32.GetWindowThreadProcessId(wintypes.HWND(hwnd), ctypes.byref(pid))
    return int(pid.value)


def is_window_visible(hwnd: int) -> bool:
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    user32.IsWindowVisible.argtypes = [wintypes.HWND]
    user32.IsWindowVisible.restype = wintypes.BOOL
    return bool(user32.IsWindowVisible(wintypes.HWND(hwnd)))


def post_close(hwnd: int) -> None:
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
    user32.PostMessageW.restype = wintypes.BOOL
    user32.PostMessageW(wintypes.HWND(hwnd), WM_CLOSE, 0, 0)


def is_pid_alive(pid: int) -> bool:
    PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
    STILL_ACTIVE = 259
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.GetExitCodeProcess.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
    kernel32.GetExitCodeProcess.restype = wintypes.BOOL
    kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel32.CloseHandle.restype = wintypes.BOOL
    handle = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not handle:
        return False
    try:
        code = wintypes.DWORD(0)
        if not kernel32.GetExitCodeProcess(handle, ctypes.byref(code)):
            return False
        return int(code.value) == STILL_ACTIVE
    finally:
        kernel32.CloseHandle(handle)


def terminate_pid(pid: int) -> None:
    PROCESS_TERMINATE = 0x0001
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.TerminateProcess.argtypes = [wintypes.HANDLE, wintypes.UINT]
    kernel32.TerminateProcess.restype = wintypes.BOOL
    kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel32.CloseHandle.restype = wintypes.BOOL
    handle = kernel32.OpenProcess(PROCESS_TERMINATE, False, pid)
    if handle:
        try:
            kernel32.TerminateProcess(handle, 1)
        finally:
            kernel32.CloseHandle(handle)


def load_state(run_dir: Path) -> dict:
    state_path = run_dir / "state.json"
    if not state_path.exists():
        raise SystemExit(f"Run state not found at {state_path}. Run 'launch' first.")
    return json.loads(state_path.read_text(encoding="utf-8"))


def save_state(run_dir: Path, state: dict) -> None:
    (run_dir / "state.json").write_text(json.dumps(state, indent=2), encoding="utf-8")


def build_isolated_env(state: dict) -> dict[str, str]:
    env = os.environ.copy()
    env["APPDATA"] = state["appdata_dir"]
    env["CODEX_HOME"] = state["codex_home"]
    env["CLAUDE_CONFIG_DIR"] = state["claude_dir"]
    env["DSH_HOME"] = state["dsh_home"]
    env["DEEPSEEK_HARNESS_HOME"] = state["dsh_home"]
    return env


def ensure_inside_evidence(evidence_dir: Path, rel_path: str) -> Path:
    dest = (evidence_dir / rel_path).resolve()
    root = evidence_dir.resolve()
    try:
        dest.relative_to(root)
    except ValueError as exc:
        raise SystemExit(f"--save path must stay inside evidence dir ({root}): {rel_path}") from exc
    dest.parent.mkdir(parents=True, exist_ok=True)
    return dest


def seed_fixtures(appdata_dir: Path, fixtures_dir: Path) -> dict[str, str]:
    discodex_dir = appdata_dir / "Discodex"
    discodex_dir.mkdir(parents=True, exist_ok=True)

    config_toml = (
        'discord_application_id = ""\n'
        'secondary_discord_application_id = ""\n'
        "enabled = false\n"
        "start_with_windows = false\n"
        "foreground_detection = false\n"
        "dual_presence = true\n"
        "provider_priority = []\n\n"
        "[privacy]\n"
        "share_reasoning = false\n"
        "show_project_names = true\n"
        "show_file_names = true\n\n"
        "[hud]\n"
        "enabled = false\n"
        "hover_delay_ms = 240\n"
        "auto_peek = false\n"
        "sound = false\n"
    )
    (discodex_dir / "config.toml").write_text(config_toml, encoding="utf-8")

    now_ms = int(time.time() * 1000)
    live_snapshot = {
        "updated_at_ms": now_ms,
        "active": [
            {
                "id": "verify-active-1",
                "provider_slug": "codex",
                "provider_name": "Codex",
                "project": "discodex-verify-fixture",
                "project_stack": "Rust",
                "current_file": "main.rs",
                "current_language": "Rust",
                "activity": "Running verification checks",
                "phase": "Running tools",
                "agent": "gpt-5.4",
                "started_at_ms": now_ms - 45_000,
                "last_activity_ms": now_ms - 1_000,
                "active_tools_count": 1,
                "steps": [
                    {"title": "Build release binary", "status": "done"},
                    {"title": "Run isolated checks", "status": "in_progress"},
                    {"title": "Capture proof artifacts", "status": "pending"},
                ],
            }
        ],
        "recent_completed": [
            {
                "id": "verify-done-1",
                "provider_slug": "claude-code",
                "provider_name": "Claude Code",
                "project": "discodex-verify-fixture",
                "agent": "claude-sonnet-4-6",
                "started_at_ms": now_ms - 180_000,
                "completed_at_ms": now_ms - 60_000,
                "duration_ms": 120_000,
                "steps": [
                    {"title": "Review diff", "status": "done"},
                ],
            }
        ],
    }
    (discodex_dir / "live-agents.json").write_text(
        json.dumps(live_snapshot, indent=2), encoding="utf-8"
    )

    codex_home = fixtures_dir / "codex"
    codex_sessions = codex_home / "sessions"
    codex_sessions.mkdir(parents=True, exist_ok=True)
    claude_dir = fixtures_dir / "claude"
    (claude_dir / "projects").mkdir(parents=True, exist_ok=True)
    dsh_home = fixtures_dir / "dsh"
    (dsh_home / "sessions").mkdir(parents=True, exist_ok=True)

    now_iso = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    meta_line = json.dumps(
        {
            "timestamp": now_iso,
            "type": "session_meta",
            "payload": {
                "id": "verify-codex-session-1",
                "cwd": r"C:\verify\discodex-verify-fixture",
                "model": "gpt-5.4",
            },
        }
    )
    token_line = json.dumps(
        {
            "timestamp": now_iso,
            "type": "event_msg",
            "payload": {
                "type": "token_count",
                "info": {
                    "model": "gpt-5.4",
                    "total_token_usage": {
                        "input_tokens": 12_000,
                        "cached_input_tokens": 4_000,
                        "output_tokens": 1_500,
                    },
                },
            },
        }
    )
    (codex_sessions / "rollout-verify-fixture.jsonl").write_text(
        f"{meta_line}\n{token_line}\n", encoding="utf-8"
    )

    return {
        "codex_home": str(codex_home),
        "claude_dir": str(claude_dir),
        "dsh_home": str(dsh_home),
    }


def cmd_launch(args: argparse.Namespace) -> int:
    run_dir = Path(args.run_dir).resolve()
    evidence_dir = Path(args.evidence_dir).resolve()
    try:
        evidence_dir.relative_to(run_dir)
        raise SystemExit(
            f"--evidence-dir ({evidence_dir}) must NOT be inside --run-dir ({run_dir}) "
            "so cleanup preserves proof artifacts."
        )
    except ValueError:
        pass

    if args.build or not RELEASE_EXE.exists():
        build = subprocess.run(
            ["cargo", "build", "--release"],
            cwd=str(REPO_ROOT),
            capture_output=True,
            text=True,
        )
        if build.returncode != 0:
            sys.stderr.write(build.stdout)
            sys.stderr.write(build.stderr)
            return build.returncode

    if not RELEASE_EXE.exists():
        raise SystemExit(f"Release binary missing at {RELEASE_EXE}")

    run_dir.mkdir(parents=True, exist_ok=True)
    evidence_dir.mkdir(parents=True, exist_ok=True)

    bin_dir = run_dir / "bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    staged_exe = bin_dir / "discodex.exe"
    shutil.copy2(RELEASE_EXE, staged_exe)

    appdata_dir = run_dir / "appdata"
    fixtures_dir = run_dir / "fixtures"
    fixture_paths = seed_fixtures(appdata_dir, fixtures_dir)

    git_rev = subprocess.run(
        ["git", "rev-parse", "--short", "HEAD"],
        cwd=str(REPO_ROOT),
        capture_output=True,
        text=True,
    )
    state = {
        "ready": True,
        "repo_root": str(REPO_ROOT),
        "git_head": git_rev.stdout.strip() if git_rev.returncode == 0 else "unknown",
        "run_dir": str(run_dir),
        "evidence_dir": str(evidence_dir),
        "bin_path": str(staged_exe),
        "source_bin_path": str(RELEASE_EXE),
        "source_bin_size": RELEASE_EXE.stat().st_size,
        "source_bin_mtime": RELEASE_EXE.stat().st_mtime,
        "appdata_dir": str(appdata_dir),
        **fixture_paths,
        "spawned": [],
    }
    save_state(run_dir, state)
    print(json.dumps(state, indent=2))
    return 0


def cmd_doctor(args: argparse.Namespace) -> int:
    run_dir = Path(args.run_dir).resolve()
    state = load_state(run_dir)
    issues: list[str] = []

    staged_exe = Path(state["bin_path"])
    if not staged_exe.exists():
        issues.append(f"Staged binary missing: {staged_exe}")
    elif RELEASE_EXE.exists():
        src_stat = RELEASE_EXE.stat()
        if src_stat.st_size != state.get("source_bin_size") or abs(
            src_stat.st_mtime - state.get("source_bin_mtime", 0)
        ) > 1.0:
            issues.append(
                "Staged binary is stale relative to target/release/discodex.exe; re-run launch."
            )

    live_appdata = os.environ.get("APPDATA", "")
    if live_appdata and Path(state["appdata_dir"]).resolve() == Path(live_appdata).resolve():
        issues.append("Isolated APPDATA points to live user APPDATA!")

    config_path = Path(state["appdata_dir"]) / "Discodex" / "config.toml"
    if not config_path.exists():
        issues.append(f"Isolated config.toml missing: {config_path}")

    evidence_dir = Path(state["evidence_dir"]).resolve()
    if not evidence_dir.exists():
        issues.append(f"Evidence dir missing: {evidence_dir}")
    else:
        try:
            evidence_dir.relative_to(run_dir)
            issues.append("Evidence dir is inside run_dir and would be deleted by cleanup.")
        except ValueError:
            pass

    mutexes = {k: is_mutex_held(v) for k, v in ALL_MUTEXES.items()}

    diag_ok = False
    diag_excerpt = ""
    if staged_exe.exists():
        proc = subprocess.run(
            [str(staged_exe), "--diagnostics"],
            env=build_isolated_env(state),
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=60,
        )
        diag_excerpt = "\n".join(proc.stdout.splitlines()[:8])
        if proc.returncode != 0:
            issues.append(f"--diagnostics exited with {proc.returncode}: {proc.stderr.strip()}")
        elif "Discodex diagnostics" not in proc.stdout or "Presence enabled: false" not in proc.stdout:
            issues.append("--diagnostics did not reflect isolated config (Presence enabled: false)")
        else:
            diag_ok = True

    report = {
        "healthy": len(issues) == 0,
        "git_head": state.get("git_head"),
        "bin_path": str(staged_exe),
        "appdata_dir": state["appdata_dir"],
        "evidence_dir": str(evidence_dir),
        "mutexes_held": mutexes,
        "diagnostics_ok": diag_ok,
        "diagnostics_excerpt": diag_excerpt,
        "issues": issues,
    }
    print(json.dumps(report, indent=2))
    return 0 if report["healthy"] else 1


def cmd_cli(args: argparse.Namespace) -> int:
    run_dir = Path(args.run_dir).resolve()
    state = load_state(run_dir)
    cli_args = list(args.cli_args)
    if cli_args and cli_args[0] == "--":
        cli_args = cli_args[1:]
    if not cli_args:
        raise SystemExit("Pass Discodex CLI flags after '--', e.g. -- --diagnostics")

    cmd = [state["bin_path"], *cli_args]
    proc = subprocess.run(
        cmd,
        env=build_isolated_env(state),
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=args.timeout,
    )
    record = {
        "command": cmd,
        "args": cli_args,
        "exit_code": proc.returncode,
        "stdout": proc.stdout,
        "stderr": proc.stderr,
        "appdata_dir": state["appdata_dir"],
        "captured_at_utc": datetime.now(timezone.utc).isoformat(),
    }
    if args.save:
        dest = ensure_inside_evidence(Path(state["evidence_dir"]), args.save)
        dest.write_text(json.dumps(record, indent=2), encoding="utf-8")
        record["saved_to"] = str(dest)

    print(json.dumps(record, indent=2))
    return proc.returncode


def cmd_release_console_check(args: argparse.Namespace) -> int:
    run_dir = Path(args.run_dir).resolve()
    state = load_state(run_dir)
    cmd = [sys.executable, str(VERIFY_DIAGNOSTICS_SCRIPT), state["bin_path"]]
    proc = subprocess.run(
        cmd,
        cwd=str(REPO_ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=90,
    )
    record = {
        "command": cmd,
        "exit_code": proc.returncode,
        "stdout": proc.stdout,
        "stderr": proc.stderr,
        "captured_at_utc": datetime.now(timezone.utc).isoformat(),
    }
    if args.save:
        dest = ensure_inside_evidence(Path(state["evidence_dir"]), args.save)
        dest.write_text(json.dumps(record, indent=2), encoding="utf-8")
        record["saved_to"] = str(dest)
    print(json.dumps(record, indent=2))
    return proc.returncode


def cmd_open_window(args: argparse.Namespace) -> int:
    run_dir = Path(args.run_dir).resolve()
    state = load_state(run_dir)
    win_args = list(args.win_args)
    if win_args and win_args[0] == "--":
        win_args = win_args[1:]
    if not win_args:
        raise SystemExit("Pass GPUI window flags after '--', e.g. -- --usage --wide --pin")

    mutex_name = MUTEX_BY_TITLE.get(args.title)
    if mutex_name and is_mutex_held(mutex_name):
        raise SystemExit(
            f"Refusing to launch '{args.title}': mutex {mutex_name} is already held "
            "by another Discodex window. Close it or skip this window entry point."
        )

    cmd = [state["bin_path"], *win_args]
    proc = subprocess.Popen(cmd, env=build_isolated_env(state))
    state.setdefault("spawned", []).append(
        {"pid": proc.pid, "title": args.title, "args": win_args}
    )
    save_state(run_dir, state)

    deadline = time.monotonic() + args.timeout
    hwnd = 0
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise SystemExit(
                f"Window process PID {proc.pid} exited early with code {proc.returncode}"
            )
        candidate = find_window_by_title(args.title)
        if candidate and window_pid(candidate) == proc.pid and is_window_visible(candidate):
            hwnd = candidate
            break
        time.sleep(0.15)

    if not hwnd:
        raise SystemExit(
            f"Timed out waiting for visible window '{args.title}' owned by PID {proc.pid}"
        )

    # Give GPUI a brief beat to paint the initial frame.
    time.sleep(0.6)
    print(
        json.dumps(
            {
                "opened": True,
                "pid": proc.pid,
                "title": args.title,
                "hwnd": hwnd,
                "args": win_args,
            },
            indent=2,
        )
    )
    return 0


def cmd_screenshot(args: argparse.Namespace) -> int:
    run_dir = Path(args.run_dir).resolve()
    state = load_state(run_dir)
    dest = ensure_inside_evidence(Path(state["evidence_dir"]), args.save)

    hwnd = find_window_by_title(args.title)
    if not hwnd:
        raise SystemExit(f"Window not found: {args.title}")
    owner = window_pid(hwnd)
    tracked_pids = {entry["pid"] for entry in state.get("spawned", [])}
    if owner not in tracked_pids:
        raise SystemExit(
            f"Refusing to screenshot '{args.title}' (PID {owner}): not spawned by this run."
        )

    ps_script = r"""
param([long]$HwndVal, [string]$OutPath)
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class WinCapture {
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hWnd, IntPtr hdcBlt, uint nFlags);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
}
"@
$hwnd = [IntPtr]$HwndVal
$rect = New-Object WinCapture+RECT
if (-not [WinCapture]::GetWindowRect($hwnd, [ref]$rect)) { throw "GetWindowRect failed" }
$w = $rect.Right - $rect.Left
$h = $rect.Bottom - $rect.Top
if ($w -le 0 -or $h -le 0) { throw "Invalid window size ${w}x${h}" }
$bmp = New-Object System.Drawing.Bitmap($w, $h)
$g = [System.Drawing.Graphics]::FromImage($bmp)
try {
    $hdc = $g.GetHdc()
    $ok = [WinCapture]::PrintWindow($hwnd, $hdc, 2)
    $g.ReleaseHdc($hdc)
    if (-not $ok) {
        [WinCapture]::SetForegroundWindow($hwnd) | Out-Null
        Start-Sleep -Milliseconds 150
        $g.CopyFromScreen($rect.Left, $rect.Top, 0, 0, $bmp.Size)
    }
    $bmp.Save($OutPath, [System.Drawing.Imaging.ImageFormat]::Png)
    Write-Output "$w $h"
} finally {
    $g.Dispose()
    $bmp.Dispose()
}
"""
    proc = subprocess.run(
        [
            "powershell",
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            ps_script,
            "-HwndVal",
            str(hwnd),
            "-OutPath",
            str(dest),
        ],
        capture_output=True,
        text=True,
        timeout=30,
    )
    if proc.returncode != 0 or not dest.exists() or dest.stat().st_size == 0:
        raise SystemExit(
            f"Screenshot failed (exit {proc.returncode}): {proc.stdout} {proc.stderr}"
        )
    dims = proc.stdout.strip().splitlines()[-1] if proc.stdout.strip() else ""
    print(
        json.dumps(
            {
                "saved_to": str(dest),
                "bytes": dest.stat().st_size,
                "dimensions": dims,
                "title": args.title,
                "pid": owner,
            },
            indent=2,
        )
    )
    return 0


def close_tracked_processes(state: dict, target_pid: int | None = None) -> list[dict]:
    results = []
    remaining = []
    for entry in state.get("spawned", []):
        pid = int(entry["pid"])
        if target_pid is not None and pid != target_pid:
            remaining.append(entry)
            continue
        title = entry.get("title", "")
        if is_pid_alive(pid):
            if title:
                hwnd = find_window_by_title(title)
                if hwnd and window_pid(hwnd) == pid:
                    post_close(hwnd)
            deadline = time.monotonic() + 5.0
            while time.monotonic() < deadline and is_pid_alive(pid):
                time.sleep(0.1)
            forced = False
            if is_pid_alive(pid):
                terminate_pid(pid)
                forced = True
                time.sleep(0.2)
            results.append({"pid": pid, "title": title, "closed": not is_pid_alive(pid), "forced": forced})
        else:
            results.append({"pid": pid, "title": title, "closed": True, "already_exited": True})
    state["spawned"] = remaining
    return results


def cmd_close_window(args: argparse.Namespace) -> int:
    run_dir = Path(args.run_dir).resolve()
    state = load_state(run_dir)
    closed = close_tracked_processes(state, args.pid)
    save_state(run_dir, state)
    print(json.dumps({"closed": closed}, indent=2))
    return 0


def cmd_cleanup(args: argparse.Namespace) -> int:
    run_dir = Path(args.run_dir).resolve()
    evidence_dir: Path | None = None
    closed: list[dict] = []

    if (run_dir / "state.json").exists():
        state = load_state(run_dir)
        evidence_dir = Path(state["evidence_dir"]).resolve()
        closed = close_tracked_processes(state)

    removed_run_dir = False
    if run_dir.exists():
        for _ in range(10):
            try:
                shutil.rmtree(run_dir)
                removed_run_dir = True
                break
            except PermissionError:
                time.sleep(0.25)

    preserved_files: list[str] = []
    if evidence_dir and evidence_dir.exists():
        preserved_files = sorted(
            str(p.relative_to(evidence_dir)) for p in evidence_dir.rglob("*") if p.is_file()
        )

    print(
        json.dumps(
            {
                "closed_processes": closed,
                "removed_run_dir": removed_run_dir,
                "run_dir": str(run_dir),
                "evidence_dir": str(evidence_dir) if evidence_dir else None,
                "preserved_evidence_files": preserved_files,
            },
            indent=2,
        )
    )
    return 0 if removed_run_dir or not run_dir.exists() else 1


def main() -> int:
    if sys.platform != "win32":
        raise SystemExit("Discodex verification requires Windows.")

    parser = argparse.ArgumentParser(description="Discodex verification harness")
    sub = parser.add_subparsers(dest="command", required=True)

    p_launch = sub.add_parser("launch", help="Stage binary, seed isolated APPDATA/fixtures")
    p_launch.add_argument("--run-dir", required=True)
    p_launch.add_argument("--evidence-dir", required=True)
    p_launch.add_argument("--build", action="store_true", help="Run cargo build --release first")
    p_launch.set_defaults(func=cmd_launch)

    p_doc = sub.add_parser("doctor", help="Read-only health and isolation check")
    p_doc.add_argument("--run-dir", required=True)
    p_doc.set_defaults(func=cmd_doctor)

    p_cli = sub.add_parser("cli", help="Run Discodex CLI flags under isolated env")
    p_cli.add_argument("--run-dir", required=True)
    p_cli.add_argument("--save", help="Relative path inside evidence_dir to save JSON transcript")
    p_cli.add_argument("--timeout", type=int, default=60)
    p_cli.add_argument("cli_args", nargs=argparse.REMAINDER)
    p_cli.set_defaults(func=cmd_cli)

    p_cons = sub.add_parser(
        "release-console-check",
        help="Run tools/verify_release_diagnostics.py on the staged release binary",
    )
    p_cons.add_argument("--run-dir", required=True)
    p_cons.add_argument("--save", help="Relative path inside evidence_dir to save JSON transcript")
    p_cons.set_defaults(func=cmd_release_console_check)

    p_open = sub.add_parser("open-window", help="Launch a GPUI window with isolated APPDATA")
    p_open.add_argument("--run-dir", required=True)
    p_open.add_argument("--title", required=True, choices=sorted(MUTEX_BY_TITLE.keys()))
    p_open.add_argument("--timeout", type=float, default=15.0)
    p_open.add_argument("win_args", nargs=argparse.REMAINDER)
    p_open.set_defaults(func=cmd_open_window)

    p_shot = sub.add_parser("screenshot", help="Capture PNG of a tracked GPUI window")
    p_shot.add_argument("--run-dir", required=True)
    p_shot.add_argument("--title", required=True, choices=sorted(MUTEX_BY_TITLE.keys()))
    p_shot.add_argument("--save", required=True, help="Relative .png path inside evidence_dir")
    p_shot.set_defaults(func=cmd_screenshot)

    p_close = sub.add_parser("close-window", help="Close GPUI window(s) started by this run")
    p_close.add_argument("--run-dir", required=True)
    p_close.add_argument("--pid", type=int)
    p_close.set_defaults(func=cmd_close_window)

    p_clean = sub.add_parser("cleanup", help="Close tracked PIDs and remove run_dir, preserving evidence")
    p_clean.add_argument("--run-dir", required=True)
    p_clean.set_defaults(func=cmd_cleanup)

    args = parser.parse_args()
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
