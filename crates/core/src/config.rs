//! QuickFind configuration stored at the XDG config path.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::Result;

const DEFAULT_EXCLUDE_NAMES: &[&str] = &[
    "node_modules",
    ".git",
    ".hg",
    ".svn",
    "target",
    "__pycache__",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
    ".tox",
    ".nox",
    "venv",
    ".venv",
    "dist",
    "build",
    ".next",
    ".nuxt",
    ".turbo",
    ".parcel-cache",
    "coverage",
    ".gradle",
    ".idea",
    "bower_components",
    "vendor",
    ".cache",
    "cache",
    "Cache",
    "GPUCache",
    "Code Cache",
    ".npm",
    ".pnpm-store",
    ".yarn",
    ".cargo",
    ".rustup",
    ".thumbnails",
    "lost+found",
    "CMakeFiles",
    ".stack-work",
    "site-packages",
    ".Trash",
    ".Trash-1000",
];

fn default_true() -> bool {
    true
}

fn default_theme() -> String {
    "auto".into()
}

fn default_shortcut() -> String {
    "<Control>space".into()
}

fn default_max_results() -> usize {
    16
}

/// Percent of monitor height from the top edge (Spotlight-like upper third).
fn default_panel_top_percent() -> u8 {
    16
}

/// Horizontal center of the bar as a percent of monitor width.
fn default_panel_x_percent() -> u8 {
    50
}

fn default_indexed_dirs() -> Vec<PathBuf> {
    vec![crate::paths::home_dir()]
}

fn default_exclude_names() -> Vec<String> {
    DEFAULT_EXCLUDE_NAMES.iter().map(|name| (*name).to_string()).collect()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub include_hidden: bool,
    #[serde(default)]
    pub index_mounts: bool,
    #[serde(default)]
    pub content_search: bool,
    #[serde(default = "default_true")]
    pub web_search: bool,
    /// When true, an empty query lists recently used apps and files.
    #[serde(default = "default_true")]
    pub show_recents: bool,
    #[serde(default = "default_true")]
    pub animations: bool,
    #[serde(default = "default_true")]
    pub dim_backdrop: bool,
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_shortcut")]
    pub shortcut: String,
    #[serde(default = "default_true")]
    pub autostart: bool,
    #[serde(default = "default_max_results")]
    pub max_results: usize,
    /// Vertical position of the search bar: 0 = top of screen, 50 = middle.
    #[serde(default = "default_panel_top_percent")]
    pub panel_top_percent: u8,
    /// Horizontal center of the search bar: 0 = left, 50 = middle, 100 = right.
    #[serde(default = "default_panel_x_percent")]
    pub panel_x_percent: u8,
    #[serde(default = "default_indexed_dirs")]
    pub indexed_dirs: Vec<PathBuf>,
    #[serde(default)]
    pub excluded_dirs: Vec<PathBuf>,
    #[serde(default = "default_exclude_names")]
    pub exclude_names: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            include_hidden: false,
            index_mounts: false,
            content_search: false,
            web_search: default_true(),
            show_recents: default_true(),
            animations: default_true(),
            dim_backdrop: default_true(),
            theme: default_theme(),
            shortcut: default_shortcut(),
            autostart: default_true(),
            max_results: default_max_results(),
            panel_top_percent: default_panel_top_percent(),
            panel_x_percent: default_panel_x_percent(),
            indexed_dirs: default_indexed_dirs(),
            excluded_dirs: Vec::new(),
            exclude_names: default_exclude_names(),
        }
    }
}

/// Load `config.toml`. A missing file is created from [`Config::default`].
pub fn load() -> Result<Config> {
    let path = crate::paths::config_path();
    if !path.is_file() {
        let cfg = Config::default();
        save(&cfg)?;
        return Ok(cfg);
    }
    let text = fs::read_to_string(path)?;
    let cfg = toml::from_str(&text)?;
    Ok(normalize(cfg))
}

pub fn save(cfg: &Config) -> Result<()> {
    let cfg = normalize(cfg.clone());
    let path = crate::paths::config_path();
    if let Some(parent) = path.parent() {
        crate::paths::ensure_private_dir(parent)?;
    }
    write_config_file(&path, &cfg)
}

pub(crate) fn write_config_file(path: &Path, cfg: &Config) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent)?;
        }
    }
    let body = toml::to_string_pretty(cfg)?;
    let temporary = path.with_extension("toml.tmp");
    fs::write(&temporary, body)?;
    fs::rename(&temporary, path)?;
    Ok(())
}

pub(crate) fn normalize(mut cfg: Config) -> Config {
    if cfg.indexed_dirs.is_empty() {
        cfg.indexed_dirs.push(crate::paths::home_dir());
    }
    if cfg.panel_top_percent > 80 {
        cfg.panel_top_percent = 80;
    }
    if cfg.panel_x_percent > 100 {
        cfg.panel_x_percent = 100;
    }
    if cfg.max_results == 0 {
        cfg.max_results = default_max_results();
    }
    cfg
}

pub(crate) fn affects_index(old: &Config, new: &Config) -> bool {
    old.include_hidden != new.include_hidden
        || old.index_mounts != new.index_mounts
        || old.content_search != new.content_search
        || old.indexed_dirs != new.indexed_dirs
        || old.excluded_dirs != new.excluded_dirs
        || old.exclude_names != new.exclude_names
}

/// Directories that are never walked unless an indexed root is explicitly inside them.
pub fn builtin_path_prefixes() -> Vec<PathBuf> {
    let home = crate::paths::home_dir();
    let mut paths = vec![
        home.join(".cache"),
        home.join(".local/share/Trash"),
        home.join(".local/share/flatpak"),
        home.join(".local/share/quickfind"),
        home.join(".config/quickfind"),
        home.join(".local/state/quickfind"),
        home.join(".steam"),
        home.join(".local/share/Steam"),
        PathBuf::from("/proc"),
        PathBuf::from("/sys"),
        PathBuf::from("/dev"),
        PathBuf::from("/run"),
        PathBuf::from("/tmp"),
        PathBuf::from("/var/tmp"),
        PathBuf::from("/snap"),
    ];
    for extra in [
        crate::paths::data_dir(),
        crate::paths::config_dir(),
        crate::paths::state_dir(),
    ] {
        if !paths.iter().any(|path| path == &extra) {
            paths.push(extra);
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_launcher_contract() {
        let cfg = Config::default();
        assert!(!cfg.include_hidden);
        assert!(!cfg.index_mounts);
        assert!(!cfg.content_search);
        assert!(cfg.web_search);
        assert!(cfg.show_recents);
        assert!(cfg.animations);
        assert!(cfg.dim_backdrop);
        assert!(cfg.autostart);
        assert_eq!(cfg.theme, "auto");
        assert_eq!(cfg.shortcut, "<Control>space");
        assert_eq!(cfg.max_results, 16);
        assert_eq!(cfg.panel_top_percent, 16);
        assert_eq!(cfg.panel_x_percent, 50);
        assert_eq!(cfg.exclude_names.len(), DEFAULT_EXCLUDE_NAMES.len());
        assert!(cfg.exclude_names.iter().any(|name| name == "node_modules"));
        assert!(cfg.exclude_names.iter().any(|name| name == "Code Cache"));
        assert!(cfg.exclude_names.iter().any(|name| name == ".Trash-1000"));
        assert_eq!(cfg.indexed_dirs, vec![crate::paths::home_dir()]);
    }

    #[test]
    fn toml_roundtrip_and_ui_shape() {
        let cfg = Config::default();
        let text = toml::to_string(&cfg).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.shortcut, cfg.shortcut);
        assert_eq!(back.exclude_names, cfg.exclude_names);
        assert_eq!(back.indexed_dirs, cfg.indexed_dirs);

        let sample = r#"
include_hidden = true
index_mounts = false
content_search = false
web_search = false
animations = true
dim_backdrop = false
theme = "dark"
shortcut = "<Control><Alt>space"
autostart = false
max_results = 20
indexed_dirs = ["/tmp/qf-sample"]
excluded_dirs = ["/tmp/qf-skip"]
exclude_names = ["node_modules", "Code Cache"]
"#;
        let parsed: Config = toml::from_str(sample).unwrap();
        assert!(parsed.include_hidden);
        assert!(!parsed.web_search);
        assert_eq!(parsed.theme, "dark");
        assert_eq!(parsed.max_results, 20);
        assert_eq!(parsed.indexed_dirs, vec![PathBuf::from("/tmp/qf-sample")]);
        assert_eq!(parsed.excluded_dirs, vec![PathBuf::from("/tmp/qf-skip")]);
        assert_eq!(
            parsed.exclude_names,
            vec!["node_modules".to_string(), "Code Cache".to_string()]
        );
    }

    #[test]
    fn empty_indexed_dirs_fall_back_to_home() {
        let mut cfg = Config::default();
        cfg.indexed_dirs.clear();
        let cfg = normalize(cfg);
        assert_eq!(cfg.indexed_dirs, vec![crate::paths::home_dir()]);
    }

    #[test]
    fn builtin_prefixes_cover_virtual_filesystems() {
        let prefixes = builtin_path_prefixes();
        assert!(prefixes.iter().any(|path| path == Path::new("/proc")));
        assert!(prefixes.iter().any(|path| path == Path::new("/sys")));
        assert!(prefixes.iter().any(|path| path == Path::new("/tmp")));
        assert!(prefixes.iter().any(|path| path == Path::new("/run")));
        assert!(prefixes.iter().any(|path| path.ends_with(".cache")));
    }
}
