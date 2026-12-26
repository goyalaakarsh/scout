use rayon::prelude::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(windows)]
use std::os::windows::process::CommandExt;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(crate) fn silent_cmd(prog: &str) -> Command {
    let mut c = Command::new(prog);
    #[cfg(windows)]
    c.creation_flags(CREATE_NO_WINDOW);
    c
}
use std::time::{SystemTime, UNIX_EPOCH};
use walkdir::WalkDir;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArtifactKind {
    NodeModules,
    RustTarget,
    WebCache,
    PythonVenv,
    DotNet,
    BuildOut,
    Gradle,
    Terraform,
    AiCache,
    GameEngine,
}

impl ArtifactKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::NodeModules => "node_modules",
            Self::RustTarget => "Rust target",
            Self::WebCache => "Web/Tool cache",
            Self::PythonVenv => "Python env",
            Self::DotNet => ".NET bin/obj",
            Self::BuildOut => "Build output",
            Self::Gradle => "Gradle",
            Self::Terraform => "Terraform",
            Self::AiCache => "AI/Global cache",
            Self::GameEngine => "Unity/Engine",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitSafety {
    Ignored,
    NotGitRepo,
    TrackedWarning,
}

#[derive(Debug, Clone)]
pub struct Artifact {
    pub path: PathBuf,
    pub project: String,
    pub folder_name: String,
    pub kind: ArtifactKind,
    pub size_bytes: u64,
    pub file_count: usize,
    pub days_idle: u64,
    pub is_active_recent: bool, // modified < 1 hour ago
    pub last_source: &'static str,
    pub git_safety: GitSafety,
    pub selected: bool,
}

pub struct ScanResult {
    pub artifacts: Vec<Artifact>,
    pub total_bytes: u64,
    pub total_files: usize,
    pub elapsed_ms: u128,
}

pub fn load_all_time_reclaimed() -> u64 {
    let Some(p) = history_path() else {
        return 0;
    };
    fs::read_to_string(p)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

pub fn add_all_time_reclaimed(bytes: u64) -> u64 {
    let next = load_all_time_reclaimed().saturating_add(bytes);
    if let Some(p) = history_path() {
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(p, next.to_string());
    }
    next
}

fn history_path() -> Option<PathBuf> {
    std::env::var("APPDATA")
        .ok()
        .map(|a| PathBuf::from(a).join("dev-cleaner").join("reclaimed_bytes.txt"))
}

pub fn scan_root(root_str: &str) -> Result<ScanResult, String> {
    let start = std::time::Instant::now();
    let root = PathBuf::from(root_str.trim());
    if !root.exists() {
        return Err(format!("Folder does not exist: {}", root.display()));
    }

    let mut found: Vec<(PathBuf, ArtifactKind)> = Vec::new();
    let mut it = WalkDir::new(&root).max_depth(6).into_iter();
    while let Some(entry_res) = it.next() {
        let Ok(entry) = entry_res else {
            continue;
        };
        if !entry.file_type().is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy();
        if matches!(name.as_ref(), ".git" | "built-apps" | ".pnpm-store") {
            it.skip_current_dir();
            continue;
        }

        if let Some(kind) = classify_artifact_dir(entry.path(), &name) {
            found.push((entry.path().to_path_buf(), kind));
            it.skip_current_dir();
        }
    }

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let mut artifacts: Vec<Artifact> = found
        .into_par_iter()
        .map(|(path, kind)| {
            let (size_bytes, file_count) = dir_size_and_count(&path);
            let parent = path.parent().unwrap_or(&root);
            let project = parent
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| parent.to_string_lossy().into_owned());
            let folder_name = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();

            let (git_safety, last_ts, last_source) = inspect_git(parent, &path, now_secs);
            let age_secs = now_secs.saturating_sub(last_ts);
            let days_idle = age_secs / 86_400;
            let is_active_recent = age_secs < 3600;

            Artifact {
                path,
                project,
                folder_name,
                kind,
                size_bytes,
                file_count,
                days_idle,
                is_active_recent,
                last_source,
                git_safety,
                selected: false,
            }
        })
        .collect();

    // Global Windows dev & AI caches (safe to rebuild)
    for (label, path, kind) in global_dev_caches() {
        if path.exists() {
            let (size_bytes, file_count) = dir_size_and_count(&path);
            if size_bytes >= 5 * 1024 * 1024 {
                let last_ts = dir_mtime_secs(&path, now_secs);
                let age_secs = now_secs.saturating_sub(last_ts);
                artifacts.push(Artifact {
                    folder_name: path
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| label.to_string()),
                    path,
                    project: format!("Global ({label})"),
                    kind,
                    size_bytes,
                    file_count,
                    days_idle: age_secs / 86_400,
                    is_active_recent: false,
                    last_source: "cache",
                    git_safety: GitSafety::Ignored,
                    selected: false,
                });
            }
        }
    }

    artifacts.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    let total_bytes: u64 = artifacts.iter().map(|a| a.size_bytes).sum();
    let total_files: usize = artifacts.iter().map(|a| a.file_count).sum();

    Ok(ScanResult {
        artifacts,
        total_bytes,
        total_files,
        elapsed_ms: start.elapsed().as_millis(),
    })
}

fn global_dev_caches() -> Vec<(&'static str, PathBuf, ArtifactKind)> {
    let mut list = Vec::new();
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let l = PathBuf::from(local);
        list.push(("npm-cache", l.join("npm-cache"), ArtifactKind::WebCache));
        list.push(("pip-cache", l.join("pip").join("Cache"), ArtifactKind::PythonVenv));
        list.push(("ms-playwright", l.join("ms-playwright"), ArtifactKind::WebCache));
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let p = PathBuf::from(profile);
        list.push(("cargo-cache", p.join(".cargo").join("registry").join("cache"), ArtifactKind::RustTarget));
        list.push(("dot-cache", p.join(".cache"), ArtifactKind::AiCache));
        list.push(("opencode-tool-output", p.join(".local").join("share").join("opencode").join("tool-output"), ArtifactKind::AiCache));
        list.push(("codex-tmp", p.join(".codex").join("tmp"), ArtifactKind::AiCache));
    }
    list
}

pub fn delete_artifact(path: &Path, permanent: bool) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }
    if permanent {
        fs::remove_dir_all(path).map_err(|e| format!("{}: {e}", path.display()))
    } else {
        trash::delete(path).map_err(|e| format!("{}: {e}", path.display()))
    }
}

fn classify_artifact_dir(path: &Path, name: &str) -> Option<ArtifactKind> {
    let parent = path.parent()?;
    match name {
        "node_modules" => Some(ArtifactKind::NodeModules),
        "target" if parent.join("Cargo.toml").exists() => Some(ArtifactKind::RustTarget),
        ".next" | ".nuxt" | ".turbo" | ".vite" | ".parcel-cache" | ".svelte-kit" | ".astro" => {
            Some(ArtifactKind::WebCache)
        }
        ".venv" | "venv" | "__pycache__" | ".pytest_cache" | ".mypy_cache" | ".ruff_cache" => {
            Some(ArtifactKind::PythonVenv)
        }
        ".gradle" => Some(ArtifactKind::Gradle),
        ".terraform" => Some(ArtifactKind::Terraform),
        "Library" if parent.join("Assets").exists() => Some(ArtifactKind::GameEngine),
        ".dart_tool" => Some(ArtifactKind::BuildOut),
        "obj" | "bin"
            if fs::read_dir(parent)
                .map(|rd| {
                    rd.flatten().any(|e| {
                        let n = e.file_name().to_string_lossy().to_lowercase();
                        n.ends_with(".csproj") || n.ends_with(".fsproj") || n.ends_with(".sln")
                    })
                })
                .unwrap_or(false) =>
        {
            Some(ArtifactKind::DotNet)
        }
        "dist" | "build" | "out"
            if parent.join("package.json").exists() || parent.join("Cargo.toml").exists() =>
        {
            Some(ArtifactKind::BuildOut)
        }
        _ => None,
    }
}

fn dir_size_and_count(path: &Path) -> (u64, usize) {
    let mut bytes = 0u64;
    let mut count = 0usize;
    for e in WalkDir::new(path).into_iter().filter_map(Result::ok) {
        if e.file_type().is_file() {
            count += 1;
            if let Ok(m) = e.metadata() {
                bytes = bytes.saturating_add(m.len());
            }
        }
    }
    (bytes, count)
}

fn inspect_git(parent: &Path, target: &Path, fallback_now: u64) -> (GitSafety, u64, &'static str) {
    let repo_root = find_git_root(parent);
    if let Some(root) = repo_root {
        let ignored = is_git_ignored(&root, target);
        let safety = if ignored {
            GitSafety::Ignored
        } else {
            GitSafety::TrackedWarning
        };
        if let Some(ts) = last_commit_unix(&root) {
            return (safety, ts, "git");
        }
        return (safety, dir_mtime_secs(target, fallback_now), "mtime");
    }
    (
        GitSafety::NotGitRepo,
        dir_mtime_secs(target, fallback_now),
        "mtime",
    )
}

fn find_git_root(start: &Path) -> Option<PathBuf> {
    let mut cur = start.to_path_buf();
    for _ in 0..5 {
        if cur.join(".git").exists() {
            return Some(cur);
        }
        if !cur.pop() {
            break;
        }
    }
    None
}

fn is_git_ignored(repo_root: &Path, path: &Path) -> bool {
    let rel = path.strip_prefix(repo_root).unwrap_or(path);
    silent_cmd("git")
        .arg("-C")
        .arg(repo_root)
        .args(["check-ignore", "-q"])
        .arg(rel)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn last_commit_unix(repo_root: &Path) -> Option<u64> {
    let out = silent_cmd("git")
        .arg("-C")
        .arg(repo_root)
        .args(["log", "-1", "--format=%ct"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u64>()
        .ok()
}

fn dir_mtime_secs(path: &Path, fallback: u64) -> u64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(fallback)
}

pub fn format_bytes(bytes: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= GB {
        format!("{:.2} GB", bytes as f64 / GB)
    } else if bytes as f64 >= MB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_sizes_accurately() {
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GB");
    }
}
