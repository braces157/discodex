use std::{
    collections::HashMap,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

pub(crate) const UNASSIGNED_PROJECT: &str = "Unassigned";
const MAX_PROJECT_LEN: usize = 64;
const MAX_GIT_ASCENT: usize = 12;
const MAX_GIT_FILE_BYTES: u64 = 4_096;

/// Resolves workspace/file paths to a local-only, worktree-aware project label.
///
/// Full paths are inspected transiently in memory and never returned or persisted.
#[derive(Default)]
pub(crate) struct ProjectResolver {
    cache: HashMap<String, Option<String>>,
}

impl ProjectResolver {
    pub(crate) fn resolve(&mut self, raw_path: &str) -> Option<String> {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(cached) = self.cache.get(trimmed) {
            return cached.clone();
        }
        let resolved = resolve_project_name(trimmed);
        self.cache.insert(trimmed.to_owned(), resolved.clone());
        resolved
    }
}

/// Resolves a local workspace or file path to its canonical git repo name
/// (rolling up git worktrees to their common repo root), falling back to the
/// directory basename when outside a git repository.
pub(crate) fn resolve_project_name(raw_path: &str) -> Option<String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty()
        || trimmed.contains("://")
        || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return None;
    }
    let cleaned = trimmed
        .strip_prefix(r"\\?\")
        .or_else(|| trimmed.strip_prefix("//?/"))
        .unwrap_or(trimmed);
    let path = Path::new(cleaned);
    let start_dir = if path.is_file() {
        path.parent().unwrap_or(path)
    } else if !path.exists() && looks_like_file_path(path) {
        path.parent().unwrap_or(path)
    } else {
        path
    };

    if let Some(repo) = resolve_git_repo_name(start_dir) {
        return Some(repo);
    }
    basename_label(start_dir)
}

fn looks_like_file_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    !ext.is_empty() && ext.len() <= 10 && ext.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn resolve_git_repo_name(start: &Path) -> Option<String> {
    let mut current = Some(start);
    for _ in 0..MAX_GIT_ASCENT {
        let dir = current?;
        let dot_git = dir.join(".git");
        if dot_git.is_dir() {
            return basename_label(dir);
        }
        if dot_git.is_file() {
            if let Some(repo) = resolve_worktree_git_file(dir, &dot_git) {
                return Some(repo);
            }
            return basename_label(dir);
        }
        current = dir.parent();
    }
    None
}

fn resolve_worktree_git_file(worktree_dir: &Path, dot_git: &Path) -> Option<String> {
    let text = read_small_text(dot_git)?;
    let gitdir_raw = text.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("gitdir:")?;
        let trimmed = rest.trim();
        (!trimmed.is_empty()).then_some(trimmed)
    })?;
    let gitdir = resolve_relative(worktree_dir, Path::new(gitdir_raw));

    // Standard git worktrees keep a `commondir` pointer back to `<repo>/.git`.
    let commondir_file = gitdir.join("commondir");
    if commondir_file.is_file()
        && let Some(common_raw) = read_small_text(&commondir_file)
    {
        let common_trimmed = common_raw.trim();
        if !common_trimmed.is_empty() {
            let common_git = resolve_relative(&gitdir, Path::new(common_trimmed));
            if let Some(repo_root) = repo_root_from_git_dir(&common_git) {
                return basename_label(&repo_root);
            }
        }
    }

    // Fallback: `<repo>/.git/worktrees/<name>` -> `<repo>`.
    if let Some(repo_root) = repo_root_from_git_dir(&gitdir) {
        return basename_label(&repo_root);
    }
    None
}

fn repo_root_from_git_dir(git_path: &Path) -> Option<PathBuf> {
    let normalized = normalize_lexical(git_path);
    let mut cur = normalized.as_path();
    for _ in 0..4 {
        let name = cur.file_name().and_then(|n| n.to_str());
        if name.is_some_and(|n| n.eq_ignore_ascii_case(".git")) {
            return cur.parent().map(Path::to_path_buf);
        }
        if name.is_some_and(|n| n.ends_with(".git") && n.len() > 4) {
            // Bare repo like `discodex.git`
            return Some(cur.to_path_buf());
        }
        cur = cur.parent()?;
    }
    None
}

fn resolve_relative(base: &Path, target: &Path) -> PathBuf {
    let joined = if target.is_absolute() {
        target.to_path_buf()
    } else {
        base.join(target)
    };
    normalize_lexical(&joined)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn read_small_text(path: &Path) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut buf = String::new();
    file.take(MAX_GIT_FILE_BYTES)
        .read_to_string(&mut buf)
        .ok()?;
    Some(buf)
}

fn basename_label(path: &Path) -> Option<String> {
    let raw = path.file_name()?.to_str()?;
    let trimmed = raw.trim().strip_suffix(".git").unwrap_or(raw.trim());
    sanitize_project_label(trimmed)
}

pub(crate) fn sanitize_project_label(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains(['/', '\\', '\0'])
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    let truncated: String = trimmed.chars().take(MAX_PROJECT_LEN).collect();
    let final_str = truncated.trim();
    if final_str.is_empty() {
        None
    } else {
        Some(final_str.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "discodex-project-{label}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn resolves_git_repo_nested_subdir_and_worktree_to_same_repo_name() {
        let tmp = TempDir::new("worktree-rollup");
        let repo = tmp.0.join("Discodex");
        let nested = repo.join("src").join("usage");
        let wt_gitdir = repo.join(".git").join("worktrees").join("feat-phase1");
        let wt_dir = tmp.0.join(".t3").join("worktrees").join("feat-phase1");

        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(&wt_gitdir).unwrap();
        fs::create_dir_all(&wt_dir).unwrap();
        fs::write(wt_gitdir.join("commondir"), "../..\n").unwrap();
        fs::write(
            wt_dir.join(".git"),
            format!("gitdir: {}\n", wt_gitdir.display()),
        )
        .unwrap();

        let mut resolver = ProjectResolver::default();
        assert_eq!(
            resolver.resolve(&repo.to_string_lossy()).as_deref(),
            Some("Discodex")
        );
        assert_eq!(
            resolver.resolve(&nested.to_string_lossy()).as_deref(),
            Some("Discodex")
        );
        assert_eq!(
            resolver.resolve(&wt_dir.to_string_lossy()).as_deref(),
            Some("Discodex")
        );
    }

    #[test]
    fn falls_back_to_folder_basename_for_non_git_and_rejects_urls() {
        let tmp = TempDir::new("non-git");
        let folder = tmp.0.join("scratch-notes");
        fs::create_dir_all(&folder).unwrap();

        assert_eq!(
            resolve_project_name(&folder.to_string_lossy()).as_deref(),
            Some("scratch-notes")
        );
        assert_eq!(resolve_project_name("https://example.com/repo"), None);
        assert_eq!(resolve_project_name(""), None);
    }
}
