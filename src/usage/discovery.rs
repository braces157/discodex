use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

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
            if source.provider == Provider::ClaudeCode {
                let is_default = dirs::home_dir()
                    .is_some_and(|home| source.root == home.join(".claude/projects"));
                if is_default
                    && let Some(home) =
                        std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty())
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
    expanded.dedup_by(|a, b| a.provider == b.provider && a.store == b.store && a.root == b.root);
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
    if source.store == SessionStore::Sqlite {
        for db in crate::sources::databases(source.provider, &source.root) {
            if !db.is_file() {
                continue;
            }
            *entries += 1;
            if *entries > MAX_ENTRIES {
                warnings.insert(format!(
                    "Coverage traversal capped at {MAX_ENTRIES} directory entries."
                ));
                return;
            }
            match fs::metadata(&db) {
                Ok(meta) => {
                    let mut wal = db.as_os_str().to_os_string();
                    wal.push("-wal");
                    let (extra_bytes, extra_modified) = sidecar_meta(Path::new(&wal));
                    files.insert(
                        (provider.to_owned(), db),
                        DiscoveredSource {
                            fingerprint: Fingerprint {
                                bytes: meta.len(),
                                modified: meta.modified().ok(),
                                extra_bytes,
                                extra_modified,
                            },
                            root: source.root.clone(),
                            store: SessionStore::Sqlite,
                        },
                    );
                }
                Err(_) => {
                    warnings.insert(format!(
                        "{provider} database metadata could not be read; coverage is incomplete."
                    ));
                }
            }
        }
        return;
    }

    let max_depth = if provider == "aider" {
        AIDER_MAX_DIR_DEPTH
    } else {
        usize::MAX
    };
    let mut pending = vec![(source.root.clone(), 0usize)];
    while let Some((directory, depth)) = pending.pop() {
        // At max depth for Aider, probe `.aider.chat.history.md` directly with 1 stat
        // instead of enumerating every source file inside every workspace subdirectory.
        if provider == "aider" && depth == max_depth {
            let candidate = directory.join(".aider.chat.history.md");
            if let Ok(meta) = fs::metadata(&candidate)
                && meta.is_file()
            {
                *entries += 1;
                if *entries > MAX_ENTRIES {
                    warnings.insert(format!(
                        "Coverage traversal capped at {MAX_ENTRIES} directory entries."
                    ));
                    return;
                }
                files.insert(
                    (provider.to_owned(), candidate),
                    DiscoveredSource {
                        fingerprint: Fingerprint {
                            bytes: meta.len(),
                            modified: meta.modified().ok(),
                            extra_bytes: 0,
                            extra_modified: None,
                        },
                        root: source.root.clone(),
                        store: source.store,
                    },
                );
            }
            continue;
        }
        let children = match fs::read_dir(directory) {
            Ok(children) => children,
            Err(_) => {
                warnings.insert(format!(
                    "{provider} directories could not be read; coverage is incomplete."
                ));
                continue;
            }
        };
        let limit = MAX_ENTRIES.saturating_sub(*entries) + 1;
        let mut ordered = BTreeMap::new();
        for entry in children {
            match entry {
                Ok(entry) => {
                    ordered.insert(entry.path(), entry);
                    if ordered.len() > limit {
                        ordered.pop_last();
                    }
                }
                Err(_) => {
                    warnings.insert(format!(
                        "{provider} directory entries could not be read; coverage is incomplete."
                    ));
                }
            }
        }
        for child in ordered.into_values() {
            *entries += 1;
            if *entries > MAX_ENTRIES {
                warnings.insert(format!(
                    "Coverage traversal capped at {MAX_ENTRIES} directory entries."
                ));
                return;
            }
            let Ok(kind) = child.file_type() else {
                warnings.insert(format!(
                    "{provider} file metadata could not be read; coverage is incomplete."
                ));
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            let child_path = child.path();
            if kind.is_dir() && depth < max_depth && !should_skip_dir(provider, &child_path) {
                if matches!(provider, "antigravity" | "t3-code") {
                    let is_sysgen = child_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.eq_ignore_ascii_case(".system_generated"));
                    if is_sysgen {
                        let candidate = child_path.join("logs").join("transcript.jsonl");
                        if let Ok(meta) = fs::metadata(&candidate)
                            && meta.is_file()
                        {
                            files.insert(
                                (provider.to_owned(), candidate),
                                DiscoveredSource {
                                    fingerprint: Fingerprint {
                                        bytes: meta.len(),
                                        modified: meta.modified().ok(),
                                        extra_bytes: 0,
                                        extra_modified: None,
                                    },
                                    root: source.root.clone(),
                                    store: source.store,
                                },
                            );
                        }
                        continue;
                    }
                    // For standard Antigravity conversation folders under `brain/`, probe
                    // `.system_generated/logs/transcript.jsonl` directly instead of calling
                    // `read_dir` on thousands of artifact/step/media directories.
                    if provider == "antigravity" && depth == 0 {
                        let sysgen = child_path.join(".system_generated");
                        if sysgen.is_dir() {
                            let candidate = sysgen.join("logs").join("transcript.jsonl");
                            if let Ok(meta) = fs::metadata(&candidate)
                                && meta.is_file()
                            {
                                files.insert(
                                    (provider.to_owned(), candidate),
                                    DiscoveredSource {
                                        fingerprint: Fingerprint {
                                            bytes: meta.len(),
                                            modified: meta.modified().ok(),
                                            extra_bytes: 0,
                                            extra_modified: None,
                                        },
                                        root: source.root.clone(),
                                        store: source.store,
                                    },
                                );
                            }
                            continue;
                        }
                    }
                }
                pending.push((child_path, depth + 1));
                continue;
            }
            if kind.is_file() && is_matching_file(provider, &child_path, &source.root) {
                // Windows directory entries can carry stale sizes while a log writer is open.
                match fs::metadata(&child_path) {
                    Ok(meta) => {
                        let (extra_bytes, extra_modified) = match provider {
                            "cline" | "roo-code" => {
                                sidecar_meta(&child_path.with_file_name("history_item.json"))
                            }
                            "factory-droid" => droid_log_path(&child_path)
                                .map(|p| sidecar_meta(&p))
                                .unwrap_or((0, None)),
                            "gemini-cli" => child_path
                                .parent()
                                .and_then(|chats| chats.parent())
                                .map(|proj_dir| sidecar_meta(&proj_dir.join(".project_root")))
                                .unwrap_or((0, None)),
                            _ => (0, None),
                        };
                        files.insert(
                            (provider.to_owned(), child_path),
                            DiscoveredSource {
                                fingerprint: Fingerprint {
                                    bytes: meta.len(),
                                    modified: meta.modified().ok(),
                                    extra_bytes,
                                    extra_modified,
                                },
                                root: source.root.clone(),
                                store: source.store,
                            },
                        );
                    }
                    Err(_) => {
                        warnings.insert(format!(
                            "{provider} file metadata could not be read; coverage is incomplete."
                        ));
                    }
                }
            }
        }
    }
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
