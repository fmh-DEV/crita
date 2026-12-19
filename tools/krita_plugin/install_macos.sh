#!/usr/bin/env bash
# Install the Crita Parity Bridge into Krita's user plugin dir (macOS).
#
#   tools/krita_plugin/install_macos.sh
#
# Symlinks `crita_parity_bridge.desktop` + the package dir into
# ~/Library/Application Support/krita/pykrita/ (so repo edits apply without
# re-copying). The shared pure modules (crita_parity_core.py /
# crita_parity_krita.py) live INSIDE the package dir, so only the package dir
# and its .desktop are linked — no stray top-level .py that Krita would treat as
# separate plugins. Unrelated files are never touched; an existing entry with
# OUR name is replaced (that is the point of re-running).
set -euo pipefail

SRC="$(cd "$(dirname "$0")" && pwd)"
DEST="${KRITA_PYKRITA_DIR:-$HOME/Library/Application Support/krita/pykrita}"

# The package bootstraps sys.path to $SRC (the repo tools/krita_plugin dir, the
# parent of the symlinked package) so the shared modules load without copying.

if [ ! -d "$DEST" ]; then
  echo "Krita plugin dir not found: $DEST" >&2
  echo "Open Krita once so it creates the folder, then re-run." >&2
  exit 1
fi

echo "Installing into: $DEST"
ln -sfn "$SRC/crita_parity_bridge" "$DEST/crita_parity_bridge"
ln -sfn "$SRC/crita_parity_bridge.desktop" "$DEST/crita_parity_bridge.desktop"

echo "Installed:"
ls -l "$DEST/crita_parity_bridge.desktop" "$DEST/crita_parity_bridge" | sed 's/^/  /'
echo
echo "Next (ONE time): Krita -> Settings -> Configure Krita -> Python Plugin Manager"
echo "  enable 'Crita Parity Bridge', then restart Krita once."
echo "Check:  curl -s http://127.0.0.1:8765/health"
