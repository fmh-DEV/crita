#!/usr/bin/env python3
"""Manual, TILT-CAPABLE reference capture (human-traced strokes in Krita).

Why this exists: the automated bridge/Scripter replays strokes with
`Node.paintLine`, which does NOT carry tilt/rotation/time. This Krita build
(6.0.2.1) does not expose `StrokePoint`/`paintPolylineStroke` at all (checked
against the PyKrita binary + stubs), so a scripted replay CANNOT reproduce
tilt-driven presets (SK2-02/03/06). The only way to get a valid reference for
those is a real tablet/mouse stroke drawn by a human with the actual brush.

Workflow (per case you want a reference for):

1. In Krita, paint the stroke with the preset, on a canvas of
   `manifest.canvas_width x canvas_height` with `background_rgb` (white).
   Draw along the SAME path as `stroke` in the manifest (e.g. bottom-left →
   top-right) with a similar pressure ramp.
2. Run this in the Scriptor / Python console:

       import os
       REPO_ROOT = "/Volumes/PortableSSD/Dev/Crita/code/crita"
       exec(open(os.path.join(REPO_ROOT, "tools/krita_plugin/krita_manual_capture.py")).read())
       save_current_as(REPO_ROOT + "/tests/krita_parity", "sk2_06_tilt_ramp")

It exports the ACTIVE document's merged projection to
`<parity_dir>/ref/<case_id>.png` (and writes krita_meta.json timing '').
"""

import json
import os


def save_current_as(parity_dir, case_id):
    from krita import Krita, InfoObject

    instance = Krita.instance()
    window = instance.activeWindow()
    view = window.activeView() if window else None
    doc = view.document() if view else None
    if doc is None:
        print("No active document. Open the drawing you traced, then re-run.")
        return None
    # Disable the interactive PNG-options dialog (batch mode + explicit options).
    prev_batch = None
    try:
        prev_batch = instance.batchmode()
        instance.setBatchmode(True)
    except Exception:
        prev_batch = None
    try:
        doc.setBatchmode(True)
    except Exception:
        pass
    try:
        doc.waitForDone()
        doc.refreshProjection()
        ref_dir = os.path.join(parity_dir, "ref")
        os.makedirs(ref_dir, exist_ok=True)
        out = os.path.join(ref_dir, case_id + ".png")
        info = InfoObject()
        for _k, _v in {
            "alpha": True, "compression": 6, "interlaced": False, "indexed": False,
            "forceSRGB": False, "saveSRGBProfile": False, "storeAuthor": False,
            "storeMetaData": False, "transparencyFillcolor": [255, 255, 255],
        }.items():
            try:
                info.setProperty(_k, _v)
            except Exception:
                pass
        ok = doc.exportImage(out, info) and os.path.exists(out)
    finally:
        if prev_batch is not None:
            try:
                instance.setBatchmode(prev_batch)
            except Exception:
                pass
    print(("[%s] exported %s -> %s" % (case_id, ok, out)))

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
    with open(meta_path, "w") as f:
        json.dump(meta, f, indent=2)
    return out
