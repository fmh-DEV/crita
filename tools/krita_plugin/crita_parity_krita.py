#!/usr/bin/env python3
"""Krita-facing render helpers shared by the bridge plugin and the Scripter
script. This module DOES touch LibKis (krita/PyQt), so it is only importable
inside Krita; the pure logic (preset names, path/payload validation) lives in
`crita_parity_core.py`.

All functions here MUST be called on the Qt main thread (Krita is not
thread-safe). The bridge enqueues them via QTimer; the Scripter calls them
directly from the main thread.
"""

import json
import os
import time

try:  # Krita 6 (PyQt6) first, Krita 5.3 (PyQt5) fallback.
    from PyQt6.QtCore import QPoint
    from PyQt6.QtGui import QColor, QImage
    from PyQt6.QtWidgets import QApplication
except Exception:  # pragma: no cover - selected by the running Krita
    from PyQt5.QtCore import QPoint
    from PyQt5.QtGui import QColor, QImage
    try:
        from PyQt5.QtWidgets import QApplication
    except Exception:
        QApplication = None

try:
    from krita import Krita, InfoObject, ManagedColor
except Exception:  # pragma: no cover - imported outside Krita for linting
    Krita = InfoObject = ManagedColor = None

try:
    from . import crita_parity_core as core
except Exception:  # pragma: no cover - flat import for the Scripter path
    import crita_parity_core as core


def qt_binding():
    try:
        import PyQt6  # noqa: F401

        return "PyQt6"
    except Exception:
        return "PyQt5"


# ---------------------------------------------------------------------------
# Preset resolution
# ---------------------------------------------------------------------------

def find_preset(instance, preset_name):
    """Exact/normalised match in `resources("preset")`. Returns (res, near)."""
    return core.match_preset(instance.resources("preset").values(), preset_name)


def resolve_preset(instance, preset_name=None, kpp_path=None):
    """Resolve a preset resource. Order:
      1. `preset_name` (exact normalised match),
      2. the `.kpp` internal `<Preset name="...">` (QImage text chunk),
      3. error — NEVER fall back to the UI's current preset.
    Returns `(resource_or_None, resolved_name_or_None, error_or_None)`.
    """
    if preset_name:
        res, near = find_preset(instance, preset_name)
        if res is not None:
            return res, preset_name, None
        if not kpp_path:
            hint = (": similar: " + ", ".join(near[:8])) if near else ""
            return None, preset_name, "preset %r not installed%s" % (preset_name, hint)
    if kpp_path:
        if not os.path.isfile(kpp_path):
            return None, None, "kpp_path not found: %s" % kpp_path
        kname = core.read_kpp_preset_name(kpp_path, qimage=QImage)
        if not kname:
            return None, None, "cannot read <Preset name> from %s" % kpp_path
        res, near = find_preset(instance, kname)
        if res is None:
            hint = (": similar: " + ", ".join(near[:8])) if near else ""
            return None, kname, "preset %r (from .kpp) not installed%s" % (kname, hint)
        return res, kname, None
    return None, None, "neither preset_name nor kpp_path given"


# ---------------------------------------------------------------------------
# Render
# ---------------------------------------------------------------------------

def _fill_layer_bg(layer, w, h, rgb):
    """Opaque fill via setPixelData (BGRA byte order for KoRgbU8ColorSpace)."""
    r, g, b = int(rgb[0]), int(rgb[1]), int(rgb[2])
    layer.setPixelData(bytes([b, g, r, 255]) * (w * h), 0, 0, w, h)


def _apply_init_regions(layer, w, h, regions):
    """Paint opaque initial ink rectangles via setPixelData (clipped to canvas)."""
    for reg in (regions or []):
        rx = max(0, int(reg["x"]))
        ry = max(0, int(reg["y"]))
        rw = min(w, int(reg["x"]) + int(reg["w"])) - rx
        rh = min(h, int(reg["y"]) + int(reg["h"])) - ry
        if rw <= 0 or rh <= 0:
            continue
        r, g, b = int(reg["rgb"][0]), int(reg["rgb"][1]), int(reg["rgb"][2])
        layer.setPixelData(bytes([b, g, r, 255]) * (rw * rh), rx, ry, rw, rh)


def _set_foreground(view, rgb):
    qc = QColor(int(rgb[0]), int(rgb[1]), int(rgb[2]))
    try:
        mc = ManagedColor.fromQColor(qc, view.canvas())
    except Exception:
        try:
            mc = ManagedColor.fromQColor(qc)
        except Exception:
            mc = None
    try:
        view.setForeGroundColor(mc if mc is not None else qc)
    except Exception:
        pass


def _png_export_info():
    """A PNG `InfoObject` with explicit default options so `exportImage` does not
    pop the interactive "PNG options" dialog. `InfoObject` only accepts known
    keys; each set is guarded so an older/newer Krita can't raise."""
    info = InfoObject()
    opts = {
        "alpha": True,
        "compression": 6,
        "interlaced": False,
        "indexed": False,
        "forceSRGB": False,
        "saveSRGBProfile": False,
        "storeAuthor": False,
        "storeMetaData": False,
        "transparencyFillcolor": [255, 255, 255],
    }
    for k, v in opts.items():
        try:
            info.setProperty(k, v)
        except Exception:
            pass
    return info


def _silent_close(doc):
    """Close a temporary document without the "Save changes?" prompt, so the
    bridge never blocks on a modal dialog."""
    try:
        doc.setBatchmode(True)
    except Exception:
        pass
    try:
        doc.setModified(False)
    except Exception:
        pass
    try:
        doc.close()
    except Exception:
        pass


def _stroke_point_class():
    """Return the LibKis `StrokePoint` class if this Krita exposes it, else None.

    Krita 6.0.2.1's PyKrita stubs do NOT ship StrokePoint/paintPolylineStroke;
    newer builds do. Capability-detected instead of assuming.
    """
    try:
        import krita as _k

        return getattr(_k, "StrokePoint", None)
    except Exception:
        return None


def _paint_stroke(layer, stroke):
    """Replay on the Node. Prefers tilt-capable `paintPolylineStroke` when the
    build exposes `StrokePoint` AND the stroke carries tilt; otherwise falls
    back to `paintLine(QPoint, QPoint, p0, p1)` (which ignores tilt/rotation).

    Returns a string describing the path used: "polyline_stroke" or "paint_line".
    """
    has_line = hasattr(layer, "paintLine")
    sp_cls = _stroke_point_class()
    has_poly = hasattr(layer, "paintPolylineStroke")

    if sp_cls is not None and has_poly and core.stroke_has_tilt(stroke):
        pts = []
        for s in stroke:
            sp = sp_cls()
            sp.setX(float(s["x"]))
            sp.setY(float(s["y"]))
            sp.setPressure(float(s.get("pressure", 1.0)))
            sp.setXTilt(float(s.get("xtilt", 0.0)))
            sp.setYTilt(float(s.get("ytilt", 0.0)))
            sp.setRotation(float(s.get("rotation", 0.0)))
            if hasattr(sp, "setTime"):
                sp.setTime(float(s.get("time_ms", 0.0)))
            pts.append(sp)
        layer.paintPolylineStroke(pts)
        return "polyline_stroke"

    if not has_line:
        raise RuntimeError("this Krita's Node has no paintLine (needs 4.4+)")

    def line(x0, y0, x1, y1, p0, p1):
        layer.paintLine(
            QPoint(int(round(x0)), int(round(y0))),
            QPoint(int(round(x1)), int(round(y1))),
            float(p0),
            float(p1),
        )

    if len(stroke) == 1:
        s = stroke[0]
        p = float(s.get("pressure", 1.0))
        line(s["x"], s["y"], s["x"], s["y"], p, p)
        return "paint_line"
    for i in range(len(stroke) - 1):
        s0, s1 = stroke[i], stroke[i + 1]
        line(
            s0["x"], s0["y"], s1["x"], s1["y"],
            s0.get("pressure", 1.0), s1.get("pressure", 1.0),
        )
    return "paint_line"


def render(payload, allowed_roots=None):
    """Render one case (already validated by `core.validate_render_payload`).

    MAIN THREAD ONLY. Returns a dict `{ok, preset_resolved, elapsed_ms,
    output_png, error?}` — never raises.
    """
    instance = Krita.instance()
    ok, out_path = core.validate_output_png(payload.get("output_png"), allowed_roots)
    if not ok:
        return {"ok": False, "error": out_path}

    res, resolved_name, err = resolve_preset(
        instance, payload.get("preset_name"), payload.get("kpp_path")
    )
    if res is None:
        return {"ok": False, "preset_resolved": None, "error": err}

    w, h = int(payload["width"]), int(payload["height"])
    bg, fg = payload["background_rgb"], payload["fg_rgb"]
    doc = None
    prev_batch = None
    try:
        try:
            prev_batch = instance.batchmode()
            instance.setBatchmode(True)
        except Exception:
            prev_batch = None
        doc = instance.createDocument(w, h, "parity_render", "RGBA", "U8", "", 72.0)
        if doc is None:
            return {"ok": False, "preset_resolved": resolved_name, "error": "createDocument failed"}
        try:
            doc.setBatchmode(True)
        except Exception:
            pass
        window = instance.activeWindow()
        if window is None:
            return {
                "ok": False,
                "preset_resolved": resolved_name,
                "error": "no active Krita window (run with the GUI open)",
            }
        window.addView(doc)
        view = window.activeView()
        if QApplication is not None:
            QApplication.processEvents()

        root = doc.rootNode()
        kids = root.childNodes()
        if kids:
            layer = kids[0]
        else:
            layer = doc.createNode("paint", "paintlayer")
            root.addChildNode(layer, None)
        _fill_layer_bg(layer, w, h, bg)
        _apply_init_regions(layer, w, h, payload.get("init_regions"))
        try:
            doc.setBackgroundColor(QColor(bg[0], bg[1], bg[2]))
        except Exception:
            pass
        _set_foreground(view, fg)
        view.setCurrentBrushPreset(res)
        if QApplication is not None:
            QApplication.processEvents()
        try:
            brush_size = float(view.brushSize())
        except Exception:
            brush_size = None

        t0 = time.time()
        stroke_path = _paint_stroke(layer, payload["stroke"])
        doc.waitForDone()
        elapsed_ms = (time.time() - t0) * 1000.0
        doc.refreshProjection()
        exported = bool(doc.exportImage(out_path, _png_export_info())) and os.path.exists(out_path)
        if not exported:
            return {
                "ok": False,
                "preset_resolved": resolved_name,
                "elapsed_ms": elapsed_ms,
                "brush_size": brush_size,
                "error": "exportImage failed: %s" % out_path,
            }
        return {
            "ok": True,
            "preset_resolved": resolved_name,
            "stroke_path": stroke_path,
            "elapsed_ms": elapsed_ms,
            "brush_size": brush_size,
            "output_png": out_path,
        }
    except Exception as e:
        return {"ok": False, "preset_resolved": resolved_name, "error": repr(e)}
    finally:
        if doc is not None:
            _silent_close(doc)
        if prev_batch is not None:
            try:
                instance.setBatchmode(prev_batch)
            except Exception:
                pass


def prepare_manual(payload, parity_dir):
    """Create a pre-configured document for a HUMAN to draw a tilt stroke.

    Unlike `render()`, the document is left OPEN and returned so the user can
    paint with the real tablet (tilt included), then call `export_manual`.
    Returns `{ok, doc?, ref_path?, preset_resolved?, error?}`.
    """
    instance = Krita.instance()
    ok, out_path = core.validate_output_png(payload.get("output_png"), [parity_dir])
    if not ok:
        return {"ok": False, "error": out_path}
    res, resolved_name, err = resolve_preset(
        instance, payload.get("preset_name"), payload.get("kpp_path")
    )
    if res is None:
        return {"ok": False, "preset_resolved": None, "error": err}
    w, h = int(payload["width"]), int(payload["height"])
    bg, fg = payload["background_rgb"], payload["fg_rgb"]
    try:
        doc = instance.createDocument(w, h, "manual", "RGBA", "U8", "", 72.0)
        if doc is None:
            return {"ok": False, "error": "createDocument failed"}
        window = instance.activeWindow()
        if window is None:
            return {"ok": False, "error": "no active window"}
        window.addView(doc)
        view = window.activeView()
        root = doc.rootNode()
        kids = root.childNodes()
        layer = kids[0] if kids else doc.createNode("paint", "paintlayer")
        if not kids:
            root.addChildNode(layer, None)
        _fill_layer_bg(layer, w, h, bg)
        _apply_init_regions(layer, w, h, payload.get("init_regions"))
        try:
            doc.setBackgroundColor(QColor(bg[0], bg[1], bg[2]))
        except Exception:
            pass
        _set_foreground(view, fg)
        view.setCurrentBrushPreset(res)
        return {"ok": True, "doc": doc, "ref_path": out_path, "preset_resolved": resolved_name}
    except Exception as e:
        return {"ok": False, "preset_resolved": resolved_name, "error": repr(e)}


def export_manual(doc, ref_path, parity_dir, case_id):
    """Export the (hand-drawn) document to `ref_path` and record krita_meta."""
    instance = Krita.instance()
    prev_batch = None
    try:
        try:
            prev_batch = instance.batchmode()
            instance.setBatchmode(True)
        except Exception:
            prev_batch = None
        try:
            doc.setBatchmode(True)
        except Exception:
            pass
        doc.waitForDone()
        doc.refreshProjection()
        ok = bool(doc.exportImage(ref_path, _png_export_info())) and os.path.exists(ref_path)
    except Exception as e:
        return {"ok": False, "error": repr(e)}
    finally:
        if prev_batch is not None:
            try:
                instance.setBatchmode(prev_batch)
            except Exception:
                pass
    try:
        meta_path = os.path.join(parity_dir, "krita_meta.json")
        meta = {}
        if os.path.exists(meta_path):
            try:
                meta = json.load(open(meta_path))
            except Exception:
                meta = {}
        meta.setdefault("cases", {})[case_id] = {
            "exported": bool(ok),
            "krita_elapsed_ms": None,
            "preset": None,
            "reason": "manual tilt-capable capture",
        }
        with open(meta_path, "w", encoding="utf-8") as f:
            json.dump(meta, f, indent=2)
    except Exception:
        pass
    return {"ok": bool(ok), "output_png": ref_path}


def run_manifest(parity_dir):
    """Render every case of `<parity_dir>/manifest.json` into ref/*.png and
    write krita_meta.json. MAIN THREAD ONLY. Returns a summary dict."""
    manifest, err = core.load_manifest(parity_dir)
    if manifest is None:
        return {"ok": False, "error": "manifest.json: %s" % err}
    w = int(manifest.get("canvas_width", 512))
    h = int(manifest.get("canvas_height", 512))
    bg = manifest.get("background_rgb", [255, 255, 255])
    fg = manifest.get("fg_rgb", [20, 20, 26])
    out_root = os.path.join(parity_dir, "ref")
    results = {}
    meta = {"krita_version": Krita.instance().version(), "cases": {}}
    for case in manifest.get("cases", []):
        cid = case["id"]
        payload = {
            "width": w,
            "height": h,
            "background_rgb": bg,
            "fg_rgb": fg,
            "preset_name": case.get("krita_preset_name"),
            "kpp_path": os.path.join(parity_dir, case["kpp_path"]) if case.get("kpp_path") else None,
            "stroke": case.get("stroke", []),
            "init_regions": case.get("init_regions", []),
            "output_png": case.get("reference_png") or ("ref/%s.png" % cid),
        }
        # Resolve output_png relative to parity_dir, then validate it is inside.
        if not os.path.isabs(payload["output_png"]):
            payload["output_png"] = os.path.join(parity_dir, payload["output_png"])
        norm, perr = core.validate_render_payload(payload)
        if norm is None:
            results[cid] = {"ok": False, "error": perr}
            meta["cases"][cid] = {"exported": False, "reason": perr}
            continue
        r = render(norm, allowed_roots=[parity_dir])
        results[cid] = r
        meta["cases"][cid] = {
            "exported": bool(r.get("ok")),
            "krita_elapsed_ms": r.get("elapsed_ms"),
            "preset": r.get("preset_resolved"),
            "reason": r.get("error"),
        }
    try:
        with open(os.path.join(parity_dir, "krita_meta.json"), "w", encoding="utf-8") as f:
            json.dump(meta, f, indent=2)
    except Exception as e:
        results["_meta_write_error"] = str(e)
    _ = out_root
    return {"ok": True, "cases": results}
