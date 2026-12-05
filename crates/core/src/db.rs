//! SQLite index: files, applications, usage, and search.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};

use crate::config::{normalize, Config};
use crate::error::{Error, Result};
use crate::fold::like_escape;
use crate::model::{AppEntry, FileEntry, Hit, IndexStatus, NameQuery, UsageRow};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS files (
  id INTEGER PRIMARY KEY,
  path TEXT UNIQUE NOT NULL,
  parent TEXT NOT NULL,
  name TEXT NOT NULL,
  name_folded TEXT NOT NULL,
  ext TEXT NOT NULL DEFAULT '',
  is_dir INTEGER NOT NULL,
  is_hidden INTEGER NOT NULL,
  size INTEGER NOT NULL DEFAULT 0,
  mtime INTEGER NOT NULL DEFAULT 0,
  mode INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_files_folded ON files(name_folded);
CREATE INDEX IF NOT EXISTS idx_files_parent ON files(parent);
CREATE TABLE IF NOT EXISTS apps (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  name_folded TEXT NOT NULL,
  comment TEXT NOT NULL DEFAULT '',
  exec TEXT NOT NULL DEFAULT '',
  icon TEXT NOT NULL DEFAULT '',
  desktop_file TEXT NOT NULL DEFAULT '',
  source TEXT NOT NULL,
  terminal INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS usage (
  kind TEXT NOT NULL,
  key TEXT NOT NULL,
  use_count INTEGER NOT NULL DEFAULT 0,
  last_used INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (kind, key)
);
CREATE TABLE IF NOT EXISTS history (
  query TEXT PRIMARY KEY,
  use_count INTEGER NOT NULL DEFAULT 0,
  last_used INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS meta (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
";

const FILE_SELECT: &str = "SELECT path, parent, name, name_folded, ext, is_dir, is_hidden, size, mtime, mode FROM files";

pub struct Engine {
    conn: Mutex<Connection>,
    config_path: PathBuf,
    config: Mutex<Config>,
}

impl Engine {
    pub fn open(path: &Path) -> Result<Self> {
        let default_db = crate::paths::db_path();
        if path == default_db {
            return Self::open_default();
        }
        let config_path = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .join("config.toml");
        Self::open_at(path, &config_path, false)
    }

    pub fn open_default() -> Result<Self> {
        crate::paths::ensure_app_dirs()?;
        Self::open_at(&crate::paths::db_path(), &crate::paths::config_path(), true)
    }

    fn open_at(db: &Path, config_path: &Path, default_location: bool) -> Result<Self> {
        let conn = open_connection(db)?;
        let config = load_initial_config(config_path, default_location)?;
        Ok(Self {
            conn: Mutex::new(conn),
            config_path: config_path.to_path_buf(),
            config: Mutex::new(config),
        })
    }

    pub fn config(&self) -> Config {
        self.lock_config().clone()
    }

    pub fn reload_config(&self) -> Result<Config> {
        let cfg = if self.config_path == crate::paths::config_path() {
            crate::config::load()?
        } else if self.config_path.is_file() {
            let text = std::fs::read_to_string(&self.config_path)?;
            normalize(toml::from_str(&text)?)
        } else {
            Config::default()
        };
        *self.lock_config() = cfg.clone();
        Ok(cfg)
    }

    pub fn update_config(&self, cfg: &Config) -> Result<()> {
        let cfg = normalize(cfg.clone());
        if self.config_path == crate::paths::config_path() {
            crate::config::save(&cfg)?;
        } else {
            crate::config::write_config_file(&self.config_path, &cfg)?;
        }
        *self.lock_config() = cfg;
        Ok(())
    }

    pub fn with_conn<R>(&self, f: impl FnOnce(&Connection) -> Result<R>) -> Result<R> {
        let conn = self.lock_conn();
        f(&conn)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )?;
            Ok(())
        })
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
            .map_err(Error::from)
        })
    }

    pub fn upsert_entry(&self, entry: &FileEntry) -> Result<()> {
        self.with_conn(|conn| upsert_sql(conn, entry))
    }

    pub(crate) fn upsert_many(&self, entries: &[FileEntry]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            for entry in entries {
                upsert_sql(&tx, entry)?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    pub fn entry_by_path(&self, path: &str) -> Result<Option<FileEntry>> {
        self.with_conn(|conn| {
            conn.query_row(
                &format!("{FILE_SELECT} WHERE path = ?1"),
                params![path],
                map_file,
            )
            .optional()
            .map_err(Error::from)
        })
    }

    pub fn children(&self, parent: &str) -> Result<Vec<FileEntry>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(&format!(
                "{FILE_SELECT} WHERE parent = ?1 ORDER BY name"
            ))?;
            collect_files(&mut stmt, params![parent])
        })
    }

    pub fn delete_path_tree(&self, path: &str) -> Result<()> {
        let pattern = format!("{}/%", like_escape(path));
        self.with_conn(|conn| {
            conn.execute(
                "DELETE FROM files WHERE path = ?1 OR parent = ?1 OR path LIKE ?2 ESCAPE '\\'",
                params![path, pattern],
            )?;
            Ok(())
        })
    }

    pub fn count_files(&self) -> Result<u64> {
        self.count_table("files")
    }

    pub fn count_apps(&self) -> Result<u64> {
        self.count_table("apps")
    }

    pub fn replace_apps(&self, apps: &[AppEntry]) -> Result<()> {
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute("DELETE FROM apps", [])?;
            for app in apps {
                tx.execute(
                    "INSERT INTO apps (
                        id, name, name_folded, comment, exec, icon, desktop_file, source, terminal
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        app.id,
                        app.name,
                        app.name_folded,
                        app.comment,
                        app.exec,
                        app.icon,
                        app.desktop_file,
                        app.source,
                        app.terminal as i64
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    pub fn list_apps(&self) -> Result<Vec<AppEntry>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, name, name_folded, comment, exec, icon, desktop_file, source, terminal
                 FROM apps ORDER BY name_folded",
            )?;
            let rows = stmt.query_map([], map_app)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn recent_usage(&self, limit: usize) -> Result<Vec<UsageRow>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT kind, key, use_count, last_used FROM usage
                 ORDER BY last_used DESC, use_count DESC LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit as i64], map_usage)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn usage_for(&self, kind: &str, key: &str) -> Result<Option<UsageRow>> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT kind, key, use_count, last_used FROM usage WHERE kind = ?1 AND key = ?2",
                params![kind, key],
                map_usage,
            )
            .optional()
            .map_err(Error::from)
        })
    }

    pub fn record_use(&self, kind: &str, key: &str, query: &str) -> Result<()> {
        let now = unix_now();
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO usage (kind, key, use_count, last_used) VALUES (?1, ?2, 1, ?3)
                 ON CONFLICT(kind, key) DO UPDATE SET
                   use_count = use_count + 1,
                   last_used = excluded.last_used",
                params![kind, key, now],
            )?;
            if !query.is_empty() {
                tx.execute(
                    "INSERT INTO history (query, use_count, last_used) VALUES (?1, 1, ?2)
                     ON CONFLICT(query) DO UPDATE SET
                       use_count = use_count + 1,
                       last_used = excluded.last_used",
                    params![query, now],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    pub fn search_names(
        &self,
        folded_query: &str,
        mode: NameQuery,
        limit: usize,
    ) -> Result<Vec<FileEntry>> {
        let limit = limit.min(10_000) as i64;
        self.with_conn(|conn| match mode {
            NameQuery::Exact => {
                let mut stmt = conn.prepare(&format!(
                    "{FILE_SELECT} WHERE name_folded = ?1 ORDER BY name_folded, path LIMIT ?2"
                ))?;
                collect_files(&mut stmt, params![folded_query, limit])
            }
            NameQuery::Prefix => {
                let pattern = format!("{}%", like_escape(folded_query));
                let mut stmt = conn.prepare(&format!(
                    "{FILE_SELECT} WHERE name_folded LIKE ?1 ESCAPE '\\' ORDER BY name_folded, path LIMIT ?2"
                ))?;
                collect_files(&mut stmt, params![pattern, limit])
            }
            NameQuery::Substring => {
                let pattern = format!("%{}%", like_escape(folded_query));
                let mut stmt = conn.prepare(&format!(
                    "{FILE_SELECT} WHERE name_folded LIKE ?1 ESCAPE '\\' ORDER BY name_folded, path LIMIT ?2"
                ))?;
                collect_files(&mut stmt, params![pattern, limit])
            }
            NameQuery::Range {
                start_folded,
                end_folded,
            } => {
                let mut stmt = conn.prepare(&format!(
                    "{FILE_SELECT} WHERE name_folded >= ?1 AND name_folded < ?2 ORDER BY name_folded, path LIMIT ?3"
                ))?;
                collect_files(&mut stmt, params![start_folded, end_folded, limit])
            }
        })
    }

    pub fn status(&self) -> Result<IndexStatus> {
        let files = self.count_files()?;
        let apps = self.count_apps()?;
        let state = self.meta("state")?.unwrap_or_else(|| "idle".to_string());
        let current_path = self.meta("current_path")?.unwrap_or_default();
        let watch_mode = self.meta("watch_mode")?.unwrap_or_default();
        let last_error = self.meta("last_error")?.unwrap_or_default();
        let last_completed = self
            .meta("last_completed")?
            .and_then(|value| value.parse::<i64>().ok());
        Ok(IndexStatus {
            state,
            files,
            apps,
            current_path,
            last_completed,
            watch_mode,
            last_error,
        })
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<(Vec<Hit>, u128)> {
        let started = Instant::now();
        let hits = crate::search::search(self, query, limit)?;
        Ok((hits, started.elapsed().as_micros()))
    }

    pub fn scan_blocking(&self) -> Result<()> {
        crate::index::scan_blocking(self)
    }

    pub fn reconcile_path(&self, path: &Path) -> Result<()> {
        crate::index::reconcile_path(self, path)
    }

    fn count_table(&self, table: &str) -> Result<u64> {
        let sql = format!("SELECT COUNT(*) FROM {table}");
        self.with_conn(|conn| {
            let count: i64 = conn.query_row(&sql, [], |row| row.get(0))?;
            Ok(count.max(0) as u64)
        })
    }

    fn lock_conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    fn lock_config(&self) -> MutexGuard<'_, Config> {
        self.config
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

fn load_initial_config(path: &Path, default_location: bool) -> Result<Config> {
    if path.is_file() {
        let text = std::fs::read_to_string(path)?;
        return Ok(normalize(toml::from_str(&text)?));
    }
    if default_location {
        crate::config::load()
    } else {
        Ok(Config::default())
    }
}

fn open_connection(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    if path.exists() {
        match Connection::open(path) {
            Ok(conn) if quick_ok(&conn) => {
                init_schema(&conn)?;
                return Ok(conn);
            }
            Ok(conn) => {
                drop(conn);
                quarantine(path)?;
            }
            Err(_) => {
                quarantine(path)?;
            }
        }
    }
    let conn = Connection::open(path)?;
    init_schema(&conn)?;
    Ok(conn)
}

fn quick_ok(conn: &Connection) -> bool {
    match conn.query_row("PRAGMA quick_check", [], |row| row.get::<_, String>(0)) {
        Ok(value) => value.eq_ignore_ascii_case("ok"),
        Err(_) => false,
    }
}

fn quarantine(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let dest = parent.join("index.sqlite.bad");
    if dest.exists() {
        let _ = std::fs::remove_file(&dest);
    }
    std::fs::rename(path, dest)?;
    for suffix in ["-wal", "-shm"] {
        let mut side = path.as_os_str().to_os_string();
        side.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(side));
    }
    Ok(())
}

fn init_schema(conn: &Connection) -> Result<()> {
    let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(Error::Msg(format!("journal_mode is {mode}")));
    }
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "cache_size", -16_000i64)?;
    conn.busy_timeout(Duration::from_millis(2000))?;
    conn.execute_batch(SCHEMA)?;
    conn.pragma_update(None, "user_version", 1i64)?;
    Ok(())
}

fn upsert_sql(conn: &Connection, entry: &FileEntry) -> Result<()> {
    conn.execute(
        "INSERT INTO files (
            path, parent, name, name_folded, ext, is_dir, is_hidden, size, mtime, mode
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(path) DO UPDATE SET
            parent = excluded.parent,
            name = excluded.name,
            name_folded = excluded.name_folded,
            ext = excluded.ext,
            is_dir = excluded.is_dir,
            is_hidden = excluded.is_hidden,
            size = excluded.size,
            mtime = excluded.mtime,
            mode = excluded.mode",
        params![
            entry.path,
            entry.parent,
            entry.name,
            entry.name_folded,
            entry.ext,
            entry.is_dir as i64,
            entry.is_hidden as i64,
            entry.size,
            entry.mtime,
            i64::from(entry.mode)
        ],
    )?;
    Ok(())
}

fn map_file(row: &rusqlite::Row<'_>) -> rusqlite::Result<FileEntry> {
    Ok(FileEntry {
        path: row.get(0)?,
        parent: row.get(1)?,
        name: row.get(2)?,
        name_folded: row.get(3)?,
        ext: row.get(4)?,
        is_dir: row.get::<_, i64>(5)? != 0,
        is_hidden: row.get::<_, i64>(6)? != 0,
        size: row.get(7)?,
        mtime: row.get(8)?,
        mode: row.get::<_, i64>(9)? as u32,
    })
}

fn map_app(row: &rusqlite::Row<'_>) -> rusqlite::Result<AppEntry> {
    Ok(AppEntry {
        id: row.get(0)?,
        name: row.get(1)?,
        name_folded: row.get(2)?,
        comment: row.get(3)?,
        exec: row.get(4)?,
        icon: row.get(5)?,
        desktop_file: row.get(6)?,
        source: row.get(7)?,
        terminal: row.get::<_, i64>(8)? != 0,
    })
}

fn map_usage(row: &rusqlite::Row<'_>) -> rusqlite::Result<UsageRow> {
    Ok(UsageRow {
        kind: row.get(0)?,
        key: row.get(1)?,
        use_count: row.get(2)?,
        last_used: row.get(3)?,
    })
}

fn collect_files(
    stmt: &mut rusqlite::Statement<'_>,
    params: impl rusqlite::Params,
) -> Result<Vec<FileEntry>> {
    let rows = stmt.query_map(params, map_file)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::fold::fold_name;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new() -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("quickfind-db-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn entry(path: &str, name: &str) -> FileEntry {
        let parent = Path::new(path)
            .parent()
            .and_then(|parent| parent.to_str())
            .unwrap_or("")
            .to_string();
        FileEntry {
            path: path.to_string(),
            parent,
            name: name.to_string(),
            name_folded: fold_name(name),
            ext: Path::new(name)
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or("")
                .to_string(),
            is_dir: false,
            is_hidden: name.starts_with('.'),
            size: 4,
            mtime: 20,
            mode: 0o644,
        }
    }

    #[test]
    fn upsert_search_usage_and_like_delete() {
        let tmp = Tmp::new();
        let engine = Engine::open(&tmp.0.join("index.sqlite")).unwrap();
        engine
            .upsert_entry(&entry("/data/qfnotes.txt", "qfnotes.txt"))
            .unwrap();
        engine
            .upsert_entry(&entry("/data/photo.png", "photo.png"))
            .unwrap();
        engine.upsert_entry(&entry("/data/a_b", "a_b")).unwrap();
        engine
            .upsert_entry(&entry("/data/a_b/child.txt", "child.txt"))
            .unwrap();
        engine
            .upsert_entry(&entry("/data/aXb/child.txt", "child.txt"))
            .unwrap();

        assert_eq!(engine.count_files().unwrap(), 5);
        let exact = engine
            .search_names("qfnotes.txt", NameQuery::Exact, 10)
            .unwrap();
        assert_eq!(exact.len(), 1);
        let prefix = engine
            .search_names("qfnote", NameQuery::Prefix, 10)
            .unwrap();
        assert_eq!(prefix.len(), 1);
        let (hits, _) = engine.search("qfnotes", 10).unwrap();
        assert!(hits.iter().any(|hit| hit.path == "/data/qfnotes.txt"));

        engine.delete_path_tree("/data/a_b").unwrap();
        assert!(engine.entry_by_path("/data/a_b").unwrap().is_none());
        assert!(engine
            .entry_by_path("/data/a_b/child.txt")
            .unwrap()
            .is_none());
        assert!(engine
            .entry_by_path("/data/aXb/child.txt")
            .unwrap()
            .is_some());

        engine.record_use("file", "/data/qfnotes.txt", "qfnotes").unwrap();
        engine.record_use("file", "/data/qfnotes.txt", "qfnotes").unwrap();
        let usage = engine
            .usage_for("file", "/data/qfnotes.txt")
            .unwrap()
            .unwrap();
        assert_eq!(usage.use_count, 2);
        let recent = engine.recent_usage(5).unwrap();
        assert_eq!(recent[0].key, "/data/qfnotes.txt");

        let status = engine.status().unwrap();
        assert_eq!(status.state, "idle");
        assert!(status.files >= 3);
        assert!(status.last_completed.is_none());
    }
}
