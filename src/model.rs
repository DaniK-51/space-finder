use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::PathBuf;

/// A file found during scanning.
#[derive(Clone, Debug)]
pub struct FileEntry {
    pub path: PathBuf,
    pub name: String,
    pub ext: String,
    /// Logical size (how much the file weighs).
    pub size: u64,
    /// Bytes actually occupied on disk (compression, sparse, cloud offload).
    pub on_disk: u64,
    pub modified_ms: Option<i64>,
}

/// Aggregated folder statistics (recursive).
#[derive(Clone, Copy, Debug, Default)]
pub struct DirAgg {
    /// Total logical size of all files in the subtree.
    pub total_size: u64,
    /// Total on-disk size of all files in the subtree.
    pub on_disk_size: u64,
    /// Number of files in the subtree.
    pub file_count: u64,
    /// Number of subfolders in the subtree (excluding the folder itself).
    pub dir_count: u64,
}

/// Full scan result for a root.
#[derive(Clone, Debug, Default)]
pub struct ScanResult {
    pub root: PathBuf,
    pub files: Vec<FileEntry>,
    pub dirs: HashMap<PathBuf, DirAgg>,
    pub total_size: u64,
    pub total_on_disk: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub duration_ms: u64,
    pub scanned_at_ms: i64,
}

/// Which size to display and sort by.
#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum Metric {
    /// How much the file weighs.
    Logical,
    /// How much the file occupies on disk.
    OnDisk,
}

impl Metric {
    pub fn pick(self, logical: u64, on_disk: u64) -> u64 {
        match self {
            Metric::Logical => logical,
            Metric::OnDisk => on_disk,
        }
    }

    pub fn pick_agg(self, agg: &DirAgg) -> u64 {
        self.pick(agg.total_size, agg.on_disk_size)
    }
}

/// Sort column of the file list.
#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum SortKey {
    Name,
    Size,
    OnDisk,
    Ext,
    Modified,
}

/// Extension statistics: (extension, size, on-disk, count).
pub type ExtStats = Vec<(String, u64, u64, u64)>;

/// Index "folder -> subfolders sorted by size".
pub type Children = HashMap<PathBuf, Vec<(PathBuf, DirAgg)>>;

/// Builds the "folder -> subfolders" index for the tree and the treemap.
pub fn build_children(result: &ScanResult) -> Children {
    let mut map: Children = HashMap::new();
    for (p, agg) in &result.dirs {
        if let Some(parent) = p.parent() {
            map.entry(parent.to_path_buf())
                .or_default()
                .push((p.clone(), *agg));
        }
    }
    for list in map.values_mut() {
        list.sort_by_key(|(_, agg)| std::cmp::Reverse(agg.total_size));
    }
    map
}

/// Fully prepared data for rendering.
///
/// Heavy computation (statistics, folder index) runs outside the UI thread.
pub struct Prepared {
    pub result: ScanResult,
    pub ext_stats: ExtStats,
    pub children: Children,
}

impl Prepared {
    pub fn from_result(result: ScanResult) -> Prepared {
        let mut by_ext: HashMap<String, (u64, u64, u64)> = HashMap::new();
        for f in &result.files {
            let e = by_ext.entry(f.ext.clone()).or_default();
            e.0 += f.size;
            e.1 += f.on_disk;
            e.2 += 1;
        }
        let mut ext_stats: ExtStats = by_ext
            .into_iter()
            .map(|(ext, (size, on_disk, count))| (ext, size, on_disk, count))
            .collect();
        ext_stats.sort_by_key(|e| std::cmp::Reverse(e.1));
        let children = build_children(&result);
        Prepared {
            result,
            ext_stats,
            children,
        }
    }
}

/// Filter and sort parameters of the file list.
#[derive(Clone, Debug)]
pub struct ViewSpec {
    pub scope: PathBuf,
    pub filter_text: String,
    pub use_regex: bool,
    pub min_size: u64,
    pub ext_filter: Option<String>,
    pub metric: Metric,
    pub sort: SortKey,
    pub sort_desc: bool,
}

/// Filters and sorts the file list (heavy work for large folders).
pub fn build_view(result: &ScanResult, spec: &ViewSpec) -> Vec<u32> {
    let re = if spec.use_regex && !spec.filter_text.is_empty() {
        regex::Regex::new(&spec.filter_text).ok()
    } else {
        None
    };
    let needle = if spec.use_regex {
        String::new()
    } else {
        spec.filter_text.to_lowercase()
    };

    let mut view: Vec<u32> = Vec::new();
    for (i, f) in result.files.iter().enumerate() {
        if !spec.scope.as_os_str().is_empty() && !f.path.starts_with(&spec.scope) {
            continue;
        }
        if spec.metric.pick(f.size, f.on_disk) < spec.min_size {
            continue;
        }
        if let Some(want) = &spec.ext_filter {
            if &f.ext != want {
                continue;
            }
        }
        if !needle.is_empty() && !f.name.to_lowercase().contains(&needle) {
            continue;
        }
        if let Some(re) = &re {
            if !re.is_match(&f.name) {
                continue;
            }
        }
        view.push(i as u32);
    }

    let key = spec.sort;
    let desc = spec.sort_desc;
    view.sort_by(|&a, &b| {
        let fa = &result.files[a as usize];
        let fb = &result.files[b as usize];
        let ord = match key {
            SortKey::Name => ci_cmp(&fa.name, &fb.name),
            SortKey::Size => fa.size.cmp(&fb.size),
            SortKey::OnDisk => fa.on_disk.cmp(&fb.on_disk),
            SortKey::Ext => fa.ext.cmp(&fb.ext),
            SortKey::Modified => fa.modified_ms.cmp(&fb.modified_ms),
        };
        if desc {
            ord.reverse()
        } else {
            ord
        }
    });
    view
}

/// Case-insensitive string comparison without allocations.
pub fn ci_cmp(a: &str, b: &str) -> Ordering {
    a.chars()
        .flat_map(char::to_lowercase)
        .cmp(b.chars().flat_map(char::to_lowercase))
}

impl ScanResult {
    /// Folder aggregate; zeros for the root and any node without a record.
    pub fn dir_agg(&self, dir: &std::path::Path) -> DirAgg {
        self.dirs.get(dir).copied().unwrap_or_default()
    }
}

/// Human-readable size (binary units).
pub fn human_size(b: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    if b < 1024 {
        return format!("{b} B");
    }
    let mut v = b as f64;
    let mut i = 0usize;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if v >= 100.0 {
        format!("{v:.0} {}", UNITS[i])
    } else if v >= 10.0 {
        format!("{v:.1} {}", UNITS[i])
    } else {
        format!("{v:.2} {}", UNITS[i])
    }
}

/// Formats unix time in milliseconds: "2026-01-05 14:03".
pub fn format_time(ms: Option<i64>) -> String {
    match ms {
        Some(ms) => match chrono::DateTime::from_timestamp_millis(ms) {
            Some(dt) => dt
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string(),
            None => "—".into(),
        },
        None => "—".into(),
    }
}

/// Lowercase file extension without the dot ("zip", "" if none).
pub fn ext_of(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((base, ext)) if !base.is_empty() && !ext.contains(['\\', '/']) && ext.len() <= 12 => {
            ext.to_ascii_lowercase()
        }
        _ => String::new(),
    }
}

/// Share of `part` in `total`, in percent (0..=100).
pub fn percent(part: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        part as f64 * 100.0 / total as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, size: u64, on_disk: u64) -> FileEntry {
        FileEntry {
            path: PathBuf::from("/root").join(name),
            name: name.into(),
            ext: ext_of(name),
            size,
            on_disk,
            modified_ms: None,
        }
    }

    fn spec() -> ViewSpec {
        ViewSpec {
            scope: PathBuf::from("/root"),
            filter_text: String::new(),
            use_regex: false,
            min_size: 0,
            ext_filter: None,
            metric: Metric::OnDisk,
            sort: SortKey::OnDisk,
            sort_desc: true,
        }
    }

    #[test]
    fn human_size_formats_binary_units() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1024), "1.00 KB");
        assert_eq!(human_size(1536), "1.50 KB");
        assert_eq!(human_size(10 * 1024), "10.0 KB");
        assert_eq!(human_size(150 * 1024 * 1024), "150 MB");
        assert_eq!(human_size(2 * 1024 * 1024 * 1024), "2.00 GB");
    }

    #[test]
    fn human_size_boundary_precision() {
        assert_eq!(human_size(2048), "3.00 KB");
    }

    #[test]
    fn percent_shares() {
        assert_eq!(percent(50, 100), 50.0);
        assert_eq!(percent(1, 0), 0.0);
        assert_eq!(percent(1, 3), 100.0 / 3.0);
    }

    #[test]
    fn build_view_filters_and_sorts() {
        let result = ScanResult {
            root: PathBuf::from("/root"),
            files: vec![
                file("a.zip", 100, 0),    // offloaded to the cloud
                file("b.txt", 5, 4096),
                file("c.zip", 50, 50),
            ],
            ..Default::default()
        };

        // Sort by on-disk size, descending.
        let view = build_view(&result, &spec());
        assert_eq!(view, vec![1, 2, 0]);

        // Filter by extension + minimum size (in the selected metric).
        let mut s = spec();
        s.ext_filter = Some("zip".into());
        assert_eq!(build_view(&result, &s), vec![2, 0]);

        let mut s = spec();
        s.min_size = 1024;
        assert_eq!(build_view(&result, &s), vec![1]);

        // Search by name (case-insensitive).
        let mut s = spec();
        s.filter_text = "B.TX".into();
        assert_eq!(build_view(&result, &s), vec![1]);
    }
}
