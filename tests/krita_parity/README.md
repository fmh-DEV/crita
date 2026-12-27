# Krita parity harness (side-by-side)

Automated comparison of Crita's `PixelBrush` and `ColorSmudgeBrush` against
Krita 6 (Krita 5 supported by the Scripter capture fallback), driven by a single
`manifest.json` (the source of truth for canvas size, colours and stroke
coordinates — the capture script reuses it, no duplicated coordinates).

## 0. Preferred: local bridge plugin (Krita 6)

The `crita_parity_bridge` plugin runs a tiny HTTP server inside Krita so the
harness can render references without the Scripter. Three one-time steps:

1. **Install** (creates symlinks into Krita's `pykrita/`):

   ```bash
   tools/krita_plugin/install_macos.sh
   ```

2. **Enable once** in Krita: `Settings ▸ Configure Krita ▸ Python Plugin
   Manager ▸ Crita Parity Bridge` (tick it), then **restart Krita once**. The
   bridge binds `127.0.0.1:8765` (set `CRITA_PARITY_PORT` to change) and starts
   ON by default; toggle it via `Tools ▸ Scripts ▸ Crita Parity Bridge`.

3. **Use it**:

   ```bash
   curl -s http://127.0.0.1:8765/health
   curl -s "http://127.0.0.1:8765/presets?q=SK2"      # real preset names
   curl -s -X POST http://127.0.0.1:8765/run_manifest \
        -H 'Content-Type: application/json' \
        -d '{"parity_dir":"'$PWD'/tests/krita_parity"}'
   ```

   `run_manifest` writes `ref/*.png` + `krita_meta.json`. There is **no
   `exec`/`eval`** endpoint — only `/health`, `/presets`, `/render`,
   `/run_manifest`, and `output_png` is validated to be a `.png` inside
   `parity_dir`. Krita calls run on the Qt main thread (HTTP handlers enqueue
   jobs via `QTimer`), so it is thread-safe.

The Scripter route (`tools/krita_parity_capture.py`) still works as a fallback
(section 1); both share the same code (`tools/krita_plugin/crita_parity_*.py`).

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

## Tilt-driven presets (SK2-02/03/06) — manual capture required

This Krita build (6.0.2.1) does **not** expose `StrokePoint` /
`paintPolylineStroke` (verified against the PyKrita binary + stubs), and
`Node.paintLine` carries no tilt/rotation/time. So a SCRIPTED replay cannot
reproduce tilt-driven presets — their automated `ref/*.png` are degenerate
(tilt zero) and are compared only on coverage/std/bbox (`deterministic:false`).

### Assisted mode (menu, one click each)

After restarting Krita with the bridge enabled, use:

1. `Tools ▸ Scripts ▸ Crita Parity: Prepare manual capture` → pick the case; a
   pre-configured document (size, white bg, fg colour, the case preset) opens.
2. Draw the stroke with the real tablet (tilt included).
3. `Tools ▸ Scripts ▸ Crita Parity: Export manual capture` → exports to
   `ref/<id>.png` and updates `krita_meta.json`.

Equivalent over HTTP (no UI):

```bash
curl -s -X POST http://127.0.0.1:8765/prepare_manual -H 'Content-Type: application/json' \
  -d '{"parity_dir":"'$PWD'/tests/krita_parity","case":{"id":"sk2_06_tilt_ramp"}}'
# ... draw in the opened document ...
curl -s -X POST http://127.0.0.1:8765/export_manual -H 'Content-Type: application/json' \
  -d '{"case_id":"sk2_06_tilt_ramp"}'
```

### Scripted manual export

Or trace the stroke by hand and export the active document directly:

```python
import os
REPO_ROOT = "/Volumes/PortableSSD/Dev/Crita/code/crita"
exec(open(os.path.join(REPO_ROOT, "tools/krita_plugin/krita_manual_capture.py")).read())
save_current_as(REPO_ROOT + "/tests/krita_parity", "sk2_06_tilt_ramp")
```

The bridge also reports which stroke APIs exist:
`curl -s http://127.0.0.1:8765/capabilities`.

## 2. Run the comparison (strict gate)

```bash
KRITA_ASSETS_DIR="$HOME/Library/Application Support/Krita" \
KRITA_PARITY_DIR="$PWD/tests/krita_parity" \
  cargo test -p crita-assets --release --test krita_parity -- --ignored --nocapture
```

> Use an ABSOLUTE path for `KRITA_PARITY_DIR`: `cargo test` runs from the crate
> directory, not the workspace root.

`KRITA_ASSETS_DIR` must point at Krita's resource directory (on macOS
`$HOME/Library/Application Support/Krita`; it includes Crita's extracted bundle
cache in `.crita-bundles/`) so imported tips and textures referenced by name
resolve. Without it, most real presets fall back to tiny default tips and
diverge (measured: 28 pass / 29 fail on the official manifest).

The test **fails (`panic!`)** unless every case has `status == "pass"` and no
case warns `"not found in catalog"`, in addition to always writing
`out/report.json` first. For exploratory runs on new/in-progress presets, set
`KRITA_PARITY_ALLOW_FAIL=1` to keep the historical report-only behaviour.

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
