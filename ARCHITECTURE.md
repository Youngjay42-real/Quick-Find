# QuickFind architecture

QuickFind splits responsibility between a **UI process**, a **daemon**, and a shared **core** library. The UI is ephemeral; the daemon is long-lived.

## Components

| Piece | Binary | Role |
|-------|--------|------|
| UI | `quickfind` (package `quickfind-ui`) | GTK3 launcher panel; connects to the daemon for search and config. |
| Daemon | `quickfindd` (package `quickfindd`) | Indexes filesystem state, serves IPC, handles integrate/unintegrate and autostart. |
| Core | `quickfind-core` library | Config, SQLite engine, ranking, integration helpers, shared paths. |
| Index | SQLite (WAL mode) | File and application entries with metadata for search. |
| IPC | Unix domain socket | newline-delimited JSON requests and responses between UI and daemon. |

The user-facing `~/.local/bin/quickfind` shell wrapper dispatches daemon subcommands (`status`, `reindex`, `integrate`, …) to `quickfindd` and everything else (e.g. `toggle`, `settings`) to the UI binary.

## Process model

**Why the UI exits when closed and the daemon stays**

- The panel only needs to exist while the user is searching; exiting frees GTK resources and keeps idle memory low.
- Indexing, inotify (or poll-mode rescans), and the socket listener are continuous work better suited to a background daemon started at login (systemd user unit or autostart).
- Multiple UI invocations can connect to one daemon; the socket serializes or lightly parallelizes short requests.

## Indexing strategy

- **Incremental scans** use directory modification times to avoid full-tree walks when nothing changed.
- **Exclusions** from config (name-based skips for caches, VCS dirs, etc.) apply during crawl and watch setup.
- **No symlink follow** — avoids cycles and duplicate entries; symlinks may be stored as themselves.
- **SQLite WAL** — readers (search) can proceed while the indexer writes; checkpoints on shutdown.
- **Search while indexing** — queries run against the current committed state; partial updates appear as reconciliation completes.

**Filesystem notifications**

- Preferred: **inotify** watches on indexed directory roots (non-recursive watch per root; children discovered via DB and rescans).
- Fallback: if watch setup fails or limits are hit, metadata records `watch_mode=poll` and a **~3 minute** periodic rescan supplements debounced dirty paths.

## Ranking

Results are scored in roughly this precedence (implementation detail in `quickfind-core`):

1. Exact name match  
2. Prefix match  
3. Word-boundary match  
4. Substring match  
5. Fuzzy subsequence match  
6. **Frecency** — boosts recently opened or otherwise weighted paths  

Application entries and file paths share the same pipeline with type-specific tweaks where configured.

## Shortcut integrations

- **GNOME** — Appends a `quickfind/` custom keybinding entry without replacing the user’s existing binding list (Ctrl+Space for Ulauncher remains intact).
- **Hyprland** — Writes or updates `~/.config/hypr/quickfind.conf` for sourcing from `hyprland.conf`.
- **`integrate` / `unintegrate`** — Daemon CLI updates desktop environment bindings and optional autostart desktop file; install/uninstall scripts call these rather than duplicating keybinding logic in shell.

## Data flow

```mermaid
flowchart LR
  UI[UI quickfind-ui]
  SOCK[Unix socket JSON lines]
  D[Daemon quickfindd]
  DB[(SQLite index)]
  FS[inotify / poll]

  UI -->|search, config, ping| SOCK
  SOCK --> D
  D --> DB
  D -->|read/write index| DB
  FS -->|events| D
  D -->|reconcile paths| DB
```

## IPC shape

Clients write one JSON object per line; the daemon responds with one JSON line (`ClientResponse`: ok/error, results, timing, optional status/config payloads). Commands include search, status, shutdown, ping, and configuration getters/setters as implemented in core.

## Install layout (user scope)

- Binaries: `~/.local/bin/quickfind`, `quickfind-ui`, `quickfindd`  
- Socket: under `$XDG_RUNTIME_DIR`  
- Index and app data: `~/.local/share/quickfind/`  
- Config: `~/.config/quickfind/config.toml`  
- User systemd: `~/.config/systemd/user/quickfind.service` (`Nice=10`, `Restart=on-failure`)

See [README.md](README.md) for operator-facing install and configuration docs.