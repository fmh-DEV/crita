# Krita parity harness (side-by-side)

Automated comparison of Crita's `PixelBrush` against Krita 5, driven by a single
`manifest.json` (the source of truth for canvas size, colours and stroke
coordinates — the capture script reuses it, no duplicated coordinates).

## 1. Generate Krita references

1. Copy the `.kpp` presets you want to test next to this folder (or edit
   `kpp_path` in `manifest.json`).
2. Open **Krita → Tools → Scripts → Scripter** (or the Python console) and run:

   ```python
   KRITA_PARITY_DIR = "/abs/path/to/tests/krita_parity"
   exec(open("tools/krita_parity_capture.py").read())
   run(KRITA_PARITY_DIR)
   ```

   It writes `ref/<id>.png` per case (path from `reference_png`) and a
   `krita_meta.json` with `krita_elapsed_ms`.

   > API caveat: the Krita Python API cannot inject per-event tilt / rotation
   > or sub-ms `time_ms`. Tilt-driven presets (e.g. `SK2-06`) should be marked
   > `deterministic: false`; compare them on coverage/std/bbox, not pixel MAE.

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
