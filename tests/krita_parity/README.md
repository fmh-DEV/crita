# Krita parity harness (side-by-side)

Automated comparison of Crita's `PixelBrush` against Krita 5, driven by a single
`manifest.json` (the source of truth for canvas size, colours and stroke
coordinates — the capture script reuses it, no duplicated coordinates).

## 1. Generate Krita references

1. Put the `.kpp` presets named in `manifest.json` in `presets/` (they are
   git-ignored — real third-party presets are not vendored; only the synthetic
   `presets/synthetic_smoke.kpp` ships). To extract the bundled SK2 set:
   `unzip -j "/Applications/krita.app/Contents/../Sketch_V2_with_TILT.bundle"`
   or `unzip ~/Library/Application\ Support/krita/Sketch_V2_with_TILT.bundle
   "paintoppresets/*"`. The preset is resolved by its REAL Krita name:
   `krita_preset_name` in the manifest wins, else the .kpp `preset` chunk is read
   with `QImage(path).text("preset")`, else the file name is used. The preset
   must be **installed in Krita** (already in `paintoppresets/`, or Settings ▸
   Manage Resources) for `instance.resources("preset")` to list it. A case whose
   preset is not installed is **SKIPPED** (WARN, `exported: false`) — it is never
   painted with whatever preset the UI happened to have selected.
2. Open **Krita → Tools → Scripts → Scripter** (or the Python console). The
   Scripter does not start in the repo root, so use ABSOLUTE paths for both the
   script and the manifest dir:

   ```python
   import os
   REPO_ROOT = "/abs/path/to/crita"          # <- your checkout
   KRITA_PARITY_DIR = os.path.join(REPO_ROOT, "tests", "krita_parity")
   exec(open(os.path.join(REPO_ROOT, "tools", "krita_parity_capture.py")).read())
   run(KRITA_PARITY_DIR)
   ```

   It writes `ref/<id>.png` per case (path from `reference_png`) and a
   `krita_meta.json` with `krita_elapsed_ms` and the matched `preset` name.

   The script uses the REAL LibKis API: `Node.paintLine(QPointF, QPointF,
   pressureOne, pressureTwo)` on the paint layer — **not** `View.paintLine`
   (which does not exist). The preset is matched by the `.kpp` file name
   (case/space-insensitive); if it is missing the script prints similar preset
   names to help you fix `kpp_path`.

   > API caveats: `Node.paintLine` is synchronous (a whole stroke in one call),
   > so `time.sleep` cannot drive the Airbrush tick — `is_hold` cases export a
   > single pressed point. Per-event tilt / rotation / sub-ms `time_ms` are not
   > injectable either. Tilt-driven presets (e.g. `SK2-06`) should be
   > `deterministic: false`; compare them on coverage/std/bbox, not pixel MAE.

### macOS / Krita 6 — using Scripter (recommended)

Krita 6 (PyQt6) and 5.3 (PyQt5) are both supported by the script (PyQt6 is tried
first). On macOS the Scripter does not start in the repo root, so use absolute
paths:

```python
import os
REPO_ROOT = "/abs/path/to/crita"          # <- your checkout
KRITA_PARITY_DIR = os.path.join(REPO_ROOT, "tests", "krita_parity")
exec(open(os.path.join(REPO_ROOT, "tools", "krita_parity_capture.py")).read())
run(KRITA_PARITY_DIR)
```

### macOS / Krita 6 — using `kritarunner` (headless)

`kritarunner` exists at `/Applications/krita.app/Contents/MacOS/kritarunner`
(Krita 6.0.x). Unfortunately this 6.0.x build **cannot import external scripts**:
its `PyKrita::initialize()` replaces `sys.path` (asserts `!isPythonPathSet` when
`PYTHONPATH` is set), the embedded `site-packages` is SIP-protected, and neither
`cwd` nor `~/Library/Application Support/krita/pykrita` is on `sys.path`. So a
`kritarunner -s <script>` call fails with `ModuleNotFoundError`. Use the Scripter
above; `kritarunner` will work once the upstream path handling allows it (or a
future Krita routes script-dir imports). Passing `PYTHONPATH` actively breaks
it — do not set it for `kritarunner`.

## 2. Run the comparison

```bash
KRITA_PARITY_DIR="$PWD/tests/krita_parity" \
  cargo test -p crita-assets --release --test krita_parity -- --ignored --nocapture
```

> Use an ABSOLUTE path: `cargo test` runs from the crate directory, not the
> workspace root.

Optional: set `KRITA_ASSETS_DIR=/path/to/krita/resources` so imported tips and
textures referenced by name resolve from a real catalog.

Outputs in `tests/krita_parity/out/`:

* `<id>_crita.png` — Crita render (composited on white).
* `<id>_side_by_side.png` — `[Krita | Crita | Diff ×4]` when a reference exists.
* `report.json` — per-case metrics sorted by worst error, with `unmapped_keys`,
  `unsupported_fields`, `warnings`, `elapsed_ms`, `dabs`. Cases without a
  reference are still rendered and reported with `status: "no_reference"`.

## `manifest.json`

```json
{
  "canvas_width": 512,
  "canvas_height": 512,
  "background_rgb": [255, 255, 255],
  "fg_rgb": [20, 20, 26],
  "cases": [
    {
      "id": "sk2_06_tilt_ramp",
      "kpp_path": "presets/c) SK2-06 Sketch Grainy Shader TILT .kpp",
      "deterministic": false,
      "reference_png": "ref/sk2_06_tilt_ramp.png",
      "stroke": [
        {"x": 60, "y": 460, "pressure": 0.2, "xtilt": 0.0, "ytilt": 0.9, "time_ms": 0},
        {"x": 452, "y": 60,  "pressure": 1.0, "xtilt": 0.0, "ytilt": -0.9, "time_ms": 600}
      ],
      "thresholds": {"max_mae": 0.12, "max_mean_alpha_delta": 0.03}
    }
  ]
}
```

### Metrics (in `report.json`)

* `mae_rgb` — mean absolute RGB error, normalized `0..1`.
* `pct_diff_over_5` — % of pixels with error > `5/255`.
* `mean_coverage_{krita,crita}` — how much the stroke darkened the canvas.
* `std_inside_{krita,crita}` — std of coverage inside the painted mask (catches
  a "flat" texture where Krita shows grain).
* `bbox_delta_px` — max corner difference of the stroke bounding box (catches
  wrong Size/Ratio/Scatter).

For `deterministic: false` cases lean on `mean_coverage` delta, `std_inside`
ratio and `bbox_delta_px` rather than pixel MAE.
