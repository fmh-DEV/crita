#!/usr/bin/env python3
"""Krita reference capture for the Crita parity harness (Scripter entry point).

This is a thin wrapper: the real logic lives in `tools/krita_plugin/
crita_parity_core.py` (pure) and `crita_parity_krita.py` (LibKis), shared with
the `crita_parity_bridge` plugin so nothing is duplicated.

Run INSIDE Krita via Scripter (Ten Scripts) or the Krita Python console. The
Scripter does not start in the repo root, so use ABSOLUTE paths:

    import os
    REPO_ROOT = "/abs/path/to/crita"
    KRITA_PARITY_DIR = os.path.join(REPO_ROOT, "tests", "krita_parity")
    exec(open(os.path.join(REPO_ROOT, "tools", "krita_parity_capture.py")).read())
    run(KRITA_PARITY_DIR)

(Or, once the bridge plugin is installed/enabled, prefer
 `curl -X POST http://127.0.0.1:8765/run_manifest -d '{"parity_dir":...}'`.)

Krita 6.0.2.1 + 5.3 compatible (PyQt6 first, PyQt5 fallback). Preset resolution
uses the REAL Krita name (manifest `krita_preset_name` → .kpp
`QImage(...).text("preset")` → file name); a case whose preset is not installed
is SKIPPED with `exported: false` (never painted with the UI's random preset).
`Node.paintLine` uses INTEGER `QPoint` (QPointF raises on 6.0.2.1).
"""

import os
import sys

_HERE = os.path.dirname(os.path.abspath(__file__))
_PLUGIN_DIR = os.path.join(_HERE, "krita_plugin")
for _p in (_PLUGIN_DIR, _HERE):
    if _p not in sys.path:
        sys.path.insert(0, _p)

try:
    import crita_parity_core as core  # noqa: E402
    import crita_parity_krita as krita_render  # noqa: E402
except Exception as e:  # pragma: no cover
    raise RuntimeError(
        "Cannot import the shared parity modules from %r (%s). Keep "
        "tools/krita_plugin/{crita_parity_core,crita_parity_krita}.py next to "
        "this script." % (_PLUGIN_DIR, e)
    )


def run(base_dir):
    """Render every case of `<base_dir>/manifest.json` (main thread)."""
    result = krita_render.run_manifest(os.path.realpath(base_dir))
    if not result.get("ok"):
        print("run_manifest failed:", result.get("error"))
        return result
    for cid, r in result.get("cases", {}).items():
        if r.get("ok"):
            print(
                "  [%s] OK  preset=%s  %.1f ms  -> %s"
                % (cid, r.get("preset_resolved"), r.get("elapsed_ms", 0.0), r.get("output_png"))
            )
        else:
            print("  [%s] SKIP/ERR  %s" % (cid, r.get("error")))
    print("wrote krita_meta.json")
    return result


if __name__ == "__main__":  # pragma: no cover
    _parity_dir = os.environ.get("KRITA_PARITY_DIR", "tests/krita_parity")
    if os.path.exists(os.path.join(_parity_dir, "manifest.json")):
        run(_parity_dir)
    else:
        print(
            "krita_parity_capture: no manifest.json in %r.\n"
            "Call run() explicitly with an ABSOLUTE path, e.g.:\n"
            '    run("/abs/path/to/crita/tests/krita_parity")' % (_parity_dir,)
        )
