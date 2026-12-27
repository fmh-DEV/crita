//! Masked Brush (secondary tip) section of `map_preset_xml`.
//! Extracted mechanically (same order, same `mark_consumed` calls).

use super::*;

pub(super) fn map_masked_brush(
    px: &PresetParams<'_, '_>,
    p: &mut PixelBrushParams,
    catalog: &mut Catalog,
    report: &mut KppImportReport,
) {
    // ---- Masked Brush (secondary tip) ------------------------------------
    // Real Krita 5 keys live under `MaskingBrush/*` (`MaskingBrush/Enabled`,
    // `MaskingBrush/MaskingCompositeOp`, `MaskingBrush/UseMasterSize`,
    // `MaskingBrush/MasterSizeCoeff`, and the secondary tip's option params
    // under `MaskingBrush/Preset/*`). Map them faithfully; only options the
    // preset marks on end up `is_checked`.
    if let Some(enabled) = px.bool("MaskingBrush/Enabled") {
        p.masked_brush.enabled = enabled;
        report.mapped_fields.push(format!(
            "masked brush {}",
            if enabled { "on" } else { "off" }
        ));
    }
    if let Some(op) = px.get("MaskingBrush/MaskingCompositeOp") {
        match MaskingCompositeOp::from_krita_id(op) {
            Some(m) => {
                p.masked_brush.composite_op = m;
                report.mapped_fields.push("masked composite".to_owned());
            }
            None => report
                .unsupported_fields
                .push(format!("MaskingBrush/MaskingCompositeOp ({op})")),
        }
    }
    if let Some(v) = px.bool("MaskingBrush/UseMasterSize") {
        p.masked_brush.use_master_size = v;
    }
    if let Some(v) = px.f32("MaskingBrush/MasterSizeCoeff") {
        p.masked_brush.master_size_ratio = v.clamp(0.0, 8.0);
    }
    // Secondary tip definition, size/spacing when present.
    if let Some(inner) = px.get("MaskingBrush/Preset/brush_definition") {
        let mut scratch = krita_import_defaults();
        map_brush_definition(inner, catalog, &mut scratch, report, false, None);
        p.masked_brush.brush_type = scratch.brush_type;
        p.masked_brush.tip = scratch.tip;
        p.masked_brush.sampled = scratch.sampled;
        // The 2nd tip also carries its own diameter/spacing. Keep them so a
        // preset that does NOT set `MaskingBrush/Preset/Size` still uses the tip's
        // real size (when `use_master_size` is off), instead of the 24 default.
        // `MaskingBrush/Preset/Size`/`Spacing` below still override when present.
        p.masked_brush.size = scratch.size.max(0.5);
        p.masked_brush.spacing = scratch.spacing.clamp(0.01, 5.0);
        report.mapped_fields.push("masked brush tip".to_owned());
    }
    if let Some(v) = px.f32("MaskingBrush/Preset/Size") {
        p.masked_brush.size = v.max(0.5);
    }
    if let Some(v) = px.f32("MaskingBrush/Preset/Spacing") {
        p.masked_brush.spacing = v.clamp(0.01, 5.0);
    }
    if let Some(v) = px.bool("MaskingBrush/Preset/Spacing/Isotropic") {
        p.masked_brush.isotropic_spacing = v;
    }
    // The secondary tip's dynamic options (Size/Ratio/Rotation/Mirror/Scatter
    // and the always-on Opacity/Flow). Keys are under `MaskingBrush/Preset/`;
    // each is enabled ONLY when the preset's `Pressure<Opt>` flag is true.
    {
        let mbp = "MaskingBrush/Preset/";
        let mparam = |k: &str| -> Option<&str> {
            let full = format!("{mbp}{k}");
            let hit = px
                .params
                .iter()
                .rev()
                .find(|(kk, _)| *kk == full)
                .map(|(_, v)| v.as_str());
            if hit.is_some() {
                mark_consumed(&full);
            }
            hit
        };
        let mas_bool = |t: &str| t == "1" || t.eq_ignore_ascii_case("true");
        // Sub-option on/off from `Pressure<Opt>` (Krita master switch).
        let sub_on = |opt: &str| mparam(&format!("Pressure{opt}")).map(mas_bool);
        // Sizes/ratios etc. each mapped into the masked option.
        type MaskedOpt = (
            &'static str,
            fn(&mut crita_brush_engine::MaskedBrush) -> &mut CurveOption,
        );
        let masked_opts: [MaskedOpt; 5] = [
            ("Size", |mb| &mut mb.size_option),
            ("Ratio", |mb| &mut mb.ratio_option),
            ("Rotation", |mb| &mut mb.rotation_option),
            ("Scatter", |mb| &mut mb.scatter_option),
            ("Opacity", |mb| &mut mb.opacity_option),
        ];
        for (opt, get) in masked_opts {
            // Opacity/Flow are "not checkable": always active. Size/Ratio/
            // Rotation/Scatter are gated by the preset's `Pressure<Opt>` flag.
            let is_not_checkable = opt == "Opacity" || opt == "Flow";
            let on = sub_on(opt);
            // base opacity slider first (avoids a borrow conflict with `target`).
            if opt == "Opacity" {
                if let Some(v) = mparam("OpacityValue").and_then(|t| t.parse::<f32>().ok()) {
                    p.masked_brush.opacity = PresetParams::norm01(v);
                }
            }
            let had_data =
                map_curve_option_params_into(get(&mut p.masked_brush), px.params, opt, mbp);
            let target = get(&mut p.masked_brush);
            if is_not_checkable {
                target.is_checked = true;
                target.strength = 1.0;
                target.strength_min = 0.0;
                target.strength_max = 1.0;
            } else if let Some(on) = on {
                // `Pressure<Opt>` is the master switch.
                target.is_checked = on;
                if !on {
                    target.sensors.clear();
                }
            } else {
                // Krita (`KisKritaSensorPack::read`): a missing `Pressure<Opt>`
                // means the box is UNCHECKED — even when the preset carried a
                // curve/sensor blob for the option. Clear the sensors too so the
                // curve cannot modulate.
                let _ = had_data;
                target.is_checked = false;
                target.sensors.clear();
            }
            // Krita: the Scatter Strength range is 0..5 (500 %); the import must
            // never collapse it back to 1.0.
            if opt == "Scatter" {
                ensure_scatter_range(target);
            }
        }
        // Masked Flow master switch (Krita writes `MaskingBrush/Preset/PressureFlow`).
        // Flow is "not checkable" in the tree, but the switch still gates the
        // curve modulation in real presets; honour it.
        let masked_flow_on = sub_on("Flow");
        // Flow (not checkable in the tree, always active) + its base slider.
        map_curve_option_params_into(&mut p.masked_brush.flow_option, px.params, "Flow", mbp);
        if let Some(on) = masked_flow_on {
            p.masked_brush.flow_option.use_curve = on;
            report.mapped_fields.push(format!(
                "masked flow dynamics {}",
                if on { "on" } else { "off" }
            ));
        }
        p.masked_brush.flow_option.is_checked = true;
        p.masked_brush.flow_option.strength = 1.0;
        p.masked_brush.flow_option.strength_min = 0.0;
        p.masked_brush.flow_option.strength_max = 1.0;
        if let Some(v) = mparam("FlowValue").and_then(|t| t.parse::<f32>().ok()) {
            p.masked_brush.flow = PresetParams::norm01(v);
        }
        // Mirror is a MirrorOption: same flow as the primary brush — map the
        // curve/sensors first, THEN re-impose `PressureMirror` as the master
        // switch (false clears the sensors), and read the axis flags.
        map_curve_option_params_into(
            &mut p.masked_brush.mirror_option.option,
            px.params,
            "Mirror",
            mbp,
        );
        if let Some(on) = sub_on("Mirror") {
            p.masked_brush.mirror_option.option.is_checked = on;
            if !on {
                p.masked_brush.mirror_option.option.sensors.clear();
            }
        }
        if let Some(v) = mparam("HorizontalMirrorEnabled").map(mas_bool) {
            p.masked_brush.mirror_option.enable_horizontal = v;
        }
        if let Some(v) = mparam("VerticalMirrorEnabled").map(mas_bool) {
            p.masked_brush.mirror_option.enable_vertical = v;
        }
        // Scatter axes.
        if let Some(v) = mparam("Scattering/AxisX").map(mas_bool) {
            p.masked_brush.scatter_x = v;
        }
        if let Some(v) = mparam("Scattering/AxisY").map(mas_bool) {
            p.masked_brush.scatter_y = v;
        }
    }
}
