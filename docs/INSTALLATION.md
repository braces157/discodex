# Installation

Discodex is a portable Windows application. It does not require an installer, a local web server, or a Discodex account.

## Requirements

- Windows 10 or Windows 11
- Discord Desktop
- At least one supported AI app, editor, or coding agent

Discord Rich Presence uses Discord's local IPC connection, so Discord Desktop must be installed and running for activity to appear.

## Install from a GitHub release

1. Open the [latest GitHub release](https://github.com/braces157/discodex/releases/latest).
2. Download `discodex.exe`.
3. Move it to a location you want to keep, for example `%LOCALAPPDATA%\Programs\Discodex\discodex.exe`.
4. Run the executable.
5. Confirm the Discodex icon appears in the Windows notification area.

The first run creates `%APPDATA%\Discodex\config.toml`.

Windows may show a reputation/SmartScreen warning for unsigned community builds. Verify that the executable came from this repository's release page before running it.

## Quiet launch from a local build

The included PowerShell launcher starts the executable directly without opening a console window:

```powershell
pwsh -NoLogo -NoProfile -NonInteractive -WindowStyle Hidden -File .\tools\start-discodex.ps1
```

It uses `discodex.exe` beside the script when present, otherwise `target\release\discodex.exe` in this checkout. Pass `-ExecutablePath "C:\path\to\discodex.exe"` to select another local copy. A Windows shortcut to this command gives you a double-click launcher. The launcher runs with your current user permissions and does not change Windows security settings or the executable's signing status. Startup errors are still shown in a dialog.

If a build folder has a **Low Mandatory Level** security label, executables in that folder also launch at Low integrity. Windows can then block access to Discord's IPC pipe even though both apps belong to the same user. Install the app in a normal per-user folder such as `%LOCALAPPDATA%\Programs\Discodex` with the standard Medium integrity label. Administrator access is not required. `icacls path\to\discodex.exe` displays the executable's label.

## Start with Windows

Right-click the tray icon and enable **Start with Windows**. Discodex writes a per-user startup entry under the standard Windows `Run` registry key.

Disable the same menu item to remove that entry.

The tray automatically refreshes its top bar after standby and restarts a crashed HUD with a delay of up to 30 seconds. Check `%APPDATA%\Discodex\discodex.log` for HUD process IDs, exit codes and resume events.

For an installed copy, run `tools\discodex.ps1 install -WakeRecovery` to add a per-user Windows task that checks for a lost tray on wake and unlock. It runs only while you are signed in. Recovery requires **Start with Windows**, the matching enabled Windows startup entry and a leftover tray PID file. Choosing **Exit** removes that file. To remove the task, delete **Discodex Wake Recovery** for your account in Task Scheduler.

## Build from source

Install Rust 1.85 or newer, then run:

```powershell
git clone https://github.com/braces157/discodex.git
cd discodex
cargo test
cargo build --release
```

The resulting executable is:

```text
target\release\discodex.exe
```

To embed a different Discord application ID in the binary:

```powershell
$env:DISCODEX_DISCORD_APPLICATION_ID = "YOUR_APPLICATION_ID"
cargo build --release
```

The application ID is a public Discord application identifier, not an authentication secret.

## Updating

For portable builds, exit Discodex from the tray menu, replace `discodex.exe` with the newer version, and launch it again. Runtime settings are stored separately in `%APPDATA%\Discodex`, so replacing the executable does not remove your configuration.

