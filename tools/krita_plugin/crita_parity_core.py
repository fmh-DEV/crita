#!/usr/bin/env python3
"""Shared, dependency-free core for the Crita <-> Krita parity toolkit.

Everything here is PURE Python (no `krita`/PyQt imports) so it can be unit
tested outside Krita and reused by BOTH `tools/krita_parity_capture.py` (the
Scripter script) and the `crita_parity_bridge` Krita plugin (HTTP bridge).

Responsibilities:
  * read the real preset name out of a `.kpp` (`<Preset ... name="...">`),
  * normalise names for fuzzy matching (`"c) SK2-02" == "sk2_02"`),
  * validate an `output_png` path (must be `.png` and inside an allowed root),
  * sanity-check a `/render` payload (types/ranges) before touching Krita.
"""

import json
import os
import re
import struct
import zlib

# ---------------------------------------------------------------------------
# Preset names
# ---------------------------------------------------------------------------

_PRESET_NAME_RE = re.compile(r'<Preset[^>]*\bname="([^"]*)"', re.S)


def preset_name_from_xml(xml):
    """`<Preset ... name="...">` → the name, else None (pure)."""
    if not xml:
        return None
    m = _PRESET_NAME_RE.search(xml)
    return m.group(1) if m else None


def read_kpp_preset_xml_raw(path):
    """Read the PNG `preset` chunk (tEXt / zTXt / iTXt) without Qt."""
    try:
        with open(path, "rb") as f:
            data = f.read()
    except Exception:
        return None
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        return None
    pos = 8
    xml = None
    n = len(data)
    while pos + 8 <= n:
        try:
            ln = struct.unpack(">I", data[pos:pos + 4])[0]
        except Exception:
            break
        typ = data[pos + 4:pos + 8]
        body = data[pos + 8:pos + 8 + ln]
        if typ == b"tEXt":
            k, _, v = body.partition(b"\x00")
            if k == b"preset":
                xml = v.decode("latin1", "replace")
        elif typ == b"zTXt":
            k, _, r = body.partition(b"\x00")
            if k == b"preset":
                try:
                    xml = zlib.decompress(r[1:]).decode("latin1", "replace")
                except Exception:
                    pass
        elif typ == b"iTXt":
            parts = body.split(b"\x00", 5)
            if len(parts) > 5 and parts[0] == b"preset":
                comp, txt = parts[1], parts[5]
                try:
                    xml = (zlib.decompress(txt) if comp == b"\x01" else txt).decode(
                        "utf-8", "replace"
                    )
                except Exception:
                    pass
        pos += 12 + ln
        if typ == b"IEND":
            break
    return xml


def read_kpp_preset_name(path, qimage=None):
    """Resolve the real preset name of a `.kpp`.

    Preferred: `qimage(path).text("preset")` (a callable returning a QImage, or
    a QImage class) — Krita keys `resources("preset")` by this name. Falls back
    to the raw PNG-chunk reader when Qt is unavailable.
    """
    if qimage is not None:
        try:
            img = qimage(path)
            name = preset_name_from_xml(img.text("preset"))
            if name:
                return name
        except Exception:
            pass
    return preset_name_from_xml(read_kpp_preset_xml_raw(path))


def norm(name):
    """Normalise for matching: lowercase, alnum only (drops space/`)/_`/dash)."""
    return "".join(ch for ch in (name or "").lower() if ch.isalnum())


def match_preset(resources, wanted):
    """Pick the preset resource matching `wanted` (exact-normalised then prefix).

    `resources` is an iterable of objects exposing `.name()`. Returns
    `(resource_or_None, near_names)` where `near_names` are close candidates used
    for a helpful message when nothing matches.
    """
    want = norm(wanted)
    exact = None
    starts = []
    names = []
    for res in resources:
        try:
            rname = res.name()
        except Exception:
            continue
        names.append(rname)
        rn = norm(rname)
        if rn == want:
            exact = res
            break
        if want and (rn.startswith(want) or want.startswith(rn)):
            starts.append(res)
    if exact is not None:
        return exact, []
    if starts:
        return starts[0], []
    key = want[:6]
    near = sorted(n for n in names if key and key in norm(n))
    return None, near


# ---------------------------------------------------------------------------
# Paths / payload validation
# ---------------------------------------------------------------------------

def _is_within(path, root):
    try:
        path = os.path.realpath(path)
        root = os.path.realpath(root)
        return os.path.commonpath([path, root]) == root
    except Exception:
        return False


def validate_output_png(output_png, allowed_roots):
    """Validate `output_png` (must be `.png`, inside one of `allowed_roots`).

    Returns `(ok, realpath_or_error)`. Creates the parent dir when valid.
    """
    if not output_png or not isinstance(output_png, str):
        return False, "output_png missing"
    ext = os.path.splitext(output_png)[1].lower()
    if ext != ".png":
        return False, "output_png must end with .png (got %r)" % ext
    if not os.path.isabs(output_png):
        return False, "output_png must be an absolute path"
    roots = [r for r in (allowed_roots or []) if r]
    if not roots or not any(_is_within(output_png, r) for r in roots):
        return False, "output_png must be inside one of %r" % (roots,)
    try:
        d = os.path.dirname(output_png)
        if d:
            os.makedirs(d, exist_ok=True)
    except Exception as e:
        return False, "cannot create output dir: %s" % e
    return True, os.path.realpath(output_png)


def _clamp01(v, default):
    try:
        f = float(v)
    except Exception:
        return default
    return min(1.0, max(0.0, f))


def validate_render_payload(payload):
    """Validate/normalise a `/render` payload. Returns `(normalised, error)`.

    Bounds are deliberately generous but finite so a bad request can never make
    Krita allocate a huge document or loop forever.
    """
    if not isinstance(payload, dict):
        return None, "payload must be a JSON object"
    out = {}
    try:
        w = int(payload.get("width", 0))
        h = int(payload.get("height", 0))
    except Exception:
        return None, "width/height must be integers"
    if not (1 <= w <= 8192 and 1 <= h <= 8192):
        return None, "width/height must be 1..8192"
    out["width"], out["height"] = w, h

    bg = payload.get("background_rgb", [255, 255, 255])
    fg = payload.get("fg_rgb", [20, 20, 26])
    for key, val, default in (("background_rgb", bg, [255, 255, 255]), ("fg_rgb", fg, [20, 20, 26])):
        try:
            rgb = [int(c) for c in val]
        except Exception:
            return None, "%s must be [r,g,b]" % key
        if len(rgb) != 3 or not all(0 <= c <= 255 for c in rgb):
            return None, "%s must be 3 ints in 0..255" % key
        out[key] = rgb

    out["preset_name"] = payload.get("preset_name") or None
    out["kpp_path"] = payload.get("kpp_path") or None

    stroke = payload.get("stroke") or []
    if not isinstance(stroke, list) or not stroke:
        return None, "stroke must be a non-empty list"
    if len(stroke) > 20000:
        return None, "stroke too long (>20000 samples)"
    norm_stroke = []
    for i, s in enumerate(stroke):
        if not isinstance(s, dict):
            return None, "stroke[%d] must be an object" % i
        try:
            x = float(s["x"])
            y = float(s["y"])
        except Exception:
            return None, "stroke[%d] needs numeric x,y" % i
        # Preserve tilt/rotation/time so a tilt-capable Krita build can replay
        # them via paintPolylineStroke/StrokePoint (paintLine ignores them).
        def _f(key, default):
            try:
                return float(s.get(key, default))
            except Exception:
                return default

        norm_stroke.append(
            {
                "x": x,
                "y": y,
                "pressure": _clamp01(s.get("pressure", 1.0), 1.0),
                "xtilt": _f("xtilt", 0.0),
                "ytilt": _f("ytilt", 0.0),
                "rotation": _f("rotation", 0.0),
                "time_ms": _f("time_ms", 0.0),
                "is_hold": bool(s.get("is_hold", False)),
            }
        )
    out["stroke"] = norm_stroke
    # Optional initial ink rectangles painted before the stroke (smudge parity).
    regions = payload.get("init_regions") or []
    if not isinstance(regions, list):
        return None, "init_regions must be a list"
    if len(regions) > 64:
        return None, "init_regions too many (>64)"
    norm_regions = []
    for i, reg in enumerate(regions):
        if not isinstance(reg, dict):
            return None, "init_regions[%d] must be an object" % i
        try:
            x = int(reg["x"])
            y = int(reg["y"])
            rw = int(reg["w"])
            rh = int(reg["h"])
            rgb = [int(c) for c in reg["rgb"]]
        except Exception:
            return None, "init_regions[%d] needs int x,y,w,h and rgb" % i
        if x < 0 or y < 0 or rw < 1 or rh < 1:
            return None, "init_regions[%d] needs x,y >= 0 and w,h >= 1" % i
        if len(rgb) != 3 or not all(0 <= c <= 255 for c in rgb):
            return None, "init_regions[%d].rgb must be 3 ints in 0..255" % i
        norm_regions.append({"x": x, "y": y, "w": rw, "h": rh, "rgb": rgb})
    out["init_regions"] = norm_regions
    out["output_png"] = payload.get("output_png")
    return out, None


def stroke_has_tilt(stroke):
    """True if any sample carries non-zero tilt/rotation (worth a tilt path)."""
    for s in stroke or []:
        if abs(s.get("xtilt", 0.0)) > 1e-6 or abs(s.get("ytilt", 0.0)) > 1e-6:
            return True
        if abs(s.get("rotation", 0.0)) > 1e-6:
            return True
    return False


def load_manifest(parity_dir):
    """Load `<parity_dir>/manifest.json`. Returns `(manifest, error)`."""
    try:
        with open(os.path.join(parity_dir, "manifest.json"), "r", encoding="utf-8") as f:
            return json.load(f), None
    except Exception as e:
        return None, str(e)
