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

Tag **ColorSmudge v0.1.0** with the following explicit boundary (later
follow-ups below extended the scope to all four strategies, OverlayMode and
texture Lightness/Gradient — see the updated bullets and final follow-up):

**In scope (ported and parity-tested):**
- `StrategyMask` (`useNewEngine=true`) and `StrategyMaskLegacy`
  (`useNewEngine=false`) via `krita_engine = true` for `ALPHAMASK` tips.
- `StrategyLightness` (`brushApplication = LightnessMap`) via heightmap stroke
  state + `PaintThickness` (ported after v0.1; `KisColorSmudgeStrategyLightness.cpp`
  math in `strategy.rs`).
  Measured against clean-session Krita on 500x320 single-line fg-blue strokes
  (Crita BEFORE = Mask fallback, AFTER = StrategyLightness): `memileo 01` full-canvas
  RGB MAE 0.00998 -> 0.01241 (coverage ratio 0.9994 -> 0.9811), `memileo 09` 0.02421 ->
  0.02686 (0.9610 -> 0.9619), `memileo 05` 0.00294 -> 0.00391 (1.0302 -> 1.0306). Visual
  impasto relief and slab shape are now rendered; remaining pixelwise gap is tracked
  for follow-up without magic constants (ADR-0020).
- `StrategyStamp` (`brushApplication = ColorImage` / `IMAGESTAMP` and
  `GradientMap` / `GRADIENTMAP`, `KisColorSmudgeStrategyStamp` via `WithOverlay`,
  ported 2026-12-29 — see the final follow-up below): colored stamp RGBA (or
  gradient-mapped tip) blended at `color_rate_opacity` and final masked blit;
  zero strategy-fallback warnings.
- `OverlayMode` (`MergedPaint` key; `KisColorSmudgeStrategyWithOverlay` for
  Mask/MaskLegacy and Stamp — see the dedicated follow-up below; `StrategyLightness`
  ignores it exactly as in Krita).
- Smearing and Dulling modes, `SmearAlpha` COPY/OVER, `SmudgeRate`, `ColorRate`,
  `SmudgeRadius` (with version normalization and `Pressure*` checkbox gating)
  and their sensor curves, `Texture` masking on final blit (`apply_texture`),
  `BrushCompositeOp`, K-M / PBM `ColorMixMode`, and Pixel brush tip/dynamics
  reuse via `with_base`. Texture `TexturingMode` is supported for all 16 modes:
  `Lightness`/`Gradient` execute Krita's flag-less `Subtract` coercion on
  ColorSmudge (final follow-up below), so they emit no `unsupported_fields`
  entry. `GradientMap` also binds real `.ggr` gradients via `CurrentGradient`
  (`params.gradient`) and keeps `Qt::red` only when no gradient is bound.
- The legacy 8-field seed (`krita_engine = false`) remains frozen only for the
  backward-compatibility golden (`tests/golden/stroke.ppm`); `ToolState` forces
  `krita_engine = true` for the UI. `ColorSmudgeParams::default().krita_engine`
  stays `false` to preserve that golden — switching the struct default is a v0.2
  cleanup.
  - **Update (2027-01-02):** this cleanup landed early — the legacy seed was
    retired (`krita_engine`, `smudge`, `smudge_mix` and `deposit_rate` fields and
    the `dab_inner`/`deposit_color` branch removed from `ColorSmudgeBrush`), so
    `ColorSmudgeParams::default()` and every `ColorSmudgeBrush` path now run only
    the strategy pipeline (`colorsmudge/strategy.rs`). `tests/golden/stroke.ppm`
    was intentionally regenerated (`UPDATE_GOLDEN=1`): the blue Color Smudge
    stroke now exercises the real strategy engine, while the red `PixelBrush`
    stroke outside the smudge's overlap is unchanged.

**Out of scope (remaining known, documented limitations):**
- Exact `KisRandomSource` draw sequence on `.gih` `sel1:random` ranks (Krita's PRNG
  draw order is not bit-identical to Crita's RNG), plus the small pixelwise
  residuals explicitly recorded in the follow-ups (multi-dab RGBA16 vs f32 and
  dab-bound rounding; pre-existing `Subtract` coverage residual on Stamp and
  LightnessMap texture postprocessing, measured below). `OverlayMode` and
  `TexturingMode::Lightness`/`Gradient` are **closed** (follow-ups below).

**Honest reporting and verification gate:**
- The `.kpp` importer no longer reports strategy-fallback or texture-mode
  entries in `unsupported_fields` for ColorSmudge: all four `KisColorSmudgeStrategy*`
  classes are ported and all 16 `TexturingMode` values are modeled (two of them
  via Krita's exact `Subtract` coercion on ColorSmudge). It also consumes
  `MergedPaint` (`OverlayMode`) and does NOT emit the generic
  `"paintop 'colorsmudge' (non-pixel)"` warning. Genuine warnings (missing
  texture/tip assets, unmapped paintop ids, etc.) are still surfaced by the Asset
  Manager in `unsupported_fields` / `warnings` with the active engine named.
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
  matches `strategy.rs`; earlier `co 0.9667 -> proj 0.9705` brightening was comparing
  nonlinear `f(mean(r), mean(a))` against `mean(f(r,a))`, plus pixels with `r > 0.5`.
  `compute_rates` also matches `KisColorSmudgeStrategyBase.cpp:146-170` (`cr²·op`,
  `sr·op`, `final_opacity=1`, `COMPOSITE_COPY`), with `m01` effective `sr = 0.9007`
  at pressure 1.0 from its `SmudgeRatecommonCurve` (`PressureSmudgeRate = true`).
- **Proven mismatch fixed in `paint_lightness_dab` (`strategy.rs` only):** for `.gih`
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
- (Updated 2026-12-29: `StrategyStamp` is now ported — see next section. Later
  updates below also close `GradientMap` `.ggr` binding and `OverlayMode`.)
  Remaining out-of-scope ColorSmudge items at that point were `OverlayMode` and
  ColorSmudge `TexturingMode::Lightness`/`Gradient` (plus Krita's `KisRandomSource`
  exact PRNG draw sequence on `sel1:random` `.gih` ranks).

## Follow-up (2026-12-29): `KisColorSmudgeStrategyStamp` ported

- **Verified source math (Krita v6.0.2.1 `06190602`):**
  - Dispatch: `IMAGESTAMP` (1) and `GRADIENTMAP` (3) always build
    `KisColorSmudgeStrategyStamp` regardless of `useNewEngine`
    (`kis_colorsmudgeop.cpp:98-104`; enum values in `libs/brush/kis_brush.h:38-43`).
    `paint_dab_dispatch` now routes `ColorImage`/`GradientMap` to
    `paint_stamp_dab`, `LightnessMap` to `paint_lightness_dab` (untouched) and
    everything else to `paint_krita_dab` (untouched).
  - `updateMask` (`KisColorSmudgeStrategyStamp.cpp:26-49`): `m_maskDab` =
    `copyOpacityU8(m_origDab)` (stamp alpha only). For `IMAGESTAMP`, `paintDevice`
    gives raw tip RGBA (`KisDabCacheUtils.cpp:51-54`, `kis_brush.cpp:693-711` — tip
    alpha folded only into mask/coverage, straight RGB into Step 2). For
    `GRADIENTMAP`, `applyGradient` (`kis_brush.cpp:644-662`) maps adjusted tip
    lightness (`b.sampled.adjust(get_lightness_hsl(...))`) through `b.gradient`
    (`gc.rgb`, `m_origDab` alpha = `gc.a * ta`), and `lightnessStrength` is unused
    in that branch. Missing gradient fallback in Krita is `Qt::red`
    (`kis_brush.cpp:631-636`); missing `color_frame_at` falls back to `params.color`.
    Multi-frame `.gih` hoses reuse `lightness_krita_gih_frame` (`selectPre`
    Angular/Pressure).
  - Rates: `StrategyStamp` overrides none (`KisColorSmudgeStrategyStamp.cpp:14-50`),
    so base NewEngine rates apply (`KisColorSmudgeStrategyBase.cpp:135-170`:
    `smear_copy = smear_alpha`, `final_copy = true`, `final_opacity = 1.0`,
    `smear_rate_opacity = sr·op`, `dulling_rate_opacity = 0.8·sr·op`,
    `color_rate_opacity = cr²·op`). `paintDab` comes from `WithOverlay`
    (`KisColorSmudgeStrategyWithOverlay.cpp:72-109`) and calls non-fused
    `blendBrush` (`supportsFusedDullingBlending() = false`,
    `KisColorSmudgeStrategyBase.cpp:88-91`): Step 1 Smearing/Dulling (Dulling avg
    skipped when `dulling_rate_opacity == 0.0`, Step 1 identity there) → Step 2 if
    `color_rate_opacity > 0` blends **per-pixel `m_origDab`** (`paintColor`
    `Q_UNUSED`, `:76`) via `composite_over_cached` at `color_rate_opacity` with
    local per-row `MixCache` (`pre = None`; outside UV / zero-alpha stamp texel is
    a no-op, never `params.color`) → Step 3 `m_finalPainter` `COMPOSITE_COPY` at
    opacity 1.0 through `m_maskDab` (`composite_active_row` / `step3_pixel`).
    Texture alpha masking and `CutoffPolicy::CutoffBrush` are shared via
    `fill_active_row`. Zero interstroke `heightmap`/`color_only` allocation
    (`heightmap_buffer_len() == 0` asserted after stamp strokes).
- **Importer (`crates/assets`):** all four `BrushApplication` values now emit NO
  `KisColorSmudgeStrategy*`/`colorsmudge strategy` fallback warning and NO generic
  `non-pixel` warning (`brush_def.rs`, test in `kpp/tests.rs`). UI helper
  `strategy_fallback_notice` test untouched. Note from `legacyBrushApplication`
  (`kis_predefined_brush_factory.cpp:161-166`): legacy `ColorAsMask="0"` presets
  whose tip lacks colour (`hasColorAndTransparency()` false, e.g. BPP-2 `.gbr`
  `Bristles_wet` / `i) Wet Bristles`) actually run `ALPHAMASK` in Krita too — they
  are AlphaMask cases, not Stamp, and also no longer emit a spurious Stamp warning.
- **Live parity measurement (freshly restarted Krita 6.0.2.1 session):** the
  environment had no pre-installed `brushApplication="1"`/`"3"` preset with a
  colour tip, so three self-authored `.kpp` fixtures (embedded/external `.gbr`
  BPP-4 tips, `brushApplication="1"` Smearing, `brushApplication="1"` Dulling and
  `brushApplication="3"` GradientMap, size `96.0` in both Krita `/render`
  `brush_size` and Crita) were temporarily loaded via three existing DB folder
  slots and rendered by real Krita on `500×320`, white bg, fg `(30,80,220)`,
  `(150,160)->(350,160)` (all three slots restored byte-for-byte with original
  `md5sum`s afterwards, tips removed). MAE RGB and whole-canvas mean per-channel
  `|255-p|/255` `cov_ratio` measured against the **same** Krita PNGs (BEFORE =
  `ca4cdb1` Mask fallback dispatch; AFTER = `paint_stamp_dab`):

  | Fixture (application / mode) | BEFORE MAE | AFTER MAE | BEFORE `cov_ratio` | AFTER `cov_ratio` |
  |---|---|---|---|---|
  | `stamp_color_A` (`ColorImage` / Smearing, `cr=0.7`, `sr=0.6`) | 0.03372 | **0.00329** | 0.7121 | **0.9879** |
  | `stamp_color_B` (`ColorImage` / Dulling, `cr=0.8`, `sr=0.7`) | 0.04419 | **0.01695** | 0.8909 | **0.9735** |
  | `stamp_grad_G` (`GradientMap` / Smearing, `cr=1.0`, `sr=0.5`, harness `BG-Krita2` stops) | 0.02035 | 0.04440 | 1.1880 | 0.8526 |

  Both `ColorImage` strokes drop MAE sharply (10.2× and 2.6×) with `cov_ratio`
  near 1.0 and mean canvas RGB within ~0.3–5/255 of Krita. For `stamp_grad_G`,
  `.kpp` import leaves `b.gradient = None` (no preset gradient bound in the
  importer, so bare import uses the Krita `Qt::red` missing-gradient fallback);
  injecting Krita's default `CurrentGradient` (`BG-Krita2.ggr`: white →
  `(0.418,0.415,0.480)`, midpoint `0.2667`) into `phys.gradient` in the harness
  gave the AFTER row — remaining G residual comes from `CurrentGradient` binding
  and tip-lightness sampling differences (`get_lightness_hsl` + `adjust` vs
  Krita's `qGray` on curved `brushTipImage`), not from Stamp blit/rates. `GradientMap`
  exact start/end and fallback math is pinned by unit tests (`stamp_strategy_tests`).
  Only genuinely unported ColorSmudge items remain out of scope: `OverlayMode`,
  `TexturingMode::Lightness`/`Gradient` recolouring, and exact Krita
  `KisRandomSource` draw order on `.gih` `sel1:random` ranks.

## Follow-up (2026-12-29): `GradientMap` end-to-end (`.ggr` parser + `CurrentGradient` binding)

- **`.kpp` gradient binding (source-verified at `06190602`):** `.kpp` does **not**
  store a tip gradient name. `KisBrush::toXML` / `predefinedBrushToXML` writes only
  `type`, `filename`, `md5sum`, `spacing`, `useAutoSpacing`, `autoSpacingCoeff`,
  `angle`, `scale`, `brushApplication` (`libs/brush/kis_brush.cpp:437-445`,
  `KisBrush::toXML` `:448-450`), and `KisPredefinedBrushFactory::createBrushModelImpl`
  (`libs/brush/kis_predefined_brush_factory.cpp:75-148`) reads no gradient key.
  Instead `KisBrushOptionProperties::readOptionSettingResourceImpl`
  (`plugins/paintops/libpaintop/kis_brush_option.cpp:50-58`) binds
  `KoCanvasResource::CurrentGradient` via `cloneAndBakeVariableColors` +
  `m_brush->setGradient(gradient)` when `m_brush->applyingGradient()`
  (`brushApplication == GRADIENTMAP`, `kis_brush.cpp:308-311`). The `m_gradientOption`
  of `KisColorSmudgeOp` (`kis_colorsmudgeop.cpp:208`, `KisGradientOption.cpp:20-25`)
  is a different thing: it remaps **`paintColor`** via the active gradient for
  colour-source dynamics, and `StrategyStamp` ignores `paintColor` in Step 2
  (`DabColoringStrategyStamp::blendInColorRate` `Q_UNUSED(paintColor)`,
  `KisColorSmudgeStrategyBase.cpp:76`).
- **Parser + binding implemented:**
  - `crates/assets/src/gradient.rs` (`parse_ggr` / `load_ggr`) parses GIMP
    `.ggr` into `ColorGradient` with no `unwrap`/panic on malformed input:
    exact 3-stop piecewise-linear representation for `INTERP_LINEAR` + `RGB`
    segments (preserves `middleOffset` via the `colorT = 0.5` kink from
    `LinearInterpolationStrategy::calcValueAt`, `KoSegmentGradient.cpp:748-770`),
    constructor offset/middle clamping (`:355-381`), 64+64 subdivisions around
    `middleOffset` for curved/sine/sphere (`:792-860`) or HSV-interpolated
    segments (`:662-735`), u16 channel quantization (`:152-162`), and segment
    validity check `0..=4` interp / `0..=2` color interp (`:609-614`,
    `KoSegmentGradient.h:24-36`). All **18** `.ggr` files installed in this
    machine's Krita `gradients/` folder parse cleanly (`0` failures).
  - `Catalog` now indexes loose `.ggr` files in `scan_external` / `index_file`
    as `AssetKind::Gradient` (previously `.ggr` failed the `AssetFormat`
    bitmap gate and `Gradients` category never listed loose `.ggr` files).
    `BrushAssets::load_gradient` decodes on selection (`load_ggr`), and gradient
    thumbnails render a cached colour-ramp square instead of repeatedly trying
    the bitmap tip cache.
  - Asset Manager Apply on a `Gradient` asset binds it to
    `brush_editor.opts.gradient` -> dock `tools.set_brush` ->
    `ToolState::brush.gradient` -> `physical_brush_params` (shared by Pixel and
    ColorSmudge `with_base`), which is Crita's `CurrentGradient` binding for
    `params.gradient`. Presets are never altered by import: `.kpp` imports leave
    `gradient: None`, applying a preset resets any previous gradient, and
    `b.gradient == None` keeps Krita's `Qt::red` fallback (`kis_brush.cpp:631-636`)
    — pinned bit-for-bit by unit test
    `gradient_map_missing_gradient_matches_explicit_qt_red_bit_for_bit`.
- **Live parity re-measurement** (clean restarted Krita `6.0.2.1` (`0619060`)
  session driven through the parity bridge with a typed `/harness` job that
  forces preset re-selection via an interleaved preset — verified Krita renders
  of the same fixture are bit-identical (`MAE = 0.0`) across repeats and restarts;
  self-authored `.kpp` fixtures loaded normally from `paintoppresets/` and
  restored afterwards without touching original files or preset XML in RAM).
  Fixture geometry: `500×320`, white bg, fg `(30,80,220)`, stroke
  `(150,160)->(350,160)`, pressure `1.0`, tip `test pure grad.gbr` (`SK3.bundle`,
  `258×148`, `BrushVersion="2"`, `scale = 96/258` so Krita `view.brushSize()` is
  `96.000000` and Crita `base.size` is `96.0`). `MAE RGB` is whole-canvas mean
  per-channel absolute difference / 255; `cov_ratio` is whole-canvas mean
  per-channel `|255-p|/255` ratio Crita/Krita (same definitions as the Stamp
  follow-up table above).

  | `stamp_grad_G` variant / measurement | MAE RGB | `cov_ratio` |
  |---|---|---|
  | Old `f0196f3` (pre-`505c655`, harness `BG-Krita2` stops injected into `phys.gradient`, ADR line 291) | 0.04440 | 0.8526 |
  | Re-measured `87a22ef` (post-`505c655`) with naive 2-stop `BG-Krita2` stops (midpoint omitted) | 0.00308 | 0.9464 |
  | Re-measured `87a22ef` bare import (`b.gradient == None` → `Qt::red`) vs Krita whose active `CurrentGradient` is `BG-Krita2` | 0.03984 | 1.3676 |
  | Re-measured `87a22ef` with `BG-Krita2` midpoint stop at `0.266667` injected | 0.00100 | 1.0066 |
  | **This commit:** `BG-Krita2.ggr` parsed by `parse_ggr` into `base.gradient`, Krita `CurrentGradient = BG-Krita2.ggr` | **0.000996** | **1.0066** |
  | **This commit:** `stamp_grad_G2` (Dulling `cr=0.8`, `sr=0.6`, `brushApplication="3"`) with parser `BG-Krita2.ggr` | **0.001353** | **1.0106** |
  | **This commit:** curved/sine `zz_crita_tmp_curved.ggr` (3 segments: linear mid `0.30`; curved type 1 on `0.4..0.7` mid `0.55`; sine type 2 on `0.7..1.0` mid `0.85`) via parser, Krita `CurrentGradient` same `.ggr` | **0.001916** | **1.0034** |

  `505c655` already fixed the GradientMap lightness source (`qGray` of curved
  `brushTipImage` via `TipLightnessCurve` + `sample_adjusted_tip_gray`) and
  `m_maskDab` alpha `gc.a` when `color_rate == 0` — re-measurement confirms MAE
  drops **~44.6×** (`0.04440 → 0.000996`) once the real `BG-Krita2.ggr` midpoint
  is parsed. Remaining ~0.001–0.002 residual is Krita's `KoCachedGradient`
  256-entry nearest-index cache (`KoCachedGradient.h:35-42,60-65`, `cachedAt` at
  `int(t*255+0.5)`) and RGBA16 `mixColorsOp` integer weights vs f32 stop sampling;
  no Stamp rate/blit divergence. The `Qt::red` fallback row is not expected to
  match a Krita session with a `CurrentGradient` set (that is the no-gradient
  fallback only).

## Follow-up (2026-12-29): `OverlayMode` (`MergedPaint` / `KisColorSmudgeStrategyWithOverlay`)

- **Key and default (source-verified at Krita `06190602`):** the `.kpp` key is
  **`MergedPaint`** — NOT `OverlayMode`: `KisSmudgeOverlayModeOptionData::read`
  (`plugins/paintops/colorsmudge/KisSmudgeOverlayModeOptionData.cpp:12-16`) does
  `isChecked = setting->getBool("MergedPaint", false)` and `write` sets
  `"MergedPaint"` (`:18-21`); default is `isChecked {false}`
  (`KisSmudgeOverlayModeOptionData.h:21`). Krita's own test sets `"MergedPaint" = true`
  (`plugins/paintops/colorsmudge/tests/KisColorsmudgeOpTest.cpp:66`). Krita's option
  widget label is `"Overlay Mode"` (`KisSmudgeOverlayModeOptionWidget.cpp:38`);
  its tooltip states it paints on the current layer but uses all visible layers
  for smudge input (`:44-48`).
- **Which strategies use it:** `KisColorSmudgeOp` reads `m_overlayModeData`
  (`kis_colorsmudgeop.cpp:67-68,77`) and passes `useOverlayMode` to
  `StrategyMask` (`:91-97`), `StrategyStamp` (`:98-104`) and `StrategyMaskLegacy`
  (`:105-110`), all of which inherit `WithOverlay`. `StrategyLightness` is
  constructed **without** `image`/`useOverlayMode` (`:87-90`) and explicitly reads
  from the colour layer, not the projection
  (`KisColorSmudgeStrategyLightness.cpp:68`), so `MergedPaint` is a no-op for
  `LightnessMap` — ported identically (`paint_lightness_dab` untouched, pinned by
  a bit-equality unit test).
- **Exact read/write topology in `WithOverlay`:**
  - OFF: `m_sourceWrapperDevice` is `KisColorSmudgeSourcePaintDevice` over
    `m_layerOverlayDevice` (active layer; `KisColorSmudgeStrategyWithOverlay.cpp:30-33`,
    `KisColorSmudgeSource.cpp:21-33`) and `finalPainters()` has only `m_finalPainter`
    (`:62-65`).
  - ON (`useOverlayMode && image`): `m_imageOverlayDevice` wraps
    `image->projection()` and `m_sourceWrapperDevice` becomes
    `KisColorSmudgeSourceImage` (`:26-29`) whose `readBytes` reads the projection
    overlay (`KisColorSmudgeSource.cpp:56-59`). `finalPainters()` returns **both**
    `m_finalPainter` (layer overlay) and `m_overlayPainter` (projection overlay)
    (`:52-70`), and `m_layerOverlayDevice->writeRects` commits layer overlay back
    to the active layer (`:106`) — `image->projection()` itself is not written
    out-of-band, only its overlay device accumulates this stroke's Step 3 blits.
  - Inside `blendBrush` (`KisColorSmudgeStrategyBase.cpp:184-262`), all `src`
    consumers go through `srcSampleDevice` (`m_sourceWrapperDevice`): Dulling
    average `sampleDullingColor` (`:192-196`), Smearing background `dst` init
    `src->readBytes(dst->data(), dstRect)` (`:271`) and smear `srcRect` (`:277`),
    Dulling background `dst` init (`:295`). So with `MergedPaint=true` **both**
    `dst` background and smear/dulling source come from projection (not only `src`):
    Krita's `src->readBytes(dst->data(), dstRect)` proves `dst` is seeded from
    `srcSampleDevice`. Step 2 `colorRateOpacity` / `blendInColorRate`
    (`:240-246`, Stamp per-pixel `m_origDab` `:70-86`) and `finalPainterOpacity` /
    `finalCompositeOp` (`:140-152`) are unchanged; Step 3 (`bltFixedWithFixedSelection`
    `:249-260`) runs once per painter in `dstPainters`. `SmearAlpha` still selects
    `smearCompositeOp` COPY vs OVER (`:135-138`); `final_copy` is unchanged by
    overlay.
- **Crita implementation:**
  - `ColorSmudgeParams.overlay_mode: bool` (default `false`; `ColorSmudgeParams`
    remains `Copy` — verified in test).
  - `ColorSmudgeBrush` takes an optional projection snapshot via
    `with_overlay_source` / `set_overlay_source`, consumed (`take()`) lazily on
    the first dab of a stroke into `state.overlay_buf` (`m_imageOverlayDevice`
    overlay accumulator). `overlay_mode == false` never allocates or touches
    `overlay_buf` (`None` throughout); unit test asserts bit-identical layer
    pixels with vs without an attached source when `overlay_mode == false`.
  - In `paint_krita_dab` (Mask & MaskLegacy) and `paint_stamp_dab` (Stamp),
    `overlay_buf` (when active) supplies `dulling_avg` sampling and the
    `fill_active_row` `get_px` reads (covering both `dst` background and smear
    `src`), and Step 3 runs on `surface` (unchanged existing code) plus
    `step3_blit_serial` on `overlay_buf` for the second painter
    (`m_overlayPainter`). Parallel Step 1/2 path in `paint_krita_dab` also reads
    overlay rows when active.
  - Importer maps `MergedPaint` via `px.bool` into `cs.overlay_mode`, records
    `"smudge overlay mode: <bool>"` in `mapped_fields`, consumes the key (no
    `unmapped_keys` entry) and emits zero warnings (`kpp/tests.rs` test covers
    `true`, `false` and omitted default).
  - UI: `Overlay mode` checkbox in `color_smudge_ui` (sets `colorsmudge_dirty` so
    the existing `flush_brush_editor_colorsmudge` commits to
    `ToolState::colorsmudge`). `ToolState::build_paint_op_with_overlay` attaches
    the projection only when `overlay_mode` is true; `CritaApp::current_brush`
    snapshots `self.canvas` (the `composite_layers_rect` layer-projection mirror)
    **only** for `engine_id == "colorsmudge"` with `cs.overlay_mode && cs.krita_engine`
    — zero snapshot/allocation otherwise.
- **Live parity measurement (Krita `6.0.2.1` `0619060`, bridge `/harness` on
  clean disk-loaded presets with forced preset re-selection):** `500×320`, 2
  paint layers. Bottom layer opaque white with three opaque colour bars:
  red `(220,40,40)` at `x=80..200`, green `(40,190,70)` at `x=200..320`, blue
  `(40,80,220)` at `x=320..440`, all over `y=80..240`. Top (active/painted) layer
  **transparent**. Stroke `(100,160)→(420,160)` at pressure `1.0`, `auto_brush`
  circle tip diameter `96.0`, spacing `0.1`. Metrics: full projection MAE RGB vs
  Krita's exported projection, `cov_ratio` (`|255-p|/255` mean ratio Crita/Krita),
  and active-layer-only MAE RGB (Krita layer pixels read via `pixelData`,
  straight-alpha RGBA over white vs Crita layer over white). BEFORE is Crita at
  `87a22ef` code path (OverlayMode ignored; same Krita reference PNGs from the
  current session).

  | Preset pair (strategy / mode) | Crita OFF MAE (before → after) | Krita ON: Crita BEFORE MAE (proj / layer) | Krita ON: Crita AFTER MAE (proj / layer) | AFTER `cov_ratio` |
  |---|---|---|---|---|
  | Mask Smearing (`sr=0.8`, `cr=0.6`) | `0.00043` → `0.00043` (Krita ON-vs-OFF delta `0.00294`) | `0.00324` / `0.00345` | **0.00057** / **0.00068** | 0.9987 |
  | Mask Dulling (`sr=0.7`, `cr=0.5`) | `0.00473` → `0.00473` | `0.00595` / `0.01017` | **0.00081** / **0.00098** | 0.9996 |
  | MaskLegacy Smearing (`sr=0.7`, `cr=0.5`) | `0.00041` → `0.00041` | `0.01471` / `0.02816` | **0.00155** / **0.00164** | 0.9957 |
  | Stamp `ColorImage` Smearing (`sr=0.6`, `cr=0.7`) | `0.00126` → `0.00126` | `0.00172` / `0.00353` | **0.00126** / **0.00133** | 0.9969 |
  | Stamp `ColorImage` Dulling (`sr=0.6`, `cr=0.7`) | `0.00261` → `0.00261` | `0.00320` / `0.00459` | **0.00255** / **0.00263** | 0.9977 |

  Transparent-top-layer alpha behaviour matches Krita's masked final blit: mean
  layer alpha for ON is Krita `0.226` vs Crita AFTER `0.226` (Mask Smearing),
  `0.226` vs `0.226` (Mask Dulling), and `0.220` vs `0.220` (MaskLegacy Smearing),
  whereas Crita BEFORE left mean layer alpha at its OFF values (`0.212`, `0.212`,
  `0.157`). Remaining ~0.0006–0.0026 MAE is multi-dab f32 vs RGBA16 precision and
  dab-bound rounding; non-overlay OFF pixels are unchanged (all unit goldens and
  AlphaMask/Lightness/ColorImage tests green).

## Follow-up (2026-12-29): `TexturingMode::Lightness` and `TexturingMode::Gradient` in ColorSmudge (Krita `Subtract` coercion — NOT colour recolour)

- **Source finding (decisive, Krita `06190602`):** the original plan assumed
  ColorSmudge needed Pixel-style colour recolouring (`apply_lightness_map` /
  `grad.sample`). Reading Krita's real source proves **ColorSmudge never runs
  `applyLightness` or `applyGradient`**: `KisColorSmudgeOp` constructs
  `KisBrushBasedPaintOp(settings, painter)` with no texture flags
  (`plugins/paintops/colorsmudge/kis_colorsmudgeop.cpp:49`), whose default parameter
  is `KisBrushTextureFlags textureFlags = None`
  (`plugins/paintops/libpaintop/kis_brush_based_paintop.h:53`). That flag set is
  forwarded to `KisTextureOption` (`kis_brush_based_paintop.cpp:68-75`), and
  `KisTextureOption::fillProperties`
  (`plugins/paintops/libpaintop/kis_texture_option.cpp:70-76`) executes:
  - `if (!(m_flags & SupportsLightnessMode) && m_texturingMode == LIGHTNESS) m_texturingMode = SUBTRACT;`
  - `if (!(m_flags & SupportsGradientMode) && m_texturingMode == GRADIENT) m_texturingMode = SUBTRACT;`

  Only Pixel Brush passes `SupportsGradientMode | SupportsLightnessMode`
  (`plugins/paintops/defaultpaintops/brush/kis_brushop.cpp:48`,
  `KisBrushOpResources.cpp:47-51`). ColorSmudge's own texture settings widget also
  passes no flags (`kis_colorsmudgeop_settings_widget.cpp:109`), so
  `KisTextureOptionWidget`'s mode dropdown (`kis_texture_chooser.cpp:50-58`) does
  not even list Lightness/Gradient for ColorSmudge. `preserveAlpha` at
  `kis_texture_option.cpp:78` is computed **after** the coercion (so it is `false`),
  `KisTextureMaskInfo` builds an `alpha8` pattern mask (`KisTextureMaskInfo.cpp:142-147`)
  with `maskValue = (qGray/255)·alpha + (1 - alpha)` then brightness/contrast/invert/
  neutral-point/cutoff (`:185-226`, `CutoffBrush` outside range sets value `0` at
  `:215-218`, `CutoffPattern` sets `1` at `:221-225`). Texture is applied to the
  generated dab in `postProcessDab` (`KisDabCacheUtils.cpp:102-103`, called from
  `kis_dab_cache.cpp:128,230`) **before** strategies derive `m_maskDab` (and for
  Stamp `m_origDab` for Step 2) from that textured dab
  (`KisColorSmudgeStrategyStamp.cpp:33-48`, `KisColorSmudgeStrategyLightness.cpp:96-135`).
  `KisTextureOption::applyLightness`/`applyGradient` (`kis_texture_option.cpp:191-278`)
  and their dispatch branches (`:285-291`) are only reachable with the flags set
  (Pixel). In `KisMaskingBrushCompositeOp` (`KisMaskingBrushCompositeOp.h:754-776`)
  the masking op touches **only** the alpha channel (`m_dstAlphaOffset`), never RGB.
- **Live Krita proof (rendered by real Krita `6.0.2.1` before implementing):**
  self-authored ColorSmudge `.kpp` presets differing only in
  `Texture/Pattern/TexturingMode` (`1` Subtract, `2` Lightness, `3` Gradient, plus
  `0` Multiply control), pattern `09_drawed_crosshatched.png`, `Strength = 1`,
  `Scale = 1`, `CutoffPolicy = 0`, non-soft. Krita's exported PNGs at mode `2` and
  mode `3` are **pixel-identical** (`MAE = 0.00000`, both projection and layer)
  to mode `1` (`Subtract`) on **all four** strategies (`StrategyMask`,
  `StrategyMaskLegacy`, `StrategyStamp`, `StrategyLightness`), while `Multiply`
  differs (`MAE = 0.00548`). Implementing Pixel-style colour recolouring would
  have diverged from Krita's actual rendering math (ADR-0020); the faithful port
  is therefore `Subtract` alpha masking, which also matches the Krita GUI
  contract.
- **Crita implementation (engine + importer):**
  - `pixel/dynamics.rs`: factored `apply_texture` into a thin delegate over
    `apply_texture_with_mode(texture, mode, msk, t, strength)`; Pixel's
    `apply_texture` passes `texture.mode` so Pixel math and its
    `Lightness`/`Gradient` RGB recolouring (`pixel/dab.rs`) are 100% unchanged.
  - `colorsmudge/strategy.rs`: `cs_texture_mode` maps `Lightness | Gradient` to
    `TexturingMode::Subtract` for ColorSmudge only, and `fill_active_row` (shared
    by `paint_krita_dab`, `paint_lightness_dab` and `paint_stamp_dab` Step 3
    coverage/`eff`) calls `apply_texture_with_mode` with that mode. Existing
    texture `CutoffBrush` handling and all non-`Lightness`/`Gradient` modes take
    their unchanged `apply_texture` formulas (`other => other`). No changes to
    `paint_lightness_dab` internals, `ColorSmudgeParams`, `SpectralColor`
    precomputation (`color_spec`) or Pixel `recolor_texture_pixel` — the user's
    `color_spec` leak concern applied only to the recolour hypothesis; here
    `color_spec` is untouched and bit-identity tests with `ColorMixMode::Spectral`
    pass. `CutoffBrush` remains honored on the adjusted `t` (coerced `Subtract`
    still runs through the same `fill_active_row` texture block).
  - Importer (`kpp/mod.rs`): `map_texture` now receives `is_pixel || is_colorsmudge`
    (variable `is_colorsmudge` from `kpp/mod.rs:601`); `texture_section.rs` comment
    updated. `p.texture.mode` still stores `Lightness`/`Gradient` (preset intent /
    UI label), while ColorSmudge's engine applies `cs_texture_mode`. Modes 2 and 3
    now push `"texture mode"` into `mapped_fields` and emit **no**
    `unsupported_fields` and **no** texture warning (unit test asserts both empty
    with a resolvable pattern). Updated the old importer test that asserted the
    warning.
  - Unit tests (`strategy.rs` `texture_mode_coercion_tests`):
    - `Lightness` and `Gradient` render **bit-for-bit identical** `Image.data` to
      explicit `Subtract` on all four strategies (Mask, MaskLegacy, ColorImage
      Stamp, LightnessMap), for both `ColorMixMode::None` and `Spectral`, and with
      `base.gradient` set to a contrasting magenta/lime gradient (proving the
      gradient resource and `color_spec` are never used for texture colour).
    - Solid bright pattern (`t = 1`) under `Lightness` carves all coverage
      (`Subtract` at strength 1 -> `msk - 1 = 0`, zero painted pixels) whereas a
      dark pattern (`t = 0`) paints normally (proving real alpha masking, not the
      old alpha no-op).
- **Live parity measurement (BEFORE vs AFTER against the SAME clean Krita
  `6.0.2.1` reference PNGs from one session; same bridge `/harness` as previous
  sections).** Crosshatched pattern `09_drawed_crosshatched.png` (mean gray
  `135.48`, opaque), `Texture/Strength/Value = 1.0`, `Scale = 1`, `SoftTexturing =
  false`, `CutoffPolicy = 0`; `500×320`, white bg, fg `(30,80,220)`, stroke
  `(150,160)→(350,160)`, pressure `1.0`, tip `test pure grad.gbr` diameter `96.0`
  (`brush_size` `96.000000` in Krita). Solid-pattern controls use synthetic
  uniform 32×32 RGB patterns at `t = 0.25, 0.5, 0.8` embedded via `<resource
  type="patterns">` and installed by filename/md5. BEFORE = Crita at `4722cca`
  (coerces nothing; `Lightness`/`Gradient` left `apply_texture` alpha untouched
  and emitted 1 `unsupported_fields` entry each). AFTER = `cs_texture_mode`
  coercion + importer update. Every AFTER row for `Lightness`/`Gradient` is
  **pixel-identical to Crita's own `Subtract` (`t1` / `tex_*_sub`) row**, matching
  Krita's own mode-2/3 = mode-1 identity.

  | Fixture (strategy, texture mode) | BEFORE MAE RGB | AFTER MAE RGB | BEFORE `cov_ratio` | AFTER `cov_ratio` | Crita `Subtract` ref (MAE / `cov`) | Krita mode2/3 vs mode1 MAE | AFTER `unsupported` / `warnings` |
  |---|---|---|---|---|---|---|---|
  | `StrategyMask` Lightness (2) | 0.02991 | **0.00104** | 1.9370 | **0.9971** | 0.00104 / 0.9971 | 0.00000 | 0 / 0 |
  | `StrategyMask` Gradient (3) | 0.02991 | **0.00104** | 1.9370 | **0.9971** | 0.00104 / 0.9971 | 0.00000 | 0 / 0 |
  | `StrategyMaskLegacy` Lightness (2) | 0.02344 | **0.00069** | 2.3277 | **0.9963** | 0.00069 / 0.9963 | 0.00000 | 0 / 0 |
  | `StrategyMaskLegacy` Gradient (3) | 0.02344 | **0.00069** | 2.3277 | **0.9963** | 0.00069 / 0.9963 | 0.00000 | 0 / 0 |
  | `StrategyStamp` (`ColorImage`) Lightness (2) | 0.00803 | **0.00329** | 2.7062 | 1.7003 | 0.00329 / 1.7003 | 0.00000 | 0 / 0 |
  | `StrategyStamp` (`ColorImage`) Gradient (3) | 0.00803 | **0.00329** | 2.7062 | 1.7003 | 0.00329 / 1.7003 | 0.00000 | 0 / 0 |
  | `StrategyLightness` Lightness (2) | 0.00568 | **0.00488** | 1.6541 | 1.3678 | 0.00488 / 1.3678 | 0.00000 | 0 / 0 |
  | `StrategyLightness` Gradient (3) | 0.00568 | **0.00488** | 1.6541 | 1.3678 | 0.00488 / 1.3678 | 0.00000 | 0 / 0 |
  | Solid `t=0.25` mode 2 and mode 3 | 0.00393 | **0.00060** | 1.0666 | **0.9972** | 0.00060 / 0.9972 | 0.00000 | 0 / 0 |
  | Solid `t=0.50` mode 2 and mode 3 | 0.00834 | **0.00060** | 1.1558 | **0.9970** | 0.00060 / 0.9970 | 0.00000 | 0 / 0 |
  | Solid `t=0.80` mode 2 and mode 3 | 0.01439 | **0.00057** | 1.3033 | **0.9969** | 0.00057 / 0.9969 | 0.00000 | 0 / 0 |

  **Honest residuals:**
  - Mask and MaskLegacy (plus all solid-pattern controls) reach ~`0.0006–0.0010`
    MAE and `cov_ratio ≈ 0.997` — the exact same residual as explicit `Subtract`
    (sub-0.3/255 mean RGB error).
  - `StrategyStamp` (`0.00329` MAE, `cov` `1.7003`) and `StrategyLightness`
    (`0.00488` MAE, `cov` `1.3678`) match Krita's mode identity and Crita's own
    `Subtract` path bit-for-bit, so the mode-level feature is closed. Their
    remaining gap against Krita's PNG is the **pre-existing `Subtract` texture
    residual on those two strategies** — measured identically for explicit
    `TexturingMode::Subtract` (mode `1`) BEFORE this commit (`tex_stamp_sub` was
    already `0.00329` / `1.7003` and `tex_lmap_sub` `0.00488` / `1.3678` at
    `4722cca`). It is tracked separately from the two texture modes rather than
    patched with ad-hoc colour/alpha tweaks that would alter existing `Subtract`
    or `ColorImage` parity.
  - Exact `KisRandomSource` PRNG draw order on `.gih` `sel1:random` ranks remains
    unported (engine RNG differs from Krita's `KisRandomSource`).

