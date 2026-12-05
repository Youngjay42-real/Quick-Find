#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
HOME="${HOME:-$(getent passwd "${USER:-$(id -un)}" | cut -d: -f6)}"
INSTALL_DEPS=false
WITH_LAYER_SHELL=auto

usage() {
  cat <<'EOF'
Usage: ./install.sh [--install-deps] [--with-layer-shell|--without-layer-shell]

  --install-deps         Install build dependencies with the distro package manager (sudo).
  --with-layer-shell     Require gtk-layer-shell (Hyprland/Sway overlay). Default when present.
  --without-layer-shell  Build without gtk-layer-shell (works on any GTK3 desktop).

Release archives use bundled binaries and do not require Rust or build dependencies.
Supported package managers: apt, dnf, yum, zypper, pacman, xbps-install, apk.
EOF
}

for arg in "$@"; do
  case "$arg" in
    --install-deps) INSTALL_DEPS=true ;;
    --with-layer-shell) WITH_LAYER_SHELL=yes ;;
    --without-layer-shell) WITH_LAYER_SHELL=no ;;
    -h|--help) usage; exit 0 ;;
    *)
      echo "Unknown option: $arg" >&2
      usage >&2
      exit 1
      ;;
  esac
done

detect_family() {
  local id="" id_like=""
  if [[ -f /etc/os-release ]]; then
    # shellcheck disable=SC1091
    source /etc/os-release
    id="${ID:-}"
    id_like="${ID_LIKE:-}"
  fi
  case "$id" in
    debian|ubuntu|linuxmint|pop|elementary|zorin|neon|kali|raspbian) echo debian; return ;;
    fedora|rhel|centos|rocky|almalinux|nobara|bazzite) echo fedora; return ;;
    opensuse*|sles|sle-micro) echo suse; return ;;
    arch|cachyos|endeavouros|manjaro|garuda|artix) echo arch; return ;;
    void) echo void; return ;;
    alpine) echo alpine; return ;;
  esac
  case "$id_like" in
    *debian*|*ubuntu*) echo debian; return ;;
    *fedora*|*rhel*|*centos*) echo fedora; return ;;
    *suse*) echo suse; return ;;
    *arch*) echo arch; return ;;
  esac
  if command -v apt-get >/dev/null 2>&1; then echo debian
  elif command -v dnf >/dev/null 2>&1; then echo fedora
  elif command -v yum >/dev/null 2>&1; then echo fedora
  elif command -v zypper >/dev/null 2>&1; then echo suse
  elif command -v pacman >/dev/null 2>&1; then echo arch
  elif command -v xbps-install >/dev/null 2>&1; then echo void
  elif command -v apk >/dev/null 2>&1; then echo alpine
  else echo unknown
  fi
}

# Build deps per family. Layer-shell packages are optional and listed separately.
debian_deps='sudo apt-get install -y build-essential pkg-config libgtk-3-dev libsqlite3-dev'
debian_layer='sudo apt-get install -y libgtk-layer-shell-dev'
fedora_deps='sudo dnf install -y gcc make pkgconf-pkg-config gtk3-devel sqlite-devel'
fedora_layer='sudo dnf install -y gtk-layer-shell-devel'
suse_deps='sudo zypper install -y gcc make pkg-config gtk3-devel sqlite3-devel'
suse_layer='sudo zypper install -y gtk-layer-shell-devel'
arch_deps='sudo pacman -S --needed --noconfirm base-devel gtk3 sqlite pkgconf'
arch_layer='sudo pacman -S --needed --noconfirm gtk-layer-shell'
void_deps='sudo xbps-install -Sy gcc make pkg-config gtk+3-devel sqlite-devel'
void_layer='sudo xbps-install -Sy gtk-layer-shell-devel'
alpine_deps='sudo apk add build-base pkgconf gtk+3.0-dev sqlite-dev'
alpine_layer='sudo apk add gtk-layer-shell-dev'

deps_cmd_for() {
  case "$1" in
    debian) echo "$debian_deps" ;;
    fedora) echo "$fedora_deps" ;;
    suse) echo "$suse_deps" ;;
    arch) echo "$arch_deps" ;;
    void) echo "$void_deps" ;;
    alpine) echo "$alpine_deps" ;;
    *) echo "" ;;
  esac
}

layer_cmd_for() {
  case "$1" in
    debian) echo "$debian_layer" ;;
    fedora) echo "$fedora_layer" ;;
    suse) echo "$suse_layer" ;;
    arch) echo "$arch_layer" ;;
    void) echo "$void_layer" ;;
    alpine) echo "$alpine_layer" ;;
    *) echo "" ;;
  esac
}

ensure_rust() {
  if command -v rustc >/dev/null 2>&1 && command -v cargo >/dev/null 2>&1; then
    return 0
  fi
  echo "Rust toolchain (rustc + cargo) is required." >&2
  echo "Install via https://rustup.rs :" >&2
  echo "  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh" >&2
  echo "Or use your distro packages (e.g. rust / rustup / cargo)." >&2
  return 1
}

install_deps_for_family() {
  local family="$1"
  local want_layer="$2"
  local base layer
  base="$(deps_cmd_for "$family")"
  layer="$(layer_cmd_for "$family")"
  if [[ -z "$base" ]]; then
    echo "Unknown distribution. Install build dependencies manually:" >&2
    echo "  GTK3 development headers, SQLite development headers, pkg-config, a C toolchain," >&2
    echo "  Rust (rustc + cargo), and optionally gtk-layer-shell development headers." >&2
    echo "Examples:" >&2
    echo "  Debian/Ubuntu: $debian_deps" >&2
    echo "  Fedora:        $fedora_deps" >&2
    echo "  openSUSE:      $suse_deps" >&2
    echo "  Arch:          $arch_deps" >&2
    echo "  Void:          $void_deps" >&2
    echo "  Alpine:        $alpine_deps" >&2
    exit 1
  fi
  echo "Installing base build dependencies ($family)..."
  eval "$base"
  if [[ "$want_layer" == yes && -n "$layer" ]]; then
    echo "Installing gtk-layer-shell development package..."
    eval "$layer" || echo "Warning: gtk-layer-shell package unavailable; building without it." >&2
  fi
  if ! ensure_rust; then
    exit 1
  fi
}

layer_shell_present() {
  pkg-config --exists gtk-layer-shell-0 2>/dev/null
}

resolve_layer_shell() {
  case "$WITH_LAYER_SHELL" in
    yes)
      if ! layer_shell_present; then
        echo "gtk-layer-shell requested but not found (pkg-config gtk-layer-shell-0)." >&2
        echo "Install it or pass --without-layer-shell." >&2
        local layer
        layer="$(layer_cmd_for "$FAMILY")"
        [[ -n "$layer" ]] && echo "Hint: $layer" >&2
        exit 1
      fi
      echo yes
      ;;
    no) echo no ;;
    auto)
      if layer_shell_present; then echo yes; else echo no; fi
      ;;
  esac
}

check_dependencies() {
  local family="$1"
  local want_layer="$2"
  local missing=()

  for cmd in rustc cargo pkg-config; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
      missing+=("$cmd")
    fi
  done

  if ! pkg-config --exists gtk+-3.0 2>/dev/null; then
    missing+=("GTK3 development headers (pkg-config gtk+-3.0)")
  fi
  if ! pkg-config --exists sqlite3 2>/dev/null; then
    missing+=("SQLite development headers (pkg-config sqlite3)")
  fi
  if [[ "$want_layer" == yes ]] && ! layer_shell_present; then
    missing+=("gtk-layer-shell development headers (pkg-config gtk-layer-shell-0)")
  fi

  if [[ ${#missing[@]} -eq 0 ]]; then
    return 0
  fi

  echo "Missing dependencies:" >&2
  for m in "${missing[@]}"; do
    echo "  - $m" >&2
  done
  echo >&2
  local base layer
  base="$(deps_cmd_for "$family")"
  layer="$(layer_cmd_for "$family")"
  if [[ -n "$base" ]]; then
    echo "Install with:" >&2
    echo "  $base" >&2
    [[ "$want_layer" == yes && -n "$layer" ]] && echo "  $layer" >&2
  else
    echo "Install GTK3 + SQLite + pkg-config + a C toolchain + Rust for your distro." >&2
  fi
  echo "Or re-run: ./install.sh --install-deps" >&2
  echo "Without overlay support: ./install.sh --without-layer-shell" >&2
  exit 1
}

newest_binary() {
  local name="$1"
  shift
  local best="" best_mtime=0 candidate mtime
  for candidate in "$@"; do
    if [[ -f "$candidate" ]]; then
      mtime=$(stat -c %Y "$candidate" 2>/dev/null || echo 0)
      if [[ -z "$best" || "$mtime" -gt "$best_mtime" ]]; then
        best="$candidate"
        best_mtime="$mtime"
      fi
    fi
  done
  if [[ -n "$best" ]]; then
    echo "$best"
    return 0
  fi
  return 1
}

find_ui_binary() {
  newest_binary quickfind \
    ${CARGO_TARGET_DIR:+"$CARGO_TARGET_DIR/release/quickfind"} \
    "$SCRIPT_DIR/target/release/quickfind" \
    "$SCRIPT_DIR/crates/ui/target/release/quickfind" \
    /tmp/cursor-sandbox-cache/*/cargo-target/release/quickfind
}

find_daemon_binary() {
  newest_binary quickfindd \
    ${CARGO_TARGET_DIR:+"$CARGO_TARGET_DIR/release/quickfindd"} \
    "$SCRIPT_DIR/target/release/quickfindd" \
    "$SCRIPT_DIR/crates/daemon/target/release/quickfindd" \
    /tmp/cursor-sandbox-cache/*/cargo-target/release/quickfindd
}

install_file_from_template() {
  local src="$1"
  local dest="$2"
  mkdir -p "$(dirname "$dest")"
  sed "s|@HOME@|$HOME|g" "$src" >"$dest"
}

PREBUILT_UI="$SCRIPT_DIR/bin/quickfind-ui"
PREBUILT_DAEMON="$SCRIPT_DIR/bin/quickfindd"

if [[ -x "$PREBUILT_UI" && -x "$PREBUILT_DAEMON" ]]; then
  echo "Using bundled QuickFind binaries."
  UI_SRC="$PREBUILT_UI"
  DAEMON_SRC="$PREBUILT_DAEMON"
else
  FAMILY="$(detect_family)"
  WANT_LAYER="$(resolve_layer_shell)"

  if [[ "$INSTALL_DEPS" == true ]]; then
    install_deps_for_family "$FAMILY" "$WANT_LAYER"
    # Re-resolve after optional layer package install.
    if [[ "$WITH_LAYER_SHELL" == auto ]]; then
      WANT_LAYER="$(resolve_layer_shell)"
    fi
  fi

  check_dependencies "$FAMILY" "$WANT_LAYER"

  echo "Building release binaries (family=$FAMILY, layer-shell=$WANT_LAYER)..."
  UI_FEATURES=(--manifest-path "$SCRIPT_DIR/crates/ui/Cargo.toml" --release)
  if [[ "$WANT_LAYER" == yes ]]; then
    cargo build "${UI_FEATURES[@]}"
  else
    cargo build "${UI_FEATURES[@]}" --no-default-features
  fi
  cargo build --release --manifest-path "$SCRIPT_DIR/crates/daemon/Cargo.toml"

  UI_SRC=""
  DAEMON_SRC=""
  if ! UI_SRC="$(find_ui_binary)"; then
    echo "Error: could not find built quickfind UI binary in target/release/." >&2
    exit 1
  fi
  if ! DAEMON_SRC="$(find_daemon_binary)"; then
    echo "Error: could not find built quickfindd binary in target/release/." >&2
    exit 1
  fi
fi

BIN_DIR="$HOME/.local/bin"
SHARE_QF="$HOME/.local/share/quickfind"
APPS_DIR="$HOME/.local/share/applications"
ICONS_DIR="$HOME/.local/share/icons/hicolor/scalable/apps"
SYSTEMD_USER="$HOME/.config/systemd/user"
AUTOSTART_DIR="$HOME/.config/autostart"

mkdir -p "$BIN_DIR" "$SHARE_QF" "$APPS_DIR" "$ICONS_DIR" "$SYSTEMD_USER" "$AUTOSTART_DIR"

# Replacing a running binary leaves the old process on the previous inode.
if command -v systemctl >/dev/null 2>&1; then
  systemctl --user stop quickfind.service 2>/dev/null || true
fi

install -m 755 "$DAEMON_SRC" "$BIN_DIR/quickfindd"
install -m 755 "$UI_SRC" "$BIN_DIR/quickfind-ui"

cat >"$BIN_DIR/quickfind" <<'WRAPPER'
#!/bin/sh
case "$1" in
  daemon|status|reindex|stop|bench|integrate|unintegrate)
    exec "$HOME/.local/bin/quickfindd" "$@"
    ;;
  toggle)
    exec "$HOME/.local/bin/quickfind-ui"
    ;;
  settings)
    exec "$HOME/.local/bin/quickfind-ui" settings
    ;;
  *)
    exec "$HOME/.local/bin/quickfind-ui" "$@"
    ;;
esac
WRAPPER
chmod 755 "$BIN_DIR/quickfind"

install -m 644 "$SCRIPT_DIR/assets/quickfind.svg" "$ICONS_DIR/quickfind.svg"
install -m 644 "$SCRIPT_DIR/assets/quickfind.svg" "$SHARE_QF/quickfind.svg"

install_file_from_template "$SCRIPT_DIR/assets/quickfind.desktop" "$APPS_DIR/quickfind.desktop"

install_file_from_template "$SCRIPT_DIR/assets/quickfind.service" "$SYSTEMD_USER/quickfind.service"

install_autostart_fallback() {
  install_file_from_template "$SCRIPT_DIR/assets/quickfind-daemon.desktop" "$AUTOSTART_DIR/quickfind.desktop"
  echo "Warning: installed XDG autostart at $AUTOSTART_DIR/quickfind.desktop (systemd user unit unavailable)." >&2
}

SYSTEMD_OK=false
if command -v systemctl >/dev/null 2>&1; then
  if systemctl --user daemon-reload 2>/dev/null; then
    if systemctl --user enable --now quickfind.service 2>/dev/null; then
      SYSTEMD_OK=true
    fi
  fi
fi

if [[ "$SYSTEMD_OK" != true ]]; then
  install_autostart_fallback
  # Also start the daemon once for this session when systemd is missing.
  if [[ -x "$BIN_DIR/quickfindd" ]]; then
    if ! pgrep -u "$(id -u)" -x quickfindd >/dev/null 2>&1; then
      nohup "$BIN_DIR/quickfindd" >/dev/null 2>&1 &
      disown || true
    fi
  fi
fi

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -f -t "$HOME/.local/share/icons/hicolor" >/dev/null 2>&1 || true
fi

echo "Registering desktop shortcut (quickfindd integrate)..."
if ! "$BIN_DIR/quickfindd" integrate; then
  echo "Warning: quickfindd integrate failed; binaries are installed. Configure the shortcut manually or run: quickfind integrate" >&2
fi

cat <<EOF

QuickFind installed.

  Toggle search:  Ctrl+Space (or your saved shortcut)
  Settings:       quickfind settings
  Daemon status:  quickfind status
  Reindex:        quickfind reindex

Desktop environments: GNOME, KDE Plasma, XFCE, Cinnamon, Hyprland, and
generic XDG fallbacks are detected automatically by \`quickfind integrate\`.

Ensure $HOME/.local/bin is on your PATH, then open a new shell or log in again if needed.
EOF
