//! Application list: desktop entries first, then executables discovered on `PATH`.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use crate::desktop::load_desktop_apps;
use crate::error::Result;
use crate::fold::fold_name;
use crate::model::AppEntry;

const MAX_PATH_APPS: usize = 4000;

/// Desktop applications, then executables from `PATH` that are not already covered.
///
/// Desktop ids win. A `PATH` entry is skipped when its file name is the command of a
/// desktop `Exec` (environment assignments and a leading `env` are stripped first).
pub fn collect_apps() -> Result<Vec<AppEntry>> {
    let mut apps = load_desktop_apps()?;
    let mut seen: HashSet<String> = apps.iter().map(|app| app.id.clone()).collect();
    let blocked = desktop_command_names(&apps);
    let Some(path_var) = std::env::var_os("PATH") else {
        return Ok(apps);
    };

    let mut path_added = 0usize;
    for dir in std::env::split_paths(&path_var) {
        if path_added >= MAX_PATH_APPS {
            break;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if path_added >= MAX_PATH_APPS {
                break;
            }
            let Some(app) = path_app(&entry, &blocked, &seen) else {
                continue;
            };
            seen.insert(app.id.clone());
            apps.push(app);
            path_added += 1;
        }
    }
    Ok(apps)
}

fn desktop_command_names(apps: &[AppEntry]) -> HashSet<String> {
    apps.iter().filter_map(|app| command_basename(&app.exec)).collect()
}

fn path_app(
    entry: &fs::DirEntry,
    blocked: &HashSet<String>,
    seen: &HashSet<String>,
) -> Option<AppEntry> {
    use std::os::unix::fs::MetadataExt;

    let name = entry.file_name().into_string().ok()?;
    if name.starts_with('.') || blocked.contains(&name) {
        return None;
    }
    let id = format!("path:{name}");
    if seen.contains(&id) {
        return None;
    }
    let path = entry.path();
    let listed = fs::symlink_metadata(&path).ok()?;
    if listed.file_type().is_dir() {
        return None;
    }
    let meta = if listed.file_type().is_symlink() {
        fs::metadata(&path).ok()?
    } else {
        listed
    };
    if !meta.is_file() || meta.mode() & 0o111 == 0 {
        return None;
    }
    let exec = absolute_string(&path)?;
    Some(AppEntry {
        id,
        name: name.clone(),
        name_folded: fold_name(&name),
        comment: String::new(),
        exec,
        icon: "application-x-executable".to_string(),
        desktop_file: String::new(),
        source: "path".to_string(),
        terminal: true,
    })
}

fn absolute_string(path: &Path) -> Option<String> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(path)
    };
    absolute.to_str().map(str::to_string)
}

/// First command token of a desktop `Exec`, after leading assignments and `env`.
fn command_basename(exec: &str) -> Option<String> {
    let tokens = tokenize(exec);
    let mut index = 0;
    while index < tokens.len() && is_env_assignment(&tokens[index]) {
        index += 1;
    }
    if index < tokens.len() && is_env_binary(&tokens[index]) && index + 1 < tokens.len() {
        index += 1;
        while index < tokens.len() && is_env_assignment(&tokens[index]) {
            index += 1;
        }
    }
    let token = tokens.get(index)?;
    Path::new(token)
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
}

fn is_env_binary(token: &str) -> bool {
    Path::new(token).file_name().and_then(|name| name.to_str()) == Some("env")
}

fn is_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn tokenize(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut escape = false;
    for ch in input.chars() {
        if escape {
            current.push(ch);
            escape = false;
            continue;
        }
        match ch {
            '\\' => escape = true,
            '"' => quoted = !quoted,
            ch if ch.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            ch => current.push(ch),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::Path;

    use crate::fold::fold_name;

    use super::{collect_apps, command_basename, MAX_PATH_APPS};

    #[test]
    fn command_basename_strips_env_assignments() {
        assert_eq!(command_basename("firefox %u").as_deref(), Some("firefox"));
        assert_eq!(
            command_basename("FOO=1 BAR=baz firefox %u").as_deref(),
            Some("firefox")
        );
        assert_eq!(
            command_basename("env MOZ_ENABLE_WAYLAND=1 /usr/bin/firefox %u").as_deref(),
            Some("firefox")
        );
        assert_eq!(
            command_basename("/usr/bin/firefox").as_deref(),
            Some("firefox")
        );
        assert_eq!(
            command_basename("\"Firefox Nightly\" %u").as_deref(),
            Some("Firefox Nightly")
        );
    }

    #[test]
    fn collect_apps_prefers_desktop_ids_and_caps_path() {
        let apps = collect_apps().expect("app collection");
        let mut ids = HashSet::new();
        let mut path_count = 0usize;
        for app in &apps {
            assert!(ids.insert(app.id.clone()), "duplicate id {}", app.id);
            assert_eq!(app.name_folded, fold_name(&app.name));
            if app.source == "path" {
                path_count += 1;
                assert!(app.id.starts_with("path:"));
                assert_eq!(&app.id["path:".len()..], app.name);
                assert!(app.terminal);
                assert!(app.desktop_file.is_empty());
                assert_eq!(app.icon, "application-x-executable");
                assert!(!app.name.starts_with('.'));
                assert!(Path::new(&app.exec).is_absolute());
            }
        }
        assert!(path_count <= MAX_PATH_APPS);
    }
}
