#!/usr/bin/env bash
# Build a source + optional binary release tree under dist/
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="${1:-$(grep -m1 '^version' "$ROOT/crates/core/Cargo.toml" | cut -d'"' -f2)}"
NAME="quickfind-${VERSION}"
OUT="$ROOT/dist/${NAME}"
WITH_LAYER="${WITH_LAYER:-auto}"

rm -rf "$OUT"
mkdir -p "$OUT"

echo "Packaging QuickFind ${VERSION} → dist/${NAME}"

# Source snapshot (no target/, no .git)
rsync -a \
  --exclude '.git/' \
  --exclude 'target/' \
  --exclude '**/target/' \
  --exclude 'dist/' \
  --exclude '.cursor/' \
  --exclude '.claude/' \
  "$ROOT/" "$OUT/src/"

# Build release binaries into the package when cargo is available
if command -v cargo >/dev/null 2>&1 && pkg-config --exists gtk+-3.0 sqlite3 2>/dev/null; then
  FEATURES=()
  if [[ "$WITH_LAYER" == "no" ]] || { [[ "$WITH_LAYER" == "auto" ]] && ! pkg-config --exists gtk-layer-shell-0 2>/dev/null; }; then
    FEATURES=(--no-default-features)
    echo "Building UI without layer-shell"
  else
    echo "Building UI with layer-shell"
  fi
  cargo build --release --manifest-path "$ROOT/crates/ui/Cargo.toml" "${FEATURES[@]}"
  cargo build --release --manifest-path "$ROOT/crates/daemon/Cargo.toml"

  mkdir -p "$OUT/bin"
  UI=$(ls -t "$ROOT"/target/release/quickfind \
    "$ROOT"/crates/ui/target/release/quickfind \
    ${CARGO_TARGET_DIR:+"$CARGO_TARGET_DIR/release/quickfind"} \
    /tmp/cursor-sandbox-cache/*/cargo-target/release/quickfind 2>/dev/null | head -1 || true)
  DAEMON=$(ls -t "$ROOT"/target/release/quickfindd \
    "$ROOT"/crates/daemon/target/release/quickfindd \
    ${CARGO_TARGET_DIR:+"$CARGO_TARGET_DIR/release/quickfindd"} \
    /tmp/cursor-sandbox-cache/*/cargo-target/release/quickfindd 2>/dev/null | head -1 || true)
  if [[ -n "${UI:-}" && -n "${DAEMON:-}" ]]; then
    install -m 755 "$UI" "$OUT/bin/quickfind-ui"
    install -m 755 "$DAEMON" "$OUT/bin/quickfindd"
    cat >"$OUT/bin/quickfind" <<'EOF'
#!/bin/sh
DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
case "$1" in
  daemon|status|reindex|stop|bench|integrate|unintegrate)
    exec "$DIR/quickfindd" "$@"
    ;;
  settings)
    exec "$DIR/quickfind-ui" settings
    ;;
  *)
    exec "$DIR/quickfind-ui" "$@"
    ;;
esac
EOF
    chmod 755 "$OUT/bin/quickfind"
  fi
else
  echo "Skipping binary build (cargo or GTK/SQLite headers missing)."
fi

cp "$ROOT/LICENSE" "$ROOT/README.md" "$ROOT/CHANGELOG.md" "$OUT/"
cp "$ROOT/install.sh" "$ROOT/uninstall.sh" "$OUT/"
chmod +x "$OUT/install.sh" "$OUT/uninstall.sh"

mkdir -p "$ROOT/dist"
(
  cd "$ROOT/dist"
  tar -czf "${NAME}.tar.gz" "$NAME"
  sha256sum "${NAME}.tar.gz" >"${NAME}.tar.gz.sha256"
)

echo "Created:"
echo "  dist/${NAME}.tar.gz"
echo "  dist/${NAME}.tar.gz.sha256"
ls -lh "$ROOT/dist/${NAME}.tar.gz"
