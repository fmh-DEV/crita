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

        # Tools ▸ Scripts entries (PyQt6/PyQt5 via Window.createAction):
        #  - Crita Parity Bridge (toggle): start/stop the HTTP bridge
        #  - Crita Parity: Prepare manual capture: pre-configured doc for a
        #    hand-traced TILT stroke (this build has no StrokePoint)
        #  - Crita Parity: Export manual capture: export the drawn doc to ref/
        self._add_action(window, "crita_parity_bridge_toggle",
                         "Crita Parity Bridge (toggle)", self._toggle)
        self._add_action(window, "crita_parity_prepare_manual",
                         "Crita Parity: Prepare manual capture", self._prepare_manual_ui)
        self._add_action(window, "crita_parity_export_manual",
                         "Crita Parity: Export manual capture", self._export_manual_ui)

    def _add_action(self, window, action_id, text, cb):
        try:
            action = window.createAction(action_id, text, "tools/scripts")
            if action is not None:
                action.triggered.connect(cb)
                self._actions.append(action)
        except Exception as e:  # pragma: no cover
            _log("could not create action %s: %r" % (action_id, e))

    # -- assisted manual (tilt) capture, driven by the menu ----------------
    def _parity_dir_guess(self):
        # The manifest dir: env override, else <this repo>/tests/krita_parity
        # (the package is tools/krita_plugin/crita_parity_bridge -> repo root is
        # three levels up).
        env = os.environ.get("KRITA_PARITY_DIR")
        if env and os.path.isdir(env):
            return env
        repo = os.path.dirname(os.path.dirname(os.path.dirname(_HERE)))
        cand = os.path.join(repo, "tests", "krita_parity")
        return cand if os.path.isdir(cand) else None

    def _cases(self):
        parity_dir = self._parity_dir_guess()
        if not parity_dir:
            return None, None, []
        try:
            import json

            with open(os.path.join(parity_dir, "manifest.json"), encoding="utf-8") as f:
                m = json.load(f)
            return parity_dir, m, m.get("cases", [])
        except Exception as e:
            _log("cannot read manifest: %r" % (e,))
            return parity_dir, None, []

    def _ask_case(self, title):
        from PyQt6.QtWidgets import QInputDialog
        parity_dir, manifest, cases = self._cases()
        if not cases:
            self._toast("Crita Parity: no manifest.json found")
            return None, None
        ids = [c["id"] for c in cases]
        item, ok = QInputDialog.getItem(None, title, "Case:", ids, 0, False)
        if not ok or not item:
            return None, None
        for c in cases:
            if c["id"] == item:
                return parity_dir, c
        return None, None

    def _toast(self, msg):
        try:
            from krita import Krita, InfoObject  # noqa: F401
            from PyQt6.QtGui import QIcon

            view = Krita.instance().activeWindow().activeView()
            view.showFloatingMessage(msg, QIcon(), 3000, 0)
        except Exception:
            _log(msg)
        _log(msg)

    def _prepare_manual_ui(self, _checked=False):
        try:
            parity_dir, case = self._ask_case("Prepare manual capture")
            if not case:
                return
            if self.bridge is None:
                Bridge = _import_bridge()
                self.bridge = Bridge()
            r = self.bridge.run_now(
                self.bridge._prepare_manual,
                ({"parity_dir": parity_dir, "case": case},),
            )
            if r.get("ok"):
                self._toast(
                    "Prepared '%s' (%s). Draw the stroke, then Export manual capture."
                    % (case["id"], r.get("preset_resolved"))
                )
            else:
                self._toast("Prepare failed: %s" % r.get("error"))
        except Exception as e:  # pragma: no cover
            _log("prepare_manual_ui FAILED: %r" % (e,))

    def _export_manual_ui(self, _checked=False):
        try:
            if self.bridge is None:
                self._toast("Bridge not initialised")
                return
            # If exactly one prepared case, export it; else ask.
            prepared = list(getattr(self.bridge, "_prepared", {}).keys())
            if not prepared:
                self._toast("No prepared capture. Use 'Prepare manual capture' first.")
                return
            if len(prepared) == 1:
                cid = prepared[0]
            else:
                from PyQt6.QtWidgets import QInputDialog

                cid, ok = QInputDialog.getItem(None, "Export manual capture", "Case:", prepared, 0, False)
                if not ok:
                    return
            r = self.bridge.run_now(self.bridge._export_manual, ({"case_id": cid},))
            self._toast(
                "Exported '%s' -> %s" % (cid, r.get("output_png"))
                if r.get("ok")
                else "Export failed: %s" % r.get("error")
            )
        except Exception as e:  # pragma: no cover
            _log("export_manual_ui FAILED: %r" % (e,))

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
