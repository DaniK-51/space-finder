use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::index::Index;
use crate::model::{ext_of, DirAgg, FileEntry, Prepared, ScanResult};

/// Сообщения фонового сканирования.
pub enum ScanMsg {
    Progress { entries: u64, bytes: u64 },
    /// Началось сохранение снимка в индекс (всего файлов).
    Saving { total: u64 },
    /// Скан завершён. `saved_id` — снимок в индексе, `save_err` — ошибка сохранения.
    Done {
        prepared: Box<Prepared>,
        saved_id: Option<i64>,
        save_err: Option<String>,
    },
    Cancelled,
}

/// Ручка на запущенный скан: канал сообщений, отмена, прогресс сохранения.
pub struct ScanHandle {
    pub rx: Receiver<ScanMsg>,
    pub cancel: Arc<AtomicBool>,
    /// Сколько строк уже сохранено в индекс (фаза сохранения).
    pub save_progress: Arc<AtomicU64>,
}

impl ScanHandle {
    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
    }
}

struct Shared {
    files: Mutex<Vec<FileEntry>>,
    dirs: Mutex<Vec<PathBuf>>,
    entries: AtomicU64,
    bytes: AtomicU64,
    cancel: Arc<AtomicBool>,
    skip_hidden: bool,
}

/// Запускает сканирование `root` в фоновом потоке (параллельный обход).
///
/// `save` — сохранить снимок в индекс после сканирования (там же, в фоне).
pub fn start_scan(root: PathBuf, skip_hidden: bool, save: bool) -> ScanHandle {
    let (tx, rx) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let save_progress = Arc::new(AtomicU64::new(0));
    let handle = ScanHandle {
        rx,
        cancel: cancel.clone(),
        save_progress: save_progress.clone(),
    };
    let _ = std::thread::Builder::new()
        .name("scan".into())
        .spawn(move || run(root, tx, cancel, skip_hidden, save, save_progress));
    handle
}

fn run(
    root: PathBuf,
    tx: Sender<ScanMsg>,
    cancel: Arc<AtomicBool>,
    skip_hidden: bool,
    save: bool,
    save_progress: Arc<AtomicU64>,
) {
    let started = Instant::now();
    let shared = Shared {
        files: Mutex::new(Vec::new()),
        dirs: Mutex::new(Vec::new()),
        entries: AtomicU64::new(0),
        bytes: AtomicU64::new(0),
        cancel: cancel.clone(),
        skip_hidden,
    };

    let stop = AtomicBool::new(false);
    // Поток-репортёр: шлёт прогресс каждые 100 мс.
    let tx_progress = tx.clone();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !stop.load(Relaxed) {
                let _ = tx_progress.send(ScanMsg::Progress {
                    entries: shared.entries.load(Relaxed),
                    bytes: shared.bytes.load(Relaxed),
                });
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        });

        rayon::scope(|s| {
            s.spawn(|s| walk_dir(s, &root, &shared));
        });

        stop.store(true, Relaxed);
    });

    if cancel.load(Relaxed) {
        let _ = tx.send(ScanMsg::Cancelled);
        return;
    }

    let files = shared.files.into_inner().unwrap();
    let dir_list = shared.dirs.into_inner().unwrap();
    let result = aggregate(root, files, dir_list, started.elapsed().as_millis() as u64);

    // Сохранение в индекс — в этом же фоновом потоке, UI не блокируется.
    let mut saved_id = None;
    let mut save_err = None;
    if save {
        let _ = tx.send(ScanMsg::Saving {
            total: result.file_count,
        });
        match Index::open_default() {
            Ok(index) => match index.save_scan(&result, Some(&save_progress)) {
                Ok(id) => saved_id = Some(id),
                Err(e) => save_err = Some(format!("Не удалось сохранить в индекс: {e}")),
            },
            Err(e) => save_err = Some(format!("Индекс недоступен: {e}")),
        }
    }

    let prepared = Prepared::from_result(result);
    let _ = tx.send(ScanMsg::Done {
        prepared: Box::new(prepared),
        saved_id,
        save_err,
    });
}

/// Рекурсивный параллельный обход: подпапки раздаются в пул rayon.
fn walk_dir<'s>(s: &rayon::Scope<'s>, dir: &Path, sh: &'s Shared) {
    if sh.cancel.load(Relaxed) {
        return;
    }
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return,
    };

    let mut local: Vec<FileEntry> = Vec::new();
    let mut subdirs: Vec<PathBuf> = Vec::new();

    for ent in rd {
        if sh.cancel.load(Relaxed) {
            return;
        }
        let Ok(ent) = ent else { continue };
        let Ok(ft) = ent.file_type() else { continue };
        // Симлинки/джанкшены пропускаем — защита от циклов.
        if ft.is_symlink() {
            continue;
        }
        let name = ent.file_name().to_string_lossy().into_owned();
        if ft.is_dir() {
            if sh.skip_hidden && is_hidden_dir(dir, &name) {
                continue;
            }
            subdirs.push(dir.join(name));
        } else if ft.is_file() {
            if sh.skip_hidden && is_hidden(&ent) {
                continue;
            }
            let Ok(md) = ent.metadata() else { continue };
            let size = md.len();
            let fpath = dir.join(&name);
            let on_disk = on_disk_of(&fpath, &md, size);
            let modified_ms = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64);
            local.push(FileEntry {
                path: fpath,
                ext: ext_of(&name),
                name,
                size,
                on_disk,
                modified_ms,
            });
            sh.entries.fetch_add(1, Relaxed);
            sh.bytes.fetch_add(size, Relaxed);
        }
    }

    if !local.is_empty() {
        sh.files.lock().unwrap().extend(local);
    }
    sh.dirs.lock().unwrap().push(dir.to_path_buf());

    for sub in subdirs {
        if sh.cancel.load(Relaxed) {
            return;
        }
        s.spawn(move |s| walk_dir(s, &sub, sh));
    }
}

#[cfg(windows)]
fn is_hidden(ent: &std::fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    ent.metadata()
        .map(|m| m.file_attributes() & 0x2 != 0) // FILE_ATTRIBUTE_HIDDEN
        .unwrap_or(false)
}

#[cfg(not(windows))]
fn is_hidden(_ent: &std::fs::DirEntry) -> bool {
    false
}

#[cfg(windows)]
fn is_hidden_dir(_parent: &Path, name: &str) -> bool {
    // Имена вида "$RECYCLE.BIN", "System Volume Information" и т.п.
    name.starts_with('$')
        || name.eq_ignore_ascii_case("System Volume Information")
        || name.starts_with('.')
}

#[cfg(not(windows))]
fn is_hidden_dir(_parent: &Path, name: &str) -> bool {
    name.starts_with('.')
}

/// Реально занятые байты на диске.
///
/// На Windows — GetCompressedFileSizeW: учитывает NTFS-сжатие, sparse-файлы
/// и плейсхолдеры облачных дисков (Яндекс.Диск, OneDrive): выгруженный в облако
/// файл весит почти 0. Запрос метаданных не скачивает файл.
#[cfg(windows)]
fn on_disk_of(path: &Path, _md: &std::fs::Metadata, logical: u64) -> u64 {
    use std::os::windows::ffi::OsStrExt;

    // Префикс \\?\ для длинных путей (> 260 символов).
    let mut wide: Vec<u16> = Vec::with_capacity(path.as_os_str().len() + 4);
    if !path.as_os_str().to_string_lossy().starts_with(r"\\?\") {
        wide.extend(r"\\?\".encode_utf16());
    }
    wide.extend(path.as_os_str().encode_wide());
    wide.push(0);

    unsafe {
        let mut high: u32 = 0;
        let low = GetCompressedFileSizeW(wide.as_ptr(), &mut high);
        if low == 0xFFFF_FFFF && GetLastError() != 0 {
            return logical;
        }
        ((high as u64) << 32) | (low as u64)
    }
}

/// На не-Windows приближаем занятое место через фактические блоки ФС.
#[cfg(not(windows))]
fn on_disk_of(_path: &Path, md: &std::fs::Metadata, logical: u64) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let alloc = md.blocks().saturating_mul(512);
    if alloc == 0 {
        logical
    } else {
        alloc
    }
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetCompressedFileSizeW(lp_file_name: *const u16, lp_file_size_high: *mut u32) -> u32;
    fn GetLastError() -> u32;
}

/// Собирает агрегаты папок из плоского списка файлов.
fn aggregate(
    root: PathBuf,
    files: Vec<FileEntry>,
    dir_list: Vec<PathBuf>,
    duration_ms: u64,
) -> ScanResult {
    let mut dirs: HashMap<PathBuf, DirAgg> = HashMap::with_capacity(dir_list.len() + 1);
    dirs.entry(root.clone()).or_default();
    for d in dir_list {
        dirs.entry(d).or_default();
    }

    let mut total_size = 0u64;
    let mut total_on_disk = 0u64;
    for f in &files {
        total_size += f.size;
        total_on_disk += f.on_disk;
        let mut p = f.path.parent();
        while let Some(d) = p {
            let agg = dirs.entry(d.to_path_buf()).or_default();
            agg.total_size += f.size;
            agg.on_disk_size += f.on_disk;
            agg.file_count += 1;
            if d == root {
                break;
            }
            p = d.parent();
        }
    }

    // Количество подпапок для каждого узла.
    let keys: Vec<PathBuf> = dirs.keys().cloned().collect();
    for d in &keys {
        if let Some(parent) = d.parent() {
            if let Some(agg) = dirs.get_mut(parent) {
                agg.dir_count += 1;
            }
        }
    }

    let file_count = files.len() as u64;
    let dir_count = dirs.len().saturating_sub(1) as u64;
    ScanResult {
        root,
        files,
        dirs,
        total_size,
        total_on_disk,
        file_count,
        dir_count,
        duration_ms,
        scanned_at_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn aggregate_sums_recursively() {
        let root = PathBuf::from("/root");
        let files = vec![
            FileEntry {
                path: root.join("a/one.bin"),
                name: "one.bin".into(),
                ext: "bin".into(),
                size: 100,
                on_disk: 128,
                modified_ms: None,
            },
            FileEntry {
                path: root.join("a/b/two.bin"),
                name: "two.bin".into(),
                ext: "bin".into(),
                size: 50,
                on_disk: 0, // выгружен в облако
                modified_ms: None,
            },
        ];
        let dirs = vec![root.clone(), root.join("a"), root.join("a/b")];
        let r = aggregate(root.clone(), files, dirs, 0);
        assert_eq!(r.total_size, 150);
        assert_eq!(r.total_on_disk, 128);
        assert_eq!(r.file_count, 2);
        assert_eq!(r.dir_agg(&root).total_size, 150);
        assert_eq!(r.dir_agg(&root).on_disk_size, 128);
        assert_eq!(r.dir_agg(&root.join("a")).total_size, 150);
        assert_eq!(r.dir_agg(&root.join("a/b")).total_size, 50);
        assert_eq!(r.dir_agg(&root.join("a/b")).on_disk_size, 0);
        assert_eq!(r.dir_agg(&root.join("a/b")).file_count, 1);
    }

    #[test]
    fn scan_finds_files_and_can_cancel() {
        let dir = std::env::temp_dir().join(format!("spacefinder_test_{}", std::process::id()));
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let mut f = std::fs::File::create(sub.join("big.dat")).unwrap();
        f.write_all(&vec![0u8; 4096]).unwrap();
        drop(f);
        std::fs::write(dir.join("small.txt"), b"abc").unwrap();

        let handle = start_scan(dir.clone(), false, false);
        let mut result = None;
        loop {
            match handle.rx.recv().unwrap() {
                ScanMsg::Done { prepared, .. } => {
                    result = Some(prepared.result);
                    break;
                }
                ScanMsg::Cancelled => panic!("неожиданная отмена"),
                _ => {}
            }
        }
        let r = result.unwrap();
        assert_eq!(r.file_count, 2);
        assert_eq!(r.total_size, 4099);
        assert_eq!(r.dir_agg(&dir).total_size, 4099);
        assert_eq!(r.dir_agg(&sub).total_size, 4096);
        // Занятое на диске не меньше логического для обычных файлов.
        assert!(r.total_on_disk >= r.total_size);

        std::fs::remove_dir_all(&dir).ok();
    }
}
