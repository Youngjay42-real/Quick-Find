//! Newline-delimited JSON between the UI and `quickfindd`.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::config::{affects_index, normalize};
use crate::db::Engine;
use crate::error::{Error, Result};
use crate::model::{Hit, IndexStatus};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ClientRequest {
    Ping,
    Search { query: String, limit: u32 },
    Status,
    Reindex,
    GetConfig,
    SetConfig { toml: String },
    RecordUse { kind: String, key: String, query: String },
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ClientResponse {
    pub ok: bool,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub results: Vec<Hit>,
    #[serde(default)]
    pub elapsed_us: u128,
    #[serde(default)]
    pub status: Option<IndexStatus>,
    #[serde(default)]
    pub config_toml: String,
    #[serde(default)]
    pub integration: String,
}

pub fn encode_request(request: &ClientRequest) -> String {
    serde_json::to_string(request).unwrap_or_else(|_| "{}".to_string())
}

pub fn decode_request(line: &str) -> Result<ClientRequest> {
    Ok(serde_json::from_str(line.trim())?)
}

pub fn handle_request(engine: &Engine, request: &ClientRequest) -> ClientResponse {
    match request {
        ClientRequest::Ping => ok_response(),
        ClientRequest::Search { query, limit } => match engine.search(query, *limit as usize) {
            Ok((results, elapsed_us)) => ClientResponse {
                ok: true,
                results,
                elapsed_us,
                ..ClientResponse::default()
            },
            Err(err) => fail(err),
        },
        ClientRequest::Status => match engine.status() {
            Ok(status) => {
                let integration = engine
                    .meta("integration")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                ClientResponse {
                    ok: true,
                    status: Some(status),
                    integration,
                    ..ClientResponse::default()
                }
            }
            Err(err) => fail(err),
        },
        ClientRequest::Reindex => {
            if let Err(err) = engine.set_meta("state", "queued") {
                return fail(err);
            }
            if let Err(err) = engine.set_meta("reindex_requested", "1") {
                return fail(err);
            }
            ok_response()
        }
        ClientRequest::GetConfig => match toml::to_string(&engine.config()) {
            Ok(config_toml) => ClientResponse {
                ok: true,
                config_toml,
                ..ClientResponse::default()
            },
            Err(err) => fail(err),
        },
        ClientRequest::SetConfig { toml } => {
            let parsed = match toml::from_str::<crate::config::Config>(toml) {
                Ok(cfg) => cfg,
                Err(err) => return fail(err),
            };
            let old = engine.config();
            let new_cfg = normalize(parsed);
            let reindex = affects_index(&old, &new_cfg);
            if let Err(err) = engine.update_config(&new_cfg) {
                return fail(err);
            }
            if reindex {
                if let Err(err) = engine.set_meta("reindex_requested", "1") {
                    return fail(err);
                }
            }
            ok_response()
        }
        ClientRequest::RecordUse { kind, key, query } => {
            match engine.record_use(kind, key, query) {
                Ok(()) => ok_response(),
                Err(err) => fail(err),
            }
        }
        ClientRequest::Shutdown => match engine.set_meta("shutdown_requested", "1") {
            Ok(()) => ok_response(),
            Err(err) => fail(err),
        },
    }
}

/// Connect to the daemon socket, write one JSON line, and read one JSON line.
pub fn send(request: &ClientRequest) -> Result<ClientResponse> {
    let socket = crate::paths::socket_path();
    let mut stream = UnixStream::connect(&socket)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut line = encode_request(request);
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    stream.flush()?;
    let mut reader = BufReader::new(stream);
    let mut response = String::new();
    reader.read_line(&mut response)?;
    if response.trim().is_empty() {
        return Err(Error::Msg("empty response from daemon".into()));
    }
    Ok(serde_json::from_str(response.trim())?)
}

fn ok_response() -> ClientResponse {
    ClientResponse {
        ok: true,
        ..ClientResponse::default()
    }
}

fn fail(err: impl std::fmt::Display) -> ClientResponse {
    ClientResponse {
        ok: false,
        error: err.to_string(),
        ..ClientResponse::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Engine;

    fn temp_engine() -> (tempfile_dir::Guard, Engine) {
        let guard = tempfile_dir::Guard::new("ipc");
        let engine = Engine::open(&guard.0.join("index.sqlite")).unwrap();
        (guard, engine)
    }

    #[test]
    fn request_roundtrip_and_handlers() {
        let ping = encode_request(&ClientRequest::Ping);
        assert!(ping.contains("\"cmd\":\"ping\""));
        assert_eq!(decode_request(&ping).unwrap(), ClientRequest::Ping);

        let search = ClientRequest::Search {
            query: "notes".into(),
            limit: 4,
        };
        let encoded = encode_request(&search);
        assert_eq!(decode_request(&encoded).unwrap(), search);
        assert!(decode_request("not-json").is_err());

        let (_guard, engine) = temp_engine();
        let response = handle_request(&engine, &ClientRequest::Ping);
        assert!(response.ok);

        let response = handle_request(&engine, &ClientRequest::Reindex);
        assert!(response.ok);
        assert_eq!(engine.meta("reindex_requested").unwrap().as_deref(), Some("1"));
        assert_eq!(engine.meta("state").unwrap().as_deref(), Some("queued"));

        let response = handle_request(&engine, &ClientRequest::Shutdown);
        assert!(response.ok);
        assert_eq!(
            engine.meta("shutdown_requested").unwrap().as_deref(),
            Some("1")
        );

        let response = handle_request(
            &engine,
            &ClientRequest::SetConfig {
                toml: "shortcut = \"<Super>space\"\nweb_search = false\n".into(),
            },
        );
        assert!(response.ok, "{}", response.error);
        assert_eq!(engine.config().shortcut, "<Super>space");
        assert!(!engine.config().web_search);
        assert_eq!(engine.meta("reindex_requested").unwrap().as_deref(), Some("1"));

        let response = handle_request(&engine, &ClientRequest::GetConfig);
        assert!(response.ok);
        assert!(response.config_toml.contains("shortcut"));

        let response = handle_request(
            &engine,
            &ClientRequest::RecordUse {
                kind: "file".into(),
                key: "/tmp/qf-ipc".into(),
                query: "notes".into(),
            },
        );
        assert!(response.ok);
        let usage = engine.usage_for("file", "/tmp/qf-ipc").unwrap().unwrap();
        assert_eq!(usage.use_count, 1);

        let response = handle_request(&engine, &ClientRequest::Status);
        assert!(response.ok);
        assert!(response.status.is_some());

        let encoded = serde_json::to_string(&ClientResponse {
            ok: true,
            elapsed_us: 15,
            ..ClientResponse::default()
        })
        .unwrap();
        let back: ClientResponse = serde_json::from_str(&encoded).unwrap();
        assert_eq!(back.elapsed_us, 15);
    }

    mod tempfile_dir {
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicU64, Ordering};

        pub struct Guard(pub PathBuf);
        impl Guard {
            pub fn new(label: &str) -> Self {
                static N: AtomicU64 = AtomicU64::new(0);
                let n = N.fetch_add(1, Ordering::Relaxed);
                let path = std::env::temp_dir().join(format!(
                    "quickfind-{label}-{}-{n}",
                    std::process::id()
                ));
                std::fs::create_dir_all(&path).unwrap();
                Self(path)
            }
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }
}
