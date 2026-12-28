# ADR-0027: ColorSmudge v0.1 scope and unported strategies

- Date: 2026-12-27 | Status: Accepted | Related: ADR-0002, ADR-0015, ADR-0020, ADR-0022

## Context

Crita 6 parity work on ColorSmudge (Krita 6.0.2.1) reached strong parity on the
Mask-based engines (official 5 ColorSmudge cases: MAE 0.0001–0.0126, coverage
ratio 0.985–1.00), but real presets such as `memileo 01 Brush - Flat Tip`
(`paintopid="colorsmudge"`, `brushApplication="2"`) still diverge badly
(MAE ~0.086, half the painted thickness, missing bristle heightmap relief).

Reading the Krita 6.0.2.1 source showed why: `KisColorSmudgeOp`'s constructor
(`plugins/paintops/colorsmudge/kis_colorsmudgeop.cpp:81-110`) dispatches to
**four** separate strategies:

1. `brushApplication == LIGHTNESSMAP` → `KisColorSmudgeStrategyLightness`
2. `useNewEngine && brushApplication == ALPHAMASK` → `KisColorSmudgeStrategyMask`
3. `brushApplication == IMAGESTAMP` or `GRADIENTMAP` → `KisColorSmudgeStrategyStamp`
4. otherwise (`ALPHAMASK` without `useNewEngine`) → `KisColorSmudgeStrategyMaskLegacy`

`StrategyLightness` is a whole heightmap pipeline of its own
(`KisColorSmudgeStrategyLightness.cpp:90-201`): coverage comes from the tip alpha
(`copyOpacityU8`, line 134), a heightmap device is blitted with
`brushHeightmapOpacity` (lines 165–172), and the mixed colour is modulated via
`modulateLightnessByGrayBrush` (lines 190–194). `PaintThickness` is consumed
**only** inside this strategy (gate `PressurePaintThickness` for `isChecked` at
`KisKritaSensorPack.cpp:120`; separate `PaintThicknessUseCurve` gate for
`m_useCurve` at `KisKritaSensorPack.cpp:231` / `KisCurveOption.cpp:106`). In
`memileo 01`, `m_useCurve == false` and `strengthValue == 1.0`, so `PaintThickness`
evaluates to `1.0` (identity) — implementing it alone would not change that
preset's pixels.

Pipe-tip (`.gih`) sizing and legacy scale are now CLOSED:
- Krita's legacy `BrushVersion="1"` (including omitted `BrushVersion`, which
  defaults to `"1"` in `element.attribute("BrushVersion", "1")`) multiplies `scale`
  by `2.0` (`libs/brush/kis_predefined_brush_factory.cpp:106-110`) — ported in
  `0d70ae3` / `3d2caf7`.
- `.gih` diameter formula `max(w, h) * scale` is exact (`KisScalingSizeBrush::userEffectiveSize`,
  `libs/brush/kis_scaling_size_brush.cpp:26-29`): `0.0 px` error on 6 `.gih` presets
  (`memileo 01` = `100.0`, `memileo 09` = `196.0`, `memileo 02` = `115.999947`,
  `memileo 03` = `114.0`, `memileo 04` = `99.999984`, `memileo 05` = `35.000002`).
  Earlier `216.01` / `266.78932` readings came from **dirty in-memory presets** in a
  long-lived Krita session: moving the GUI Size slider calls `setPaintOpSize` whose
  `BrushWriter` rewrites `scale` in `preset->settings()` `brush_definition` in RAM
  (`kis_brush_based_paintop_settings.cpp:45-58,190-195`), and
  `KisPaintopBox::resourceSelected` does not reload dirty in-memory presets from
  disk. Clearing them with a fresh Krita restart restored exact `max(w,h)*scale`.

## Decision

Tag **ColorSmudge v0.1.0** with the following explicit boundary:

**In scope (ported and parity-tested):**
- `StrategyMask` (`useNewEngine=true`) and `StrategyMaskLegacy`
  (`useNewEngine=false`) via `krita_engine = true` for `ALPHAMASK` tips.
- `StrategyLightness` (`brushApplication = LightnessMap`) via heightmap stroke
  state + `PaintThickness` (ported after v0.1; `KisColorSmudgeStrategyLightness.cpp`
  math in `krita.rs`).
  Measured against clean-session Krita on 500x320 single-line fg-blue strokes
  (Crita BEFORE = Mask fallback, AFTER = StrategyLightness): `memileo 01` full-canvas
  RGB MAE 0.00998 -> 0.01241 (coverage ratio 0.9994 -> 0.9811), `memileo 09` 0.02421 ->
  0.02686 (0.9610 -> 0.9619), `memileo 05` 0.00294 -> 0.00391 (1.0302 -> 1.0306). Visual
  impasto relief and slab shape are now rendered; remaining pixelwise gap is tracked
  for follow-up without magic constants (ADR-0020).
- Smearing and Dulling modes, `SmearAlpha` COPY/OVER, `SmudgeRate`, `ColorRate`,
  `SmudgeRadius` (with version normalization and `Pressure*` checkbox gating)
  and their sensor curves, `Texture` masking on final blit (`apply_texture`),
  `BrushCompositeOp`, K-M / PBM `ColorMixMode`, and Pixel brush tip/dynamics
  reuse via `with_base`.
- The legacy 8-field seed (`krita_engine = false`) remains frozen only for the
  backward-compatibility golden (`tests/golden/stroke.ppm`); `ToolState` forces
  `krita_engine = true` for the UI. `ColorSmudgeParams::default().krita_engine`
  stays `false` to preserve that golden — switching the struct default is a v0.2
  cleanup.

**Out of scope (remaining known, documented limitations):**
- `KisColorSmudgeStrategyStamp` (`brushApplication="1"` `IMAGESTAMP`/`ColorImage` or
  `brushApplication="3"` `GRADIENTMAP`). Those still render through Mask/MaskLegacy
  with an explicit fallback warning.
- `OverlayMode` (`KisColorSmudgeStrategyBase` overlay mode flag).
- Texture modes `TexturingMode::Lightness` / `Gradient` in ColorSmudge (color
  recolouring is modeled only by Pixel Brush; `apply_texture` masks alpha only).

**Honest reporting and verification gate:**
- The `.kpp` importer reports unported smudge strategies (with the fallback
  named) and ColorSmudge texture recolour modes in `unsupported_fields`, and
  does NOT emit the generic `"paintop 'colorsmudge' (non-pixel)"` warning for
  supported ColorSmudge presets. The Asset Manager surfaces `unsupported_fields`
  in its status message (naming the active engine, not hardcoding "pixel engine").
- The ignored `krita_parity` test is a strict gate: it writes `report.json` and
  then fails (`assert!`) if any case is not `pass` or has `not found in catalog`
  warnings. `KRITA_ASSETS_DIR` is required to resolve real Krita tips/textures;
  `KRITA_PARITY_ALLOW_FAIL=1` is the explicit opt-out for exploratory runs.
- Future CI parity work should use self-authored synthetic presets plus committed
  Krita-rendered reference PNGs (no third-party `.kpp` files in git).

## Consequences

- ColorSmudge v0.1 can be tagged and relied upon for `ALPHAMASK` Mask/MaskLegacy
  workflows, with clear user-visible warnings instead of silent wrong-strategy
  strokes when loading other ColorSmudge presets.
- Users loading `memileo` or `ColorImage` smudge presets see an explicit fallback
  notice rather than a generic non-pixel warning or silent mismatch.
- Porting `StrategyLightness` (and later `StrategyStamp`) and closing pipe `.gih`
  sizing are well-bounded v0.2 items, each starting from Krita source citations
  and golden parity cases. This frees the next development block for the document
  backbone (layers, unified undo/redo, save/open) per ADR-0024/ADR-0025.
