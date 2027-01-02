//! Color Smudge section of `.kpp` import (`KisColorSmudgeOp` / Krita 6.0.2.1).
//! Called only for `colorsmudge` / `ColorSmudgeOp` presets so Pixel Engine key
//! consumption and audit reports stay untouched.
//!
//! # ColorSmudge strategies in Krita 6.0.2.1 (scope of v0.1)
//!
//! `KisColorSmudgeOp`'s constructor (`plugins/paintops/colorsmudge/kis_colorsmudgeop.cpp:81-110`)
//! picks one of four strategies from `brushApplication` and `useNewEngine`:
//!
//! - `LIGHTNESSMAP` → `KisColorSmudgeStrategyLightness` (heightmap-based; **ported** in `colorsmudge/strategy.rs`).
//! - `useNewEngine && ALPHAMASK` → `KisColorSmudgeStrategyMask` (ported in `colorsmudge/strategy.rs`).
//! - `IMAGESTAMP` (ColorImage) or `GRADIENTMAP` → `KisColorSmudgeStrategyStamp`
//!   (ported in `colorsmudge/strategy.rs` via `paint_stamp_dab`).
//! - otherwise (`ALPHAMASK` with `useNewEngine=false`) →
//!   `KisColorSmudgeStrategyMaskLegacy` (ported in `colorsmudge/strategy.rs` via `use_new_engine`).
//!
//! All four strategies are ported; `.kpp` tip gradients are never a preset key
//! (`kis_brush.cpp:437-450`) — `GradientMap` uses the canvas `CurrentGradient`
//! (`kis_brush_option.cpp:50-58`), falling back to `Qt::red` when `gradient` is
//! `None` (`kis_brush.cpp:631-636`).
//!
//! # PaintThickness (Krita 6.0.2.1, mapped)
//!
//! Paths under `plugins/paintops/` (`libpaintop` and `colorsmudge` subdirs):
//!
//! - Checkbox gate: `KisKritaSensorPack::read` (`libpaintop/KisKritaSensorPack.cpp:120`)
//!   sets `isChecked = !isCheckable || getBool("Pressure" + id.id(), false)`, so
//!   `PressurePaintThickness` is the checkbox switch (`isChecked()`), **not**
//!   `PaintThicknessUseCurve` (same trap fixed for `SmudgeRadius` in `d2ce71a`).
//! - Curve-evaluation gate is a SEPARATE flag: `data.useCurve` reads
//!   `PaintThicknessUseCurve` (`libpaintop/KisKritaSensorPack.cpp:231`), stored as
//!   `m_useCurve` (`libpaintop/KisCurveOption.cpp:93`). `computeValueComponents`
//!   only evaluates sensors when `m_useCurve` is true (`KisCurveOption.cpp:106`).
//! - `KisPaintThicknessOption::apply` (`colorsmudge/KisPaintThicknessOption.cpp:23-27`):
//!   `if (!isChecked()) return 1.0; return computeSizeLikeValue(info);`
//!   (`sizeLikeValue` is `constant * offset * scaling * additive` bounded by
//!   min/max, `libpaintop/KisCurveOption.cpp:78-88`).
//! - `PaintThicknessThicknessMode` (`colorsmudge/KisPaintThicknessOptionData.cpp:13-17`):
//!   `0 = RESERVED` (falls back to `OVERLAY`), `1 = OVERWRITE`, `2 = OVERLAY`.
//! - Only `KisColorSmudgeStrategyLightness` consumes `paintThickness`
//!   (`kis_colorsmudgeop.cpp:81-90,181-182`):
//!   - `KisColorSmudgeStrategyLightness::updateMask` (`KisColorSmudgeStrategyLightness.cpp:105-135`):
//!     only when `paintThickness < 1.0`, the normalized tip's gray is rescaled
//!     around 127 (u8 multiply per channel); coverage mask still comes from
//!     `copyOpacityU8` (tip alpha) at line 134.
//!   - `KisColorSmudgeStrategyLightness::paintDab` (`KisColorSmudgeStrategyLightness.cpp:165-194`):
//!     `overlayAdjustment = mode == OVERWRITE ? 1.0 : lerp(smudgeRate - 0.01, 1.0, paintThickness)` (:165-168),
//!     `brushHeightmapOpacity = opacity * overlayAdjustment` (:169), blitted into
//!     `m_heightmapDevice` (:170-172) and applied via `modulateLightnessByGrayBrush` (:190-194).
//! - In `memileo 01` `paintThickness` evaluates to identity `1.0`, but **not**
//!   because of pressure = 1.0: `isChecked` is true (`PressurePaintThickness=true`)
//!   while `m_useCurve` is false (`PaintThicknessUseCurve=false`), so sensors
//!   (including `fuzzy`/`fuzzystroke`) are skipped and `constant = strengthValue`
//!   (`PaintThicknessValue = 1`). Even so, the Lightness strategy's heightmap blit
//!   and `modulateLightnessByGrayBrush` still run — porting `PaintThickness` alone
//!   would not change a single pixel on this preset.
//!
//! `PaintThickness*` / `PressurePaintThickness` keys are mapped below into
//! `ColorSmudgeParams::paint_thickness`/`paint_thickness_mode` and
//! `ColorSmudgeCurves::paint_thickness` (with curve strength normalized to 1.0
//! so the scalar `PaintThicknessValue` is applied once in `colorsmudge/strategy.rs`).

use crita_brush_engine::{
    ColorSmudgeCurves, ColorSmudgeParams, PaintThicknessMode, PixelBrushParams, SmudgeMode,
};

use super::{KppImportReport, PresetParams};

/// Maps the scalar Color Smudge keys onto `ColorSmudgeParams` with
/// `krita_engine: true`, seeding shared geometry/opacity/spacing/color-mix from
/// the already-parsed `base` (`PixelBrushParams`).
pub(super) fn map_colorsmudge(
    px: &PresetParams<'_, '_>,
    base: &PixelBrushParams,
    report: &mut KppImportReport,
) -> (ColorSmudgeParams, ColorSmudgeCurves) {
    let mut cs = ColorSmudgeParams {
        size: base.size,
        opacity: base.opacity,
        spacing: base.spacing,
        krita_engine: true,
        color_mix_mode: base.color_mix_mode,
        ..ColorSmudgeParams::default()
    };

    // SmudgeRateMode: 0 = Smearing, 1 = Dulling (present in 58/58 presets).
    if let Some(raw) = px.get("SmudgeRateMode") {
        cs.mode = match raw.trim() {
            "1" => SmudgeMode::Dulling,
            _ => SmudgeMode::Smearing,
        };
        report
            .mapped_fields
            .push(format!("smudge mode: {:?}", cs.mode));
    }

    // SmudgeRateUseNewEngine: false = MaskLegacy (default), true = Mask.
    if let Some(on) = px.bool("SmudgeRateUseNewEngine") {
        cs.use_new_engine = on;
        report
            .mapped_fields
            .push(format!("smudge new engine: {on}"));
    }

    // SmudgeRateSmearAlpha: default true (COPY); false = OVER.
    if let Some(on) = px.bool("SmudgeRateSmearAlpha") {
        cs.smear_alpha = on;
        report
            .mapped_fields
            .push(format!("smudge smear alpha: {on}"));
    }

    // SmudgeRateValue (0..=1). Also seeds max_smudge_rate for Legacy maxColorRate.
    if let Some(v) = px.f32("SmudgeRateValue") {
        let clamped = v.clamp(0.0, 1.0);
        cs.smudge_rate = clamped;
        cs.max_smudge_rate = clamped;
        report
            .mapped_fields
            .push(format!("smudge rate: {clamped:.3}"));
    }
    // PressureSmudgeRate switch. Krita `kis_colorsmudgeop.cpp:198-199`:
    //   `const qreal smudgeRate = m_smudgeRateOption.isChecked() ? ... : 1.0;`
    //   `const qreal maxSmudgeRate = m_smudgeRateOption.strengthValue();`
    // So unchecked → full rate (1.0) and the max strength is NOT gated.
    if px.bool("PressureSmudgeRate") == Some(false) {
        cs.smudge_rate = 1.0;
        report
            .mapped_fields
            .push("smudge rate unchecked (PressureSmudgeRate=false -> 1.0)".to_owned());
    }

    // ColorRateValue (0..=1) scalar (Krita `strengthValue` of the ColorRate
    // option); ColorRate sensors/curves are mapped below with curve strength
    // normalized to 1.0 so `colorsmudge/strategy.rs` applies this scalar exactly once. Live
    // Krita 6.0.2.1 check (black bg + white fg): `ColorRateValue=0` + non-zero
    // curve still deposits ~0 ink (`27_inkp_25`, `memileo 07`); `ColorRateValue=1`
    // + `UseCurve=false` deposits with `cr=1` (`23_i_wet_paint`).
    // ColorRateValue (0..=1) scalar; ColorRate sensors/curves are mapped below.
    if let Some(v) = px.f32("ColorRateValue") {
        let clamped = v.clamp(0.0, 1.0);
        cs.color_rate = clamped;
        report
            .mapped_fields
            .push(format!("color rate: {clamped:.3}"));
    }
    // PressureColorRate gates the color rate (Krita: `isChecked() ?
    // computeSizeLikeValue(info) : 0.0`).
    if px.bool("PressureColorRate") == Some(false) {
        cs.color_rate = 0.0;
        report
            .mapped_fields
            .push("color rate gated off (PressureColorRate=false)".to_owned());
    }

    // SmudgeRadiusVersion + SmudgeRadiusValue (Krita KisSmudgeRadiusOptionData.cpp:
    // version < 2 stores percentages 0..300 and divides by 100.0; max is 1.0 for
    // NewEngine and 3.0 for Legacy).
    let radius_version = px
        .get("SmudgeRadiusVersion")
        .and_then(|t| t.trim().parse::<i32>().ok())
        .unwrap_or(1);
    if let Some(raw) = px.f32("SmudgeRadiusValue") {
        let scaled = if radius_version < 2 { raw / 100.0 } else { raw };
        let max_rad = if cs.use_new_engine { 1.0 } else { 3.0 };
        cs.smudge_radius = scaled.clamp(0.0, max_rad);
        report.mapped_fields.push(format!(
            "smudge radius: {:.3} (v{radius_version})",
            cs.smudge_radius
        ));
    }
    // PressureSmudgeRadius gates the radius (Krita `kis_colorsmudgeop.cpp:172`:
    // `isChecked() ? computeSizeLikeValue(info) : 0.0`).
    if px.bool("PressureSmudgeRadius") == Some(false) {
        cs.smudge_radius = 0.0;
        report
            .mapped_fields
            .push("smudge radius gated off (PressureSmudgeRadius=false -> 0.0)".to_owned());
    }

    // PaintThickness scalar + mode (KisPaintThicknessOptionData.cpp:13-20:
    // 0 = RESERVED -> OVERLAY, 1 = OVERWRITE, 2 = OVERLAY).
    if let Some(v) = px.f32("PaintThicknessValue") {
        let clamped = v.clamp(0.0, 1.0);
        cs.paint_thickness = clamped;
        report
            .mapped_fields
            .push(format!("paint thickness: {clamped:.3}"));
    }
    if let Some(raw) = px.get("PaintThicknessThicknessMode") {
        cs.paint_thickness_mode = match raw.trim() {
            "1" => PaintThicknessMode::Overwrite,
            _ => PaintThicknessMode::Overlay,
        };
        report.mapped_fields.push(format!(
            "paint thickness mode: {:?}",
            cs.paint_thickness_mode
        ));
    }

    // MergedPaint: OverlayMode checkbox. Krita `KisSmudgeOverlayModeOptionData::read`
    // (`plugins/paintops/colorsmudge/KisSmudgeOverlayModeOptionData.cpp:14`) reads
    // `setting->getBool("MergedPaint", false)` (default false at `.h:21`). It is
    // passed to Mask/MaskLegacy/Stamp (`WithOverlay`) at `kis_colorsmudgeop.cpp:93-110`
    // and ignored by `StrategyLightness` (`:87-90`).
    if let Some(on) = px.bool("MergedPaint") {
        cs.overlay_mode = on;
        report
            .mapped_fields
            .push(format!("smudge overlay mode: {on}"));
    }

    // ---- pressure/sensor curves for the four smudge-specific options --------
    // Krita `kis_colorsmudgeop.cpp:172,197-199`: each option is
    // `isChecked ? params.scalar * sizeLikeValue : fallback`. The scalars live
    // in `ColorSmudgeParams`, so the curve's own strength is forced to 1.0 here
    // (avoids a double multiplication). PaintThickness's own gate (`m_useCurve`
    // on `PaintThicknessUseCurve`) is mapped by `map_curve_option_params_into`
    // into `opt.use_curve` (`KisCurveOption.cpp:106`).
    let mut curves = ColorSmudgeCurves::default();
    for (opt_name, slot) in [
        ("SmudgeRate", 0usize),
        ("ColorRate", 1),
        ("SmudgeRadius", 2),
        ("PaintThickness", 3),
    ] {
        let explicit_on = px.bool(&format!("Pressure{opt_name}"));
        let opt = match slot {
            0 => &mut curves.smudge_rate,
            1 => &mut curves.color_rate,
            2 => &mut curves.smudge_radius,
            _ => &mut curves.paint_thickness,
        };
        if let Some(on) = explicit_on {
            opt.is_checked = on;
            if !on {
                opt.sensors.clear();
            }
        }
        if super::options::map_curve_option_params_into(opt, px.params, opt_name, "") {
            report.mapped_fields.push(format!("{opt_name} dynamics"));
        }
        // `Pressure<Opt>` is authoritative (same rule as dynamics_section.rs):
        // a residual `<Sensor><Opt>` flag must not re-enable a disabled option.
        if explicit_on == Some(false) {
            opt.is_checked = false;
            opt.sensors.clear();
        }
        // The scalar slider already carries the magnitude; the curve is a pure
        // 0..=1 multiplier.
        opt.strength = 1.0;
    }

    (cs, curves)
}
