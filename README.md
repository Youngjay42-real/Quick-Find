# QuickFind

[![Discord](https://img.shields.io/badge/Discord-Join%20the%20community-5865F2?logo=discord&logoColor=white)](https://discord.com/invite/sMC9cV9nfU)
[![Linux package downloads](https://img.shields.io/github/downloads/Youngjay42-real/Quick-Find/quickfind-1.0.0-linux-x86_64.tar.gz?label=downloads&logo=github)](https://github.com/Youngjay42-real/Quick-Find/releases)
[![GitHub stars](https://img.shields.io/github/stars/Youngjay42-real/Quick-Find?style=flat&logo=github)](https://github.com/Youngjay42-real/Quick-Find/stargazers)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

**[Download QuickFind](https://github.com/Youngjay42-real/Quick-Find/releases/latest)** · **[Join the Discord](https://discord.com/invite/sMC9cV9nfU)**

QuickFind is a fast desktop search launcher for Linux. A lightweight GTK3 panel
lets you find files and applications; a background daemon keeps a SQLite index
up to date and serves queries over a local Unix socket.

It targets **any modern Linux desktop**: GNOME, KDE Plasma, XFCE, Cinnamon,
Hyprland/Sway, and generic XDG sessions.

## How it feels

1. Press the global shortcut (default **Ctrl+Space**) to open the search panel.
2. **Type** to filter results as you go.
3. **Enter** opens the highlighted item (file or application).
4. **Ctrl+Enter** opens the item’s containing folder in your file manager when applicable.
5. **Esc** closes the panel without launching anything.

Drag the grip on the left of the bar to reposition it; the position is saved.
The UI process exits when you close the panel; the daemon keeps running so the
next toggle is instant.

## Install

### Easy install (Linux x86_64)

Download `quickfind-1.0.0-linux-x86_64.tar.gz` from the
[latest release](https://github.com/Youngjay42-real/Quick-Find/releases/latest), then run:

```bash
tar -xzf quickfind-1.0.0-linux-x86_64.tar.gz
cd quickfind-1.0.0-linux-x86_64
./install.sh
```

The release includes prebuilt binaries, so Rust and development headers are not
required. The SHA-256 file beside the archive can be used to verify the download.

### Build from source

From a clone of this repository:

```bash
chmod +x install.sh uninstall.sh
./install.sh
```

Missing build dependencies? Install them automatically:

```bash
./install.sh --install-deps
```

Force a build without gtk-layer-shell (any GTK3 desktop):

```bash
./install.sh --without-layer-shell
```

### Distro packages

| Family | Base packages | Optional (wlroots overlay) |
|--------|---------------|----------------------------|
| Debian / Ubuntu / Mint / Pop!_OS | `build-essential pkg-config libgtk-3-dev libsqlite3-dev` | `libgtk-layer-shell-dev` |
| Fedora / RHEL / Rocky / Alma | `gcc make pkgconf-pkg-config gtk3-devel sqlite-devel` | `gtk-layer-shell-devel` |
| openSUSE | `gcc make pkg-config gtk3-devel sqlite3-devel` | `gtk-layer-shell-devel` |
| Arch / CachyOS / EndeavourOS | `base-devel gtk3 sqlite pkgconf` | `gtk-layer-shell` |
| Void | `gcc make pkg-config gtk+3-devel sqlite-devel` | `gtk-layer-shell-devel` |
| Alpine | `build-base pkgconf gtk+3.0-dev sqlite-dev` | `gtk-layer-shell-dev` |

Rust (`rustc` + `cargo`) is also required — [rustup](https://rustup.rs) or your
distro packages.

After install, ensure `~/.local/bin` is on your `PATH`.

### Shortcut integration

`quickfind integrate` (run by the installer) auto-detects:

| Desktop | Mechanism |
|---------|-----------|
| GNOME | Settings Daemon custom keybinding |
| Cinnamon | custom keybinding via gsettings |
| KDE Plasma | `kglobalshortcutsrc` via kwriteconfig5/6 |
| XFCE | `xfce4-keyboard-shortcuts` via xfconf-query |
| Hyprland | `~/.config/hypr/quickfind.conf` sourced from hyprland.conf |

If none match, a portable hint is written to
`~/.config/quickfind/shortcut.hint` with the exact command to bind.

## Uninstall

```bash
./uninstall.sh
```

Purge index and configuration:

```bash
./uninstall.sh --purge
```

## Configuration

Main config: **`~/.config/quickfind/config.toml`**

| Option | Purpose |
|--------|---------|
| `indexed_dirs` | Roots to index |
| `exclude_names` | Directory names to skip (`node_modules`, `.git`, …) |
| `include_hidden` | Index hidden files |
| `index_mounts` | Follow removable/extra mounts |
| `web_search` | Append a web-search result |
| `show_recents` | Empty query shows recent apps/files |
| `panel_top_percent` / `panel_x_percent` | Saved bar position |
| `animations` / `theme` / `dim_backdrop` | UI look |
| `autostart` | Daemon autostart |
| `shortcut` | Global binding (GTK accelerator, default `<Control>space`) |

Graphical editor: `quickfind settings`.

## Data locations

| Data | Location |
|------|----------|
| SQLite index | `~/.local/share/quickfind/` |
| Unix socket | `$XDG_RUNTIME_DIR/quickfind.sock` |
| Logs / state | `~/.local/state/quickfind/` |
| Config | `~/.config/quickfind/` |

CLI: `quickfind status`, `quickfind reindex`, `quickfind stop`, `quickfind integrate`.

## Keyboard and mouse

| Input | Action |
|-------|--------|
| Type | Filter results |
| ↑ / ↓ | Move selection |
| Enter | Open selection |
| Ctrl+Enter | Open parent folder |
| Esc | Close panel |
| Drag grip | Move bar (position saved) |
| Mouse click | Activate row |

## Desktop notes

- **Hyprland / Sway** — Uses gtk-layer-shell when built with the default feature.
- **GNOME** — Compact dialog window (Mutter does not expose layer-shell); on
  GNOME Wayland the UI prefers the X11 backend so positioning/drag work.
- **KDE / XFCE / Cinnamon** — Same compact dialog; shortcuts registered when
  the matching tools are present.
- **No systemd user session** — Installer falls back to XDG autostart and starts
  the daemon for the current session.

## Performance

Design targets: low idle memory, bounded indexing memory, and fast warm-index
search. Measure locally with `quickfind bench "query"`.

## Known limitations

- **GTK3 UI** — Built against GTK3 so it compiles on older and newer distros without GTK4 headers.
- **Content search** — File bodies are not indexed in this version (names/metadata only).
- **inotify limit** — Large trees may exceed `fs.inotify.max_user_watches`; the daemon falls back to periodic rescans.

## Releases

Version **1.0.0** — see [CHANGELOG.md](CHANGELOG.md).

Build a local release tarball (source + binaries when deps are present):

```bash
./scripts/make-release.sh
# → dist/quickfind-1.0.0.tar.gz
```

Pushing a git tag `v1.0.0` runs `.github/workflows/release.yml`, which publishes
source and Linux x86_64 binary archives to the GitHub Releases page.

## License

MIT — see [LICENSE](LICENSE).

