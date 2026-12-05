//! Shared search index, ranking, and launcher helpers for QuickFind.

mod apps;
mod autostart;
mod calc;
mod config;
mod db;
mod desktop;
mod error;
mod fold;
mod index;
mod ipc;
mod launch;
mod model;
mod paths;
mod rank;
mod search;
mod shortcut;

pub use autostart::{autostart_enabled, set_autostart};
pub use calc::{format_calc, parse_calc};
pub use config::{builtin_path_prefixes, load as load_config, save as save_config, Config};
pub use db::Engine;
pub use error::{Error, Result};
pub use fold::fold_name;
pub use ipc::{
    decode_request, encode_request, handle_request, send, ClientRequest, ClientResponse,
};
pub use launch::{activate_hit, reveal_path, ActivateEffect};
pub use model::{AppEntry, FileEntry, Hit, IndexStatus};
pub use paths::{
    config_dir, config_path, data_dir, db_path, ensure_app_dirs, home_dir, log_path, socket_path,
    state_dir,
};
pub use rank::score_name;
pub use shortcut::{integrate, unintegrate, IntegrationReport};
