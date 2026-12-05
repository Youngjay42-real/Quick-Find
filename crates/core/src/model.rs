use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq)]
pub struct FileEntry {
    pub path: String,
    pub parent: String,
    pub name: String,
    pub name_folded: String,
    pub ext: String,
    pub is_dir: bool,
    pub is_hidden: bool,
    pub size: i64,
    pub mtime: i64,
    pub mode: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub name_folded: String,
    pub comment: String,
    pub exec: String,
    pub icon: String,
    pub desktop_file: String,
    pub source: String,
    pub terminal: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hit {
    pub kind: String,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub icon: String,
    pub path: String,
    pub score: i64,
    pub is_dir: bool,
    pub mime_hint: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IndexStatus {
    pub state: String,
    pub files: u64,
    pub apps: u64,
    pub current_path: String,
    pub last_completed: Option<i64>,
    pub watch_mode: String,
    pub last_error: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UsageRow {
    pub kind: String,
    pub key: String,
    pub use_count: i64,
    pub last_used: i64,
}

/// How [`crate::db::Engine::search_names`] matches `name_folded`.
#[derive(Clone, Debug, PartialEq)]
pub enum NameQuery {
    Exact,
    Prefix,
    Substring,
    Range {
        start_folded: String,
        end_folded: String,
    },
}
