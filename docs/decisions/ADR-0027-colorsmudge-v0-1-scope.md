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

## Follow-up (2026-12-28): StrategyLightness multi-dab `.gih` cell selection

- **Single-pixel / `modulate_lightness_by_gray` check:** on the first painted dab of
  `memileo 01` (`(250,160)->(256,160)`), pixel `(250,160)` has
  `color_only = [0.93082, 0.94620, 0.98924, 1.0]` (exact `cr²·op` lerp of white with
  fg `(30,80,220)` at `cr = 0.28`), `heightmap = (r=134/255=0.52549, a=1.0)` and
  projection `[0.97287, 0.97890, 0.99578]`. The formula in
  `KoColorSpacePreserveLightnessUtils.h:99-112` (`modulateLightnessByGrayBrushRGB`)
  matches `krita.rs`; earlier `co 0.9667 -> proj 0.9705` brightening was comparing
  nonlinear `f(mean(r), mean(a))` against `mean(f(r,a))`, plus pixels with `r > 0.5`.
  `compute_rates` also matches `KisColorSmudgeStrategyBase.cpp:146-170` (`cr²·op`,
  `sr·op`, `final_opacity=1`, `COMPOSITE_COPY`), with `m01` effective `sr = 0.9007`
  at pressure 1.0 from its `SmudgeRatecommonCurve` (`PressureSmudgeRate = true`).
- **Proven mismatch fixed in `paint_lightness_dab` (`krita.rs` only):** for `.gih`
  hoses (`KisImageBrushesPipe`), Krita's `selectPre` (`libs/brush/kis_imagepipe_brush.cpp:43-52`)
  computes Angular cell `int(normalizeAngle(drawingAngle + M_PI_2 + M_PI_4) / (2π) * rank)`
  and Pressure cell `int(pressure * (rank - 1) + 0.5)` (`kis_pipebrush_parasite.cpp:104-122`
  strides). Shared `tip.rs` `rank_cell` used `drawing_angle` without the `+3π/4`
  offset (`cell 0` instead of `cell 6` on horizontal `+x` strokes, `rank = 18`) and
  `int(p * rank)` for Pressure. `paint_lightness_dab` now decomposes the already-chosen
  `dyn_.gih_frame` into per-rank cells (preserving the `Random` draw and consuming no
  extra RNG) and corrects only `Angular`/`Pressure` cells for its mask and heightmap
  (`tip_color`) — `AlphaMask`/`paint_krita_dab`, Pixel `tip.rs` and `pixel/dab.rs`
  untouched. Regression test: `lightness_gih_selection_tests`.
- **Re-measured numbers** (clean Krita `6.0.2.1` session, `/render` `brush_size`
  `100.0`/`196.0`/`35.0`, `500×320`, white bg, fg `(30,80,220)`, `pressure = 1.0`;
  `cov_ratio` = whole-canvas mean per-channel `|255-p|/255` ratio Crita/Krita — note
  the different cov formula from the v0.1.0 table above, so compare BEFORE vs AFTER
  below with each other):
  - Full line `(150,160)->(350,160)` MAE RGB / `cov_ratio` (BEFORE → AFTER):
    - `memileo 01`: `0.01147 → 0.00852` (`0.8751 → 0.8845`)
    - `memileo 09`: `0.03000 → 0.02813` (`0.9062 → 0.9078`)
    - `memileo 05`: `0.00372 → 0.00223` (`1.0028 → 1.0160`)
  - Dab-step ramp `x1 = 150 + 6·N` MAE RGB on `memileo 01` (BEFORE → AFTER):
    N=1 `0.00126 → 0.00081` (`cov` `0.9858 → 1.0437`), N=2 `0.00168 → 0.00092`,
    N=5 `0.00279 → 0.00194`, N=10 `0.00451 → 0.00334`, N=20 `0.00835 → 0.00652`,
    N=33 `0.01069 → 0.00751`. `memileo 09` (`N=1,2,3,5`): `0.03705 → 0.03705` (N=1),
    `0.02224 → 0.02143`, `0.03817 → 0.03718`, `0.04562 → 0.04381`.
- **Remaining multi-dab gap — proven dab placement/spacing difference (not yet
  patched here, outside allowed fix files):** Krita's `effectiveSpacing`
  (`KisBrushBasedPaintOp::effectiveSpacing`, `kis_brush_based_paintop.cpp:186-194`;
  `KisPaintOpPluginUtils::effectiveSpacing`, `kis_paintop_plugin_utils.h:60-67`;
  `KisPaintOpUtils::effectiveSpacing`, `kis_paintop_utils.cpp:18-44`) with
  `Spacing/Isotropic = false` uses anisotropic `QPointF(metric.width(), metric.height())
  * m_brush->spacing()` where `metric` is the **rotated** characteristic bbox
  (`KisBrush::characteristicSize`, `kis_brush.cpp:477-485`). For `<Brush angle="4.71239">`
  (270°) horizontal stroke:
  - `memileo 01` (`200×140` `.gih` cell × `scale 0.5` → `100×70` → rotated `70×100`)
    horizontal step is `70 × 0.06 = 4.2 px` (NOT `100 × 0.06 = 6.0 px`).
  - `memileo 09` (`196×124` cell × `scale 1` → rotated `124×196`) horizontal step is
    `124 × 0.24 = 29.76 px` (NOT `196 × 0.24 = 47.04 px`).
  Additionally Krita's fresh `KisDistanceInformation` starts with `spacing = (0,0)`
  clamped to `MIN_DISTANCE_SPACING = 0.5` (`kis_distance_information.cpp:21,464`) and
  `paintLine` (`KisPaintOpUtils::paintLine`, `kis_paintop_utils.h:64-85`) fires its
  first `paintAt` at `pi1 + 0.5 px` (the `m_firstRun` anchor skipped from painting in
  `kis_colorsmudgeop.cpp:196-199`), then `paintAt`s at `sp_x` intervals via
  `getNextPointPositionAnisotropic` (`kis_distance_information.cpp:492-555`).
  Consequences measured: on `memileo 09` `(150,160)->(197,160)` Crita paints **0**
  painted dabs (`dist 47.0 < step 47.04`) where Krita paints 1 dab at `x ≈ 180.26`;
  on `memileo 01` `(150,160)->(350,160)` Krita's spacing implies ~47 painted dabs vs
  Crita's 33. Causal check (read-only): feeding Crita's `paint_lightness_dab` via
  `brush.dab` with Krita's simulated `paintAt` positions (`m01` step 4.2 px after
  `150.5` anchor, `m09` step 29.76 px after `150.5` anchor) drops `memileo 01`
  full-line MAE to `0.00398` (`cov_ratio = 0.9926`) and core pixel `(250,160)` to
  `(53,98,224)` vs Krita `[58,99,221]`. Fixing dab placement requires changing
  `ColorSmudgeBrush::step`/`line_to` (`colorsmudge/mod.rs`, shared with `AlphaMask`),
  deferred to a dedicated spacing task. Also `memileo 01` `.gih` has `sel1:random`
  (`rank1:5`), whose random sub-tip sequence uses Krita's `KisRandomSource` (not
  bit-identical to Crita's RNG).

## Follow-up (2026-12-29): anisotropic rotated-AABB spacing wired into ColorSmudge

- **Closed:** anisotropic rotated-AABB dab spacing (the remaining out-of-scope
  spacing gap identified in the previous follow-up). `ColorSmudgeBrush::line_to`
  (`colorsmudge/mod.rs`) now reuses `pixel::dynamics::dynamics` + `spacing_for`
  (which calls `effective_spacing_px_ratio_rot`, the same rotated-AABB
  `characteristicSize` used by `PixelBrush`) on a **cloned `metrics` probe** (zero
  extra RNG/sensor accumulation on the live stroke) and steps with
  `StrokeState::line_to_aniso` whenever `params.krita_engine` and `tip_base` are
  present (all Krita strategies: Mask/MaskLegacy and Lightness). `base.is_none()`
  and legacy `krita_engine == false` keep `StrokeState::line_to` (golden
  `tests/golden/stroke.ppm` untouched). Airbrush distance-spacing override still
  disables distance dabs via `distance_spacing_enabled`. Isotropic spacing
  (`step_x == step_y` or `isotropic_spacing = true`) delegates inside
  `line_to_aniso` to `line_to`.
- Effective horizontal steps verified: `memileo 01` (`100×70` at angle
  `4.71239` rad) steps at **`4.2 px`** horizontally (`6.0 px` vertically) instead
  of `6.0 px` everywhere (~47 painted dabs on a 200 px horizontal stroke vs 33 on a
  200 px vertical stroke); `memileo 09` (`196×124` at `4.71239` rad) steps at
  **`29.76 px`** horizontally (`47.04 px` vertically), firing 1 painted dab on
  `(150,160)->(197,160)` instead of 0.
- **Official 57-case `krita_parity` strict gate:** 57 pass / 0 fail with the full
  scope applied to all `krita_engine` brushes with `tip_base` (AlphaMask
  `cs_new_smearing` 0.0019 MAE, `cs_new_dulling` 0.0117, `cs_textured` 0.0015,
  `cs_legacy_smearing` 0.0009, `cs_legacy_dulling` 0.0001 — all `pass`).
- **Live parity numbers** (freshly restarted Krita `6.0.2.1`, `/render` `brush_size`
  `100.0` / `196.0` / `35.000002`, `500×320`, white bg, fg `(30,80,220)`, pressure 1.0;
  MAE RGB on 8-bit PNG and whole-canvas mean per-channel `|255-p|/255` `cov_ratio`,
  BEFORE = `ce5a136` and AFTER measured against the **same** Krita PNGs from that
  session — `m01` has a `sel1:random` `.gih` rank so Krita's own random draws vary
  between fresh strokes/sessions):
  - Full line `(150,160)->(350,160)` MAE / `cov_ratio` (BEFORE → AFTER):
    - `memileo 01`: `0.00820 → 0.00409` (`0.8942 → 1.0027`); core `(240..260,150..170)`
      Rec.709 lum `K=0.4333, C=0.5033 → K=0.4333, C=0.4258`.
    - `memileo 09`: `0.02935 → 0.02050` (`0.9489 → 1.0179`).
    - `memileo 05`: `0.00232 → 0.00232` (`1.0354 → 1.0411`, near-square `74×72` tip).
  - `memileo 01` `N = 1, 2, 5, 10, 20, 33` (`x1 = 150 + 6N`) MAE (BEFORE → AFTER):
    N=1 `0.00084 → 0.00070`, N=2 `0.00106 → 0.00080`, N=5 `0.00205 → 0.00171`,
    N=10 `0.00348 → 0.00204` (`cov` `0.7920 → 0.9835`), N=20 `0.00660 → 0.00286`
    (`cov` `0.8386 → 0.9779`), N=33 `0.01001 → 0.00493` (`cov` `0.8606 → 0.9650`).
  - `memileo 09` micro-ramp: N=1 `(150→197)` `0.03756 → 0.01222` (`cov` `0.0000 → 1.0281`);
    N=2 `0.02023 → 0.02280` (`cov` `0.7018 → 1.3095`, incremental frame overlap
    phase shift); N=3 `0.03630 → 0.01726`; N=5 `0.03753 → 0.02130`.
- Remaining out-of-scope ColorSmudge items are now only: `StrategyStamp`
  (`ColorImage`/`IMAGESTAMP`/`GRADIENTMAP`), `OverlayMode`, and ColorSmudge
  `TexturingMode::Lightness`/`Gradient` recolouring (plus Krita's `KisRandomSource`
  exact PRNG draw sequence on `sel1:random` `.gih` ranks).
