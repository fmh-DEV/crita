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

A second gap is pipe-tip (`.gih`) size. In `memileo 01` (`scale="0.5"`, cells
200×140, `BrushVersion="2"`, no `brush_size` param), Krita's `view.brushSize()`
is deterministically **216.01** and the painted thickness ~**202 px**, regardless
of interleaved presets (proven with 7 sequential bridge renders). Crita computes
`p.size = max(w,h) * scale = 100` and paints ~95 px diameter. The exact Krita
`KoCanvasResource::Size` / `BrushesPipe` size formula was not closed in a bounded
pass, and ADR-0020 forbids guessing a formula without a golden test. Separately,
Krita's legacy `BrushVersion="1"` multiplies `scale` by `2.0`
(`libs/brush/kis_predefined_brush_factory.cpp:109-111`), which Crita's importer
does not model.

## Decision

Tag **ColorSmudge v0.1.0** with the following explicit boundary:

**In scope (ported and parity-tested):**
- `StrategyMask` (`useNewEngine=true`) and `StrategyMaskLegacy`
  (`useNewEngine=false`) via `krita_engine = true` for `ALPHAMASK` tips.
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

**Out of scope in v0.1 (known, documented limitations):**
- `KisColorSmudgeStrategyLightness` (presets with `brushApplication="2"`,
  e.g. `memileo 01`) and `KisColorSmudgeStrategyStamp` (`brushApplication="1"`
  or `"3"`). They currently render through the Mask/MaskLegacy path and do NOT
  match Krita's pixel output.
- `PaintThickness` (keys stay in `unmapped_keys`) and `OverlayMode`.
- Texture modes `TexturingMode::Lightness` / `Gradient` in ColorSmudge (color
  recolouring is modeled only by Pixel Brush; `apply_texture` masks alpha only).
- Exact pipe `.gih` `scale` / controller `brushSize` resolution (the
  `memileo 01` 216.01 case) and `BrushVersion="1"` `scale × 2` legacy conversion.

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
