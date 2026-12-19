#!/usr/bin/env python3
"""Krita plugin entry point: registers the `Crita Parity Bridge` extension.

Installed by `tools/krita_plugin/install_macos.sh` into
`~/Library/Application Support/krita/pykrita/` and enabled once via
Settings ▸ Configure Krita ▸ Python Plugin Manager.

The extension adds Tools ▸ Scripts ▸ Crita Parity Bridge. The bridge starts ON
by default (documented) so `curl http://127.0.0.1:8765/health` works right after
Krita boots; toggle the menu entry to stop/start it.
"""

import os
import sys

# Make the shared modules importable when this package is symlinked into
# Krita's pykrita dir. Two layouts are supported:
#  * package at tools/krita_plugin/crita_parity_bridge/ (parent = .../tools)
#    -> the shared modules are one level up in .../tools/krita_plugin/
#  * package dir itself on sys.path as a flat module dir
for _p in (
    os.path.dirname(os.path.abspath(__file__)),
    os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "krita_plugin"),
):
    if _p not in sys.path:
        sys.path.insert(0, _p)

try:
    from krita import Extension, Krita
except Exception:  # pragma: no cover - imported outside Krita for linting
    Extension = object
    Krita = None

try:
    from .bridge import Bridge, make_menu_action
except ImportError:  # pragma: no cover - flat layout (loaded as a module dir)
    from bridge import Bridge, make_menu_action  # type: ignore

# Start enabled (documented in the parity README). Set to False to require a
# manual toggle from Tools ▸ Scripts.
AUTOSTART = True


class CritaParityBridgeExtension(Extension):
    def __init__(self, parent):
        super().__init__(parent)
        self.bridge = Bridge()
        self._started = False

    def start(self):
        app = Krita.instance()
        action = make_menu_action(self.bridge)
        app.addExtension(name="crita_parity_bridge", action=action)
        # The QTimer that drains jobs must live on the main thread; create it
        # now (start() runs on the main thread) and start the HTTP server.
        self.bridge.start_timer()
        if AUTOSTART:
            try:
                self.bridge.start()
                self._started = True
                print("crita_parity_bridge listening on 127.0.0.1:%d" % self.bridge.port)
            except Exception as e:
                print("crita_parity_bridge failed to start:", e)

    def stop(self):
        try:
            self.bridge.stop()
        except Exception:
            pass
        app = Krita.instance()
        for action in app.actions().get("crita_parity_bridge", []):
            try:
                app.removeExtension("crita_parity_bridge")
            except Exception:
                pass
            _ = action


def register(parent):
    """Register the extension with Krita (called from Krita's PyKrita loader)."""
    if Krita is None:
        return None
    ext = CritaParityBridgeExtension(parent)
    Krita.instance().addExtension(ext)
    return ext


# Krita's pykrita loader calls `Krita.instance().addExtension(...)` for plugins
# that expose a module-level `register`; to be version-tolerant we also register
# eagerly when a `krita` parent application is available.
if Krita is not None:  # pragma: no cover - runs inside Krita
    try:
        if not globals().get("_CRITA_REGISTERED"):
            register(Krita.instance())
            _CRITA_REGISTERED = True
    except Exception as e:  # pragma: no cover
        print("crita_parity_bridge: auto-register failed:", e)
