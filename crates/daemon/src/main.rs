//! QuickFind background indexer and IPC daemon (`quickfindd`).

use log::{debug, error, info, warn, LevelFilter, Metadata, Record};
use notify::{
    Config as NotifyConfig, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
};
use quickfind_core::{
    config_dir, data_dir, decode_request, ensure_app_dirs, handle_request, home_dir, integrate,
    log_path, set_autostart, socket_path, state_dir, unintegrate, ClientResponse, Engine,
    IntegrationReport,
};
use serde_json::Value;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_LINE: usize = 64 * 1024;
const DEBOUNCE_MS: u64 = 400;
const META_POLL: Duration = Duration::from_secs(2);
const POLL_SCAN_INTERVAL: Duration = Duration::from_secs(180);
const MAX_CONN_THREADS: usize = 4;
const LOG_ROTATE_BYTES: u64 = 1_000_000;

// --- logging ----------------------------------------------------------------

struct DualLogger {
    file: Mutex<std::fs::File>,
    level: LevelFilter,
}

impl log::Log for DualLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= self.level
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let line = format!(
            "[{} {} {}] {}",
            ts,
            record.level(),
            record.target(),
            record.args()
        );
        eprintln!("{line}");
        if let Ok(mut f) = self.file.lock() {
            let _ = writeln!(f, "{line}");
            let _ = f.flush();
        }
    }

    fn flush(&self) {
        if let Ok(mut f) = self.file.lock() {
            let _ = f.flush();
        }
    }
}

fn rotate_log_if_needed(path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        if meta.len() > LOG_ROTATE_BYTES {
            let backup = path.with_file_name("daemon.log.1");
            let _ = fs::rename(path, backup);
        }
    }
}

fn level_from_env() -> LevelFilter {
    let raw = std::env::var("QUICKFIND_LOG")
        .or_else(|_| std::env::var("RUST_LOG"))
        .unwrap_or_else(|_| "info".to_string());
    match raw.split(',').next().unwrap_or("info").to_ascii_lowercase().as_str() {
        "off" => LevelFilter::Off,
        "error" => LevelFilter::Error,
        "warn" => LevelFilter::Warn,
        "debug" => LevelFilter::Debug,
        "trace" => LevelFilter::Trace,
        _ => LevelFilter::Info,
    }
}

fn init_logging() -> io::Result<()> {
    let path = log_path();
    rotate_log_if_needed(&path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    let level = level_from_env();
    let logger = DualLogger {
        file: Mutex::new(file),
        level,
    };
    let _ = log::set_boxed_logger(Box::new(logger));
    log::set_max_level(level);
    Ok(())
}

// --- CLI helpers ------------------------------------------------------------

fn daemon_command() -> String {
    std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "quickfindd".to_string())
}

fn socket_request(json_line: &str) -> ! {
    match socket_request_inner(json_line) {
        Ok(v) => {
            if let Ok(resp) = serde_json::from_value::<ClientResponse>(v.clone()) {
                print_client_response(&resp);
            } else if let Ok(pretty) = serde_json::to_string_pretty(&v) {
                println!("{pretty}");
            } else {
                println!("{v}");
            }
            std::process::exit(0);
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

fn socket_request_inner(json_line: &str) -> Result<Value, String> {
    let sock = socket_path();
    let mut stream = UnixStream::connect(&sock)
        .map_err(|e| format!("Could not connect to daemon at {}: {e}", sock.display()))?;
    stream
        .write_all(json_line.as_bytes())
        .map_err(|e| format!("write failed: {e}"))?;
    stream.write_all(b"\n").map_err(|e| format!("write failed: {e}"))?;
    stream.flush().map_err(|e| format!("flush failed: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| format!("read failed: {e}"))?;
    let trimmed = line.trim();
    serde_json::from_str(trimmed).map_err(|e| format!("invalid JSON response: {e}"))
}

fn print_client_response(resp: &ClientResponse) {
    match serde_json::to_string_pretty(resp) {
        Ok(s) => println!("{s}"),
        Err(_) => println!("{resp:?}"),
    }
}

fn print_integration_report(r: &IntegrationReport) {
    println!("active: {}", r.active);
    println!("shortcut: {}", r.shortcut);
    if !r.conflicts.is_empty() {
        println!("conflicts:");
        for c in &r.conflicts {
            println!("  - {c}");
        }
    }
    if !r.notes.is_empty() {
        println!("notes:");
        for n in &r.notes {
            println!("  - {n}");
        }
    }
}

fn cmd_status() {
    socket_request(r#"{"cmd":"status"}"#);
}

fn cmd_reindex() {
    socket_request(r#"{"cmd":"reindex"}"#);
}

fn cmd_stop() {
    socket_request(r#"{"cmd":"shutdown"}"#);
}

fn cmd_bench(query: &str) {
    let engine = match Engine::open_default() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("open engine: {e}");
            std::process::exit(1);
        }
    };
    let limit = engine.config().max_results;
    let mut micros = Vec::with_capacity(20);
    for _ in 0..20 {
        let t0 = Instant::now();
        if let Err(e) = engine.search(query, limit) {
            eprintln!("search failed: {e}");
            std::process::exit(1);
        }
        micros.push(t0.elapsed().as_micros());
    }
    micros.sort_unstable();
    let min = micros[0];
    let max = *micros.last().unwrap();
    let median = micros[micros.len() / 2];
    println!("query: {query}");
    println!("runs: 20");
    println!("min_us: {min}");
    println!("median_us: {median}");
    println!("max_us: {max}");
}

fn cmd_integrate() {
    let engine = match Engine::open_default() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("open engine: {e}");
            std::process::exit(1);
        }
    };
    let cfg = engine.config();
    let toggle = home_dir().join(".local/bin/quickfind");
    let command = format!("{} toggle", toggle.display());
    let report = match integrate(&cfg.shortcut, &command) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("integrate: {e}");
            std::process::exit(1);
        }
    };
    if cfg.autostart {
        if let Err(e) = set_autostart(true, &daemon_command()) {
            eprintln!("autostart: {e}");
        }
    }
    print_integration_report(&report);
}

fn cmd_unintegrate() {
    if let Err(e) = unintegrate() {
        eprintln!("unintegrate: {e}");
        std::process::exit(1);
    }
    if let Err(e) = set_autostart(false, &daemon_command()) {
        eprintln!("autostart: {e}");
        std::process::exit(1);
    }
    println!("QuickFind integration removed.");
}

// --- indexer ----------------------------------------------------------------

enum IndexMsg {
    Scan,
    Dirty(Vec<PathBuf>),
    Stop,
}

fn run_indexer(engine: Arc<Engine>, rx: mpsc::Receiver<IndexMsg>, scan_done: mpsc::Sender<()>) {
    let mut poll_mode = false;
    let mut last_poll = Instant::now() - POLL_SCAN_INTERVAL;
    let poll_interval = META_POLL; // recv_timeout base

    loop {
        let timeout = if poll_mode {
            let since = last_poll.elapsed();
            if since >= POLL_SCAN_INTERVAL {
                Duration::from_millis(0)
            } else {
                POLL_SCAN_INTERVAL.saturating_sub(since)
            }
        } else {
            poll_interval
        };

        match rx.recv_timeout(timeout) {
            Ok(IndexMsg::Stop) => {
                info!("indexer stopping");
                break;
            }
            Ok(IndexMsg::Scan) => {
                info!("scan started");
                if let Err(e) = engine.scan_blocking() {
                    error!("scan failed: {e}");
                } else if let Ok(st) = engine.status() {
                    info!("scan finished, {} files indexed", st.files);
                }
                let _ = scan_done.send(());
                if let Ok(Some(v)) = engine.meta("reindex_requested") {
                    if v == "1" {
                        let _ = engine.set_meta("reindex_requested", "0");
                    }
                }
            }
            Ok(IndexMsg::Dirty(paths)) => {
                for p in paths {
                    if let Err(e) = engine.reconcile_path(&p) {
                        warn!("reconcile {}: {e}", p.display());
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        if poll_mode && last_poll.elapsed() >= POLL_SCAN_INTERVAL {
            info!("poll-mode periodic scan");
            last_poll = Instant::now();
            if let Err(e) = engine.scan_blocking() {
                error!("poll scan failed: {e}");
            }
        }

        if let Ok(Some(v)) = engine.meta("reindex_requested") {
            if v == "1" {
                info!("reindex requested via meta");
                let _ = engine.set_meta("reindex_requested", "0");
                info!("scan started");
                if let Err(e) = engine.scan_blocking() {
                    error!("reindex scan failed: {e}");
                } else {
                    let files = engine.status().map(|s| s.files).unwrap_or(0);
                    info!("scan finished, {files} files indexed");
                }
            }
        }

        if let Ok(Some(v)) = engine.meta("watch_mode") {
            poll_mode = v == "poll";
        }
    }
}

// --- paths to skip for watcher ----------------------------------------------

fn quickfind_state_paths() -> Vec<PathBuf> {
    [data_dir(), config_dir(), state_dir()].into_iter().collect()
}

fn is_under_quickfind(path: &Path) -> bool {
    for root in quickfind_state_paths() {
        if path.starts_with(&root) {
            return true;
        }
    }
    false
}

fn dir_paths_to_watch(engine: &Engine) -> Vec<PathBuf> {
    let cfg = engine.config();
    let exclude: HashSet<&str> = cfg.exclude_names.iter().map(String::as_str).collect();
    let mut paths = HashSet::new();
    for root in &cfg.indexed_dirs {
        paths.insert(root.clone());
    }
    let sql_paths: Result<Vec<String>, _> = engine.with_conn(|conn| {
        let mut stmt = conn.prepare("SELECT path FROM files WHERE is_dir = 1")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    });
    if let Ok(dirs) = sql_paths {
        for p in dirs {
            let pb = PathBuf::from(&p);
            if let Some(name) = pb.file_name().and_then(|n| n.to_str()) {
                if exclude.contains(name) {
                    continue;
                }
            }
            paths.insert(pb);
        }
    }
    paths.into_iter().collect()
}

// --- filesystem watcher -----------------------------------------------------

fn spawn_watcher(
    engine: Arc<Engine>,
    index_tx: mpsc::Sender<IndexMsg>,
) -> Option<RecommendedWatcher> {
    let (notify_tx, notify_rx) = mpsc::channel();
    let mut watcher = match RecommendedWatcher::new(notify_tx, NotifyConfig::default()) {
        Ok(w) => w,
        Err(e) => {
            warn!("watcher create failed: {e}");
            let _ = engine.set_meta("watch_mode", "poll");
            info!("watch mode: poll");
            return None;
        }
    };

    let paths = dir_paths_to_watch(&engine);
    let mut watch_ok = true;
    for path in &paths {
        if let Err(e) = watcher.watch(path, RecursiveMode::NonRecursive) {
            warn!("watch {} failed: {e}", path.display());
            watch_ok = false;
            break;
        }
    }

    if !watch_ok {
        let _ = engine.set_meta("watch_mode", "poll");
        info!("watch mode: poll (inotify setup incomplete)");
        drop(watcher);
        return None;
    }

    let _ = engine.set_meta("watch_mode", "inotify");
    info!("watch mode: inotify ({} directories)", paths.len());

    thread::spawn(move || {
        let mut pending: HashSet<PathBuf> = HashSet::new();
        loop {
            let first = match notify_rx.recv() {
                Ok(Ok(event)) => event,
                Ok(Err(e)) => {
                    warn!("notify error: {e:?}");
                    continue;
                }
                Err(_) => break,
            };
            if let Some(batch) = paths_from_event(&first) {
                for p in batch {
                    if !is_under_quickfind(&p) {
                        pending.insert(p);
                    }
                }
            }
            loop {
                match notify_rx.recv_timeout(Duration::from_millis(DEBOUNCE_MS)) {
                    Ok(Ok(event)) => {
                        if let Some(batch) = paths_from_event(&event) {
                            for p in batch {
                                if !is_under_quickfind(&p) {
                                    pending.insert(p);
                                }
                            }
                        }
                    }
                    Ok(Err(e)) => warn!("notify error: {e:?}"),
                    Err(mpsc::RecvTimeoutError::Timeout) => break,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
            if !pending.is_empty() {
                let batch: Vec<PathBuf> = pending.drain().collect();
                let _ = index_tx.send(IndexMsg::Dirty(batch));
            }
        }
    });

    Some(watcher)
}

fn paths_from_event(event: &Event) -> Option<Vec<PathBuf>> {
    match &event.kind {
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_) => {}
        _ => return None,
    }
    if event.paths.is_empty() {
        return None;
    }
    Some(event.paths.clone())
}

// --- socket bind ------------------------------------------------------------

fn try_connect_ping(sock: &Path) -> bool {
    let mut stream = match UnixStream::connect(sock) {
        Ok(s) => s,
        Err(_) => return false,
    };
    if stream
        .write_all(b"{\"cmd\":\"ping\"}\n")
        .and_then(|_| stream.flush())
        .is_err()
    {
        return false;
    }
    let mut buf = [0u8; 4096];
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
    match stream.read(&mut buf) {
        Ok(n) if n > 0 => true,
        _ => false,
    }
}

fn bind_socket(sock: &Path) -> io::Result<UnixListener> {
    if sock.exists() {
        if try_connect_ping(sock) {
            info!("daemon already running");
            std::process::exit(0);
        }
        fs::remove_file(sock)?;
    }
    if let Some(parent) = sock.parent() {
        fs::create_dir_all(parent)?;
    }
    let old_mask = unsafe { libc::umask(0o077) };
    let listener = UnixListener::bind(sock);
    unsafe {
        libc::umask(old_mask);
    }
    listener
}

fn wake_listener() {
    let sock = socket_path();
    if let Ok(mut s) = UnixStream::connect(&sock) {
        let _ = s.write_all(b"{\"cmd\":\"ping\"}\n");
        let _ = s.flush();
    }
}

// --- connection handling ----------------------------------------------------

fn read_request_line(mut stream: &UnixStream) -> io::Result<String> {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        stream.read_exact(&mut byte)?;
        if byte[0] == b'\n' {
            break;
        }
        if buf.len() >= MAX_LINE {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
        }
        buf.push(byte[0]);
    }
    String::from_utf8(buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn handle_connection(engine: Arc<Engine>, mut stream: UnixStream) {
    let peer = stream.peer_addr().ok();
    debug!("connection from {:?}", peer);
    let line = match read_request_line(&mut stream) {
        Ok(l) => l,
        Err(e) => {
            warn!("read request: {e}");
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    };

    let response = match decode_request(line.trim()) {
        Ok(req) => handle_request(&engine, &req),
        Err(e) => ClientResponse {
            ok: false,
            error: e.to_string(),
            results: Vec::new(),
            elapsed_us: 0,
            status: None,
            config_toml: String::new(),
            integration: String::new(),
        },
    };

    let mut json = match serde_json::to_string(&response) {
        Ok(s) => s,
        Err(e) => {
            warn!("encode response: {e}");
            return;
        }
    };
    json.push('\n');
    if let Err(e) = stream.write_all(json.as_bytes()) {
        warn!("write response: {e}");
    }
    let _ = stream.shutdown(Shutdown::Both);
}

static SHUTDOWN: AtomicBool = AtomicBool::new(false);
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

fn run_daemon() -> io::Result<()> {
    unsafe {
        libc::nice(10);
    }

    if let Err(e) = ensure_app_dirs() {
        error!("ensure_app_dirs: {e}");
        return Err(io::Error::other(e.to_string()));
    }

    let sock = socket_path();
    info!("starting quickfindd");
    info!("socket: {}", sock.display());

    let listener = bind_socket(&sock)?;
    let _ = fs::set_permissions(&sock, fs::Permissions::from_mode(0o600));

    let engine = Arc::new(
        Engine::open_default().map_err(|e| io::Error::other(e.to_string()))?,
    );

    let (index_tx, index_rx) = mpsc::channel::<IndexMsg>();
    let (scan_done_tx, scan_done_rx) = mpsc::channel::<()>();

    let engine_indexer = Arc::clone(&engine);
    let indexer = thread::spawn(move || {
        run_indexer(engine_indexer, index_rx, scan_done_tx);
    });

    let _ = index_tx.send(IndexMsg::Scan);

    // Accept searches while the first scan is still running. Arm inotify only
    // after that scan, so watches track directories that were actually indexed.
    let engine_watch = Arc::clone(&engine);
    let index_tx_watch = index_tx.clone();
    let (watch_stop_tx, watch_stop_rx) = mpsc::channel::<()>();
    let watch_thread = thread::spawn(move || {
        if scan_done_rx.recv().is_err() {
            return;
        }
        let watcher = spawn_watcher(engine_watch, index_tx_watch);
        let _ = watch_stop_rx.recv();
        drop(watcher);
    });

    ctrlc::set_handler(move || {
        SHUTDOWN.store(true, Ordering::SeqCst);
        wake_listener();
    })
    .map_err(|e| io::Error::other(e.to_string()))?;

    info!("accept loop ready");

    for stream in listener.incoming() {
        if SHUTDOWN.load(Ordering::SeqCst) {
            break;
        }
        if let Ok(Some(v)) = engine.meta("shutdown_requested") {
            if v == "1" {
                info!("shutdown requested via meta");
                SHUTDOWN.store(true, Ordering::SeqCst);
                break;
            }
        }

        match stream {
            Ok(stream) => {
                let inflight = IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
                let engine_conn = Arc::clone(&engine);
                if inflight >= MAX_CONN_THREADS {
                    IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
                    handle_connection(engine_conn, stream);
                } else {
                    thread::spawn(move || {
                        handle_connection(engine_conn, stream);
                        IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
                    });
                }
            }
            Err(e) => {
                if SHUTDOWN.load(Ordering::SeqCst) {
                    break;
                }
                error!("accept error: {e}");
            }
        }
    }

    info!("shutting down");
    let _ = watch_stop_tx.send(());
    let _ = watch_thread.join();
    let _ = index_tx.send(IndexMsg::Stop);
    let _ = indexer.join();

    if let Err(e) = engine.with_conn(|conn| {
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }) {
        warn!("wal checkpoint: {e}");
    }

    let _ = fs::remove_file(&sock);
    info!("daemon stopped");
    Ok(())
}

// --- main -------------------------------------------------------------------

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        None => {
            if let Err(e) = init_logging() {
                eprintln!("logging init: {e}");
            }
            if let Err(e) = run_daemon() {
                error!("daemon error: {e}");
                std::process::exit(1);
            }
        }
        Some("status") => cmd_status(),
        Some("reindex") => cmd_reindex(),
        Some("stop") | Some("shutdown") => cmd_stop(),
        Some("bench") => {
            let query = args.get(2).map(String::as_str).unwrap_or("");
            if query.is_empty() {
                eprintln!("usage: quickfindd bench <query>");
                std::process::exit(1);
            }
            cmd_bench(query);
        }
        Some("integrate") => cmd_integrate(),
        Some("unintegrate") => cmd_unintegrate(),
        Some(other) => {
            eprintln!("unknown subcommand: {other}");
            eprintln!("usage: quickfindd [status|reindex|stop|bench <query>|integrate|unintegrate]");
            std::process::exit(1);
        }
    }
}