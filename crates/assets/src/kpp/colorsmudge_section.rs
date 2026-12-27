//! Color Smudge section of `.kpp` import (`KisColorSmudgeOp` / Krita 6.0.2.1).
//! Called only for `colorsmudge` / `ColorSmudgeOp` presets so Pixel Engine key
//! consumption and audit reports stay untouched.
//!
//! # PaintThickness (Krita 6.0.2.1, proven from source; not mapped yet)
//!
//! - Gate: `KisKritaSensorPack::read` (`KisKritaSensorPack.cpp:120`) sets
//!   `isChecked = !checkable || setting->getBool("Pressure" + id.id())`, so the
//!   switch is the legacy `PressurePaintThickness`, **not** `PaintThicknessUseCurve`
//!   (same trap fixed for `SmudgeRadius` in `d2ce71a`). When unchecked,
//!   `KisPaintThicknessOption::apply` returns `1.0` (identity):
//!   `apply = isChecked ? computeSizeLikeValue(info) : 1.0` (`KisPaintThicknessOption.cpp:31-35`).
//! - `PaintThicknessThicknessMode` (`KisPaintThicknessOptionData.cpp:12-22`):
//!   `0 = RESERVED` (falls back to `OVERLAY`), `1 = OVERWRITE`, `2 = OVERLAY`.
//!   `memileo 01` uses `2`.
//! - Only the `KisColorSmudgeStrategyLightness` strategy consumes it, and only
//!   when `brushApplication == LIGHTNESSMAP` (`kis_colorsmudgeop.cpp:81-90`);
//!   it is passed as `m_strategy->updateMask(..., paintThickness)`
//!   (`kis_colorsmudgeop.cpp:181-182`).
//!   - `KisColorSmudgeStrategyLightness::updateMask` (`...Lightness.cpp:110-135`):
//!     when `paintThickness < 1.0`, the normalized tip's gray is rescaled around
//!     127: `gray = 127 + (R - 127) * paintThickness` (per channel), i.e. it
//!     contrast-scales the **lightness** image (the mask itself still comes from
//!     `copyOpacityU8`, i.e. the tip alpha).
//!   - `KisColorSmudgeStrategyLightness::paintDab` (`...Lightness.cpp:170-177`):
//!     `overlayAdjustment = mode == OVERWRITE ? 1.0 : lerp(smudgeRate - 0.01, 1.0, paintThickness)`,
//!     `heightmapOpacity = opacity * overlayAdjustment`, used when blitting the
//!     tip as heightmap (`modulateLightnessByGrayBrush`, `...Lightness.cpp:196`).
//! - With `PaintThicknessValue = 1` and pressure = 1.0 the curve evaluates to
//!   `1.0`, so both effects are the identity (value 1.0 = no thickness change).
//!
//! The `PaintThickness*` / `PressurePaintThickness` keys are intentionally left
//! in `unmapped_keys` until the LightnessMap strategy is ported (CS7b/3).

use crita_brush_engine::{ColorSmudgeCurves, ColorSmudgeParams, PixelBrushParams, SmudgeMode};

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

    // ColorRateValue (0..=1). Intentionally leaves ColorRateUseCurve /
    // ColorRateSensor unconsumed until CS3 curves are wired.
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

    // ---- pressure/sensor curves for the three smudge-specific options ------
    // Krita `kis_colorsmudgeop.cpp:172,197-199`: each option is
    // `isChecked ? params.scalar * sizeLikeValue : fallback`. The scalars live
    // in `ColorSmudgeParams`, so the curve's own strength is forced to 1.0 here
    // (avoids a double multiplication).
    let mut curves = ColorSmudgeCurves::default();
    for (opt_name, slot) in [
        ("SmudgeRate", 0usize),
        ("ColorRate", 1),
        ("SmudgeRadius", 2),
    ] {
        let explicit_on = px.bool(&format!("Pressure{opt_name}"));
        let opt = match slot {
            0 => &mut curves.smudge_rate,
            1 => &mut curves.color_rate,
            _ => &mut curves.smudge_radius,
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
