use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use rusqlite::{params, Connection, OptionalExtension};

use crate::model::{DirAgg, FileEntry, ScanResult};

/// Information about a stored scan snapshot.
#[derive(Clone, Debug)]
pub struct ScanInfo {
    pub id: i64,
    pub root: String,
    pub scanned_at_ms: i64,
    pub total_size: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub duration_ms: u64,
}

/// SQLite index of scan snapshots, so nothing is recomputed on every run.
pub struct Index {
    conn: Connection,
}

impl Index {
    /// Opens the index at `%LOCALAPPDATA%\SpaceFinder\index.db` (Windows).
    pub fn open_default() -> Result<Index, String> {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let dir = base.join("SpaceFinder");
        // Migrate data from the old app name (SizeFinder -> SpaceFinder).
        if !dir.join("index.db").exists() {
            let old = base.join("SizeFinder");
            if old.join("index.db").exists() {
                let _ = std::fs::rename(&old, &dir);
            }
        }
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Self::open(&dir.join("index.db"))
    }

    pub fn open(path: &Path) -> Result<Index, String> {
        let conn = Connection::open(path).map_err(|e| e.to_string())?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            CREATE TABLE IF NOT EXISTS scans (
                id            INTEGER PRIMARY KEY AUTOINCREMENT,
                root          TEXT NOT NULL,
                scanned_at_ms INTEGER NOT NULL,
                total_size    INTEGER NOT NULL,
                file_count    INTEGER NOT NULL,
                dir_count     INTEGER NOT NULL,
                duration_ms   INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS entries (
                scan_id     INTEGER NOT NULL REFERENCES scans(id) ON DELETE CASCADE,
                path        TEXT NOT NULL,
                name        TEXT NOT NULL,
                ext         TEXT NOT NULL,
                size        INTEGER NOT NULL,
                on_disk     INTEGER,
                modified_ms INTEGER,
                PRIMARY KEY (scan_id, path)
            );
            CREATE INDEX IF NOT EXISTS idx_entries_size ON entries(scan_id, size DESC);
            CREATE INDEX IF NOT EXISTS idx_entries_ext  ON entries(scan_id, ext);
            CREATE TABLE IF NOT EXISTS dir_stats (
                scan_id      INTEGER NOT NULL REFERENCES scans(id) ON DELETE CASCADE,
                path         TEXT NOT NULL,
                total_size   INTEGER NOT NULL,
                on_disk_size INTEGER,
                file_count   INTEGER NOT NULL,
                dir_count    INTEGER NOT NULL,
                PRIMARY KEY (scan_id, path)
            );
            ",
        )
        .map_err(|e| e.to_string())?;
        // Migrate old databases: add columns if missing.
        let _ = conn.execute("ALTER TABLE entries ADD COLUMN on_disk INTEGER", []);
        let _ = conn.execute("ALTER TABLE dir_stats ADD COLUMN on_disk_size INTEGER", []);
        Ok(Index { conn })
    }

    /// Saves a snapshot; returns the snapshot id. `progress` counts saved rows.
    ///
    /// Older snapshots of the same root are removed: the list always holds
    /// one (the latest) snapshot per folder.
    pub fn save_scan(
        &self,
        r: &ScanResult,
        progress: Option<&AtomicU64>,
    ) -> Result<i64, String> {
        let tx = self.conn.unchecked_transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO scans (root, scanned_at_ms, total_size, file_count, dir_count, duration_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                r.root.to_string_lossy(),
                r.scanned_at_ms,
                r.total_size as i64,
                r.file_count as i64,
                r.dir_count as i64,
                r.duration_ms as i64
            ],
        )
        .map_err(|e| e.to_string())?;
        let scan_id = tx.last_insert_rowid();

        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO entries (scan_id, path, name, ext, size, on_disk, modified_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )
                .map_err(|e| e.to_string())?;
            for (i, f) in r.files.iter().enumerate() {
                if i % 4096 == 0 {
                    if let Some(p) = progress {
                        p.store(i as u64, Relaxed);
                    }
                }
                let rel = f.path.strip_prefix(&r.root).unwrap_or(&f.path);
                stmt.execute(params![
                    scan_id,
                    rel.to_string_lossy(),
                    f.name,
                    f.ext,
                    f.size as i64,
                    f.on_disk as i64,
                    f.modified_ms
                ])
                .map_err(|e| e.to_string())?;
            }
        }

        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO dir_stats (scan_id, path, total_size, on_disk_size, file_count, dir_count)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )
                .map_err(|e| e.to_string())?;
            for (p, a) in &r.dirs {
                let rel = p.strip_prefix(&r.root).unwrap_or(p);
                stmt.execute(params![
                    scan_id,
                    rel.to_string_lossy(),
                    a.total_size as i64,
                    a.on_disk_size as i64,
                    a.file_count as i64,
                    a.dir_count as i64
                ])
                .map_err(|e| e.to_string())?;
            }
        }

        // One root, one snapshot: delete older snapshots of the same folder.
        let root_str = r.root.to_string_lossy();
        tx.execute(
            "DELETE FROM entries WHERE scan_id IN
             (SELECT id FROM scans WHERE root = ?1 AND id != ?2)",
            params![root_str, scan_id],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM dir_stats WHERE scan_id IN
             (SELECT id FROM scans WHERE root = ?1 AND id != ?2)",
            params![root_str, scan_id],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM scans WHERE root = ?1 AND id != ?2",
            params![root_str, scan_id],
        )
        .map_err(|e| e.to_string())?;

        tx.commit().map_err(|e| e.to_string())?;
        Ok(scan_id)
    }

    /// Snapshot list, newest first.
    pub fn list_scans(&self, limit: u32) -> Vec<ScanInfo> {
        let mut stmt = match self.conn.prepare(
            "SELECT id, root, scanned_at_ms, total_size, file_count, dir_count, duration_ms
             FROM scans ORDER BY id DESC LIMIT ?1",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok(ScanInfo {
                id: row.get(0)?,
                root: row.get(1)?,
                scanned_at_ms: row.get(2)?,
                total_size: row.get::<_, i64>(3)? as u64,
                file_count: row.get::<_, i64>(4)? as u64,
                dir_count: row.get::<_, i64>(5)? as u64,
                duration_ms: row.get::<_, i64>(6)? as u64,
            })
        });
        match rows {
            Ok(rows) => rows.filter_map(|r| r.ok()).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Loads a snapshot from the index. `progress` counts rows read.
    pub fn load_scan(
        &self,
        scan_id: i64,
        progress: Option<&AtomicU64>,
    ) -> Result<ScanResult, String> {
        let root: Option<String> = self
            .conn
            .query_row(
                "SELECT root FROM scans WHERE id = ?1",
                params![scan_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let root = PathBuf::from(root.ok_or("snapshot not found")?);

        let mut files = Vec::new();
        {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT path, name, ext, size, COALESCE(on_disk, size), modified_ms
                     FROM entries WHERE scan_id = ?1",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![scan_id], |row| {
                    let rel: String = row.get(0)?;
                    Ok(FileEntry {
                        path: root.join(rel),
                        name: row.get(1)?,
                        ext: row.get(2)?,
                        size: row.get::<_, i64>(3)? as u64,
                        on_disk: row.get::<_, i64>(4)? as u64,
                        modified_ms: row.get(5)?,
                    })
                })
                .map_err(|e| e.to_string())?;
            for (i, r) in rows.flatten().enumerate() {
                if i % 4096 == 0 {
                    if let Some(p) = progress {
                        p.store(i as u64, Relaxed);
                    }
                }
                files.push(r);
            }
        }

        let mut dirs: HashMap<PathBuf, DirAgg> = HashMap::new();
        {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT path, total_size, COALESCE(on_disk_size, total_size), file_count, dir_count
                     FROM dir_stats WHERE scan_id = ?1",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![scan_id], |row| {
                    let rel: String = row.get(0)?;
                    Ok((
                        root.join(rel),
                        DirAgg {
                            total_size: row.get::<_, i64>(1)? as u64,
                            on_disk_size: row.get::<_, i64>(2)? as u64,
                            file_count: row.get::<_, i64>(3)? as u64,
                            dir_count: row.get::<_, i64>(4)? as u64,
                        },
                    ))
                })
                .map_err(|e| e.to_string())?;
            for r in rows.flatten() {
                dirs.insert(r.0, r.1);
            }
        }

        let info = self
            .list_scans(1000)
            .into_iter()
            .find(|s| s.id == scan_id)
            .unwrap_or(ScanInfo {
                id: scan_id,
                root: root.to_string_lossy().into_owned(),
                scanned_at_ms: 0,
                total_size: 0,
                file_count: 0,
                dir_count: 0,
                duration_ms: 0,
            });

        let total_on_disk = dirs.get(&root).map(|a| a.on_disk_size).unwrap_or(0);

        Ok(ScanResult {
            total_size: info.total_size,
            total_on_disk,
            file_count: info.file_count,
            dir_count: info.dir_count,
            duration_ms: info.duration_ms,
            scanned_at_ms: info.scanned_at_ms,
            root,
            files,
            dirs,
        })
    }

    /// Deletes a snapshot and its data.
    pub fn delete_scan(&self, scan_id: i64) -> Result<(), String> {
        self.conn
            .execute("DELETE FROM scans WHERE id = ?1", params![scan_id])
            .map_err(|e| e.to_string())?;
        self.conn
            .execute("DELETE FROM entries WHERE scan_id = ?1", params![scan_id])
            .map_err(|e| e.to_string())?;
        self.conn
            .execute("DELETE FROM dir_stats WHERE scan_id = ?1", params![scan_id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_load_roundtrip() {
        let path = std::env::temp_dir().join(format!("spacefinder_idx_{}.db", std::process::id()));
        std::fs::remove_file(&path).ok();
        let index = Index::open(&path).unwrap();

        let mut dirs = HashMap::new();
        dirs.insert(
            PathBuf::from("/root"),
            DirAgg {
                total_size: 30,
                on_disk_size: 24,
                file_count: 2,
                dir_count: 1,
            },
        );
        let r = ScanResult {
            root: PathBuf::from("/root"),
            files: vec![
                FileEntry {
                    path: PathBuf::from("/root/a.txt"),
                    name: "a.txt".into(),
                    ext: "txt".into(),
                    size: 10,
                    on_disk: 8,
                    modified_ms: Some(1_700_000_000_000),
                },
                FileEntry {
                    path: PathBuf::from("/root/sub/b.bin"),
                    name: "b.bin".into(),
                    ext: "bin".into(),
                    size: 20,
                    on_disk: 16,
                    modified_ms: None,
                },
            ],
            dirs,
            total_size: 30,
            total_on_disk: 24,
            file_count: 2,
            dir_count: 1,
            duration_ms: 5,
            scanned_at_ms: 1_700_000_000_000,
        };

        let id = index.save_scan(&r, None).unwrap();
        assert!(id > 0);

        let scans = index.list_scans(10);
        assert_eq!(scans.len(), 1);
        assert_eq!(scans[0].total_size, 30);
        assert_eq!(scans[0].id, id);

        // Rescanning the same root replaces the snapshot instead of duplicating it.
        let id2 = index.save_scan(&r, None).unwrap();
        let scans = index.list_scans(10);
        assert_eq!(scans.len(), 1);
        assert_eq!(scans[0].id, id2);
        assert!(index.load_scan(id2, None).is_ok());
        // The old snapshot of the same root is gone.
        assert!(index.load_scan(id, None).is_err());

        let loaded = index.load_scan(id2, None).unwrap();
        assert_eq!(loaded.files.len(), 2);
        assert_eq!(loaded.total_on_disk, 24);
        assert!(
            loaded
                .files
                .iter()
                .any(|f| f.path == PathBuf::from("/root/sub/b.bin") && f.size == 20 && f.on_disk == 16)
        );
        assert!(
            loaded
                .files
                .iter()
                .any(|f| f.path == PathBuf::from("/root/a.txt") && f.modified_ms.is_some())
        );
        assert_eq!(loaded.dirs.len(), 1);
        assert_eq!(loaded.total_size, 30);

        index.delete_scan(id2).unwrap();
        assert!(index.list_scans(10).is_empty());
        std::fs::remove_file(&path).ok();
    }
}
