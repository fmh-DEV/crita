#!/usr/bin/env python3
"""crita_parity_bridge — a local HTTP bridge to drive Krita from the Crita
parity harness, WITHOUT any arbitrary exec/eval.

Thread model (Krita is NOT thread-safe):
  * `ThreadingHTTPServer` runs on daemon threads; a handler NEVER touches
    Krita/Document/Node/View directly.
  * A handler enqueues `(callable, args, result_holder Event)` onto a
    `queue.Queue`; a `QTimer` on the Qt MAIN thread drains it every 50 ms and
    runs the callable there, then sets the Event and stores the result.
  * The HTTP thread blocks on the Event (bounded timeout) and returns JSON.

Security:
  * binds EXCLUSIVELY to 127.0.0.1 (default port 8765, `CRITA_PARITY_PORT`),
  * only fixed, typed routes (`/health`, `/presets`, `/render`, `/run_manifest`),
  * output paths validated to be `.png` inside `parity_dir` (or a temp dir).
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

import json
import os
import queue
import tempfile
import threading

try:
    from PyQt6.QtCore import QTimer
    from PyQt6.QtGui import QImage
except Exception:  # pragma: no cover - selected by the running Krita
    from PyQt5.QtCore import QTimer
    from PyQt5.QtGui import QImage

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

try:
    from krita import Krita
except Exception:  # pragma: no cover - imported outside Krita for linting
    Krita = None

try:
    from . import crita_parity_core as core
    from . import crita_parity_krita as k
except Exception:  # pragma: no cover - flat import when loaded as a module dir
    import crita_parity_core as core
    import crita_parity_krita as k

HOST = "127.0.0.1"
DEFAULT_PORT = 8765


class _Job:
    __slots__ = ("fn", "args", "done", "result", "error")

    def __init__(self, fn, args):
        self.fn = fn
        self.args = args
        self.done = threading.Event()
        self.result = None
        self.error = None


class Bridge:
    """Owns the main-thread job queue + the HTTP server thread."""

    def __init__(self, port=None):
        self.port = int(port or os.environ.get("CRITA_PARITY_PORT", DEFAULT_PORT))
        self._jobs = queue.Queue()
        self._server = None
        self._thread = None
        self._timer = None
        self._running = False
        # Assisted manual capture: case_id -> {"doc", "ref_path", "parity_dir"}
        self._prepared = {}

    # -- main-thread dispatch ------------------------------------------------
    def start_timer(self):
        if self._timer is None:
            self._timer = QTimer()
            self._timer.setInterval(50)
            self._timer.timeout.connect(self._drain)
        self._timer.start()

    def _drain(self):
        # Runs on the Qt MAIN thread.
        while True:
            try:
                job = self._jobs.get_nowait()
            except queue.Empty:
                return
            try:
                job.result = job.fn(*job.args)
            except Exception as e:  # never let a job kill the timer
                job.error = repr(e)
            finally:
                job.done.set()

    def run_now(self, fn, args=()):
        """Run `fn` DIRECTLY — for callers already on the Qt main thread (menu
        actions). `call_on_main` must NOT be used there: it blocks waiting for
        the very QTimer that the call is itself blocking."""
        return fn(*args)

    def call_on_main(self, fn, args=(), timeout=60.0):
        """Block the CALLER (HTTP thread) until the main thread runs `fn`."""
        job = _Job(fn, args)
        self._jobs.put(job)
        if not job.done.wait(timeout):
            raise RuntimeError("main-thread call timed out after %.1fs" % timeout)
        if job.error is not None:
            raise RuntimeError(job.error)
        return job.result

    # -- lifecycle -----------------------------------------------------------
    @property
    def running(self):
        return self._running

    def start(self):
        if self._running:
            return
        handler = _make_handler(self)
        self._server = ThreadingHTTPServer((HOST, self.port), handler)
        self._server.daemon_threads = True
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()
        self.start_timer()
        self._running = True

    def stop(self):
        if self._server is not None:
            try:
                self._server.shutdown()
                self._server.server_close()
            except Exception:
                pass
        self._server = None
        self._thread = None
        self._running = False
        # Leave the timer running so restart works; just stop the socket.

    # -- endpoint implementations (run on main thread) -----------------------
    def _health(self):
        inst = Krita.instance()
        # Warning: `resources("preset")` returns in-memory presets whose `scale`
        # may be dirty if the user moved the GUI Size slider (m_dirtyPresetsEnabled).
        # Reference captures must use a freshly restarted Krita session.
        presets = inst.resources("preset")
        # `has_paint_line`: probe a throwaway doc's layer method availability.
        has_pl = True
        try:
            doc = inst.createDocument(8, 8, "probe", "RGBA", "U8", "", 72.0)
            if doc is not None:
                root = doc.rootNode()
                kids = root.childNodes()
                layer = kids[0] if kids else root
                has_pl = hasattr(layer, "paintLine")
                k._silent_close(doc)
        except Exception:
            pass
        return {
            "ok": True,
            "krita_version": inst.version(),
            "qt_binding": k.qt_binding(),
            "has_paint_line": has_pl,
            "preset_count": len(presets),
            "port": self.port,
        }

    def _capabilities(self):
        """Report which stroke APIs this Krita's LibKis exposes (tilt support)."""
        import krita as _k

        module_attrs = [a for a in dir(_k) if "Stroke" in a or "stroke" in a]
        node_methods = []
        try:
            doc = Krita.instance().createDocument(8, 8, "probe", "RGBA", "U8", "", 72.0)
            if doc is not None:
                root = doc.rootNode()
                kids = root.childNodes()
                layer = kids[0] if kids else root
                node_methods = [m for m in dir(layer) if m.startswith("paint")]
                k._silent_close(doc)
        except Exception:
            pass
        return {
            "ok": True,
            "krita_version": Krita.instance().version(),
            "qt_binding": k.qt_binding(),
            "has_paint_line": "paintLine" in node_methods,
            "has_paint_polyline_stroke": "paintPolylineStroke" in node_methods,
            "has_stroke_point": any("StrokePoint" in a for a in module_attrs),
            "krita_module_stroke_attrs": module_attrs,
            "node_paint_methods": node_methods,
        }

    def _presets(self, q=""):
        inst = Krita.instance()
        names = []
        for res in inst.resources("preset").values():
            try:
                names.append(res.name())
            except Exception:
                continue
        key = core.norm(q)
        if key:
            names = [n for n in names if key in core.norm(n)]
        names.sort()
        return {"ok": True, "count": len(names), "presets": names}

    def _render(self, payload):
        norm, err = core.validate_render_payload(payload)
        if norm is None:
            return {"ok": False, "error": err}
        roots = [payload.get("parity_dir"), tempfile.gettempdir()]
        return k.render(norm, allowed_roots=[r for r in roots if r])

    def _prepare_manual(self, payload):
        """Open a pre-configured document for a human to draw (tilt). Keeps the
        doc open and remembers it by case_id for a later /export_manual."""
        parity_dir = payload.get("parity_dir") if isinstance(payload, dict) else None
        case = payload.get("case") if isinstance(payload, dict) else None
        if not parity_dir or not os.path.isdir(parity_dir):
            return {"ok": False, "error": "parity_dir missing or not a directory"}
        if not isinstance(case, dict) or not case.get("id"):
            return {"ok": False, "error": "case object with an id is required"}
        cid = case["id"]
        manifest, err = core.load_manifest(parity_dir)
        if manifest is None:
            return {"ok": False, "error": "manifest.json: %s" % err}
        out = case.get("reference_png") or ("ref/%s.png" % cid)
        if not os.path.isabs(out):
            out = os.path.join(parity_dir, out)
        norm, perr = core.validate_render_payload(
            {
                "width": manifest.get("canvas_width", 512),
                "height": manifest.get("canvas_height", 512),
                "background_rgb": manifest.get("background_rgb", [255, 255, 255]),
                "fg_rgb": manifest.get("fg_rgb", [20, 20, 26]),
                "preset_name": case.get("krita_preset_name"),
                "kpp_path": os.path.join(parity_dir, case["kpp_path"]) if case.get("kpp_path") else None,
                "stroke": case.get("stroke") or [{"x": 0, "y": 0}],
                "output_png": out,
            }
        )
        if norm is None:
            return {"ok": False, "error": perr}
        r = k.prepare_manual(norm, parity_dir)
        if r.get("ok"):
            self._prepared[cid] = {
                "doc": r["doc"],
                "ref_path": r["ref_path"],
                "parity_dir": parity_dir,
            }
        return {
            "ok": bool(r.get("ok")),
            "case_id": cid,
            "preset_resolved": r.get("preset_resolved"),
            "ref_path": r.get("ref_path"),
            "error": r.get("error"),
            "hint": "Draw the stroke in the opened document, then POST /export_manual",
        }

    def _export_manual(self, payload):
        cid = payload.get("case_id") if isinstance(payload, dict) else None
        if not cid or cid not in self._prepared:
            return {"ok": False, "error": "no prepared document for case_id %r" % (cid,)}
        entry = self._prepared.pop(cid)
        r = k.export_manual(entry["doc"], entry["ref_path"], entry["parity_dir"], cid)
        k._silent_close(entry["doc"])
        r["case_id"] = cid
        return r

    def _run_manifest(self, payload):
        parity_dir = payload.get("parity_dir") if isinstance(payload, dict) else None
        if not parity_dir or not os.path.isdir(parity_dir):
            return {"ok": False, "error": "parity_dir missing or not a directory"}
        return k.run_manifest(os.path.realpath(parity_dir))


def _make_handler(bridge):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *a):  # keep Krita's stdout clean
            pass

        def _send(self, code, obj):
            body = json.dumps(obj).encode("utf-8")
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def _read_json(self):
            try:
                n = int(self.headers.get("Content-Length", "0"))
            except Exception:
                n = 0
            if n <= 0:
                return {}
            raw = self.rfile.read(n)
            return json.loads(raw.decode("utf-8"))

        def _path_only(self):
            return self.path.split("?", 1)[0]

        def _query(self):
            if "?" not in self.path:
                return ""
            from urllib.parse import parse_qs, urlparse

            qs = parse_qs(urlparse(self.path).query)
            return (qs.get("q") or [""])[0]

        def do_GET(self):
            try:
                p = self._path_only()
                if p == "/health":
                    self._send(200, bridge.call_on_main(bridge._health, timeout=20))
                elif p == "/presets":
                    self._send(200, bridge.call_on_main(bridge._presets, (self._query(),), timeout=20))
                elif p == "/capabilities":
                    self._send(200, bridge.call_on_main(bridge._capabilities, timeout=20))
                else:
                    self._send(404, {"ok": False, "error": "unknown route %r" % p})
            except Exception as e:
                self._send(500, {"ok": False, "error": repr(e)})

        def do_POST(self):
            try:
                p = self._path_only()
                data = self._read_json()
                if p == "/render":
                    self._send(200, bridge.call_on_main(bridge._render, (data,), timeout=180))
                elif p == "/run_manifest":
                    self._send(200, bridge.call_on_main(bridge._run_manifest, (data,), timeout=1800))
                elif p == "/prepare_manual":
                    self._send(200, bridge.call_on_main(bridge._prepare_manual, (data,), timeout=60))
                elif p == "/export_manual":
                    self._send(200, bridge.call_on_main(bridge._export_manual, (data,), timeout=60))
                else:
                    self._send(404, {"ok": False, "error": "unknown route %r" % p})
            except Exception as e:
                self._send(500, {"ok": False, "error": repr(e)})

    return Handler
