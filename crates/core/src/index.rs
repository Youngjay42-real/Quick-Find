//! Incremental filename indexer. File bodies are never read.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::config::{builtin_path_prefixes, Config};
use crate::db::{unix_now, Engine};
use crate::error::{Error, Result};
use crate::fold::fold_name;
use crate::model::FileEntry;

const MAX_DEPTH: u32 = 10_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Walk {
    Full,
    OneLevel,
}

struct Ctx<'a> {
    cfg: Config,
    roots: &'a [PathBuf],
    seen: HashSet<(u64, u64)>,
    /// Paths upserted during this scan. Parents write child dir rows before
    /// descending; those rows must not trip the mtime short-circuit.
    touched: HashSet<String>,
    perm_errors: u64,
    upserts: u64,
    reported: u64,
}

pub fn scan_blocking(engine: &Engine) -> Result<()> {
    if let Err(err) = scan_inner(engine) {
        let _ = engine.set_meta("last_error", &err.to_string());
        let _ = engine.set_meta("state", "error");
        return Err(err);
    }
    Ok(())
}

fn scan_inner(engine: &Engine) -> Result<()> {
    engine.set_meta("state", "scanning")?;
    engine.set_meta("last_error", "")?;
    let cfg = engine.config();
    if cfg.content_search {
        engine.set_meta(
            "content_search_note",
            "filename index only in this version",
        )?;
        log::info!("content search is filename-only in this version");
    }
    let mut notes = Vec::new();
    match crate::apps::collect_apps() {
        Ok(apps) => {
            if let Err(err) = engine.replace_apps(&apps) {
                notes.push(format!("apps: {err}"));
            }
        }
        Err(err) => notes.push(format!("apps: {err}")),
    }

    let cfg = engine.config();
    let roots = scan_roots(&cfg);
    let mut ctx = Ctx {
        cfg,
        roots: &roots,
        seen: HashSet::new(),
        touched: HashSet::new(),
        perm_errors: 0,
        upserts: 0,
        reported: 0,
    };
    for root in &roots {
        if root.as_os_str().is_empty() {
            continue;
        }
        let meta = match fs::symlink_metadata(root) {
            Ok(meta) => meta,
            Err(err) if is_perm(&err) => {
                ctx.perm_errors += 1;
                log::warn!("cannot stat {}: {err}", root.display());
                continue;
            }
            Err(_) => {
                notes.push(format!("missing root {}", root.display()));
                continue;
            }
        };
        reindex_directory(engine, &mut ctx, root, meta.dev(), true, Walk::Full, 0)?;
    }
    if ctx.perm_errors > 0 {
        notes.push(format!("{} permission errors", ctx.perm_errors));
    }
    engine.set_meta("last_error", &notes.join("; "))?;
    engine.set_meta("state", "idle")?;
    engine.set_meta("current_path", "")?;
    engine.set_meta("indexed_progress", &ctx.upserts.to_string())?;
    engine.set_meta("last_completed", &unix_now().to_string())?;
    engine.set_meta("reindex_requested", "0")?;
    Ok(())
}

pub fn reconcile_path(engine: &Engine, path: &Path) -> Result<()> {
    let cfg = engine.config();
    let roots = scan_roots(&cfg);
    if should_ignore(&cfg, &roots, path) {
        return Ok(());
    }
    if hidden_skipped(&cfg, path) {
        if let Some(text) = path.to_str() {
            engine.delete_path_tree(text)?;
        }
        return Ok(());
    }
    match fs::symlink_metadata(path) {
        Err(_) => {
            if let Some(text) = path.to_str() {
                engine.delete_path_tree(text)?;
            }
            if let Some(parent) = path.parent() {
                if parent != path {
                    refresh_one(engine, parent, &cfg, &roots)?;
                }
            }
            Ok(())
        }
        Ok(meta) if meta.file_type().is_dir() && !meta.file_type().is_symlink() => {
            refresh_one(engine, path, &cfg, &roots)?;
            if let Some(parent) = path.parent() {
                if parent != path && !parent.as_os_str().is_empty() {
                    refresh_one(engine, parent, &cfg, &roots)?;
                }
            }
            Ok(())
        }
        Ok(_) => {
            if let Some(parent) = path.parent() {
                refresh_one(engine, parent, &cfg, &roots)?;
            }
            Ok(())
        }
    }
}

fn refresh_one(engine: &Engine, dir: &Path, cfg: &Config, roots: &[PathBuf]) -> Result<()> {
    if should_ignore(cfg, roots, dir) || hidden_skipped(cfg, dir) {
        return Ok(());
    }
    let meta = match fs::symlink_metadata(dir) {
        Ok(meta) => meta,
        Err(_) => return Ok(()),
    };
    let mut ctx = Ctx {
        cfg: cfg.clone(),
        roots,
        seen: HashSet::new(),
        touched: HashSet::new(),
        perm_errors: 0,
        upserts: 0,
        reported: 0,
    };
    reindex_directory(
        engine,
        &mut ctx,
        dir,
        meta.dev(),
        false,
        Walk::OneLevel,
        0,
    )
}

fn reindex_directory(
    engine: &Engine,
    ctx: &mut Ctx<'_>,
    dir: &Path,
    root_dev: u64,
    is_root: bool,
    walk: Walk,
    depth: u32,
) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(Error::Msg("directory depth exceeded".into()));
    }
    if is_blocked(dir, &ctx.cfg.excluded_dirs, ctx.roots) {
        return Ok(());
    }
    let name = dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_string();
    if !is_root && ctx.cfg.exclude_names.iter().any(|excluded| excluded == &name) {
        return Ok(());
    }
    if !is_root && !ctx.cfg.include_hidden && name.starts_with('.') {
        return Ok(());
    }

    let meta = match fs::symlink_metadata(dir) {
        Ok(meta) => meta,
        Err(err) if is_perm(&err) => {
            ctx.perm_errors += 1;
            log::warn!("cannot stat {}: {err}", dir.display());
            return Ok(());
        }
        Err(_) => return Ok(()),
    };
    let file_type = meta.file_type();
    if file_type.is_symlink() {
        if let Some(entry) = make_entry(dir, &meta, false) {
            flush_entries(engine, ctx, &[entry])?;
        }
        return Ok(());
    }
    if !file_type.is_dir() {
        if file_type.is_file() {
            if let Some(entry) = make_entry(dir, &meta, false) {
                flush_entries(engine, ctx, &[entry])?;
            }
        }
        return Ok(());
    }
    if !is_root && !ctx.cfg.index_mounts && meta.dev() != root_dev {
        return Ok(());
    }
    let inode = (meta.dev(), meta.ino());
    if !ctx.seen.insert(inode) {
        return Ok(());
    }

    let Some(path_str) = dir.to_str().map(str::to_string) else {
        return Ok(());
    };
    if walk == Walk::Full && !ctx.touched.contains(&path_str) {
        if let Some(existing) = engine.entry_by_path(&path_str)? {
            if existing.is_dir && existing.mtime == meta.mtime() {
                let children = engine.children(&path_str)?;
                for child in children {
                    if !child.is_dir {
                        continue;
                    }
                    let child_path = PathBuf::from(&child.path);
                    if skip_indexed_child(ctx, &child_path, &child.name) {
                        continue;
                    }
                    reindex_directory(
                        engine,
                        ctx,
                        &child_path,
                        root_dev,
                        false,
                        Walk::Full,
                        depth + 1,
                    )?;
                }
                return Ok(());
            }
        }
    }

    let read_dir = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if is_perm(&err) => {
            ctx.perm_errors += 1;
            log::warn!("cannot read {}: {err}", dir.display());
            if let Some(entry) = make_entry(dir, &meta, true) {
                flush_entries(engine, ctx, &[entry])?;
            }
            return Ok(());
        }
        Err(err) => {
            log::debug!("skip {}: {err}", dir.display());
            return Ok(());
        }
    };

    let old_children = engine.children(&path_str)?;
    let old_by_name: HashMap<String, FileEntry> = old_children
        .into_iter()
        .map(|child| (child.name.clone(), child))
        .collect();

    struct Listed {
        name: String,
        path: PathBuf,
        entry: FileEntry,
        descend: bool,
    }
    let mut listed = Vec::new();
    for entry in read_dir {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) if is_perm(&err) => {
                ctx.perm_errors += 1;
                continue;
            }
            Err(_) => continue,
        };
        let Ok(child_name) = entry.file_name().into_string() else {
            continue;
        };
        if child_name == "." || child_name == ".." {
            continue;
        }
        let child_path = dir.join(&child_name);
        if skip_indexed_child(ctx, &child_path, &child_name) {
            continue;
        }
        let child_meta = match fs::symlink_metadata(&child_path) {
            Ok(meta) => meta,
            Err(err) if is_perm(&err) => {
                ctx.perm_errors += 1;
                continue;
            }
            Err(_) => continue,
        };
        let child_type = child_meta.file_type();
        let (is_dir, descend) = if child_type.is_symlink() {
            (false, false)
        } else if child_type.is_dir() {
            (true, true)
        } else if child_type.is_file() {
            (false, false)
        } else {
            continue;
        };
        let Some(file_entry) = make_entry(&child_path, &child_meta, is_dir) else {
            continue;
        };
        listed.push(Listed {
            name: child_name,
            path: child_path,
            entry: file_entry,
            descend,
        });
    }

    for (child_name, old) in &old_by_name {
        let replacement = listed.iter().find(|item| item.name == *child_name);
        match replacement {
            None => engine.delete_path_tree(&old.path)?,
            Some(item) if old.is_dir && !item.entry.is_dir => {
                engine.delete_path_tree(&old.path)?;
            }
            Some(_) => {}
        }
    }

    let mut batch = Vec::with_capacity(listed.len() + 1);
    if let Some(dir_entry) = make_entry(dir, &meta, true) {
        batch.push(dir_entry);
    }
    for item in &listed {
        batch.push(item.entry.clone());
    }
    flush_entries(engine, ctx, &batch)?;

    for item in &listed {
        if !item.descend {
            continue;
        }
        let is_new = !old_by_name
            .get(&item.name)
            .is_some_and(|old| old.is_dir);
        let child_walk = match walk {
            Walk::Full => Walk::Full,
            Walk::OneLevel if is_new => Walk::Full,
            Walk::OneLevel => continue,
        };
        reindex_directory(
            engine,
            ctx,
            &item.path,
            root_dev,
            false,
            child_walk,
            depth + 1,
        )?;
    }
    Ok(())
}

fn skip_indexed_child(ctx: &Ctx<'_>, path: &Path, name: &str) -> bool {
    if is_blocked(path, &ctx.cfg.excluded_dirs, ctx.roots) {
        return true;
    }
    if ctx.cfg.exclude_names.iter().any(|excluded| excluded == name) {
        return true;
    }
    if !ctx.cfg.include_hidden && name.starts_with('.') {
        return true;
    }
    false
}

fn flush_entries(engine: &Engine, ctx: &mut Ctx<'_>, entries: &[FileEntry]) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let mut offset = 0;
    while offset < entries.len() {
        let end = (offset + 400).min(entries.len());
        let chunk = &entries[offset..end];
        engine.upsert_many(chunk)?;
        for entry in chunk {
            ctx.touched.insert(entry.path.clone());
        }
        ctx.upserts += chunk.len() as u64;
        offset = end;
        let bucket = ctx.upserts / 400;
        if bucket > ctx.reported {
            ctx.reported = bucket;
            let current = chunk.last().map(|entry| entry.path.as_str()).unwrap_or("");
            engine.set_meta("current_path", current)?;
            engine.set_meta("indexed_progress", &ctx.upserts.to_string())?;
        }
    }
    Ok(())
}

fn make_entry(path: &Path, meta: &fs::Metadata, is_dir: bool) -> Option<FileEntry> {
    let path_str = path.to_str()?.to_string();
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_string();
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_str()?.to_string(),
        _ => String::new(),
    };
    let ext = if is_dir {
        String::new()
    } else {
        path.extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
    };
    let size = if is_dir {
        0
    } else {
        i64::try_from(meta.len()).unwrap_or(i64::MAX)
    };
    Some(FileEntry {
        path: path_str,
        parent,
        name: name.clone(),
        name_folded: fold_name(&name),
        ext,
        is_dir,
        is_hidden: name.starts_with('.'),
        size,
        mtime: meta.mtime(),
        mode: meta.mode() & 0o777,
    })
}

fn scan_roots(cfg: &Config) -> Vec<PathBuf> {
    let mut roots = cfg.indexed_dirs.clone();
    if cfg.index_mounts {
        for mount in media_mounts() {
            if !roots.iter().any(|root| root == &mount) {
                roots.push(mount);
            }
        }
    }
    roots
}

fn media_mounts() -> Vec<PathBuf> {
    let Ok(text) = fs::read_to_string("/proc/mounts") else {
        return Vec::new();
    };
    let mut mounts = Vec::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let _device = fields.next();
        let Some(raw_mount) = fields.next() else {
            continue;
        };
        let Some(fstype) = fields.next() else {
            continue;
        };
        if !matches!(
            fstype,
            "ext4" | "btrfs" | "xfs" | "ntfs" | "vfat" | "exfat" | "fuseblk" | "f2fs" | "ntfs3"
        ) {
            continue;
        }
        let mount = unescape_mount(raw_mount);
        let path = PathBuf::from(&mount);
        if !(path.starts_with("/media") || path.starts_with("/mnt") || path.starts_with("/run/media"))
        {
            continue;
        }
        if fs::read_dir(&path).is_err() {
            continue;
        }
        if !mounts.iter().any(|existing| existing == &path) {
            mounts.push(path);
        }
    }
    mounts
}

fn unescape_mount(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\' && index + 4 <= bytes.len() {
            let octal = &field[index + 1..index + 4];
            if octal.bytes().all(|byte| byte.is_ascii_digit() && byte <= b'7') {
                if let Ok(value) = u8::from_str_radix(octal, 8) {
                    out.push(value);
                    index += 4;
                    continue;
                }
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn should_ignore(cfg: &Config, roots: &[PathBuf], path: &Path) -> bool {
    if is_blocked(path, &cfg.excluded_dirs, roots) {
        return true;
    }
    has_excluded_name(path, &cfg.exclude_names)
}

fn hidden_skipped(cfg: &Config, path: &Path) -> bool {
    if cfg.include_hidden {
        return false;
    }
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with('.'))
}

fn has_excluded_name(path: &Path, names: &[String]) -> bool {
    path.components().any(|component| match component {
        std::path::Component::Normal(name) => name
            .to_str()
            .is_some_and(|text| names.iter().any(|excluded| excluded == text)),
        _ => false,
    })
}

fn is_blocked(path: &Path, excluded: &[PathBuf], roots: &[PathBuf]) -> bool {
    if excluded.iter().any(|prefix| path.starts_with(prefix)) {
        return true;
    }
    for prefix in builtin_path_prefixes() {
        if path.starts_with(&prefix) && !explicit_root_contains(path, &prefix, roots) {
            return true;
        }
    }
    false
}

fn explicit_root_contains(path: &Path, prefix: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| {
        root != prefix && root.starts_with(prefix) && path.starts_with(root)
    })
}

fn is_perm(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::PermissionDenied || err.raw_os_error() == Some(13)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::db::Engine;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new(label: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "quickfind-index-{label}-{}-{n}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct ResetMode(PathBuf);
    impl Drop for ResetMode {
        fn drop(&mut self) {
            if let Ok(meta) = fs::metadata(&self.0) {
                let mut perms = meta.permissions();
                perms.set_mode(0o755);
                let _ = fs::set_permissions(&self.0, perms);
            }
        }
    }

    fn prepared(root: &Path, db_dir: &Path) -> Engine {
        fs::create_dir_all(root).unwrap();
        fs::create_dir_all(db_dir).unwrap();
        let engine = Engine::open(&db_dir.join("index.sqlite")).unwrap();
        let mut cfg = engine.config();
        cfg.indexed_dirs = vec![root.to_path_buf()];
        cfg.include_hidden = false;
        cfg.index_mounts = false;
        cfg.content_search = true;
        engine.update_config(&cfg).unwrap();
        assert_eq!(engine.config().indexed_dirs, vec![root.to_path_buf()]);
        engine
    }

    #[test]
    fn explicit_temp_root_is_allowed_and_cache_is_not() {
        let root = PathBuf::from("/tmp/quickfind-explicit-root");
        let cfg = Config {
            indexed_dirs: vec![root.clone()],
            ..Config::default()
        };
        assert!(!is_blocked(
            &root.join("a.txt"),
            &cfg.excluded_dirs,
            &cfg.indexed_dirs
        ));
        let cache = crate::paths::home_dir().join(".cache").join("thing");
        assert!(is_blocked(&cache, &cfg.excluded_dirs, &cfg.indexed_dirs));
        assert!(is_blocked(
            Path::new("/tmp"),
            &[],
            &[PathBuf::from("/tmp")]
        ));
    }

    #[test]
    fn scan_skips_hidden_and_excluded_names() {
        let tmp = Tmp::new("basic");
        let root = tmp.0.join("files");
        let engine = prepared(&root, &tmp.0.join("db"));
        fs::write(root.join("visible.txt"), b"ok").unwrap();
        fs::create_dir_all(root.join("node_modules")).unwrap();
        fs::write(root.join("node_modules/secret.txt"), b"no").unwrap();
        fs::write(root.join(".hidden"), b"no").unwrap();
        engine.scan_blocking().unwrap();
        let visible = root.join("visible.txt");
        assert!(engine
            .entry_by_path(visible.to_str().unwrap())
            .unwrap()
            .is_some());
        assert!(engine
            .entry_by_path(root.join("node_modules/secret.txt").to_str().unwrap())
            .unwrap()
            .is_none());
        assert!(engine
            .entry_by_path(root.join(".hidden").to_str().unwrap())
            .unwrap()
            .is_none());
        assert_eq!(
            engine.meta("content_search_note").unwrap().as_deref(),
            Some("filename index only in this version")
        );
        assert_eq!(engine.meta("state").unwrap().as_deref(), Some("idle"));
    }

    #[test]
    fn symlink_loop_does_not_hang() {
        let tmp = Tmp::new("loop");
        let root = tmp.0.join("files");
        let engine = prepared(&root, &tmp.0.join("db"));
        fs::write(root.join("real.txt"), b"ok").unwrap();
        symlink("b", root.join("a")).unwrap();
        symlink("a", root.join("b")).unwrap();
        engine.scan_blocking().unwrap();
        assert!(engine
            .entry_by_path(root.join("real.txt").to_str().unwrap())
            .unwrap()
            .is_some());
        let link = engine
            .entry_by_path(root.join("a").to_str().unwrap())
            .unwrap()
            .unwrap();
        assert!(!link.is_dir);
    }

    #[test]
    fn unreadable_directory_is_skipped() {
        let tmp = Tmp::new("perm");
        let root = tmp.0.join("files");
        let engine = prepared(&root, &tmp.0.join("db"));
        fs::write(root.join("ok.txt"), b"ok").unwrap();
        let locked = root.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::write(locked.join("inner.txt"), b"secret").unwrap();
        let _reset = ResetMode(locked.clone());
        let mut perms = fs::metadata(&locked).unwrap().permissions();
        perms.set_mode(0o000);
        fs::set_permissions(&locked, perms).unwrap();
        engine.scan_blocking().unwrap();
        assert!(engine
            .entry_by_path(root.join("ok.txt").to_str().unwrap())
            .unwrap()
            .is_some());
        if unsafe { libc::geteuid() } != 0 {
            assert!(engine
                .entry_by_path(locked.join("inner.txt").to_str().unwrap())
                .unwrap()
                .is_none());
        }
    }

    #[test]
    fn reconcile_picks_up_a_new_file() {
        let tmp = Tmp::new("reconcile");
        let root = tmp.0.join("files");
        let engine = prepared(&root, &tmp.0.join("db"));
        fs::write(root.join("first.txt"), b"1").unwrap();
        engine.scan_blocking().unwrap();
        let second = root.join("second.txt");
        fs::write(&second, b"2").unwrap();
        engine.reconcile_path(&second).unwrap();
        let entry = engine
            .entry_by_path(second.to_str().unwrap())
            .unwrap()
            .expect("new file indexed");
        assert_eq!(entry.name, "second.txt");
        assert!(!entry.is_dir);
        fs::remove_file(&second).unwrap();
        engine.reconcile_path(&second).unwrap();
        assert!(engine
            .entry_by_path(second.to_str().unwrap())
            .unwrap()
            .is_none());
    }
}
