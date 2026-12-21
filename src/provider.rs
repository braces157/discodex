use std::path::{Path, PathBuf};

macro_rules! providers {
    ($($variant:ident => ($name:literal, $slug:literal)),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Provider { $($variant),+ }

        impl Provider {
            pub const ALL: [Self; 32] = [$(Self::$variant),+];

            pub fn display_name(self) -> &'static str {
                match self { $(Self::$variant => $name),+ }
            }

            pub const fn logo_slug(self) -> &'static str {
                match self { $(Self::$variant => $slug),+ }
            }

            pub const fn logo_url(self) -> &'static str {
                match self {
                    $(Self::$variant => concat!(
                        "https://raw.githubusercontent.com/braces157/discodex/main/assets/logos/",
                        $slug, ".png"
                    )),+
                }
            }
        }
    };
}

// Slugs are both config keys and asset names in tools/logos/build.py.
providers! {
    Codex => ("OpenAI Codex", "codex"),
    ClaudeCode => ("Claude Code", "claude-code"),
    DeepSeekHarness => ("DeepSeek Harness", "deepseek-harness"),
    ChatGpt => ("ChatGPT", "chatgpt"),
    Claude => ("Claude", "claude"),
    Gemini => ("Google Gemini", "gemini"),
    Cursor => ("Cursor", "cursor"),
    Windsurf => ("Windsurf", "windsurf"),
    Antigravity => ("Google Antigravity", "antigravity"),
    Trae => ("Trae", "trae"),
    Kiro => ("Kiro", "kiro"),
    Zed => ("Zed AI", "zed"),
    OpenCode => ("OpenCode", "opencode"),
    Aider => ("Aider", "aider"),
    GitHubCopilot => ("GitHub Copilot", "github-copilot"),
    Cline => ("Cline", "cline"),
    RooCode => ("Roo Code", "roo-code"),
    Continue => ("Continue", "continue"),
    Perplexity => ("Perplexity", "perplexity"),
    MicrosoftCopilot => ("Microsoft Copilot", "microsoft-copilot"),
    Poe => ("Poe", "poe"),
    GeminiCli => ("Gemini CLI", "gemini-cli"),
    QwenCode => ("Qwen Code", "qwen-code"),
    CopilotCli => ("GitHub Copilot CLI", "copilot-cli"),
    FactoryDroid => ("Factory Droid", "factory-droid"),
    Goose => ("Goose", "goose"),
    Crush => ("Crush", "crush"),
    KiloCode => ("Kilo Code", "kilo-code"),
    JetBrains => ("Junie", "junie"),
    Amp => ("Amp", "amp"),
    T3Code => ("T3 Code", "t3-code"),
    ZCode => ("ZCode", "zcode"),
}

impl Provider {
    pub fn from_config_key(key: &str) -> Option<Self> {
        let normalized = key.trim();
        if normalized.is_empty() {
            return None;
        }
        if normalized.eq_ignore_ascii_case("jetbrains") {
            return Some(Self::JetBrains);
        }
        Self::ALL.into_iter().find(|provider| {
            provider.logo_slug().eq_ignore_ascii_case(normalized)
                || provider.display_name().eq_ignore_ascii_case(normalized)
        })
    }

    /// True when the provider's presence comes from its local activity store.
    ///
    /// Providers with a complete session adapter are excluded from focused-app
    /// detection: their presence comes exclusively from session activity.
    ///
    /// Providers that also had a focused-app fallback (Cursor, Kiro, Cline,
    /// Roo Code, OpenCode) keep it: their session adapter adds detail, but a
    /// focused editor without a live session still reports activity.
    pub fn has_session_tracking(self) -> bool {
        matches!(
            self,
            Self::Codex
                | Self::ClaudeCode
                | Self::DeepSeekHarness
                | Self::Antigravity
                | Self::GeminiCli
                | Self::QwenCode
                | Self::CopilotCli
                | Self::FactoryDroid
                | Self::Goose
                | Self::Crush
                | Self::KiloCode
                | Self::JetBrains
        )
    }

    pub fn default_activity(self) -> &'static str {
        match self {
            Self::Codex
            | Self::ClaudeCode
            | Self::DeepSeekHarness
            | Self::Antigravity
            | Self::GeminiCli
            | Self::QwenCode
            | Self::CopilotCli
            | Self::FactoryDroid
            | Self::Goose
            | Self::Crush
            | Self::KiloCode
            | Self::JetBrains
            | Self::OpenCode
            | Self::Aider
            | Self::T3Code
            | Self::ZCode => "Working with coding agent",
            Self::Cursor
            | Self::Windsurf
            | Self::Trae
            | Self::Kiro
            | Self::Zed
            | Self::GitHubCopilot
            | Self::Cline
            | Self::RooCode
            | Self::Continue => "Working with AI editor",
            _ => "Using AI assistant",
        }
    }

    pub fn from_executable(executable: &str) -> Option<Self> {
        let name = executable.to_ascii_lowercase();
        let name = name.strip_suffix(".exe").unwrap_or(&name);
        match name {
            "chatgpt" => Some(Self::ChatGpt),
            "claude" => Some(Self::Claude),
            "claude-code" | "claudecode" => Some(Self::ClaudeCode),
            "deepseek harness" | "deepseek-harness" | "dsh" | "dsh next" | "dsh-next"
            | "dsh-desktop" | "dsh desktop" => Some(Self::DeepSeekHarness),
            "gemini" => Some(Self::Gemini),
            "cursor" => Some(Self::Cursor),
            "windsurf" => Some(Self::Windsurf),
            "antigravity" => Some(Self::Antigravity),
            "codex" => Some(Self::Codex),
            "trae" => Some(Self::Trae),
            "kiro" => Some(Self::Kiro),
            "zed" => Some(Self::Zed),
            "opencode" => Some(Self::OpenCode),
            "aider" => Some(Self::Aider),
            "githubcopilot" | "github-copilot" | "copilot-chat" => Some(Self::GitHubCopilot),
            "cline" => Some(Self::Cline),
            "roo" | "roocode" | "roo-code" => Some(Self::RooCode),
            "continue" => Some(Self::Continue),
            "perplexity" => Some(Self::Perplexity),
            "copilot" | "microsoftcopilot" => Some(Self::MicrosoftCopilot),
            "poe" => Some(Self::Poe),
            "geminicli" | "gemini-cli" => Some(Self::GeminiCli),
            "qwen" | "qwen-code" | "qwencode" => Some(Self::QwenCode),
            "copilot-cli" | "copilotcli" => Some(Self::CopilotCli),
            "droid" | "factory" | "factory-droid" => Some(Self::FactoryDroid),
            "goose" => Some(Self::Goose),
            "crush" => Some(Self::Crush),
            "kilo" | "kilocode" | "kilo-code" => Some(Self::KiloCode),
            "junie" => Some(Self::JetBrains),
            "amp" => Some(Self::Amp),
            "t3 code" | "t3-code" | "t3code" => Some(Self::T3Code),
            _ if name.starts_with("t3 code (") && name.ends_with(')') => Some(Self::T3Code),
            "zcode" | "zcode-cli" | "zcode-runtime-host" => Some(Self::ZCode),
            _ => None,
        }
    }

    pub fn from_window(executable: &str, title: &str) -> Option<Self> {
        if let Some(provider) = Self::from_executable(executable) {
            return Some(provider);
        }

        let title = title.trim().to_ascii_lowercase();
        if title.is_empty() {
            return None;
        }

        let at_edge =
            |name: &str| title_starts_or_is(&title, name) || title_ends_or_is(&title, name);
        if ["deepseek harness", "dsh next", "dsh"]
            .into_iter()
            .any(at_edge)
        {
            return Some(Self::DeepSeekHarness);
        }
        if at_edge("t3 code") || at_edge("t3 code (beta)") {
            return Some(Self::T3Code);
        }
        if at_edge("zcode") {
            return Some(Self::ZCode);
        }
        if title.contains("claude code") || title_starts_or_is(&title, "claude-code") {
            return Some(Self::ClaudeCode);
        }
        if at_edge("aider") {
            return Some(Self::Aider);
        }
        if at_edge("opencode") {
            return Some(Self::OpenCode);
        }
        if title.contains("openai codex") {
            return Some(Self::Codex);
        }

        // Terminal coding agents that share a brand with a web app
        if title == "gemini" || title_ends_or_is(&title, " - gemini") {
            return Some(Self::GeminiCli);
        }
        for (name, provider) in [
            ("qwen", Self::QwenCode),
            ("droid", Self::FactoryDroid),
            ("goose", Self::Goose),
            ("crush", Self::Crush),
        ] {
            if title == name
                || title
                    .strip_prefix(name)
                    .is_some_and(|rest| rest.starts_with(" - "))
            {
                return Some(provider);
            }
        }

        if title.contains("chatgpt.com") || title.contains("chat.openai.com") || at_edge("chatgpt")
        {
            return Some(Self::ChatGpt);
        }
        if title.contains("claude.ai") {
            return Some(Self::Claude);
        }
        if title.contains("gemini.google.com")
            || title.contains("google ai studio")
            || at_edge("google gemini")
        {
            return Some(Self::Gemini);
        }
        if title.contains("perplexity.ai") || at_edge("perplexity") {
            return Some(Self::Perplexity);
        }
        if title.contains("poe.com") {
            return Some(Self::Poe);
        }

        if title.contains("copilot.microsoft.com") || title.contains("microsoft copilot") {
            return Some(Self::MicrosoftCopilot);
        }
        if title.contains("github copilot") || title.contains("copilot chat") {
            return Some(Self::GitHubCopilot);
        }
        if title == "copilot" {
            return Some(Self::CopilotCli);
        }

        for (name, provider) in [
            ("cursor", Self::Cursor),
            ("windsurf", Self::Windsurf),
            ("trae", Self::Trae),
            ("kiro", Self::Kiro),
            ("zed", Self::Zed),
        ] {
            if title_ends_or_is(&title, name) {
                return Some(provider);
            }
        }
        if title.contains("roo code") || title.contains("roocode") {
            return Some(Self::RooCode);
        }
        if at_edge("cline") {
            return Some(Self::Cline);
        }
        if title.contains("continue.dev") || at_edge("continue") {
            return Some(Self::Continue);
        }

        None
    }
}

const TITLE_SEPARATORS: [&str; 6] = [" - ", " — ", " – ", " | ", " • ", " · "];

fn title_ends_or_is(title: &str, name: &str) -> bool {
    title.strip_suffix(name).is_some_and(|prefix| {
        prefix.is_empty() || TITLE_SEPARATORS.iter().any(|sep| prefix.ends_with(sep))
    })
}

fn title_starts_or_is(title: &str, name: &str) -> bool {
    title.strip_prefix(name).is_some_and(|suffix| {
        suffix.is_empty()
            || suffix.starts_with(": ")
            || TITLE_SEPARATORS.iter().any(|sep| suffix.starts_with(sep))
    })
}

/// How a provider exposes its local activity store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionStore {
    /// Append-only, newline-delimited log files. Tailed incrementally.
    LogFiles,
    /// A JSON document that is rewritten in place. Re-read and diffed.
    JsonFiles,
    /// A JSON lines file where a line can hold a snapshot of the whole
    /// conversation. Re-read and diffed per record.
    JsonLineSnapshot,
    /// A SQLite database. Polled for newly written rows.
    Sqlite,
}

#[derive(Debug, Clone)]
pub struct SessionSource {
    pub provider: Provider,
    pub root: PathBuf,
    pub store: SessionStore,
}

impl SessionSource {
    pub fn matches(&self, path: &Path) -> bool {
        let norm_path = normalize_path(path);
        let norm_root = normalize_path(&self.root);
        if !norm_path.starts_with(&norm_root) {
            return false;
        }
        match self.store {
            SessionStore::LogFiles => is_session_log(self.provider, path),
            SessionStore::JsonFiles | SessionStore::JsonLineSnapshot => {
                is_session_document(self.provider, path)
            }
            // SQLite databases are polled, not matched against file events.
            SessionStore::Sqlite => false,
        }
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    PathBuf::from(s.replace('/', "\\").to_ascii_lowercase())
}

/// Editors that keep extension state under `%APPDATA%\<app>\User\globalStorage`.
const VSCODE_APP_DIRS: [&str; 12] = [
    "Code",
    "Code - Insiders",
    "VSCodium",
    "Cursor",
    "Windsurf",
    "Trae",
    "Trae CN",
    "Kiro",
    "Void",
    "Positron",
    "Antigravity",
    "PearAI",
];

pub fn session_sources() -> Vec<SessionSource> {
    use Provider::*;
    use SessionStore::{JsonFiles, JsonLineSnapshot, LogFiles, Sqlite};

    let source = |provider, store, root| SessionSource {
        provider,
        root,
        store,
    };
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };

    let mut sources = vec![
        source(Codex, LogFiles, home.join(r".codex\sessions")),
        source(ClaudeCode, LogFiles, home.join(r".claude\projects")),
        source(
            DeepSeekHarness,
            LogFiles,
            deepseek_harness_sessions_dir(&home),
        ),
        source(
            Antigravity,
            LogFiles,
            home.join(r".gemini\antigravity\brain"),
        ),
        source(GeminiCli, JsonLineSnapshot, home.join(r".gemini\tmp")),
        source(QwenCode, LogFiles, home.join(r".qwen\projects")),
        source(CopilotCli, LogFiles, home.join(r".copilot\session-state")),
        source(FactoryDroid, LogFiles, home.join(r".factory\sessions")),
        source(Kiro, LogFiles, home.join(r".kiro\sessions")),
        source(Kiro, JsonFiles, home.join(r".kiro\sessions")),
        source(Cursor, LogFiles, home.join(r".cursor\projects")),
        source(Windsurf, LogFiles, home.join(r".windsurf\transcripts")),
        source(JetBrains, LogFiles, home.join(r".junie\sessions")),
        source(OpenCode, Sqlite, home.join(r".local\share\opencode")),
        source(KiloCode, Sqlite, home.join(r".local\share\kilo")),
        source(Continue, JsonFiles, home.join(r".continue\sessions")),
        source(T3Code, Sqlite, home.join(r".t3\userdata")),
        source(ZCode, Sqlite, home.join(r".zcode\cli\db")),
    ];

    let data = dirs::data_dir();
    let local_data = dirs::data_local_dir();
    if let Some(appdata) = &data {
        sources.push(source(Goose, Sqlite, appdata.join("Block").join("goose")));
    }

    if let Some(local) = &local_data {
        sources.push(source(Crush, Sqlite, local.join("crush")));
        sources.push(source(Zed, Sqlite, local.join("Zed").join("threads")));
    }

    if let Some(appdata) = data {
        for app in VSCODE_APP_DIRS {
            let global_storage = appdata.join(app).join("User").join("globalStorage");
            sources.push(source(
                RooCode,
                JsonFiles,
                global_storage.join("rooveterinaryinc.roo-cline"),
            ));
            sources.push(source(
                Cline,
                JsonFiles,
                global_storage.join("saoudrizwan.claude-dev"),
            ));
        }
    }

    // The parent of Cline 4's sessions folder also holds credentials.
    sources.push(source(Cline, JsonFiles, home.join(r".cline\data\sessions")));

    if let Some(local) = &local_data {
        sources.push(source(
            Amp,
            LogFiles,
            local.join("amp").join("logs").join("threads"),
        ));
    }

    // Aider writes its transcript into the working tree of the repository it
    // edits, so the common workspace folders are scanned for it.
    for candidate in aider_roots(&home) {
        sources.push(source(Aider, LogFiles, candidate));
    }

    sources
}

pub(crate) fn deepseek_harness_sessions_dir(home: &Path) -> PathBuf {
    std::env::var_os("DSH_HOME")
        .or_else(|| std::env::var_os("DEEPSEEK_HARNESS_HOME"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".dsh"))
        .join("sessions")
}

fn aider_roots(home: &Path) -> Vec<PathBuf> {
    let mut roots = vec![home.to_path_buf()];
    for name in [
        "Documents",
        "Desktop",
        "source",
        "repos",
        "projects",
        "dev",
        "code",
        "Projects",
        "IdeaProjects",
        "workspace",
        "git",
    ] {
        let candidate = home.join(name);
        if candidate.is_dir() {
            roots.push(candidate);
        }
    }
    roots
}

pub fn is_session_log(provider: Provider, path: &Path) -> bool {
    if has_ancestor_dir(path, "subagents") {
        return false;
    }
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let lower_filename = filename.to_ascii_lowercase();
    if provider == Provider::DeepSeekHarness {
        return matches!(
            lower_filename.as_str(),
            "session.v4.jsonl" | "session.v4.jsonl.zstd"
        );
    }

    match provider {
        Provider::Codex => {
            lower_filename.starts_with("rollout-") && lower_filename.ends_with(".jsonl")
        }
        Provider::ClaudeCode => lower_filename.ends_with(".jsonl"),
        Provider::Antigravity => lower_filename == "transcript.jsonl",
        Provider::QwenCode => lower_filename.ends_with(".jsonl") && has_ancestor_dir(path, "chats"),
        Provider::CopilotCli => {
            lower_filename == "events.jsonl" || is_uuid_filename(&lower_filename, ".jsonl")
        }
        Provider::FactoryDroid => lower_filename.ends_with(".jsonl"),
        Provider::Kiro => {
            lower_filename == "messages.jsonl"
                // The CLI keeps its transcript next to its sidecar.
                || (lower_filename.ends_with(".jsonl")
                    && path
                        .parent()
                        .and_then(|dir| dir.file_name())
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.eq_ignore_ascii_case("cli")))
        }
        Provider::Cursor => {
            lower_filename.ends_with(".jsonl") && has_ancestor_dir(path, "agent-transcripts")
        }
        Provider::Windsurf => lower_filename.ends_with(".jsonl"),
        Provider::JetBrains => lower_filename == "events.jsonl",
        Provider::Aider => lower_filename == ".aider.chat.history.md",
        // Amp writes one JSON lines log per thread. The thread id is the stem
        // of the file, the other logs of the CLI live next to that folder.
        Provider::Amp => {
            let stem = lower_filename.trim_end_matches(".log");
            lower_filename.ends_with(".log")
                && (stem.starts_with("t-") || is_uuid_filename(stem, ""))
        }
        _ => false,
    }
}

/// JSON documents that are rewritten in place by the provider.
pub fn is_session_document(provider: Provider, path: &Path) -> bool {
    if has_ancestor_dir(path, "subagents") {
        return false;
    }
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match provider {
        Provider::Continue => filename.ends_with(".json") && filename != "sessions.json",
        Provider::RooCode => filename == "ui_messages.json",
        // Kiro keeps the session metadata in a sidecar next to the transcript.
        Provider::Kiro => {
            filename == "session.json"
                || (filename.ends_with(".json")
                    && path
                        .parent()
                        .and_then(|dir| dir.file_name())
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.eq_ignore_ascii_case("cli")))
        }
        // Gemini CLI keeps session logs in a `chats` folder; the sibling `logs`
        // folder holds an opt-in console capture that is not a session log.
        Provider::GeminiCli => lower_jsonl_name(path) && has_ancestor_dir(path, "chats"),
        // Cline 4 keeps `<sessionId>.messages.json` (transcript) and
        // `<sessionId>.json` (manifest) next to each other; older versions
        // wrote `ui_messages.json` into the editor global storage.
        Provider::Cline => {
            filename == "ui_messages.json"
                || path
                    .parent()
                    .and_then(|dir| dir.file_name())
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        let name = name.to_ascii_lowercase();
                        filename == format!("{name}.json")
                            || filename == format!("{name}.messages.json")
                    })
        }
        _ => false,
    }
}

/// Key that identifies the session a document belongs to.
///
/// Some providers keep several files per session, such as a transcript and a
/// manifest. They must share one state key, otherwise the project and the
/// model would land on a different session than the tool activity.
pub fn session_key(provider: Provider, path: &Path) -> PathBuf {
    match provider {
        Provider::Cline => path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.to_path_buf()),
        _ => path.to_path_buf(),
    }
}

fn lower_jsonl_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(".jsonl"))
}

fn has_ancestor_dir(path: &Path, name: &str) -> bool {
    let mut current = path.parent();
    let mut depth = 0;
    while let Some(dir) = current {
        if depth > 4 {
            break;
        }
        if dir
            .file_name()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.eq_ignore_ascii_case(name))
        {
            return true;
        }
        current = dir.parent();
        depth += 1;
    }
    false
}

fn is_uuid_filename(filename: &str, extension: &str) -> bool {
    let Some(stem) = filename.strip_suffix(extension) else {
        return false;
    };
    let groups: Vec<&str> = stem.split('-').collect();
    if groups.len() != 5 {
        return false;
    }
    let widths = [8, 4, 4, 4, 12];
    groups
        .iter()
        .zip(widths)
        .all(|(group, width)| group.len() == width && group.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub fn source_for_path<'a>(sources: &'a [SessionSource], path: &Path) -> Option<&'a SessionSource> {
    sources.iter().find(|source| source.matches(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_common_ai_executables() {
        assert_eq!(
            Provider::from_executable("Cursor.exe"),
            Some(Provider::Cursor)
        );
        assert_eq!(
            Provider::from_executable("chatgpt.exe"),
            Some(Provider::ChatGpt)
        );
        assert_eq!(Provider::from_executable("notepad.exe"), None);
        assert_eq!(
            Provider::from_window("chrome.exe", "ChatGPT - Google Chrome"),
            Some(Provider::ChatGpt)
        );
        assert_eq!(
            Provider::from_window("Code.exe", "GitHub Copilot Chat - Visual Studio Code"),
            Some(Provider::GitHubCopilot)
        );
        assert_eq!(
            Provider::from_window("Code.exe", "Discodex — Zed"),
            Some(Provider::Zed)
        );
    }

    #[test]
    fn avoids_false_positive_window_titles() {
        assert_eq!(
            Provider::from_window("chrome.exe", "GitLab CI Pipeline - Google Chrome"),
            None
        );
        assert_eq!(
            Provider::from_window("Code.exe", "optimized.rs - Discodex - Visual Studio Code"),
            None
        );
        assert_eq!(
            Provider::from_window("chrome.exe", "Click here to continue - Google Chrome"),
            None
        );
        assert_eq!(
            Provider::from_window("chrome.exe", "How to use cursor in CSS - Google Chrome"),
            None
        );
        assert_eq!(
            Provider::from_window("chrome.exe", "First aider handbook - Google Chrome"),
            None
        );
        assert_eq!(
            Provider::from_window("chrome.exe", "Zed text editor review - Google Chrome"),
            None
        );
        assert_eq!(
            Provider::from_window("chrome.exe", "A steep decline in sales - Google Chrome"),
            None
        );
    }

    #[test]
    fn recognizes_deepseek_harness_without_matching_unrelated_deepseek_mentions() {
        for executable in [
            "DeepSeek Harness.exe",
            "deepseek-harness.EXE",
            "DSH NEXT.exe",
            "dsh-next.exe",
            "dsh.exe",
            "dsh-desktop.exe",
        ] {
            // Desktop window titles can contain only the workspace name.
            assert_eq!(
                Provider::from_window(executable, "Discodex"),
                Some(Provider::DeepSeekHarness)
            );
        }
        for title in [
            "DeepSeek Harness",
            "DeepSeek Harness - Discodex",
            "Discodex — DeepSeek Harness",
            "DSH NEXT",
            "DSH NEXT - Discodex",
            "Discodex — DSH NEXT",
            "dsh · Discodex",
        ] {
            assert_eq!(
                Provider::from_window("WindowsTerminal.exe", title),
                Some(Provider::DeepSeekHarness)
            );
        }
        for title in [
            "How to install DeepSeek Harness - Google Chrome",
            "DeepSeek Harness review - Google Chrome",
            "DeepSeek - Google Chrome",
            "deepseek_harness.rs - Visual Studio Code",
        ] {
            assert_eq!(Provider::from_window("chrome.exe", title), None);
        }
    }

    #[test]
    fn matches_legitimate_editor_and_browser_titles() {
        assert_eq!(
            Provider::from_window("Code.exe", "Cargo.toml - Cursor"),
            Some(Provider::Cursor)
        );
        assert_eq!(
            Provider::from_window("Code.exe", "main.rs - Windsurf"),
            Some(Provider::Windsurf)
        );
        assert_eq!(
            Provider::from_window("chrome.exe", "https://chatgpt.com/c/123 - Google Chrome"),
            Some(Provider::ChatGpt)
        );
        assert_eq!(
            Provider::from_window("msedge.exe", "Claude.ai - Chat - Microsoft Edge"),
            Some(Provider::Claude)
        );
        assert_eq!(
            Provider::from_window("firefox.exe", "Google AI Studio - Mozilla Firefox"),
            Some(Provider::Gemini)
        );
    }

    #[test]
    fn codex_requires_rollout_jsonl_but_claude_accepts_jsonl() {
        assert!(is_session_log(
            Provider::Codex,
            Path::new("rollout-1.jsonl")
        ));
        assert!(!is_session_log(Provider::Codex, Path::new("session.jsonl")));
        assert!(is_session_log(
            Provider::ClaudeCode,
            Path::new("session.jsonl")
        ));
        assert!(is_session_log(
            Provider::Antigravity,
            Path::new("transcript.jsonl")
        ));
        assert!(!is_session_log(
            Provider::Antigravity,
            Path::new("transcript_full.jsonl")
        ));
        assert!(!is_session_log(
            Provider::Antigravity,
            Path::new("session.jsonl")
        ));
    }

    #[test]
    fn deepseek_matches_only_supported_session_generations() {
        for name in ["session.v4.jsonl", "session.v4.jsonl.zstd"] {
            assert!(is_session_log(Provider::DeepSeekHarness, Path::new(name)));
        }
        for name in [
            "session.v3.jsonl.zstd",
            "session.v5.jsonl.zstd",
            "session.v4.jsonl.zstd.tmp",
            "config.json",
            "rollout-1.jsonl",
        ] {
            assert!(!is_session_log(Provider::DeepSeekHarness, Path::new(name)));
        }
        assert!(Provider::DeepSeekHarness.has_session_tracking());
    }

    #[test]
    fn session_source_matches_case_insensitive_and_prefix() {
        let source = SessionSource {
            provider: Provider::Antigravity,
            root: PathBuf::from(r"C:\Users\PC\.gemini\antigravity\brain"),
            store: SessionStore::LogFiles,
        };
        assert!(source.matches(Path::new(
            r"c:\users\pc\.gemini\antigravity\brain\123\.system_generated\logs\transcript.jsonl"
        )));
        assert!(source.matches(Path::new(
            r"\\?\C:\Users\PC\.gemini\antigravity\brain\123\.system_generated\logs\transcript.jsonl"
        )));
        assert!(!source.matches(Path::new(r"C:\Users\PC\.gemini\antigravity\brain\123\.system_generated\logs\transcript_full.jsonl")));
    }

    #[test]
    fn every_provider_has_valid_logo_url() {
        for provider in Provider::ALL {
            let logo_url = provider.logo_url();
            assert!(
                !logo_url.is_empty(),
                "Provider {provider:?} has empty logo_url"
            );
            assert!(
                logo_url.starts_with("https://"),
                "Provider {provider:?} logo_url should be https, got {logo_url}"
            );
            assert!(
                logo_url.contains("/assets/logos/"),
                "Provider {provider:?} should use the vendored mark set, got {logo_url}"
            );
            assert!(
                logo_url.ends_with(&format!("{}.png", provider.logo_slug())),
                "Provider {provider:?} logo_url must match its slug, got {logo_url}"
            );
            assert!(
                !provider.display_name().is_empty(),
                "Provider {provider:?} has empty display_name"
            );
        }
    }

    #[test]
    fn logo_slugs_are_unique_and_kebab_case() {
        use std::collections::HashSet;
        let mut seen = HashSet::new();
        for provider in Provider::ALL {
            let slug = provider.logo_slug();
            assert!(seen.insert(slug), "Duplicate logo slug: {slug}");
            assert!(
                slug.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "Logo slug must be kebab-case: {slug}"
            );
        }
    }

    #[test]
    fn provider_all_contains_unique_and_exhaustive_variants() {
        use std::collections::HashSet;
        let mut set = HashSet::new();
        for p in Provider::ALL {
            assert!(set.insert(p), "Duplicate provider in ALL: {p:?}");
            match p {
                Provider::Codex => {}
                Provider::ClaudeCode => {}
                Provider::DeepSeekHarness => {}
                Provider::ChatGpt => {}
                Provider::Claude => {}
                Provider::Gemini => {}
                Provider::Cursor => {}
                Provider::Windsurf => {}
                Provider::Antigravity => {}
                Provider::Trae => {}
                Provider::Kiro => {}
                Provider::Zed => {}
                Provider::OpenCode => {}
                Provider::Aider => {}
                Provider::GitHubCopilot => {}
                Provider::Cline => {}
                Provider::RooCode => {}
                Provider::Continue => {}
                Provider::Perplexity => {}
                Provider::MicrosoftCopilot => {}
                Provider::Poe => {}
                Provider::GeminiCli => {}
                Provider::QwenCode => {}
                Provider::CopilotCli => {}
                Provider::FactoryDroid => {}
                Provider::Goose => {}
                Provider::Crush => {}
                Provider::KiloCode => {}
                Provider::JetBrains => {}
                Provider::Amp => {}
                Provider::T3Code => {}
                Provider::ZCode => {}
            }
        }
        assert_eq!(set.len(), 32);
    }

    #[test]
    fn recognizes_t3_code_executables_and_window_titles_without_false_positives() {
        for exe in [
            "T3 Code.exe",
            "T3 Code (Beta).exe",
            "T3 Code (Nightly).exe",
            "t3-code.exe",
            "t3code.EXE",
        ] {
            assert_eq!(Provider::from_executable(exe), Some(Provider::T3Code));
        }
        for title in [
            "T3 Code",
            "T3 Code (Beta)",
            "Discodex - T3 Code",
            "Discodex — T3 Code (Beta)",
            "T3 Code - Discodex",
        ] {
            assert_eq!(
                Provider::from_window("Electron.exe", title),
                Some(Provider::T3Code)
            );
        }
        for title in [
            "T3 Code review - Google Chrome",
            "t3_code.rs - Visual Studio Code",
        ] {
            assert_eq!(Provider::from_window("chrome.exe", title), None);
        }
        assert!(!Provider::T3Code.has_session_tracking());
    }

    #[test]
    fn config_key_round_trips_every_provider_slug_and_display_name() {
        for provider in Provider::ALL {
            assert_eq!(
                Provider::from_config_key(provider.logo_slug()),
                Some(provider)
            );
            assert_eq!(
                Provider::from_config_key(&provider.display_name().to_uppercase()),
                Some(provider)
            );
        }
        assert_eq!(
            Provider::from_config_key("jetbrains"),
            Some(Provider::JetBrains)
        );
        assert_eq!(Provider::from_config_key("  "), None);
        assert_eq!(Provider::from_config_key("unknown-provider"), None);
    }

    #[test]
    fn recognizes_zcode_executables_and_window_titles_without_false_positives() {
        for exe in ["ZCode.exe", "zcode-cli.exe", "zcode-runtime-host.EXE"] {
            assert_eq!(Provider::from_executable(exe), Some(Provider::ZCode));
        }
        for title in ["ZCode", "Discodex - ZCode", "ZCode — Discodex"] {
            assert_eq!(
                Provider::from_window("Electron.exe", title),
                Some(Provider::ZCode)
            );
        }
        for title in [
            "ZCode review - Google Chrome",
            "zcode.rs - Visual Studio Code",
        ] {
            assert_eq!(Provider::from_window("chrome.exe", title), None);
        }
        assert!(!Provider::ZCode.has_session_tracking());
    }
}
