#!/usr/bin/env bash
set -euo pipefail

HOME="${HOME:-$(getent passwd "${USER:-$(id -un)}" | cut -d: -f6)}"
PURGE=false

usage() {
  cat <<'EOF'
Usage: ./uninstall.sh [--purge]

  --purge  Also remove index, config, and state under XDG directories.

By default the SQLite index and ~/.config/quickfind are kept.
EOF
}

for arg in "$@"; do
  case "$arg" in
    --purge) PURGE=true ;;
    -h|--help) usage; exit 0 ;;
    *)
      echo "Unknown option: $arg" >&2
      usage >&2
      exit 1
      ;;
  esac
done

removed=()

rm_if_exists() {
  local path="$1"
  if [[ -e "$path" ]]; then
    rm -rf "$path"
    removed+=("$path")
  fi
}

DAEMON_BIN="$HOME/.local/bin/quickfindd"
if [[ -x "$DAEMON_BIN" ]]; then
  echo "Removing desktop integration (quickfindd unintegrate)..."
  if ! "$DAEMON_BIN" unintegrate; then
    echo "Warning: unintegrate reported an error; continuing uninstall." >&2
  fi
fi

if command -v systemctl >/dev/null 2>&1; then
  systemctl --user disable --now quickfind.service 2>/dev/null || true
fi

for f in \
  "$HOME/.local/bin/quickfind" \
  "$HOME/.local/bin/quickfind-ui" \
  "$HOME/.local/bin/quickfindd"
do
  rm_if_exists "$f"
done

rm_if_exists "$HOME/.local/share/applications/quickfind.desktop"
rm_if_exists "$HOME/.local/share/icons/hicolor/scalable/apps/quickfind.svg"
rm_if_exists "$HOME/.local/share/quickfind/quickfind.svg"
rm_if_exists "$HOME/.config/autostart/quickfind.desktop"
rm_if_exists "$HOME/.config/systemd/user/quickfind.service"

if command -v systemctl >/dev/null 2>&1; then
  systemctl --user daemon-reload 2>/dev/null || true
  removed+=("(systemd user unit quickfind.service disabled)")
fi

if [[ "$PURGE" == true ]]; then
  rm_if_exists "$HOME/.local/share/quickfind"
  rm_if_exists "$HOME/.config/quickfind"
  rm_if_exists "$HOME/.local/state/quickfind"
fi

echo "QuickFind uninstall complete."
if [[ ${#removed[@]} -eq 0 ]]; then
  echo "Nothing was found to remove (already uninstalled?)."
else
  echo "Removed:"
  for r in "${removed[@]}"; do
    echo "  - $r"
  done
  if [[ "$PURGE" != true ]]; then
    echo
    echo "Index and config were kept. To remove them: ./uninstall.sh --purge"
  fi
fi