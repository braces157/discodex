use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

use serde::Deserialize;
use serde_json::Value;

use super::{
    parsers::droid_log_path,
    types::{AIDER_MAX_DIR_DEPTH, DiscoveredSource, Fingerprint, MAX_ENTRIES},
};
use crate::provider::{Provider, SessionSource, SessionStore};

pub(crate) fn supported(provider: Provider) -> Option<&'static str> {
    match provider {
        Provider::Codex => Some("codex"),
        Provider::ClaudeCode => Some("claude-code"),
        Provider::Antigravity => Some("antigravity"),
        Provider::DeepSeekHarness => Some("deepseek-harness"),
        Provider::GeminiCli => Some("gemini-cli"),
        Provider::QwenCode => Some("qwen-code"),
        Provider::OpenCode => Some("opencode"),
        Provider::KiloCode => Some("kilo-code"),
        Provider::FactoryDroid => Some("factory-droid"),
        Provider::CopilotCli => Some("copilot-cli"),
        Provider::JetBrains => Some("junie"),
        Provider::Cline => Some("cline"),
        Provider::RooCode => Some("roo-code"),
        Provider::Zed => Some("zed"),
        Provider::Crush => Some("crush"),
        Provider::Aider => Some("aider"),
        Provider::T3Code => Some("t3-code"),
        Provider::ZCode => Some("zcode"),
        _ => None,
    }
}

pub(crate) fn is_supported_provider_slug(slug: &str) -> bool {
    matches!(
        slug,
        "codex"
            | "claude-code"
            | "antigravity"
            | "deepseek-harness"
            | "gemini-cli"
            | "qwen-code"
            | "opencode"
            | "kilo-code"
            | "factory-droid"
            | "copilot-cli"
            | "junie"
            | "cline"
            | "roo-code"
            | "zed"
            | "crush"
            | "aider"
            | "t3-code"
            | "zcode"
    )
}

pub(crate) fn store_order(store: SessionStore) -> u8 {
    match store {
        SessionStore::LogFiles => 0,
        SessionStore::JsonFiles => 1,
        SessionStore::JsonLineSnapshot => 2,
        SessionStore::Sqlite => 3,
    }
}

pub(crate) fn absolutize_path(path: PathBuf, base_dir: Option<&Path>) -> PathBuf {
    let joined = if path.is_relative() {
        match base_dir {
            Some(base) => base.join(&path),
            None => path,
        }
    } else {
        path
    };
    let mut normalized = PathBuf::new();
    let mut has_root = false;
    for component in joined.components() {
        match component {
            std::path::Component::Prefix(prefix) => {
                normalized.push(prefix.as_os_str());
            }
            std::path::Component::RootDir => {
                normalized.push(component.as_os_str());
                has_root = true;
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                let can_pop = normalized
                    .components()
                    .next_back()
                    .is_some_and(|c| matches!(c, std::path::Component::Normal(_)));
                if can_pop {
                    normalized.pop();
                } else if !has_root {
                    normalized.push(component.as_os_str());
                }
            }
            std::path::Component::Normal(part) => {
                normalized.push(part);
            }
        }
    }
    normalized
}

/// Folders where the Claude accounts set up in T3 Code keep their logs, from its settings file.
pub(crate) fn t3_claude_roots(settings: &Path, home: &Path) -> Vec<PathBuf> {
    // Only these fields are read. The same file can hold keys and tokens.
    #[derive(Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    struct Settings {
        provider_instances: BTreeMap<String, Value>,
    }
    let Some(settings) = fs::read(settings)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Settings>(&bytes).ok())
    else {
        return Vec::new();
    };
    settings
        .provider_instances
        .values()
        .filter(|instance| instance["driver"] == "claudeAgent")
        .filter_map(|instance| instance["config"]["homePath"].as_str())
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(|path| match path.strip_prefix('~') {
            Some(rest) => home.join(rest.trim_start_matches(['/', '\\'])),
            None => PathBuf::from(path),
        })
        .filter(|path| path.is_absolute())
        .map(|path| path.join("projects"))
        .collect()
}

pub(crate) fn expand_sources(sources: Vec<SessionSource>) -> Vec<SessionSource> {
    let cwd = std::env::current_dir().ok();
    expand_sources_with_base(sources, cwd.as_deref())
}

pub(crate) fn expand_sources_with_base(
    sources: Vec<SessionSource>,
    base_dir: Option<&Path>,
) -> Vec<SessionSource> {
    let mut expanded = Vec::new();
    for mut source in sources {
        if source.provider == Provider::Codex {
            let is_default =
                dirs::home_dir().is_some_and(|home| source.root == home.join(".codex/sessions"));
            if is_default
                && let Some(home) = std::env::var_os("CODEX_HOME").filter(|v| !v.is_empty())
            {
                source.root = PathBuf::from(home).join("sessions");
            }
            source.root = absolutize_path(source.root, base_dir);
            if source.root.file_name().is_some_and(|s| s == "sessions") {
                let mut archive = source.clone();
                archive.root.set_file_name("archived_sessions");
                expanded.push(archive);
            }
        } else {
            if source.provider == Provider::ClaudeCode
                && let Some(home) = dirs::home_dir()
                && source.root == home.join(".claude/projects")
            {
                let settings = home.join(".t3").join("userdata").join("settings.json");
                for root in t3_claude_roots(&settings, &home) {
                    expanded.push(SessionSource {
                        root: absolutize_path(root, base_dir),
                        ..source.clone()
                    });
                }
                if let Some(home) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty())
                {
                    source.root = PathBuf::from(home).join("projects");
                }
            }
            if source.provider == Provider::DeepSeekHarness {
                let is_default = dirs::home_dir()
                    .is_some_and(|home| source.root == home.join(".dsh").join("sessions"));
                if is_default
                    && let Some(home) = std::env::var_os("DSH_HOME")
                        .or_else(|| std::env::var_os("DEEPSEEK_HARNESS_HOME"))
                        .filter(|v| !v.is_empty())
                {
                    source.root = PathBuf::from(home).join("sessions");
                }
            }
            if source.provider == Provider::Antigravity
                && let Some(home) = dirs::home_dir()
                && source.root == home.join(".gemini").join("antigravity").join("brain")
            {
                expanded.push(SessionSource {
                    provider: Provider::T3Code,
                    root: absolutize_path(
                        home.join(".t3")
                            .join("userdata")
                            .join("providers")
                            .join("antigravity"),
                        base_dir,
                    ),
                    store: SessionStore::LogFiles,
                });
            }
            if source.provider == Provider::T3Code && source.store == SessionStore::Sqlite {
                expanded.push(SessionSource {
                    provider: Provider::T3Code,
                    root: absolutize_path(
                        source.root.join("providers").join("antigravity"),
                        base_dir,
                    ),
                    store: SessionStore::LogFiles,
                });
                continue;
            }
            source.root = absolutize_path(source.root, base_dir);
        }
        if supported(source.provider).is_some() {
            expanded.push(source);
        }
    }
    expanded.sort_by(|a, b| {
        a.root
            .cmp(&b.root)
            .then_with(|| supported(a.provider).cmp(&supported(b.provider)))
            .then_with(|| store_order(a.store).cmp(&store_order(b.store)))
    });
    let mut seen = HashSet::new();
    expanded.retain(|source| {
        seen.insert((
            supported(source.provider),
            store_order(source.store),
            normalized_root_key(&source.root),
        ))
    });
    expanded
}

pub(crate) fn normalized_root_key(path: &Path) -> String {
    let mut s: String = path
        .to_string_lossy()
        .chars()
        .map(|c| match c {
            '/' => '\\',
            c => c.to_ascii_lowercase(),
        })
        .collect();
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s
}

/// Returns additional expanded non-Aider usage roots (such as Codex archives or env overrides)
/// that are read by `UsageScanner` beyond the base `sources` list.
pub fn extra_usage_watch_roots(sources: &[SessionSource]) -> Vec<PathBuf> {
    let cwd = std::env::current_dir().ok();
    extra_usage_watch_roots_with_base(sources, cwd.as_deref())
}

pub(crate) fn extra_usage_watch_roots_with_base(
    sources: &[SessionSource],
    base_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let mut already_watched = HashSet::new();
    for source in sources {
        if source.provider == Provider::Aider {
            continue;
        }
        already_watched.insert(normalized_root_key(&source.root));
        already_watched.insert(normalized_root_key(&absolutize_path(
            source.root.clone(),
            base_dir,
        )));
    }
    let mut extras = Vec::new();
    let mut seen = HashSet::new();
    for source in expand_sources_with_base(sources.to_vec(), base_dir) {
        if source.provider == Provider::Aider {
            continue;
        }
        let key = normalized_root_key(&source.root);
        if !already_watched.contains(&key) && seen.insert(key) {
            extras.push(source.root);
        }
    }
    extras
}

/// Returns a stable 128-bit hex digest identifying the expanded usage sources and rates path
/// without exposing raw local filesystem paths in cached metadata.
pub fn usage_scope_key(sources: &[SessionSource], rates_path: &Path) -> String {
    let cwd = std::env::current_dir().ok();
    usage_scope_key_with_base(sources, rates_path, cwd.as_deref())
}

pub(crate) fn usage_scope_key_with_base(
    sources: &[SessionSource],
    rates_path: &Path,
    base_dir: Option<&Path>,
) -> String {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut feed_bytes = |tag: u8, bytes: &[u8]| {
        feed_fnv1a(&mut h1, &[tag]);
        feed_fnv1a(&mut h1, &(bytes.len() as u64).to_le_bytes());
        feed_fnv1a(&mut h1, bytes);
        feed_fnv1a(&mut h2, &[tag ^ 0xa5]);
        feed_fnv1a(&mut h2, &(bytes.len() as u64).to_be_bytes());
        for &byte in bytes {
            feed_fnv1a(&mut h2, &[byte.wrapping_add(0x3d)]);
        }
    };
    let normalized_path = |path: &Path| -> Vec<u8> { normalized_root_key(path).into_bytes() };
    let abs_rates = absolutize_path(rates_path.to_path_buf(), base_dir);
    feed_bytes(b'R', &normalized_path(&abs_rates));
    for source in expand_sources_with_base(sources.to_vec(), base_dir) {
        if let Some(provider) = supported(source.provider) {
            feed_bytes(b'P', provider.as_bytes());
            feed_bytes(b'S', &[store_order(source.store)]);
            feed_bytes(b'D', &normalized_path(&source.root));
        }
    }
    format!("{h1:016x}{h2:016x}")
}

pub(crate) fn collect_source(
    source: &SessionSource,
    provider: &str,
    files: &mut BTreeMap<(String, PathBuf), DiscoveredSource>,
    entries: &mut usize,
    warnings: &mut BTreeSet<String>,
) {
    match fs::metadata(&source.root) {
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => return,
        Err(_) => {
            warnings.insert(format!(
                "Some {provider} session roots could not be read; coverage may be incomplete."
            ));
            return;
        }
    }
    let mut discovery = Discovery {
        source,
        provider,
        files,
        entries,
        warnings,
    };
    if source.store == SessionStore::Sqlite {
        discovery.databases();
    } else {
        discovery.walk();
    }
}

struct Discovery<'a> {
    source: &'a SessionSource,
    provider: &'a str,
    files: &'a mut BTreeMap<(String, PathBuf), DiscoveredSource>,
    entries: &'a mut usize,
    warnings: &'a mut BTreeSet<String>,
}

impl Discovery<'_> {
    fn count_entry(&mut self) -> bool {
        *self.entries += 1;
        if *self.entries <= MAX_ENTRIES {
            return true;
        }
        self.warnings.insert(format!(
            "Coverage traversal capped at {MAX_ENTRIES} directory entries."
        ));
        false
    }

    fn insert(&mut self, path: PathBuf, meta: fs::Metadata, sidecar: Option<PathBuf>) {
        let (extra_bytes, extra_modified) =
            sidecar.as_deref().map(sidecar_meta).unwrap_or_default();
        self.files.insert(
            (self.provider.to_owned(), path),
            DiscoveredSource {
                fingerprint: Fingerprint {
                    bytes: meta.len(),
                    modified: meta.modified().ok(),
                    extra_bytes,
                    extra_modified,
                },
                root: self.source.root.clone(),
                store: self.source.store,
            },
        );
    }

    fn databases(&mut self) {
        for db in crate::sources::databases(self.source.provider, &self.source.root) {
            if !db.is_file() {
                continue;
            }
            if !self.count_entry() {
                return;
            }
            let Ok(meta) = fs::metadata(&db) else {
                self.warnings.insert(format!(
                    "{} database metadata could not be read; coverage is incomplete.",
                    self.provider
                ));
                continue;
            };
            let mut wal = db.as_os_str().to_os_string();
            wal.push("-wal");
            self.insert(db, meta, Some(wal.into()));
        }
    }

    fn children(&mut self, directory: PathBuf) -> BTreeMap<PathBuf, fs::DirEntry> {
        let mut ordered = BTreeMap::new();
        let Ok(children) = fs::read_dir(directory) else {
            self.warnings.insert(format!(
                "{} directories could not be read; coverage is incomplete.",
                self.provider
            ));
            return ordered;
        };
        let remaining = MAX_ENTRIES.saturating_sub(*self.entries);
        let limit_with_truncation_sentinel = remaining + 1;
        for entry in children {
            let Ok(entry) = entry else {
                self.warnings.insert(format!(
                    "{} directory entries could not be read; coverage is incomplete.",
                    self.provider
                ));
                continue;
            };
            ordered.insert(entry.path(), entry);
            if ordered.len() > limit_with_truncation_sentinel {
                ordered.pop_last();
            }
        }
        ordered
    }

    fn walk(&mut self) {
        let provider = self.provider;
        let mut pending = vec![(self.source.root.clone(), 0usize)];
        while let Some((directory, depth)) = pending.pop() {
            if provider == "aider" && depth == AIDER_MAX_DIR_DEPTH {
                let path = directory.join(".aider.chat.history.md");
                if let Ok(meta) = fs::metadata(&path)
                    && meta.is_file()
                {
                    if !self.count_entry() {
                        return;
                    }
                    self.insert(path, meta, None);
                }
                continue;
            }
            for (path, child) in self.children(directory) {
                if !self.count_entry() {
                    return;
                }
                let Ok(kind) = child.file_type() else {
                    self.file_metadata_warning();
                    continue;
                };
                if kind.is_symlink() {
                    continue;
                }
                if kind.is_dir() && !should_skip_dir(provider, &path) {
                    if let Some(transcript) = transcript_path(provider, &path, depth) {
                        if let Ok(meta) = fs::metadata(&transcript)
                            && meta.is_file()
                        {
                            self.insert(transcript, meta, None);
                        }
                    } else {
                        pending.push((path, depth + 1));
                    }
                } else if kind.is_file() && is_matching_file(provider, &path, &self.source.root) {
                    // Windows directory entries can carry stale sizes while a log writer is open.
                    let Ok(meta) = fs::metadata(&path) else {
                        self.file_metadata_warning();
                        continue;
                    };
                    let sidecar = match provider {
                        "cline" | "roo-code" => Some(path.with_file_name("history_item.json")),
                        "factory-droid" => droid_log_path(&path),
                        "gemini-cli" => path
                            .parent()
                            .and_then(Path::parent)
                            .map(|project| project.join(".project_root")),
                        _ => None,
                    };
                    self.insert(path, meta, sidecar);
                }
            }
        }
    }

    fn file_metadata_warning(&mut self) {
        self.warnings.insert(format!(
            "{} file metadata could not be read; coverage is incomplete.",
            self.provider
        ));
    }
}

fn transcript_path(provider: &str, path: &Path, depth: usize) -> Option<PathBuf> {
    if !matches!(provider, "antigravity" | "t3-code") {
        return None;
    }
    if path
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case(".system_generated"))
    {
        return Some(path.join("logs").join("transcript.jsonl"));
    }
    if provider == "antigravity" && depth == 0 {
        let generated = path.join(".system_generated");
        if generated.is_dir() {
            return Some(generated.join("logs").join("transcript.jsonl"));
        }
    }
    None
}

pub(crate) fn sidecar_meta(path: &Path) -> (u64, Option<SystemTime>) {
    match fs::metadata(path) {
        Ok(meta) => (meta.len(), meta.modified().ok()),
        Err(_) => (0, None),
    }
}

pub(crate) fn should_skip_dir(provider: &str, path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    match provider {
        "antigravity" | "t3-code" => {
            name.eq_ignore_ascii_case("browser_sandbox")
                || name.eq_ignore_ascii_case("scratch")
                || name.eq_ignore_ascii_case("steps")
                || name.eq_ignore_ascii_case("chunks")
                || name.eq_ignore_ascii_case("media")
                || name.eq_ignore_ascii_case("messages")
                || name.eq_ignore_ascii_case("tasks")
                || name.eq_ignore_ascii_case("subagents")
                || name.eq_ignore_ascii_case("swarm")
                || name.eq_ignore_ascii_case("browser_evidence")
                || name.eq_ignore_ascii_case("screenshots")
                || name.eq_ignore_ascii_case(".user_uploaded")
                || name.eq_ignore_ascii_case(".tempmediaStorage")
                || name.eq_ignore_ascii_case("cache")
                || name.eq_ignore_ascii_case("bin")
                || name.eq_ignore_ascii_case("builtin")
                || name.eq_ignore_ascii_case("crashes")
                || name.eq_ignore_ascii_case(".git")
                || name.eq_ignore_ascii_case("node_modules")
                || name.eq_ignore_ascii_case("target")
        }
        "aider" => {
            name.starts_with('.')
                || name.eq_ignore_ascii_case("AppData")
                || name.eq_ignore_ascii_case("node_modules")
                || name.eq_ignore_ascii_case("target")
        }
        _ => false,
    }
}

pub(crate) fn is_matching_file(provider: &str, path: &Path, root: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    match provider {
        "codex" => {
            lower.ends_with(".jsonl")
                || lower.ends_with(".jsonl.zst")
                || lower.ends_with(".jsonl.zstd")
        }
        "claude-code" | "copilot-cli" => lower.ends_with(".jsonl"),
        "antigravity" | "t3-code" => lower == "transcript.jsonl",
        "deepseek-harness" => lower == "session.v4.jsonl" || lower == "session.v4.jsonl.zstd",
        "gemini-cli" => {
            has_relative_ancestor(path, root, "chats")
                && (lower.ends_with(".jsonl") || lower.ends_with(".json"))
        }
        "qwen-code" => has_relative_ancestor(path, root, "chats") && lower.ends_with(".jsonl"),
        "factory-droid" => lower.ends_with(".settings.json"),
        "junie" => lower == "events.jsonl",
        "cline" | "roo-code" => lower == "ui_messages.json",
        "aider" => lower == ".aider.chat.history.md",
        _ => false,
    }
}

pub(crate) fn has_relative_ancestor(path: &Path, root: &Path, dir_name: &str) -> bool {
    let under_root = path.strip_prefix(root).unwrap_or(path);
    under_root.parent().is_some_and(|parent| {
        parent.components().any(|c| {
            c.as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(dir_name)
        })
    }) || root
        .file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(dir_name))
}

pub(crate) fn feed_fnv1a(hash: &mut u64, bytes: &[u8]) {
    for &byte in bytes {
        *hash ^= u64::from(byte);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

pub(crate) fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    feed_fnv1a(&mut hash, bytes);
    hash
}
