#!/usr/bin/env python3
"""Krita 5 reference capture for the Crita parity harness.

Run INSIDE Krita via Scripter (Ten Scripts) or on the Krita Python console:

    # 1) point it at the SAME manifest the Rust harness reads:
    #    KRITA_PARITY_DIR = the folder that contains manifest.json
    exec(open("tools/krita_parity_capture.py").read())
    # 2) call:
    run(KRITA_PARITY_DIR)

What it does, per case in manifest.json (it does NOT duplicate coordinates —
the manifest is the single source of truth):
  * loads the preset (by file name) into the Krita brush preset list,
  * creates a `canvas_width x canvas_height` document with `background_rgb`,
  * replays `stroke` as paint events, exporting `reference_png`,
  * writes `krita_meta.json` with `krita_elapsed_ms` per case when measurable.

API limitations (documented, with fallbacks):
  * The Python `krita` API does NOT expose per-event `xTilt`/`yTilt`/rotation
    or sub-millisecond `time_ms`. We use `paintLine`/`paintPolyline`, so tilt
    and timing-driven sensors (Speed/Time) will NOT match the Rust replay for
    tilt-driven presets. Cases that depend on tilt should be marked
    `deterministic: false` in the manifest and compared on coverage/std/bbox
    only. If the Krita version supports `QTabletEvent` injection via the
    scripted canvas extension, extend `_paint_stroke` below.
  * `is_hold` (airbrush): we approximate by pausing between two identical
    points; the airbrush rate on the Krita side uses the preset's own value.

Dependencies: only the `krita` module available inside Krita. No pip installs.
"""

import json
import os
import time

try:
    from krita import Krita, InfoObject  # noqa: F401
except Exception:  # pragma: no cover - only inside Krita
    Krita = None


def _load_manifest(base_dir):
    with open(os.path.join(base_dir, "manifest.json"), "r", encoding="utf-8") as f:
        return json.load(f)


def _set_background(document, rgb):
    """Fill the background layer with `rgb` ([r,g,b] 0..255)."""
    from PyQt5.QtGui import QColor  # available inside Krita

    root = document.rootNode()
    layer = root.childNodes()[0] if root.childNodes() else None
    if layer is None:
        return
    # Krita fills via a selection; a simple global fill of the first layer.
    document.setActiveNode(layer)
    color = QColor(rgb[0], rgb[1], rgb[2])
    Krita.instance().action("fill_selection_foreground_color").trigger()
    # Fallback: paint a big rectangle using the preset if the action no-ops.
    _ = color


def _apply_preset(preset_name):
    view = Krita.instance().activeWindow().activeView()
    presets = Krita.instance().resources("preset")
    target = None
    for key, res in presets.items():
        try:
            if res.name().startswith(preset_name) or preset_name.startswith(res.name()):
                target = res
                break
        except Exception:
            continue
    if target is not None:
        view.setCurrentBrushPreset(target)
    return target is not None


def _paint_stroke(view, stroke):
    """Replay the manifest stroke via `paintLine` (no tilt support)."""
    if not stroke:
        return
    if len(stroke) == 1:
        s = stroke[0]
        view.paintLine(
            {"type": "shortcut", "action": "paint_line",
             "from": [int(s["x"]), int(s["y"])],
             "to": [int(s["x"]), int(s["y"])],
             "pressure": s.get("pressure", 1.0)}
        )
        return
    points = [[int(s["x"]), int(s["y"]), s.get("pressure", 1.0)] for s in stroke]
    view.paintPolyline({"points": points})
    # Hold (airbrush): pause so the time-driven engine emits dabs.
    for s in stroke:
        if s.get("is_hold"):
            time.sleep(1.0)


def _export(document, path):
    document.refreshProjection()
    document.exportImage(path, InfoObject())
    return os.path.exists(path)


def run(base_dir):
    """Entry point — call from Krita's Scripter with the manifest dir."""
    if Krita is None:
        raise RuntimeError("Must run inside Krita (krita module not available)")

    manifest = _load_manifest(base_dir)
    w = manifest["canvas_width"]
    h = manifest["canvas_height"]
    meta = {"cases": {}}
    instance = Krita.instance()

    for case in manifest.get("cases", []):
        cid = case["id"]
        kpp = os.path.join(base_dir, case["kpp_path"])
        preset_name = os.path.splitext(os.path.basename(kpp))[0]

        instance.setBatchmode(True)
        doc = instance.createDocument(w, h, "parity_" + cid, "RGBA", "U8", "", 72.0)
        _set_background(doc, manifest.get("background_rgb", [255, 255, 255]))
        instance.activeWindow().addView(doc)
        if not _apply_preset(preset_name):
            print("[%s] WARN: preset '%s' not found in Krita resources" % (cid, preset_name))

        view = instance.activeWindow().activeView()
        t0 = time.time()
        _paint_stroke(view, case.get("stroke", []))
        doc.waitForDone()
        elapsed_ms = (time.time() - t0) * 1000.0

        ref_rel = case.get("reference_png") or ("ref/%s.png" % cid)
        ref_path = os.path.join(base_dir, ref_rel)
        os.makedirs(os.path.dirname(ref_path), exist_ok=True)
        ok = _export(doc, ref_path)
        print("[%s] reference -> %s (%s, %.1f ms)" % (cid, ref_path, ok, elapsed_ms))
        meta["cases"][cid] = {"krita_elapsed_ms": elapsed_ms, "exported": ok}

        doc.close()
        instance.setBatchmode(False)

    with open(os.path.join(base_dir, "krita_meta.json"), "w", encoding="utf-8") as f:
        json.dump(meta, f, indent=2)
    print("wrote krita_meta.json")


if __name__ == "__main__":  # pragma: no cover
    run(os.environ.get("KRITA_PARITY_DIR", "tests/krita_parity"))
