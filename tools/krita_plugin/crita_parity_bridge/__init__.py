#!/usr/bin/env python3
"""Krita plugin entry point: registers the `Crita Parity Bridge` extension.

Installed by `tools/krita_plugin/install_macos.sh` into
`~/Library/Application Support/krita/pykrita/` and enabled once via
Settings ▸ Configure Krita ▸ Python Plugin Manager.

Lifecycle (see the PyKrita `krita.pyi` stubs): Krita constructs the `Extension`
and calls `createActions(window)` once per window. The HTTP bridge is started
lazily from `createActions` (on the Qt main thread) — starting it in
`__init__` would run before Krita's app/window exist. The bridge binds
127.0.0.1 and starts ON by default; toggle it in Tools ▸ Scripts ▸
Crita Parity Bridge.
"""

import os
import sys

# Make the shared modules importable when this package is symlinked into
# Krita's pykrita dir. Candidates:
#  * the package dir itself (flat module dir on sys.path),
#  * its parent (= tools/), and parent/tools/krita_plugin (the shared modules).
_HERE = os.path.dirname(os.path.abspath(__file__))


def _log(msg):
    """Best-effort log to a file (Krita's stdout is /dev/null on macOS Finder)."""
    try:
        path = os.path.join(
            os.path.expanduser("~/Library/Application Support/krita"),
            "crita_parity_bridge.log",
        )
        with open(path, "a", encoding="utf-8") as f:
            import datetime

            f.write("%s %s\n" % (datetime.datetime.now().isoformat(), msg))
    except Exception:
        pass

for _p in (
    _HERE,
    os.path.dirname(_HERE),
    os.path.join(os.path.dirname(_HERE), "krita_plugin"),
):
    if _p not in sys.path:
        sys.path.insert(0, _p)

try:
    from krita import Extension, Krita
except Exception:  # pragma: no cover - allows py_compile / linting outside Krita
    Extension = object
    Krita = None

def _import_bridge():
    """Lazy import of the HTTP bridge (done in createActions so a PyQt/HTTP
    import error is logged instead of killing the whole plugin module import)."""
    try:
        from .bridge import Bridge as _Bridge
        return _Bridge
    except ImportError:  # pragma: no cover - flat layout
        from bridge import Bridge as _Bridge  # type: ignore
        return _Bridge

# Start enabled (default). Krita calls createActions on the main thread once the
# main window exists; that is where we bring the server up.
AUTOSTART = True

# Keep the instance alive for the process lifetime (Krita only keeps the
# extension; we also hold the bridge so the socket survives GC).
_extensions = []


class CritaParityBridgeExtension(Extension):
    def __init__(self, parent):
        super().__init__(parent)
        self.bridge = None
        self._actions = []
        self._started = False

    def setup(self):
        # Optional pre-window hook; nothing to do.
        pass

    def createActions(self, window):
        # Runs on the Qt MAIN thread with a Window available.
        try:
            if self.bridge is None:
                Bridge = _import_bridge()
                self.bridge = Bridge()
            self.bridge.start_timer()  # QTimer must live on the main thread
            if AUTOSTART and not self._started:
                self.bridge.start()
                self._started = True
                _log("bridge started on 127.0.0.1:%d" % self.bridge.port)
        except Exception as e:  # pragma: no cover
            import traceback

            _log("createActions FAILED: %r\n%s" % (e, traceback.format_exc()))

        # Tools ▸ Scripts ▸ Crita Parity Bridge (toggle). `createAction` adds it
        # to Krita's menus on this window (PyQt6/PyQt5 compatible).
        try:
            action = window.createAction(
                "crita_parity_bridge_toggle",
                "Crita Parity Bridge (toggle)",
                "tools/scripts",
            )
            if action is not None:
                action.triggered.connect(self._toggle)
                self._actions.append(action)
        except Exception as e:  # pragma: no cover
            print("crita_parity_bridge: could not create menu action:", e)

    def _toggle(self, _checked=False):
        try:
            if self.bridge is None:
                return
            if self.bridge.running:
                self.bridge.stop()
                print("crita_parity_bridge stopped")
            else:
                self.bridge.start()
                self._started = True
                _log("bridge started on 127.0.0.1:%d" % self.bridge.port)
        except Exception as e:  # pragma: no cover
            print("crita_parity_bridge toggle failed:", e)


def _register():
    if Krita is None:
        return None
    ext = CritaParityBridgeExtension(Krita.instance())
    _extensions.append(ext)
    Krita.instance().addExtension(ext)
    return ext


# Krita's pykrita loader imports this module and calls `Krita.instance().
# addExtension(...)` for us only when the plugin exposes a `register`; to be
# robust across Krita versions we register eagerly on import (the plugin is
# only imported when enabled by the user, on the main thread).
_log("module import (krita=%r)" % (Krita is not None,))
if Krita is not None:  # pragma: no cover - runs inside Krita
    try:
        _register()
        _log("extension registered")
    except Exception as e:  # pragma: no cover
        import traceback

        _log("registration FAILED: %r\n%s" % (e, traceback.format_exc()))
