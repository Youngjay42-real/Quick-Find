//! Query planning: recents, folder navigation, calculator, files, apps, actions, and web.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::calc::{format_calc, parse_calc};
use crate::db::{unix_now, Engine};
use crate::error::Result;
use crate::fold::fold_name;
use crate::model::{AppEntry, FileEntry, Hit, NameQuery};
use crate::paths::home_dir;
use crate::rank::{score_name, usage_boost};

struct Action {
    id: &'static str,
    title: &'static str,
    keywords: &'static [&'static str],
    icon: &'static str,
}

const ACTIONS: &[Action] = &[
    Action {
        id: "lock",
        title: "Lock Screen",
        keywords: &["lock"],
        icon: "system-lock-screen",
    },
    Action {
        id: "suspend",
        title: "Suspend",
        keywords: &["sleep", "suspend"],
        icon: "system-suspend",
    },
    Action {
        id: "screenshot",
        title: "Screenshot",
        keywords: &["screenshot", "capture"],
        icon: "applets-screenshooter",
    },
    Action {
        id: "settings",
        title: "Settings",
        keywords: &["settings", "preferences"],
        icon: "org.gnome.Settings",
    },
    Action {
        id: "files",
        title: "Files",
        keywords: &["files", "nautilus"],
        icon: "system-file-manager",
    },
    Action {
        id: "terminal",
        title: "Terminal",
        keywords: &["terminal", "console", "shell"],
        icon: "utilities-terminal",
    },
    Action {
        id: "logout",
        title: "Log Out",
        keywords: &["logout", "log out"],
        icon: "system-log-out",
    },
    Action {
        id: "restart",
        title: "Restart",
        keywords: &["restart", "reboot"],
        icon: "system-reboot",
    },
    Action {
        id: "poweroff",
        title: "Power Off",
        keywords: &["poweroff", "shutdown", "power off"],
        icon: "system-shutdown",
    },
    Action {
        id: "quickfind-settings",
        title: "QuickFind Settings",
        keywords: &[
            "quickfind",
            "launcher settings",
            "index settings",
            "shortcut",
        ],
        icon: "preferences-system",
    },
];

pub fn search(engine: &Engine, query: &str, limit: usize) -> Result<Vec<Hit>> {
    let query: String = query.trim().chars().take(200).collect();
    let limit = limit.min(10_000);
    if query.is_empty() {
        if engine.config().show_recents {
            return recents(engine, limit);
        }
        return Ok(Vec::new());
    }
    if is_path_query(&query) {
        return navigate(engine, &query, limit);
    }

    let calc = parse_calc(&query).map(|value| calc_hit(&query, value));
    let folded = fold_name(&query);
    let mut hits = search_files(engine, &folded, limit)?;
    hits.extend(search_apps(engine, &folded)?);
    hits.extend(search_actions(&folded));
    hits.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| kind_rank(&left.kind).cmp(&kind_rank(&right.kind)))
            .then_with(|| left.title.to_ascii_lowercase().cmp(&right.title.to_ascii_lowercase()))
    });
    dedup(&mut hits);
    hits.truncate(limit);
    if let Some(calc) = calc {
        hits.insert(0, calc);
    }
    if engine.config().web_search && query.chars().count() >= 2 {
        hits.push(web_hit(&query));
    }
    Ok(hits)
}

fn recents(engine: &Engine, limit: usize) -> Result<Vec<Hit>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let rows = engine.recent_usage(limit.saturating_mul(4).max(limit))?;
    let apps = engine.list_apps()?;
    let mut hits = Vec::new();
    for row in rows {
        if hits.len() >= limit {
            break;
        }
        match row.kind.as_str() {
            "file" => {
                let Some(entry) = engine.entry_by_path(&row.key)? else {
                    continue;
                };
                if fs::symlink_metadata(&entry.path).is_err() {
                    continue;
                }
                let mut hit = file_hit(&entry, 0);
                hit.subtitle = "Recent".to_string();
                hits.push(hit);
            }
            "app" => {
                let Some(app) = apps.iter().find(|app| app.id == row.key) else {
                    continue;
                };
                if !app_still_exists(app) {
                    continue;
                }
                let mut hit = app_hit(app, 0);
                hit.subtitle = "Recent".to_string();
                hits.push(hit);
            }
            _ => {}
        }
    }
    for (index, hit) in hits.iter_mut().enumerate() {
        hit.score = 20_000 - index as i64;
    }
    Ok(hits)
}

fn app_still_exists(app: &AppEntry) -> bool {
    let candidate = if !app.desktop_file.is_empty() {
        &app.desktop_file
    } else {
        &app.exec
    };
    !candidate.is_empty() && fs::symlink_metadata(candidate).is_ok()
}

fn is_path_query(query: &str) -> bool {
    query.starts_with('/')
        || query.starts_with('~')
        || query.starts_with("./")
        || query.starts_with("../")
}

fn navigate(engine: &Engine, query: &str, limit: usize) -> Result<Vec<Hit>> {
    let cfg = engine.config();
    let list_directory = query.ends_with('/') || query == "~";
    let expanded = expand_tilde(query);
    let (dir, prefix) = if list_directory {
        let trimmed = expanded.trim_end_matches('/');
        let dir = if trimmed.is_empty() {
            "/".to_string()
        } else {
            trimmed.to_string()
        };
        (PathBuf::from(dir), String::new())
    } else {
        let path = PathBuf::from(&expanded);
        let prefix = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_string();
        let parent = path
            .parent()
            .map(Path::to_path_buf)
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from("."));
        (parent, prefix)
    };

    let meta = match fs::symlink_metadata(&dir) {
        Ok(meta) => meta,
        Err(_) => return Ok(Vec::new()),
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return Ok(Vec::new());
    }
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(_) => return Ok(Vec::new()),
    };
    let folded_prefix = fold_name(&prefix);
    let exclude: HashSet<&str> = cfg.exclude_names.iter().map(String::as_str).collect();
    let subtitle = shorten(&dir.to_string_lossy());
    let mut hits = Vec::new();
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !cfg.include_hidden && name.starts_with('.') {
            continue;
        }
        if exclude.contains(name.as_str()) {
            continue;
        }
        if !folded_prefix.is_empty() && !fold_name(&name).starts_with(&folded_prefix) {
            continue;
        }
        let path = entry.path();
        let Ok(child_meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let Some(path_str) = path.to_str().map(str::to_string) else {
            continue;
        };
        let is_dir = child_meta.file_type().is_dir();
        let ext = if is_dir {
            String::new()
        } else {
            path.extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or("")
                .to_ascii_lowercase()
        };
        let mime = if is_dir {
            "folder".to_string()
        } else {
            mime_for_ext(&ext)
        };
        hits.push(Hit {
            kind: "file".to_string(),
            id: path_str.clone(),
            title: name,
            subtitle: subtitle.clone(),
            icon: icon_for(&mime, is_dir),
            path: path_str,
            score: 0,
            is_dir,
            mime_hint: mime,
        });
    }
    hits.sort_by(|left, right| {
        right
            .is_dir
            .cmp(&left.is_dir)
            .then_with(|| fold_name(&left.title).cmp(&fold_name(&right.title)))
            .then_with(|| left.title.cmp(&right.title))
    });
    if hits.len() > limit {
        hits.truncate(limit);
    }
    for (index, hit) in hits.iter_mut().enumerate() {
        hit.score = 50_000 - index as i64;
    }
    Ok(hits)
}

fn expand_tilde(query: &str) -> String {
    if query == "~" {
        return home_dir().to_string_lossy().into_owned();
    }
    if let Some(rest) = query.strip_prefix("~/") {
        return home_dir().join(rest).to_string_lossy().into_owned();
    }
    query.to_string()
}

fn search_files(engine: &Engine, folded: &str, limit: usize) -> Result<Vec<Hit>> {
    if folded.is_empty() {
        return Ok(Vec::new());
    }
    let fetch = limit.clamp(32, 800);
    let mut best: Vec<(String, i64, FileEntry)> = Vec::new();
    for mode in [NameQuery::Exact, NameQuery::Prefix, NameQuery::Substring] {
        for entry in engine.search_names(folded, mode, fetch)? {
            let base = score_name(&entry.name_folded, folded);
            if base <= 0 {
                continue;
            }
            if let Some(existing) = best.iter_mut().find(|(path, _, _)| path == &entry.path) {
                if base > existing.1 {
                    existing.1 = base;
                }
            } else {
                best.push((entry.path.clone(), base, entry));
            }
        }
    }
    if best.len() < 3 && folded.chars().count() >= 3 {
        if let Some(first) = folded.chars().next() {
            let start = first.to_string();
            let end = next_char_bound(first);
            let rows = engine.search_names(
                folded,
                NameQuery::Range {
                    start_folded: start,
                    end_folded: end,
                },
                4000,
            )?;
            for entry in rows {
                if best.iter().any(|(path, _, _)| path == &entry.path) {
                    continue;
                }
                let base = score_name(&entry.name_folded, folded);
                if base > 0 {
                    best.push((entry.path.clone(), base, entry));
                }
            }
        }
    }
    let mut candidates: Vec<(i64, Hit)> = best
        .into_iter()
        .map(|(_, base, entry)| (base, file_hit(&entry, base)))
        .collect();
    apply_usage(engine, "file", &mut candidates, limit.max(32))?;
    Ok(candidates.into_iter().map(|(_, hit)| hit).collect())
}

/// Prefer apps over files/actions when scores tie.
fn kind_rank(kind: &str) -> u8 {
    match kind {
        "app" => 0,
        "action" => 1,
        "file" => 2,
        _ => 3,
    }
}

/// Extra weight so a matching app beats an equally named file.
const APP_MATCH_BOOST: i64 = 5_000;

fn search_apps(engine: &Engine, folded: &str) -> Result<Vec<Hit>> {
    if folded.is_empty() {
        return Ok(Vec::new());
    }
    let mut candidates = Vec::new();
    for app in engine.list_apps()? {
        let base = app_match_score(&app, folded);
        if base <= 0 {
            continue;
        }
        // PATH binaries are indexed as apps too; keep them below real desktop apps.
        let boost = if app.source == "path" {
            APP_MATCH_BOOST / 2
        } else {
            APP_MATCH_BOOST
        };
        let score = base + boost;
        candidates.push((score, app_hit(&app, score)));
    }
    apply_usage(engine, "app", &mut candidates, usize::MAX)?;
    Ok(candidates.into_iter().map(|(_, hit)| hit).collect())
}

/// Case-insensitive app match against the display name, name tokens, desktop id,
/// and comment. Query and stored fields are already / freshly folded to lowercase.
fn app_match_score(app: &AppEntry, folded: &str) -> i64 {
    let mut name_best = score_name(&app.name_folded, folded);
    for token in app
        .name_folded
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|token| !token.is_empty())
    {
        name_best = name_best.max(score_name(token, folded));
    }

    let mut alt_best = 0i64;
    let id_folded = fold_name(&app.id);
    alt_best = alt_best.max(score_name(&id_folded, folded));
    if let Some(short) = app.id.rsplit('.').next() {
        if !short.is_empty() {
            alt_best = alt_best.max(score_name(&fold_name(short), folded));
        }
    }
    if let Some(path_name) = app.id.strip_prefix("path:") {
        alt_best = alt_best.max(score_name(&fold_name(path_name), folded));
    }
    if !app.comment.is_empty() {
        let comment_score = score_name(&fold_name(&app.comment), folded);
        if comment_score > 0 {
            alt_best = alt_best.max(comment_score.saturating_sub(800));
        }
    }

    // Prefer display-name hits over desktop-id / comment / PATH-id hits.
    name_best.max(alt_best.saturating_sub(400))
}

fn apply_usage(
    engine: &Engine,
    kind: &str,
    candidates: &mut Vec<(i64, Hit)>,
    limit: usize,
) -> Result<()> {
    if candidates.is_empty() {
        return Ok(());
    }
    let now = unix_now();
    let cutoff = if candidates.len() <= limit.max(1) || candidates.len() <= 400 {
        i64::MIN
    } else {
        let mut bases: Vec<i64> = candidates.iter().map(|(base, _)| *base).collect();
        bases.sort_unstable_by(|left, right| right.cmp(left));
        let index = limit.saturating_sub(1).min(bases.len() - 1);
        bases[index].saturating_sub(800)
    };
    candidates.retain(|(base, _)| *base >= cutoff);
    for (base, hit) in candidates.iter_mut() {
        let boost = match engine.usage_for(kind, &hit.id)? {
            Some(row) => usage_boost(row.use_count, row.last_used, now),
            None => 0,
        };
        hit.score = base.saturating_add(boost);
    }
    Ok(())
}

fn search_actions(folded: &str) -> Vec<Hit> {
    let mut hits = Vec::new();
    for action in ACTIONS {
        let score = action_score(action, folded);
        if score <= 0 {
            continue;
        }
        hits.push(Hit {
            kind: "action".to_string(),
            id: action.id.to_string(),
            title: action.title.to_string(),
            subtitle: "Action".to_string(),
            icon: action.icon.to_string(),
            path: action.id.to_string(),
            score,
            is_dir: false,
            mime_hint: String::new(),
        });
    }
    hits
}

fn action_score(action: &Action, query: &str) -> i64 {
    if action.id == "quickfind-settings" {
        return score_quickfind_settings(query);
    }
    let mut best = score_name(&fold_name(action.title), query);
    for keyword in action.keywords {
        best = best.max(score_name(&fold_name(keyword), query));
    }
    best
}

fn score_quickfind_settings(query: &str) -> i64 {
    const PHRASES: &[&str] = &[
        "quickfind",
        "launcher",
        "index",
        "shortcut",
        "launcher settings",
        "index settings",
        "quickfind settings",
    ];
    let mut best = 0i64;
    for phrase in PHRASES {
        let score = score_name(phrase, query);
        if score > 0 && !only_settings_match(phrase, query) {
            best = best.max(score);
        }
    }
    best
}

fn only_settings_match(phrase: &str, query: &str) -> bool {
    if score_name("settings", query) == 0 {
        return false;
    }
    for token in phrase.split(|ch: char| !ch.is_ascii_alphanumeric()) {
        if token.is_empty() || token == "settings" {
            continue;
        }
        if score_name(token, query) > 0 {
            return false;
        }
    }
    if phrase != "settings" && (phrase == query || phrase.starts_with(query)) {
        return false;
    }
    true
}

fn next_char_bound(ch: char) -> String {
    let mut code = ch as u32 + 1;
    while code <= 0x10FFFF {
        if let Some(next) = char::from_u32(code) {
            return next.to_string();
        }
        code += 1;
    }
    format!("{ch}\u{10FFFF}")
}

fn calc_hit(expr: &str, value: f64) -> Hit {
    let text = format_calc(value);
    Hit {
        kind: "calc".to_string(),
        id: "calc".to_string(),
        title: text.clone(),
        subtitle: expr.to_string(),
        icon: "accessories-calculator".to_string(),
        path: text,
        score: i64::MAX / 4,
        is_dir: false,
        mime_hint: String::new(),
    }
}

fn web_hit(query: &str) -> Hit {
    Hit {
        kind: "web".to_string(),
        id: "web".to_string(),
        title: format!("Search the web for {query}"),
        subtitle: "DuckDuckGo".to_string(),
        icon: "web-browser".to_string(),
        path: format!("https://duckduckgo.com/?q={}", form_encode(query)),
        score: 1,
        is_dir: false,
        mime_hint: String::new(),
    }
}

fn form_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn file_hit(entry: &FileEntry, score: i64) -> Hit {
    let mime = if entry.is_dir {
        "folder".to_string()
    } else {
        mime_for_ext(&entry.ext)
    };
    Hit {
        kind: "file".to_string(),
        id: entry.path.clone(),
        title: entry.name.clone(),
        subtitle: file_subtitle(&entry.path, entry.is_dir, entry.size),
        icon: icon_for(&mime, entry.is_dir),
        path: entry.path.clone(),
        score,
        is_dir: entry.is_dir,
        mime_hint: mime,
    }
}

fn app_hit(app: &AppEntry, score: i64) -> Hit {
    let path = if !app.desktop_file.is_empty() {
        app.desktop_file.clone()
    } else {
        app.exec.clone()
    };
    let subtitle = if !app.comment.is_empty() {
        app.comment.clone()
    } else if !app.exec.is_empty() {
        app.exec.clone()
    } else {
        app.source.clone()
    };
    let icon = if app.icon.is_empty() {
        "application-x-executable".to_string()
    } else {
        app.icon.clone()
    };
    Hit {
        kind: "app".to_string(),
        id: app.id.clone(),
        title: app.name.clone(),
        subtitle,
        icon,
        path,
        score,
        is_dir: false,
        mime_hint: "application".to_string(),
    }
}

fn file_subtitle(path: &str, is_dir: bool, size: i64) -> String {
    let short = shorten(path);
    if is_dir {
        short
    } else {
        format!("{short} · {}", human_size(size))
    }
}

fn shorten(path: &str) -> String {
    let home = home_dir();
    let home_str = home.to_string_lossy();
    if path == home_str {
        return "~".to_string();
    }
    let prefix = format!("{home_str}/");
    if let Some(rest) = path.strip_prefix(prefix.as_str()) {
        format!("~/{rest}")
    } else {
        path.to_string()
    }
}

fn human_size(bytes: i64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut value = bytes.max(0) as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} B", bytes.max(0))
    } else if (value - value.round()).abs() < 0.05 {
        format!("{} {}", value.round() as i64, UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn mime_for_ext(ext: &str) -> String {
    match ext {
        "pdf" | "doc" | "docx" | "odt" | "txt" | "md" | "rtf" => "document",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" => "image",
        "mp4" | "mkv" | "webm" | "mov" | "avi" => "video",
        "mp3" | "flac" | "ogg" | "wav" | "m4a" => "audio",
        "zip" | "tar" | "gz" | "tgz" | "7z" | "rar" | "xz" => "archive",
        "rs" | "py" | "js" | "ts" | "c" | "cpp" | "h" | "go" | "java" | "toml" | "json"
        | "xml" | "html" | "css" | "sh" => "code",
        _ => "file",
    }
    .to_string()
}

fn icon_for(mime: &str, is_dir: bool) -> String {
    if is_dir || mime == "folder" {
        return "folder".to_string();
    }
    match mime {
        "image" => "image-x-generic",
        "video" => "video-x-generic",
        "audio" => "audio-x-generic",
        "archive" => "package-x-generic",
        "code" => "text-x-script",
        _ => "text-x-generic",
    }
    .to_string()
}

fn dedup(hits: &mut Vec<Hit>) {
    let mut seen = HashSet::new();
    hits.retain(|hit| seen.insert((hit.kind.clone(), hit.id.clone())));
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::fold::fold_name;
    use crate::model::AppEntry;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new(label: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "quickfind-search-{label}-{}-{n}",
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

    fn engine_at(dir: &Path) -> Engine {
        Engine::open(&dir.join("index.sqlite")).unwrap()
    }

    #[test]
    fn calc_web_actions_and_path_navigation() {
        let tmp = Tmp::new("query");
        let engine = engine_at(&tmp.0);
        let hits = search(&engine, "2+2", 10).unwrap();
        assert_eq!(hits[0].kind, "calc");
        assert_eq!(hits[0].title, "4");
        assert_eq!(hits[0].path, "4");
        assert_eq!(hits.last().unwrap().kind, "web");

        let mut cfg = engine.config();
        cfg.web_search = false;
        engine.update_config(&cfg).unwrap();
        let hits = search(&engine, "hello", 10).unwrap();
        assert!(hits.iter().all(|hit| hit.kind != "web"));

        cfg.web_search = true;
        engine.update_config(&cfg).unwrap();
        let hits = search(&engine, "hello world", 10).unwrap();
        let web = hits.iter().find(|hit| hit.kind == "web").unwrap();
        assert!(web.path.contains("hello+world"), "{}", web.path);
        assert!(web.title.contains("hello world"));

        let hits = search(&engine, "settings", 30).unwrap();
        assert!(hits.iter().any(|hit| hit.id == "settings"));
        assert!(hits.iter().all(|hit| hit.id != "quickfind-settings"));
        let hits = search(&engine, "quickfind", 30).unwrap();
        assert!(hits.iter().any(|hit| hit.id == "quickfind-settings"));
        let hits = search(&engine, "shortcut", 30).unwrap();
        assert!(hits.iter().any(|hit| hit.id == "quickfind-settings"));

        let root = tmp.0.join("nav");
        fs::create_dir_all(root.join("zeta")).unwrap();
        fs::write(root.join("alpha.txt"), b"a").unwrap();
        fs::write(root.join(".secret"), b"s").unwrap();
        fs::create_dir_all(root.join("node_modules")).unwrap();
        fs::write(root.join("node_modules/x"), b"x").unwrap();
        let listed = search(&engine, &format!("{}/", root.display()), 20).unwrap();
        assert!(listed.iter().all(|hit| hit.kind == "file"));
        assert_eq!(listed[0].title, "zeta");
        assert!(listed[0].is_dir);
        assert!(listed.iter().any(|hit| hit.title == "alpha.txt"));
        assert!(listed.iter().all(|hit| hit.title != ".secret"));
        assert!(listed.iter().all(|hit| hit.title != "node_modules"));
        assert!(listed.iter().all(|hit| hit.title != "x"));
        let filtered = search(&engine, &format!("{}/alp", root.display()), 20).unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].title, "alpha.txt");
        assert_eq!(filtered[0].mime_hint, "document");

        let link = root.join("loop");
        let _ = symlink("loop", &link);
        let _ = search(&engine, &format!("{}/", link.display()), 10).unwrap();
    }

    #[test]
    fn apps_get_the_strong_match_bonus_only() {
        let tmp = Tmp::new("rank");
        let engine = engine_at(&tmp.0);
        let mut cfg = engine.config();
        cfg.web_search = false;
        engine.update_config(&cfg).unwrap();

        let desktop = tmp.0.join("firefox.desktop");
        fs::write(&desktop, b"[Desktop Entry]\n").unwrap();
        engine
            .replace_apps(&[
                AppEntry {
                    id: "firefox".into(),
                    name: "Firefox".into(),
                    name_folded: fold_name("Firefox"),
                    comment: String::new(),
                    exec: "firefox".into(),
                    icon: "firefox".into(),
                    desktop_file: desktop.display().to_string(),
                    source: "native".into(),
                    terminal: false,
                },
                AppEntry {
                    id: "axb".into(),
                    name: "axb".into(),
                    name_folded: "axb".into(),
                    comment: String::new(),
                    exec: tmp.0.join("axb").display().to_string(),
                    icon: String::new(),
                    desktop_file: String::new(),
                    source: "path".into(),
                    terminal: true,
                },
            ])
            .unwrap();
        fs::write(tmp.0.join("axb"), b"").unwrap();
        engine
            .upsert_entry(&FileEntry {
                path: "/data/firefox".into(),
                parent: "/data".into(),
                name: "firefox".into(),
                name_folded: "firefox".into(),
                ext: String::new(),
                is_dir: false,
                is_hidden: false,
                size: 2,
                mtime: 1,
                mode: 0o644,
            })
            .unwrap();
        engine
            .upsert_entry(&FileEntry {
                path: "/data/ab".into(),
                parent: "/data".into(),
                name: "ab".into(),
                name_folded: "ab".into(),
                ext: String::new(),
                is_dir: false,
                is_hidden: false,
                size: 2,
                mtime: 1,
                mode: 0o644,
            })
            .unwrap();

        let hits = search(&engine, "firefox", 10).unwrap();
        assert_eq!(hits[0].kind, "app");
        assert_eq!(hits[0].id, "firefox");
        assert!(hits[0].score >= 4_600 + APP_MATCH_BOOST);

        // Case does not matter for app lookup.
        let hits = search(&engine, "FireFox", 10).unwrap();
        assert_eq!(hits[0].kind, "app");
        assert_eq!(hits[0].id, "firefox");

        // Weak fuzzy app match must not outrank an exact file name.
        let hits = search(&engine, "ab", 10).unwrap();
        let top = hits
            .iter()
            .find(|hit| hit.kind == "file" || hit.kind == "app")
            .unwrap();
        assert_eq!(top.kind, "file");
        assert_eq!(top.title, "ab");
    }

    #[test]
    fn matching_apps_outrank_same_named_files_and_match_name_tokens() {
        let tmp = Tmp::new("app-first");
        let engine = engine_at(&tmp.0);
        let mut cfg = engine.config();
        cfg.web_search = false;
        engine.update_config(&cfg).unwrap();

        engine
            .replace_apps(&[AppEntry {
                id: "com.microsoft.VSCode".into(),
                name: "Visual Studio Code".into(),
                name_folded: fold_name("Visual Studio Code"),
                comment: "Code Editing".into(),
                exec: "code".into(),
                icon: "code".into(),
                desktop_file: tmp.0.join("code.desktop").display().to_string(),
                source: "native".into(),
                terminal: false,
            }])
            .unwrap();
        engine
            .upsert_entry(&FileEntry {
                path: "/data/code".into(),
                parent: "/data".into(),
                name: "code".into(),
                name_folded: "code".into(),
                ext: String::new(),
                is_dir: false,
                is_hidden: false,
                size: 1,
                mtime: 1,
                mode: 0o644,
            })
            .unwrap();

        for query in ["code", "Code", "CODE", "visual"] {
            let hits = search(&engine, query, 10).unwrap();
            assert_eq!(hits[0].kind, "app", "query {query}");
            assert_eq!(hits[0].id, "com.microsoft.VSCode", "query {query}");
        }
    }

    #[test]
    fn empty_query_lists_existing_recents() {
        let tmp = Tmp::new("recent");
        let engine = engine_at(&tmp.0);
        let file = tmp.0.join("notes.txt");
        fs::write(&file, b"hi").unwrap();
        let path = file.display().to_string();
        engine
            .upsert_entry(&FileEntry {
                path: path.clone(),
                parent: tmp.0.display().to_string(),
                name: "notes.txt".into(),
                name_folded: fold_name("notes.txt"),
                ext: "txt".into(),
                is_dir: false,
                is_hidden: false,
                size: 2,
                mtime: 1,
                mode: 0o644,
            })
            .unwrap();
        engine.record_use("file", &path, "notes").unwrap();
        let hits = search(&engine, "   ", 5).unwrap();
        assert_eq!(hits[0].kind, "file");
        assert_eq!(hits[0].subtitle, "Recent");
        assert_eq!(hits[0].path, path);
        assert_eq!(hits[0].mime_hint, "document");
        assert!(hits.iter().all(|hit| hit.kind != "web" && hit.kind != "calc"));

        let mut off = engine.config().clone();
        off.show_recents = false;
        engine.update_config(&off).unwrap();
        let hidden = search(&engine, "", 5).unwrap();
        assert!(hidden.is_empty());
    }
}
