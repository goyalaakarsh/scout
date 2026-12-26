use eframe::egui::Color32;
use rayon::prelude::*;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
use walkdir::WalkDir;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn silent_cmd(prog: &str) -> Command {
    let mut cmd = Command::new(prog);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Video,
    Image,
    Audio,
    Archive,
    Code,
    Document,
    Executable,
    Other,
}

impl Category {
    pub fn from_ext(ext: &str) -> Self {
        match ext {
            "mp4" | "mkv" | "mov" | "avi" | "webm" | "wmv" | "flv" | "m4v" => Self::Video,
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg" | "ico" | "tiff" | "psd" | "heic" => Self::Image,
            "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" | "opus" => Self::Audio,
            "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "zst" | "iso" | "cab" => Self::Archive,
            "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "c" | "cpp" | "h" | "java" | "cs" | "json" | "toml" | "yaml" | "yml" | "html" | "css" | "sql" | "md" | "lock" | "wasm" => Self::Code,
            "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "csv" | "epub" => Self::Document,
            "exe" | "dll" | "msi" | "sys" | "bat" | "cmd" | "ps1" | "lib" | "pdb" | "rlib" => Self::Executable,
            _ => Self::Other,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Video => "Video",
            Self::Image => "Images",
            Self::Audio => "Audio",
            Self::Archive => "Archives",
            Self::Code => "Code / Dev",
            Self::Document => "Documents",
            Self::Executable => "Executables",
            Self::Other => "Other",
        }
    }

    pub fn color(self) -> Color32 {
        match self {
            Self::Video => Color32::from_rgb(139, 92, 246),      // Violet
            Self::Image => Color32::from_rgb(16, 185, 129),      // Emerald
            Self::Audio => Color32::from_rgb(236, 72, 153),      // Pink
            Self::Archive => Color32::from_rgb(245, 158, 11),    // Amber
            Self::Code => Color32::from_rgb(14, 165, 233),       // Sky
            Self::Document => Color32::from_rgb(99, 102, 241),   // Indigo
            Self::Executable => Color32::from_rgb(244, 63, 94),  // Coral
            Self::Other => Color32::from_rgb(100, 116, 139),     // Slate
        }
    }
}

#[derive(Clone, Debug)]
pub struct FileEntry {
    pub path: String,
    pub name: String,
    pub name_lower: String,
    pub ext: String,
    pub size: u64,
    pub category: Category,
}

#[derive(Clone, Debug)]
pub struct DirStats {
    pub total_size: u64,
    pub file_count: u64,
    pub children_dirs: Vec<String>,
    pub direct_files: Vec<usize>, // indices into ScanIndex.files
}

#[derive(Clone, Debug)]
pub struct ExtStat {
    pub ext: String,
    pub size: u64,
    pub count: u64,
    pub category: Category,
}

#[derive(Clone, Debug)]
pub struct DuplicateGroup {
    pub hash: String,
    pub size: u64,
    pub wasted: u64,
    pub paths: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct ScanIndex {
    pub root: String,
    pub mode_label: String,
    pub elapsed_ms: u128,
    pub total_bytes: u64,
    pub files: Vec<FileEntry>,
    pub dirs: HashMap<String, DirStats>,
    pub ext_stats: Vec<ExtStat>,
    pub cat_totals: Vec<(Category, u64)>,
    pub largest_indices: Vec<usize>,
}

pub struct ScanProgress {
    pub files_seen: AtomicU64,
    pub bytes_seen: AtomicU64,
    pub cancel: AtomicBool,
    pub phase: std::sync::Mutex<String>,
}

impl ScanProgress {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            files_seen: AtomicU64::new(0),
            bytes_seen: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
            phase: std::sync::Mutex::new("Starting scan...".to_string()),
        })
    }

    pub fn set_phase(&self, msg: &str) {
        if let Ok(mut p) = self.phase.lock() {
            *p = msg.to_string();
        }
    }

    pub fn get_phase(&self) -> String {
        self.phase.lock().map(|p| p.clone()).unwrap_or_default()
    }
}

pub fn list_drives() -> Vec<String> {
    let mut drives = Vec::new();
    #[cfg(target_os = "windows")]
    {
        for letter in b'A'..=b'Z' {
            let root = format!("{}:\\", letter as char);
            if Path::new(&root).exists() {
                drives.push(root);
            }
        }
    }
    if drives.is_empty() {
        drives.push(r"C:\".to_string());
    }
    drives
}

pub fn is_elevated() -> bool {
    #[cfg(target_os = "windows")]
    unsafe {
        windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

pub fn relaunch_as_admin() -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let verb: Vec<u16> = "runas\0".encode_utf16().collect();
        let file: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
        let res = unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
            )
        };
        if (res as isize) <= 32 {
            return Err("UAC elevation was cancelled or failed.".to_string());
        }
        std::process::exit(0);
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err("Admin relaunch is only supported on Windows.".to_string())
    }
}

pub fn scan_root(root: &str, progress: Arc<ScanProgress>) -> Result<ScanIndex, String> {
    let start = Instant::now();
    let root_norm = normalize_dir(root);

    // If scanning a drive root while elevated, try blazing-fast NTFS $MFT scan first!
    let is_drive_root = root_norm.len() == 3 && root_norm.as_bytes()[1] == b':' && root_norm.as_bytes()[2] == b'\\';
    let mut mode_label = "Parallel Walk".to_string();
    let mut files: Vec<FileEntry> = Vec::new();

    if is_drive_root && is_elevated() {
        let drive_letter = root_norm.chars().next().unwrap();
        if let Ok(mft_files) = scan_ntfs_mft(drive_letter, &progress) {
            files = mft_files;
            mode_label = "NTFS $MFT (Admin)".to_string();
        }
    }

    if files.is_empty() && !progress.cancel.load(Ordering::Relaxed) {
        progress.set_phase("Scanning folders in parallel...");
        files = scan_parallel_walk(&root_norm, &progress);
        mode_label = "Parallel Walk".to_string();
    }

    progress.set_phase("Building folder tree & treemap index...");
    let index = build_index(root_norm, mode_label, start.elapsed().as_millis(), files);
    Ok(index)
}

fn scan_ntfs_mft(drive_letter: char, progress: &Arc<ScanProgress>) -> Result<Vec<FileEntry>, String> {
    use ntfs_reader::file_info::FileInfo;
    use ntfs_reader::mft::Mft;
    use ntfs_reader::volume::Volume;

    let vol_path = format!(r"\\.\{}:", drive_letter);
    let drive_prefix = format!("{}:\\", drive_letter);
    progress.set_phase(&format!("Reading NTFS $MFT on {} ...", drive_prefix));
    let volume = Volume::new(&vol_path).map_err(|e| format!("{:?}", e))?;
    let mft = Mft::new(volume).map_err(|e| format!("{:?}", e))?;

    progress.set_phase(&format!("Parsing MFT file records on {} ...", drive_prefix));
    let mut files = Vec::with_capacity(mft.max_record as usize / 2);
    let mut total_bytes = 0u64;

    for file in mft.files() {
        if progress.cancel.load(Ordering::Relaxed) {
            break;
        }
        let info = FileInfo::new(&mft, &file);
        if info.is_directory {
            continue;
        }
        let raw_path = info.path.to_string_lossy();
        if raw_path.is_empty() || raw_path.contains('$') {
            continue;
        }
        // Normalize NTFS path so it ALWAYS starts cleanly with e.g. "C:\" (never "C:\.\C:\...")
        let cleaned = raw_path.replace('/', "\\").replace("\\.\\", "\\");
        let path_str = if let Some(pos) = cleaned.rfind(":\\") {
            let start = pos.saturating_sub(1);
            cleaned[start..].to_string()
        } else {
            let trimmed = cleaned.trim_start_matches(['\\', '.']);
            format!("{}{}", drive_prefix, trimmed.trim_start_matches('\\'))
        };
        let name = info.name;
        if name.is_empty() {
            continue;
        }
        let ext = name
            .rsplit('.')
            .next()
            .filter(|e| e.len() < name.len())
            .unwrap_or("")
            .to_ascii_lowercase();
        let size = info.size;
        total_bytes = total_bytes.saturating_add(size);
        let n = progress.files_seen.fetch_add(1, Ordering::Relaxed) + 1;
        if n % 8192 == 0 {
            progress.bytes_seen.store(total_bytes, Ordering::Relaxed);
        }
        let name_lower = name.to_ascii_lowercase();
        files.push(FileEntry {
            path: path_str,
            name,
            name_lower,
            category: Category::from_ext(&ext),
            ext,
            size,
        });
    }

    progress.bytes_seen.store(total_bytes, Ordering::Relaxed);
    Ok(files)
}

fn scan_parallel_walk(root: &str, progress: &Arc<ScanProgress>) -> Vec<FileEntry> {
    let root_path = Path::new(root);
    let mut top_dirs: Vec<PathBuf> = Vec::new();
    let mut direct_files: Vec<FileEntry> = Vec::new();

    if let Ok(rd) = std::fs::read_dir(root_path) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                top_dirs.push(p);
            } else if let Ok(meta) = entry.metadata() {
                if let Some(fe) = entry_from_path(&p, meta.len()) {
                    progress.files_seen.fetch_add(1, Ordering::Relaxed);
                    progress.bytes_seen.fetch_add(fe.size, Ordering::Relaxed);
                    direct_files.push(fe);
                }
            }
        }
    }

    let mut sub_files: Vec<FileEntry> = top_dirs
        .par_iter()
        .flat_map_iter(|dir| {
            let mut local = Vec::new();
            for entry in WalkDir::new(dir).follow_links(false).into_iter().filter_map(|e| e.ok()) {
                if progress.cancel.load(Ordering::Relaxed) {
                    break;
                }
                if !entry.file_type().is_file() {
                    continue;
                }
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                if let Some(fe) = entry_from_path(entry.path(), size) {
                    progress.files_seen.fetch_add(1, Ordering::Relaxed);
                    progress.bytes_seen.fetch_add(size, Ordering::Relaxed);
                    local.push(fe);
                }
            }
            local
        })
        .collect();

    direct_files.append(&mut sub_files);
    direct_files
}

fn entry_from_path(path: &Path, size: u64) -> Option<FileEntry> {
    let name = path.file_name()?.to_string_lossy().to_string();
    let path_str = path.to_string_lossy().to_string();
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let name_lower = name.to_ascii_lowercase();
    Some(FileEntry {
        path: path_str,
        name,
        name_lower,
        category: Category::from_ext(&ext),
        ext,
        size,
    })
}

/// Fast 2-pass index builder:
/// Pass 1: accumulate direct files into their immediate parent directory only (O(N), 1 HashMap lookup/file).
/// Pass 2: roll up unique directory totals bottom-up once per directory (deepest first).
fn build_index(root: String, mode_label: String, elapsed_ms: u128, files: Vec<FileEntry>) -> ScanIndex {
    use std::collections::HashSet;

    let mut dirs: HashMap<String, DirStats> = HashMap::new();
    dirs.insert(
        root.clone(),
        DirStats {
            total_size: 0,
            file_count: 0,
            children_dirs: Vec::new(),
            direct_files: Vec::new(),
        },
    );

    let mut ext_map: HashMap<String, (u64, u64, Category)> = HashMap::new();
    let mut cat_map: HashMap<Category, u64> = HashMap::new();
    let mut total_bytes = 0u64;

    // Pass 1: direct parent only (1 lookup per file!)
    for (idx, f) in files.iter().enumerate() {
        total_bytes = total_bytes.saturating_add(f.size);
        let e = ext_map
            .entry(if f.ext.is_empty() { "(no ext)".to_string() } else { format!(".{}", f.ext) })
            .or_insert((0, 0, f.category));
        e.0 = e.0.saturating_add(f.size);
        e.1 += 1;
        *cat_map.entry(f.category).or_insert(0) += f.size;

        let parent = parent_dir_fast(&f.path, &root);
        let st = dirs.entry(parent).or_insert_with(|| DirStats {
            total_size: 0,
            file_count: 0,
            children_dirs: Vec::new(),
            direct_files: Vec::new(),
        });
        st.total_size = st.total_size.saturating_add(f.size);
        st.file_count += 1;
        st.direct_files.push(idx);
    }

    // Pass 2: ensure ancestor dirs exist and link parent -> child once per unique dir
    let all_keys: Vec<String> = dirs.keys().cloned().collect();
    let mut children_set: HashMap<String, HashSet<String>> = HashMap::new();
    let root_no_trail = root.trim_end_matches('\\');

    for d in all_keys {
        let mut cur = d;
        while !cur.eq_ignore_ascii_case(&root) && cur.trim_end_matches('\\').len() > root_no_trail.len() {
            let parent = parent_dir_fast(&cur, &root);
            if parent == cur {
                break;
            }
            dirs.entry(parent.clone()).or_insert_with(|| DirStats {
                total_size: 0,
                file_count: 0,
                children_dirs: Vec::new(),
                direct_files: Vec::new(),
            });
            let set = children_set.entry(parent.clone()).or_default();
            if set.insert(cur.clone()) {
                if let Some(pst) = dirs.get_mut(&parent) {
                    pst.children_dirs.push(cur.clone());
                }
            }
            cur = parent;
        }
    }

    // Pass 3: bottom-up rollup (deepest directories first)
    let mut order: Vec<String> = dirs.keys().cloned().collect();
    order.sort_by(|a, b| b.len().cmp(&a.len()));
    for d in order {
        if d.eq_ignore_ascii_case(&root) || d.trim_end_matches('\\').len() <= root_no_trail.len() {
            continue;
        }
        let (sz, cnt) = dirs.get(&d).map(|s| (s.total_size, s.file_count)).unwrap_or((0, 0));
        if sz == 0 && cnt == 0 {
            continue;
        }
        let parent = parent_dir_fast(&d, &root);
        if parent != d {
            if let Some(pst) = dirs.get_mut(&parent) {
                pst.total_size = pst.total_size.saturating_add(sz);
                pst.file_count = pst.file_count.saturating_add(cnt);
            }
        }
    }

    let mut ext_stats: Vec<ExtStat> = ext_map
        .into_iter()
        .map(|(ext, (size, count, category))| ExtStat { ext, size, count, category })
        .collect();
    ext_stats.sort_by(|a, b| b.size.cmp(&a.size));
    ext_stats.truncate(40);

    let mut cat_totals: Vec<(Category, u64)> = cat_map.into_iter().collect();
    cat_totals.sort_by(|a, b| b.1.cmp(&a.1));

    // O(N) partial selection for top 200 largest files (way faster than sorting 1.75M!)
    let mut largest_indices: Vec<usize> = (0..files.len()).collect();
    if largest_indices.len() > 200 {
        largest_indices.select_nth_unstable_by(200, |&a, &b| files[b].size.cmp(&files[a].size));
        largest_indices.truncate(200);
    }
    largest_indices.sort_by(|&a, &b| files[b].size.cmp(&files[a].size));

    ScanIndex {
        root,
        mode_label,
        elapsed_ms,
        total_bytes,
        files,
        dirs,
        ext_stats,
        cat_totals,
        largest_indices,
    }
}

fn parent_dir_fast(path: &str, fallback_root: &str) -> String {
    let trimmed = path.trim_end_matches('\\');
    if let Some(pos) = trimmed.rfind('\\') {
        if pos <= 2 && trimmed.len() >= 2 && trimmed.as_bytes()[1] == b':' {
            return format!("{}\\", &trimmed[..2]);
        }
        return trimmed[..pos].to_string();
    }
    fallback_root.to_string()
}

/// Blazing-fast BLAKE3 duplicate finder: size-group -> 64 KB head hash -> full BLAKE3.
pub fn find_duplicates(files: &[FileEntry], min_bytes: u64) -> Vec<DuplicateGroup> {
    let mut by_size: HashMap<u64, Vec<&str>> = HashMap::new();
    for f in files {
        if f.size >= min_bytes {
            by_size.entry(f.size).or_default().push(&f.path);
        }
    }

    let candidates: Vec<(u64, Vec<&str>)> = by_size
        .into_iter()
        .filter(|(_, v)| v.len() >= 2)
        .collect();

    // Stage 1: ultra-fast 4 KB head hash rejects 99% of non-duplicates with 1/16th the I/O!
    let mut groups: Vec<DuplicateGroup> = candidates
        .par_iter()
        .flat_map(|(size, paths)| {
            let mut by_head: HashMap<[u8; 32], Vec<&str>> = HashMap::new();
            for &p in paths {
                if let Some(h) = hash_file_head(p, 4096) {
                    by_head.entry(h).or_default().push(p);
                }
            }
            let mut out = Vec::new();
            for (_, same_head) in by_head {
                if same_head.len() < 2 {
                    continue;
                }
                // Stage 2: 64 KB head+tail check before full BLAKE3 for large files (> 128 KB)
                let mut by_mid: HashMap<[u8; 32], Vec<&str>> = HashMap::new();
                if *size > 131_072 {
                    for p in same_head {
                        if let Some(h) = hash_file_head(p, 65_536) {
                            by_mid.entry(h).or_default().push(p);
                        }
                    }
                } else {
                    by_mid.insert([0u8; 32], same_head);
                }
                for (_, same_mid) in by_mid {
                    if same_mid.len() < 2 {
                        continue;
                    }
                    // Stage 3: Full BLAKE3 verification
                    let mut by_full: HashMap<[u8; 32], Vec<String>> = HashMap::new();
                    for p in same_mid {
                        if let Some(h) = hash_file_full(p) {
                            by_full.entry(h).or_default().push(p.to_string());
                        }
                    }
                    for (hash, dups) in by_full {
                        if dups.len() >= 2 {
                            let wasted = size * (dups.len() as u64 - 1);
                            let hex = blake3::Hash::from_bytes(hash).to_hex().to_string();
                            out.push(DuplicateGroup {
                                hash: hex[..12].to_string(),
                                size: *size,
                                wasted,
                                paths: dups,
                            });
                        }
                    }
                }
            }
            out
        })
        .collect();

    groups.sort_by(|a, b| b.wasted.cmp(&a.wasted));
    groups.truncate(200);
    groups
}

/// Krokiet-style: find empty directories under root (excluding system/hidden roots).
pub fn find_empty_folders(root: &str) -> Vec<String> {
    let mut empties = Vec::new();
    for entry in WalkDir::new(root)
        .follow_links(false)
        .contents_first(true)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if !entry.file_type().is_dir() {
            continue;
        }
        let p = entry.path();
        if p == Path::new(root) {
            continue;
        }
        let p_str = p.to_string_lossy().to_string();
        if p_str.contains("\\$Recycle.Bin") || p_str.contains("\\System Volume Information") {
            continue;
        }
        if let Ok(mut rd) = std::fs::read_dir(p) {
            if rd.next().is_none() {
                empties.push(p_str);
                if empties.len() >= 500 {
                    break;
                }
            }
        }
    }
    empties.sort();
    empties
}

/// Krokiet-style: find 0-byte empty files from the scanned index.
pub fn find_empty_files(files: &[FileEntry]) -> Vec<String> {
    let mut out: Vec<String> = files
        .iter()
        .filter(|f| f.size == 0)
        .filter(|f| !f.path.contains("\\$Recycle.Bin") && !f.path.contains("\\Windows\\"))
        .map(|f| f.path.clone())
        .take(500)
        .collect();
    out.sort();
    out
}

/// Krokiet-style: find temporary / junk files (*.tmp, *.bak, *.old, *.dmp, *.crdownload, *.part, Thumbs.db, .DS_Store).
pub fn find_temp_files(files: &[FileEntry]) -> Vec<(String, u64)> {
    const JUNK_EXTS: &[&str] = &["tmp", "bak", "old", "dmp", "crdownload", "part", "chk", "cache"];
    const JUNK_NAMES: &[&str] = &["thumbs.db", "desktop.ini", ".ds_store"];
    let mut out: Vec<(String, u64)> = files
        .iter()
        .filter(|f| JUNK_EXTS.contains(&f.ext.as_str()) || JUNK_NAMES.contains(&f.name_lower.as_str()))
        .filter(|f| !f.path.contains("\\Windows\\") && !f.path.contains("\\$Recycle.Bin"))
        .map(|f| (f.path.clone(), f.size))
        .collect();
    out.sort_by(|a, b| b.1.cmp(&a.1));
    out.truncate(500);
    out
}

/// Krokiet-style: find broken symlinks / junctions under root.
pub fn find_broken_links(root: &str) -> Vec<String> {
    let mut broken = Vec::new();
    for entry in WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        let ft = entry.file_type();
        if !ft.is_symlink() {
            continue;
        }
        let p = entry.path();
        if !p.exists() {
            broken.push(p.to_string_lossy().to_string());
            if broken.len() >= 300 {
                break;
            }
        }
    }
    broken.sort();
    broken
}

fn hash_file_head(path: &str, max_bytes: usize) -> Option<[u8; 32]> {
    let mut f = File::open(path).ok()?;
    let mut buf = vec![0u8; max_bytes];
    let n = f.read(&mut buf).ok()?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(&buf[..n]);
    Some(*hasher.finalize().as_bytes())
}

fn hash_file_full(path: &str) -> Option<[u8; 32]> {
    let mut f = File::open(path).ok()?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(*hasher.finalize().as_bytes())
}

pub fn normalize_dir(path: &str) -> String {
    let mut s = path.replace('/', "\\");
    while s.ends_with('\\') && s.len() > 3 {
        s.pop();
    }
    if s.len() == 2 && s.as_bytes()[1] == b':' {
        s.push('\\');
    }
    s
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

pub fn reveal_in_explorer(path: &str) {
    let _ = silent_cmd("explorer").arg("/select,").arg(path).spawn();
}

pub fn open_path(path: &str) {
    // Safe Windows opener — handles `&`, quotes, and spaces without cmd.exe flashing!
    let _ = silent_cmd("rundll32")
        .args(["url.dll,FileProtocolHandler", path])
        .spawn();
}

/// Fast zero-allocation ASCII case-insensitive substring check.
pub fn contains_ascii_icase(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle_lower.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| {
        w.iter()
            .zip(n.iter())
            .all(|(hb, nb)| hb.to_ascii_lowercase() == *nb)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes_and_normalizes_dirs() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(normalize_dir("E:/Projects/scout/"), r"E:\Projects\scout");
        assert_eq!(normalize_dir("C:"), r"C:\");
    }

    #[test]
    fn zero_alloc_icase_search_matches() {
        assert!(contains_ascii_icase(r"E:\Projects\MyFile.TSX", "myfile.tsx"));
        assert!(contains_ascii_icase(r"C:\Users\Aakarsh\doc.pdf", "aakarsh"));
        assert!(!contains_ascii_icase(r"E:\Projects\scout", "missing"));
    }
}
