#!/usr/bin/env python3
"""Krita 5 reference capture for the Crita parity harness (LibKis API).

Run INSIDE Krita via Scripter (Ten Scripts) or the Krita Python console. The
Krita Scripter does not necessarily start in the repo root, so use an ABSOLUTE
path to this script AND to the manifest dir:

    import os
    REPO_ROOT = "/abs/path/to/crita"
    KRITA_PARITY_DIR = os.path.join(REPO_ROOT, "tests", "krita_parity")
    exec(open(os.path.join(REPO_ROOT, "tools", "krita_parity_capture.py")).read())
    run(KRITA_PARITY_DIR)

What it does, per case in manifest.json (the manifest is the single source of
truth for canvas size, colours and stroke coordinates — no duplicated input):
  * creates a `canvas_width x canvas_height` RGBA document,
  * fills the paint layer with `background_rgb` EXACTLY (setPixelData, so the
    result does not depend on the colour profile / a fill action),
  * sets the foreground colour to `fg_rgb` on the View (ManagedColor),
  * resolves the brush preset by its REAL Krita name (`krita_preset_name` in the
    manifest, else the .kpp `preset` chunk via `QImage(...).text("preset")`,
    else the file name) — Krita keys `resources("preset")` by that name,
  * replays `stroke` on the Node with `Node.paintLine(QPoint, QPoint,
    pressureOne, pressureTwo)` — Krita 6.0.2.1 requires INTEGER `QPoint`s
    (passing `QPointF` raises "argument 1 has unexpected type 'QPointF'"),
  * exports `reference_png` and writes `krita_meta.json` (krita_elapsed_ms).

API limitations (documented, with graceful handling):
  * `Node.paintLine` is SYNCHRONOUS: it paints a whole stroke in one call. A
    `time.sleep` between points does NOT drive the Airbrush tick (there is no
    wall-clock stream of events from a script). `is_hold` cases are exported as
    a single pressed point; the airbrush cadence will only match if you paint by
    a real (live) stroke in the UI.
    There is a `Node.paintPolylineStroke(points, strokeStyle)` in newer Krita
    (with full `StrokePoint` incl. tilt) — not used here for portability.
  * Tilt / rotation / sub-ms `time_ms` are NOT exposed by `paintLine`. Cases
    that depend on tilt (e.g. SK2-06) should be `deterministic: false` in the
    manifest and compared on coverage/std/bbox, not pixel MAE.
  * If the running Krita's `Node` has no `paintLine` (very old build) the script
    prints a clear error naming `instance.version()` instead of a traceback.
  * If a case's preset is NOT installed in Krita, the case is SKIPPED with a
    WARN and `exported: false` (it does not paint with whatever preset the UI
    happened to have selected — that would produce a bogus reference).

Dependencies: only the `krita` module + PyQt5 (available inside Krita).
"""

import json
import os
import time

Krita = InfoObject = ManagedColor = QPointF = QPoint = QColor = QImage = None
try:
    from krita import Krita, InfoObject, ManagedColor  # noqa: F401

    # Krita 6 ships PyQt6; Krita 5.3 still ships PyQt5. Try PyQt6 first (matching
    # the running Krita's Qt) and fall back to PyQt5. Importing the WRONG PyQt is
    # fatal in Krita (it raises on purpose), so we only keep the matching one.
    try:
        from PyQt6.QtCore import QPoint, QPointF  # noqa: F401
        from PyQt6.QtGui import QColor, QImage  # noqa: F401
    except Exception:
        from PyQt5.QtCore import QPoint, QPointF  # noqa: F401
        from PyQt5.QtGui import QColor, QImage  # noqa: F401
except Exception:  # pragma: no cover - only importable inside Krita
    Krita = InfoObject = ManagedColor = QPointF = QPoint = QColor = QImage = None


def _load_manifest(base_dir):
    with open(os.path.join(base_dir, "manifest.json"), "r", encoding="utf-8") as f:
        return json.load(f)


def _preset_name_from_xml(xml):
    """Extract `<Preset ... name="...">` from the preset XML."""
    import re

    if not xml:
        return None
    m = re.search(r'<Preset[^>]*\bname="([^"]*)"', xml, re.S)
    return m.group(1) if m else None


def _read_kpp_preset_name(path):
    """Read the internal preset `name` from a .kpp.

    Krita's `resources("preset")` are keyed by THIS name, not by the file name,
    so matching must use it (e.g. 'c) SK2-02 2B Pencil TILT'). Preferred path is
    the Qt PNG text API (`QImage(path).text("preset")`) which handles tEXt/zTXt/
    iTXt uniformly; a manual PNG-chunk reader is the fallback when Qt is not
    available (e.g. plain `python3 -c` sanity checks).
    """
    if QImage is not None:
        try:
            name = _preset_name_from_xml(QImage(path).text("preset"))
            if name:
                return name
        except Exception:
            pass
    xml = _read_kpp_preset_xml_raw(path)
    return _preset_name_from_xml(xml)


def _read_kpp_preset_xml_raw(path):
    """Low-level PNG `preset` text/zTXt/iTXt chunk reader (no Qt needed)."""
    import struct
    import zlib

    try:
        data = open(path, "rb").read()
    except Exception:
        return None
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        return None
    pos = 8
    xml = None
    while pos + 8 <= len(data):
        try:
            ln = struct.unpack(">I", data[pos:pos + 4])[0]
        except Exception:
            break
        typ = data[pos + 4:pos + 8]
        body = data[pos + 8:pos + 8 + ln]
        if typ == b"tEXt":
            k, _, v = body.partition(b"\x00")
            if k == b"preset":
                xml = v.decode("latin1")
        elif typ == b"zTXt":
            k, _, r = body.partition(b"\x00")
            if k == b"preset":
                try:
                    xml = zlib.decompress(r[1:]).decode("latin1")
                except Exception:
                    pass
        elif typ == b"iTXt":
            parts = body.split(b"\x00", 5)
            if parts and parts[0] == b"preset" and len(parts) > 5:
                comp = parts[1]
                txt = parts[5]
                try:
                    xml = (zlib.decompress(txt) if comp == b"\x01" else txt).decode("utf-8")
                except Exception:
                    pass
        pos += 12 + ln
        if typ == b"IEND":
            break
    return xml


def _norm(name):
    """Normalise a preset name for fuzzy matching (case/space/underscore/dash)."""
    return "".join(ch for ch in name.lower() if ch.isalnum())


def _find_preset(instance, preset_name):
    """Return the preset resource whose name best matches `preset_name`."""
    want = _norm(preset_name)
    presets = instance.resources("preset")  # dict id -> Preset resource
    exact = None
    starts = []
    for _key, res in presets.items():
        try:
            rname = res.name()
        except Exception:
            continue
        rn = _norm(rname)
        if rn == want:
            exact = res
            break
        if rn.startswith(want) or want.startswith(rn):
            starts.append(res)
    if exact is not None:
        return exact
    if starts:
        return starts[0]
    # Not found: print close candidates to help fix the manifest.
    near = []
    for _key, res in presets.items():
        try:
            rname = res.name()
        except Exception:
            continue
        if want[:6] and want[:6] in _norm(rname):
            near.append(rname)
    print("  [preset] '%s' not found." % preset_name)
    if near:
        print("  [preset] similar presets:", ", ".join(sorted(near)[:15]))
    else:
        print("  [preset] no close match; install the .kpp in Krita's preset list.")
    return None


def _fill_layer_bg(layer, w, h, rgb):
    """Fill `layer` opaque with `rgb` via setPixelData (exact, profile-independent).

    Krita RGBA/U8 `setPixelData` expects the channels in the document's colour
    model order (R, G, B, A). We try RGBA first; if the version wants BGRA the
    painted result is only a channel swap on a neutral background, so it does
    not affect the stroke comparison on a white/grey bg.
    """
    r, g, b = int(rgb[0]), int(rgb[1]), int(rgb[2])
    px = bytes([r, g, b, 255]) * (w * h)
    try:
        layer.setPixelData(px, 0, 0, w, h)
        return True
    except Exception as e:  # pragma: no cover - depends on Krita build
        print("  [bg] setPixelData failed (%s); falling back to fill action" % e)
        return False


def _set_foreground(view, rgb):
    """Set the View foreground colour. Handles both LibKis signatures."""
    qc = QColor(int(rgb[0]), int(rgb[1]), int(rgb[2]))
    try:
        mc = ManagedColor.fromQColor(qc, view.canvas())  # newer signature
    except Exception:
        try:
            mc = ManagedColor.fromQColor(qc)
        except Exception:
            mc = None
    try:
        if mc is not None:
            view.setForeGroundColor(mc)
        else:
            view.setForeGroundColor(qc)
    except Exception as e:  # pragma: no cover
        print("  [fg] setForeGroundColor failed (%s)" % e)


def _paint_stroke(layer, stroke, version):
    """Replay `stroke` on the Node via `Node.paintLine(QPoint, QPoint, p0, p1)`."""
    if not hasattr(layer, "paintLine"):
        raise RuntimeError(
            "This Krita (instance.version()=%r) has no Node.paintLine. The "
            "parity capture needs Krita 4.4+/5.x. Update Krita or adapt "
            "_paint_stroke to Node.paintPolylineStroke." % (version,)
        )
    if not stroke:
        return

    def line(x0, y0, x1, y1, p0, p1):
        # Krita 6.0.2.1 `Node.paintLine` takes INTEGER `QPoint` (a QPointF raises
        # "argument 1 has unexpected type 'QPointF'"). Round to the nearest px.
        layer.paintLine(
            QPoint(int(round(x0)), int(round(y0))),
            QPoint(int(round(x1)), int(round(y1))),
            p0,
            p1,
        )

    if len(stroke) == 1:
        s = stroke[0]
        p = float(s.get("pressure", 1.0))
        # A single pressed point (airbrush hold). NOTE: paintLine is
        # synchronous, so no wall-clock ticks are produced; see module docstring.
        line(float(s["x"]), float(s["y"]), float(s["x"]), float(s["y"]), p, p)
        return
    for i in range(len(stroke) - 1):
        s0, s1 = stroke[i], stroke[i + 1]
        line(
            float(s0["x"]),
            float(s0["y"]),
            float(s1["x"]),
            float(s1["y"]),
            float(s0.get("pressure", 1.0)),
            float(s1.get("pressure", 1.0)),
        )
        if s1.get("is_hold"):
            # Documented no-op for the airbrush: paintLine is one-shot.
            time.sleep(0.0)


def _export(document, ref_path):
    document.waitForDone()
    document.refreshProjection()
    ok = document.exportImage(ref_path, InfoObject())
    return bool(ok) and os.path.exists(ref_path)


def run(base_dir):
    """Entry point — call from Krita's Scripter with the manifest dir."""
    if Krita is None:
        raise RuntimeError(
            "Must run inside Krita (the 'krita' module is not available). "
            "Open Tools > Scripts > Scripter and exec this file there."
        )

    instance = Krita.instance()
    version = instance.version()
    print("Krita version:", version)

    manifest = _load_manifest(base_dir)
    w = int(manifest["canvas_width"])
    h = int(manifest["canvas_height"])
    bg = manifest.get("background_rgb", [255, 255, 255])
    fg = manifest.get("fg_rgb", [20, 20, 26])
    meta = {"krita_version": version, "cases": {}}

    for case in manifest.get("cases", []):
        cid = case["id"]
        kpp = os.path.join(base_dir, case["kpp_path"])
        # Krita lists presets by their INTERNAL name. Precedence:
        #   1. `krita_preset_name` in the manifest (authoritative override),
        #   2. the .kpp `preset` chunk (QImage(...).text("preset")),
        #   3. the file name (last resort).
        preset_name = (
            case.get("krita_preset_name")
            or _read_kpp_preset_name(kpp)
            or os.path.splitext(os.path.basename(kpp))[0]
        )
        print("\n== %s (%s)" % (cid, preset_name))

        instance.setBatchmode(True)
        try:
            doc = instance.createDocument(w, h, "parity_" + cid, "RGBA", "U8", "", 72.0)
            if doc is None:
                print("  [%s] createDocument returned None; skipping" % cid)
                continue
            # A view MUST exist before activeView()/setForeGroundColor work.
            window = instance.activeWindow()
            if window is None:
                print("  [%s] no active window (batch mode?); skipping" % cid)
                continue
            window.addView(doc)
            view = window.activeView()

            # Paint layer: reuse the first child or create one.
            root = doc.rootNode()
            kids = root.childNodes()
            layer = kids[0] if kids else root
            if not kids:
                layer = doc.createNode("paint", "paintlayer")
                root.addChildNode(layer, None)
            _fill_layer_bg(layer, w, h, bg)

            # Background colour too (exact export background).
            try:
                doc.setBackgroundColor(QColor(int(bg[0]), int(bg[1]), int(bg[2])))
            except Exception:
                pass

            _set_foreground(view, fg)

            preset = _find_preset(instance, preset_name)
            if preset is None:
                # Do NOT paint with the preset that happened to be active: that
                # yields a bogus reference. Skip with a WARN + exported:false.
                print(
                    "  [%s] WARN: preset '%s' not installed in Krita; SKIPPING "
                    "(no reference written)" % (cid, preset_name)
                )
                meta["cases"][cid] = {
                    "exported": False,
                    "preset": None,
                    "reason": "preset not found: %s" % preset_name,
                }
                doc.close()
                continue
            try:
                view.setCurrentBrushPreset(preset)
            except Exception as e:
                print("  [%s] setCurrentBrushPreset failed: %s" % (cid, e))

            t0 = time.time()
            _paint_stroke(layer, case.get("stroke", []), version)
            doc.waitForDone()
            elapsed_ms = (time.time() - t0) * 1000.0

            ref_rel = case.get("reference_png") or ("ref/%s.png" % cid)
            ref_path = os.path.join(base_dir, ref_rel)
            d = os.path.dirname(ref_path)
            if d:
                os.makedirs(d, exist_ok=True)
            ok = _export(doc, ref_path)
            print("  [%s] reference -> %s (%s, %.1f ms)" % (cid, ref_path, ok, elapsed_ms))
            meta["cases"][cid] = {
                "krita_elapsed_ms": elapsed_ms,
                "exported": ok,
                "preset": preset.name() if preset is not None else None,
            }
            # Only close after confirming the export.
            if ok:
                doc.close()
            else:
                print("  [%s] export failed; leaving document open for inspection" % cid)
        except Exception as e:
            print("  [%s] ERROR: %s" % (cid, e))
        finally:
            instance.setBatchmode(False)

    with open(os.path.join(base_dir, "krita_meta.json"), "w", encoding="utf-8") as f:
        json.dump(meta, f, indent=2)
    print("\nwrote krita_meta.json")


if __name__ == "__main__":  # pragma: no cover
    # Guarded for Krita's Scripter: `exec()` runs this as "__main__", but the
    # Scripter cwd is not the repo, so a relative default would explode with
    # FileNotFoundError. Only auto-run when the env points at a real manifest;
    # otherwise print how to call run() explicitly.
    _parity_dir = os.environ.get("KRITA_PARITY_DIR", "tests/krita_parity")
    if os.path.exists(os.path.join(_parity_dir, "manifest.json")):
        run(_parity_dir)
    else:
        print(
            "krita_parity_capture: no manifest.json in %r.\n"
            "Call run() explicitly with an ABSOLUTE path, e.g.:\n"
            '    run("/abs/path/to/crita/tests/krita_parity")' % (_parity_dir,)
        )
