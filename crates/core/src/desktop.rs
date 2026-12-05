//! XDG desktop-entry discovery. Parsing is in-process; nothing is shelled out.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::fold::fold_name;
use crate::model::AppEntry;

#[cfg(test)]
#[derive(Clone, Default)]
struct EnvOverride {
    current_desktop: Option<String>,
    lang: Option<String>,
}

#[cfg(test)]
thread_local! {
    static ENV_OVERRIDE: std::cell::RefCell<EnvOverride> = std::cell::RefCell::new(EnvOverride {
        current_desktop: None,
        lang: None,
    });
}

/// Load Application desktop entries from the XDG and Flatpak data directories.
///
/// Earlier directories win when two files share an id. Missing directories are skipped.
pub fn load_desktop_apps() -> Result<Vec<AppEntry>> {
    let mut apps = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut seen_dirs = HashSet::new();
    for dir in desktop_directories() {
        walk_desktop_dir(&dir, &mut apps, &mut seen_ids, &mut seen_dirs);
    }
    Ok(apps)
}

/// Parse one desktop file. `None` when the entry should not be shown.
pub fn parse_desktop_text(text: &str, source_path: &Path) -> Option<AppEntry> {
    let fields = desktop_entry_fields(text);
    if fields.is_empty() {
        return None;
    }
    if let Some(kind) = fields.get("Type") {
        if kind != "Application" {
            return None;
        }
    }
    if fields.get("NoDisplay").map(String::as_str) == Some("true") {
        return None;
    }
    if fields.get("Hidden").map(String::as_str) == Some("true") {
        return None;
    }
    let desktops = current_desktops();
    if let Some(only) = fields.get("OnlyShowIn") {
        let allowed = split_desktop_list(only);
        if !desktops.iter().any(|d| allowed.iter().any(|a| a == d)) {
            return None;
        }
    }
    if let Some(hide) = fields.get("NotShowIn") {
        let denied = split_desktop_list(hide);
        if desktops.iter().any(|d| denied.iter().any(|a| a == d)) {
            return None;
        }
    }
    if let Some(try_exec) = fields.get("TryExec") {
        if !try_exec.is_empty() && !command_available(try_exec) {
            return None;
        }
    }
    let name = localized_value(&fields, "Name")?;
    if name.is_empty() {
        return None;
    }
    let id = source_path.file_stem()?.to_str()?.to_string();
    if id.is_empty() {
        return None;
    }
    let desktop_file = source_path.to_str()?.to_string();
    let source = if desktop_file.contains("/flatpak/") {
        "flatpak"
    } else {
        "native"
    };
    let comment = localized_value(&fields, "Comment").unwrap_or_default();
    let exec = fields.get("Exec").cloned().unwrap_or_default();
    let icon = fields.get("Icon").cloned().unwrap_or_default();
    let terminal = fields.get("Terminal").map(String::as_str) == Some("true");
    Some(AppEntry {
        id,
        name: name.clone(),
        name_folded: fold_name(&name),
        comment,
        exec,
        icon,
        desktop_file,
        source: source.to_string(),
        terminal,
    })
}

fn desktop_directories() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    dirs.push(data_home().join("applications"));
    for data in data_dirs() {
        dirs.push(data.join("applications"));
    }
    dirs.push(
        crate::paths::home_dir()
            .join(".local/share/flatpak/exports/share/applications"),
    );
    dirs.push(PathBuf::from(
        "/var/lib/flatpak/exports/share/applications",
    ));
    dirs
}

fn data_home() -> PathBuf {
    match std::env::var_os("XDG_DATA_HOME") {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => crate::paths::home_dir().join(".local/share"),
    }
}

fn data_dirs() -> Vec<PathBuf> {
    let raw = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
    let raw = if raw.is_empty() {
        "/usr/local/share:/usr/share".to_string()
    } else {
        raw
    };
    raw.split(':')
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .collect()
}

fn walk_desktop_dir(
    root: &Path,
    apps: &mut Vec<AppEntry>,
    seen_ids: &mut HashSet<String>,
    seen_dirs: &mut HashSet<(u64, u64)>,
) {
    use std::os::unix::fs::MetadataExt;

    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let meta = match fs::symlink_metadata(&dir) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if !meta.is_dir() || meta.file_type().is_symlink() {
            continue;
        }
        if !seen_dirs.insert((meta.dev(), meta.ino())) {
            continue;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let name = match entry.file_name().into_string() {
                Ok(name) => name,
                Err(_) => continue,
            };
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(_) => continue,
            };
            if meta.is_dir() && !meta.file_type().is_symlink() {
                stack.push(path);
                continue;
            }
            if !name.ends_with(".desktop") {
                continue;
            }
            let text = match fs::read_to_string(&path) {
                Ok(text) => text,
                Err(_) => continue,
            };
            if let Some(app) = parse_desktop_text(&text, &path) {
                if seen_ids.insert(app.id.clone()) {
                    apps.push(app);
                }
            }
        }
    }
}

fn desktop_entry_fields(text: &str) -> HashMap<String, String> {
    let mut fields = HashMap::new();
    let mut in_entry = false;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_entry = &line[1..line.len() - 1] == "Desktop Entry";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        fields.insert(key.to_string(), unescape_desktop(value.trim()));
    }
    fields
}

fn unescape_desktop(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn localized_value(fields: &HashMap<String, String>, key: &str) -> Option<String> {
    for lang in lang_candidates() {
        let localized = format!("{key}[{lang}]");
        if let Some(value) = fields.get(&localized) {
            if !value.is_empty() {
                return Some(value.clone());
            }
        }
    }
    fields.get(key).filter(|value| !value.is_empty()).cloned()
}

fn lang_candidates() -> Vec<String> {
    let Some(lang) = var_string("LANG") else {
        return Vec::new();
    };
    let lang = lang.trim();
    let lang = lang.split('@').next().unwrap_or(lang);
    let lang = lang.split('.').next().unwrap_or(lang);
    if lang.is_empty() || lang == "C" || lang == "POSIX" {
        return Vec::new();
    }
    let mut out = vec![lang.to_string()];
    if let Some((base, country)) = lang.split_once('_') {
        if !base.is_empty() && !country.is_empty() {
            out.push(base.to_string());
        }
    }
    out
}

fn current_desktops() -> Vec<String> {
    let Some(raw) = var_string("XDG_CURRENT_DESKTOP") else {
        return Vec::new();
    };
    raw.split(|ch| ch == ':' || ch == ';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| part.to_ascii_lowercase())
        .collect()
}

fn split_desktop_list(value: &str) -> Vec<String> {
    value
        .split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| part.to_ascii_lowercase())
        .collect()
}

fn command_available(try_exec: &str) -> bool {
    let path = Path::new(try_exec);
    if try_exec.contains('/') {
        return is_executable_file(path);
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| is_executable_file(&dir.join(try_exec)))
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => meta.mode() & 0o111 != 0,
        _ => false,
    }
}

fn var_string(key: &str) -> Option<String> {
    #[cfg(test)]
    {
        let overridden = ENV_OVERRIDE.with(|cell| {
            let current = cell.borrow();
            match key {
                "XDG_CURRENT_DESKTOP" => current.current_desktop.clone(),
                "LANG" => current.lang.clone(),
                _ => None,
            }
        });
        if overridden.is_some() {
            return overridden;
        }
    }
    std::env::var(key).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OverrideGuard;

    impl OverrideGuard {
        fn set(desktop: &str, lang: &str) -> Self {
            ENV_OVERRIDE.with(|cell| {
                *cell.borrow_mut() = EnvOverride {
                    current_desktop: Some(desktop.to_string()),
                    lang: Some(lang.to_string()),
                };
            });
            Self
        }
    }

    impl Drop for OverrideGuard {
        fn drop(&mut self) {
            ENV_OVERRIDE.with(|cell| {
                *cell.borrow_mut() = EnvOverride::default();
            });
        }
    }

    #[test]
    fn parse_desktop_text_exec_nodisplay_and_only_show_in() {
        let _guard = OverrideGuard::set("GNOME", "en_US.UTF-8");

        let shown = "\
[Desktop Entry]
Type=Application
Name=Firefox
Name[en]=Firefox EN
Name[en_US]=Firefox US
Exec=firefox %u
Icon=firefox
Comment=Web Browser
Terminal=false
Categories=Network;
";
        let app = parse_desktop_text(shown, Path::new("/usr/share/applications/firefox.desktop"))
            .expect("visible application");
        assert_eq!(app.exec, "firefox %u");
        assert_eq!(app.name, "Firefox US");
        assert_eq!(app.name_folded, fold_name("Firefox US"));
        assert_eq!(app.id, "firefox");
        assert_eq!(app.icon, "firefox");
        assert_eq!(app.comment, "Web Browser");
        assert_eq!(app.source, "native");
        assert!(!app.terminal);
        assert_eq!(
            app.desktop_file,
            "/usr/share/applications/firefox.desktop"
        );

        let hidden = "\
[Desktop Entry]
Type=Application
Name=Hidden Firefox
Exec=firefox %u
NoDisplay=true
";
        assert!(
            parse_desktop_text(hidden, Path::new("/tmp/hidden.desktop")).is_none(),
            "NoDisplay=true is skipped"
        );

        let kde_only = "\
[Desktop Entry]
Type=Application
Name=KDE Firefox
Exec=firefox %u
OnlyShowIn=KDE;
";
        assert!(
            parse_desktop_text(kde_only, Path::new("/tmp/kde.desktop")).is_none(),
            "OnlyShowIn=KDE is skipped when the desktop is GNOME"
        );

        let gnome_only = "\
[Desktop Entry]
Type=Application
Name=GNOME Firefox
Exec=firefox %u
OnlyShowIn=GNOME;
";
        assert!(parse_desktop_text(gnome_only, Path::new("/tmp/gnome.desktop")).is_some());

        let not_here = "\
[Desktop Entry]
Type=Application
Name=Elsewhere
Exec=firefox %u
NotShowIn=GNOME;
";
        assert!(parse_desktop_text(not_here, Path::new("/tmp/not-gnome.desktop")).is_none());

        let link = "\
[Desktop Entry]
Type=Link
Name=Site
Exec=firefox %u
";
        assert!(parse_desktop_text(link, Path::new("/tmp/link.desktop")).is_none());

        let concealed = "\
[Desktop Entry]
Type=Application
Name=Concealed
Exec=firefox %u
Hidden=true
";
        assert!(parse_desktop_text(concealed, Path::new("/tmp/concealed.desktop")).is_none());

        let missing = "\
[Desktop Entry]
Type=Application
Name=Missing Binary
Exec=firefox %u
TryExec=quickfind-no-such-binary-zz
";
        assert!(parse_desktop_text(missing, Path::new("/tmp/missing.desktop")).is_none());

        let exe = std::env::current_exe().unwrap();
        let present = format!(
            "[Desktop Entry]\nType=Application\nName=Self\nExec=self\nTryExec={}\nTerminal=true\n",
            exe.display()
        );
        let present =
            parse_desktop_text(&present, Path::new("/tmp/self.desktop")).expect("tryexec exists");
        assert!(present.terminal);

        let flatpak = parse_desktop_text(
            shown,
            Path::new("/var/lib/flatpak/exports/share/applications/org.mozilla.firefox.desktop"),
        )
        .expect("flatpak entry");
        assert_eq!(flatpak.source, "flatpak");
        assert_eq!(flatpak.id, "org.mozilla.firefox");
    }
}
