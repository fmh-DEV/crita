#!/usr/bin/env bash
# Install the Crita Parity Bridge into Krita's user plugin dir (macOS).
#
#   tools/krita_plugin/install_macos.sh
#
# Copies the plugin as a REAL directory (not a symlink — Krita 6.0.x discovers
# plugin folders that are real dirs reliably; symlinks can be skipped). The
# shared pure modules are copied inside the package so it is self-contained.
# Re-running refreshes the copy. Unrelated plugins are never touched.
set -euo pipefail

SRC="$(cd "$(dirname "$0")" && pwd)"
DEST="${KRITA_PYKRITA_DIR:-$HOME/Library/Application Support/krita/pykrita}"

if [ ! -d "$DEST" ]; then
  echo "Krita plugin dir not found: $DEST" >&2
  echo "Open Krita once so it creates the folder, then re-run." >&2
  exit 1
fi

echo "Installing into: $DEST"
rm -rf "$DEST/crita_parity_bridge"
mkdir -p "$DEST/crita_parity_bridge"
cp "$SRC/crita_parity_bridge/"*.py "$DEST/crita_parity_bridge/"
cp "$SRC/crita_parity_core.py" "$SRC/crita_parity_krita.py" "$DEST/crita_parity_bridge/"
cp "$SRC/crita_parity_bridge.desktop" "$DEST/crita_parity_bridge.desktop"

echo "Installed (real dir):"
ls -la "$DEST/crita_parity_bridge/" | sed 's/^/  /'
echo
echo "Next (ONE time): Krita -> Settings -> Configure Krita -> Python Plugin Manager"
echo "  enable 'Crita Parity Bridge', then restart Krita."
echo "Check:  curl -s http://127.0.0.1:8765/health"
echo "Log:    ~/Library/Application Support/krita/crita_parity_bridge.log"
