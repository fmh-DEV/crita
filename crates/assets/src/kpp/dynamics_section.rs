//! Curve/sensor + color-dynamics + option-invariant section of `map_preset_xml`.
//! Extracted mechanically (same order, same `mark_consumed` calls).

use super::*;

pub(super) fn map_curve_and_color_dynamics(
    px: &PresetParams<'_, '_>,
    p: &mut PixelBrushParams,
    report: &mut KppImportReport,
) {
    // ---- curve options (real prefix params) ------------------------------
    // Each option maps sensors + curve from `<Sensor><Opt>` / `<Opt>UseCurve`…
    for (opt_name, target) in [
        ("Size", OptSlot::Size),
        ("Opacity", OptSlot::Opacity),
        ("Flow", OptSlot::Flow),
        ("Spacing", OptSlot::Spacing),
        ("Ratio", OptSlot::Ratio),
        ("Softness", OptSlot::Softness),
        ("Rotation", OptSlot::Rotation),
        ("Scatter", OptSlot::Scatter),
        ("Sharpness", OptSlot::Sharpness),
    ] {
        // Krita's on/off flag for a curve option is `Pressure<Opt>` (e.g.
        // `PressureSize`), NOT the sensor blob or the default. `PixelBrushParams`
        // defaults Size dynamics ON (`with_pressure_default`), so a preset with
        // `PressureSize=false` must explicitly turn it OFF — otherwise the brush
        // maps its size as pressure-driven when Krita shows the checkbox clear.
        let explicit_on = px
            .get(&format!("Pressure{opt_name}"))
            .map(|t| t == "1" || t.eq_ignore_ascii_case("true"));
        if let Some(on) = explicit_on {
            let opt = slot_mut(p, target);
            opt.is_checked = on;
            if !on {
                // A disabled option carries no active sensor/curve.
                opt.sensors.clear();
            }
            report.mapped_fields.push(format!(
                "{opt_name} dynamics {}",
                if on { "on" } else { "off" }
            ));
        }
        if map_curve_option_params(px.params, p, opt_name, target) {
            report.mapped_fields.push(format!("{opt_name} dynamics"));
        }
        // Legacy element form `<Size isChecked=… curve=…>`.
        if px.get(&format!("{opt_name}Strength")).is_none() {
            if let Some(node) = px
                .doc
                .descendants()
                .find(|n| n.tag_name().name() == opt_name)
            {
                let opt = slot_mut(p, target);
                apply_curve_option(node, opt, opt_name);
                report.mapped_fields.push(format!("{opt_name} dynamics"));
            }
        }
        // `Pressure<Opt>=false` is authoritative: a residual `<Sensor><Opt>`
        // flag (e.g. `DrawingAngleSize="1"`) must NOT re-enable the option via
        // `map_curve_option_params`/`apply_curve_option` (which set
        // `is_checked = true` when they see any active sensor). Krita treats
        // `Pressure<Opt>` as the master switch, so re-assert OFF last.
        if explicit_on == Some(false) {
            let opt = slot_mut(p, target);
            opt.is_checked = false;
            opt.sensors.clear();
        }
    }
    // ---- Color dynamics (Krita KisColorfulBrush / KisHSVOption / ...) ------
    // These engine options (ColorDynamics: darken/mix/hsv/sat/val) are tested
    // in the brush-engine, so map the real `.kpp` keys instead of only
    // reporting them. Same authoritativeness rule as the OptSlot loop:
    // `Pressure<Opt>` is the master switch (false => clear sensors), and the
    // `<Opt>Sensor` blob / `<Sensor><Opt>` flags fill sensors via the shared
    // `map_curve_option_params_into`. Krita spells the HSV families with single
    // letters: `h` (Hue -> hsv), `s` (Saturation -> sat), `v` (Value -> val);
    // legacy `Hue`/`Saturation`/`Value` are accepted as fallbacks.
    for (master, aliases, slot) in [
        ("PressureDarken", &["Darken"][..], ColorDynSlot::Darken),
        ("PressureMix", &["Mix"][..], ColorDynSlot::Mix),
        ("Pressureh", &["h", "Hue"][..], ColorDynSlot::Hsv),
        ("Pressures", &["s", "Saturation"][..], ColorDynSlot::Sat),
        ("Pressurev", &["v", "Value"][..], ColorDynSlot::Val),
    ] {
        let on = px.bool(master);
        // Try each alias; the first whose keys are present (or the primary)
        // drives the mapping. `map_curve_option_params_into` is a no-op-safe
        // function: it returns false when none of the option keys exist.
        let mut mapped = false;
        for opt in aliases {
            let target = color_dyn_slot_mut(p, slot);
            if map_curve_option_params_into(target, px.params, opt, "") {
                mapped = true;
                break;
            }
        }
        let target = color_dyn_slot_mut(p, slot);
        if let Some(on) = on {
            target.is_checked = on;
            if !on {
                // Master switch OFF => no sensor/curve (a residual sensor must
                // not re-enable it, same as OptSlot).
                target.sensors.clear();
            }
            report.mapped_fields.push(format!(
                "color dynamics {} {}",
                slot.label(),
                if on { "on" } else { "off" }
            ));
        } else if mapped {
            report
                .mapped_fields
                .push(format!("color dynamics {}", slot.label()));
        }
    }

    // ---- option invariants (contract) -----------------------------------
    // Opacity's scalar lives ONLY in `p.opacity` (OpacityValue, norm01); its
    // curve option must stay a pure 0..1 multiplier (strength pinned to 1.0) so
    // `PressureOpacity=true` never applies the base a second time. Mirrors
    // `params.rs` / `engine` / the UI tests.
    p.opacity_option.strength = 1.0;
    p.opacity_option.strength_min = 0.0;
    p.opacity_option.strength_max = 1.0;
    // Flow's strength IS its base (0..1, already normalized above).
    p.flow_option.strength = p.flow_option.strength.clamp(0.0, 1.0);
    // Scatter range is 0..5 (500 %) on BOTH the primary and the masked brush.
    ensure_scatter_range(&mut p.scatter_option);
    ensure_scatter_range(&mut p.masked_brush.scatter_option);

    // Mirror (a `MirrorOption`, not a plain CurveOption): its checkbox is
    // `PressureMirror` (master switch); the horizontal/vertical axes ride along.
    {
        let as_bool = |t: &str| t == "1" || t.eq_ignore_ascii_case("true");
        // Map the Mirror curve/sensors first (a preset with a Mirror curve but no
        // explicit `PressureMirror` must import its dynamics), THEN re-impose
        // `PressureMirror` as the master switch (same rule as the OptSlot loop:
        // `false` clears sensors and keeps `is_checked=false`).
        map_curve_option_params_into(&mut p.mirror_option.option, px.params, "Mirror", "");
        if let Some(on) = px.get("PressureMirror").map(as_bool) {
            p.mirror_option.option.is_checked = on;
            if !on {
                p.mirror_option.option.sensors.clear();
            }
        }
        if let Some(v) = px.get("HorizontalMirrorEnabled").map(as_bool) {
            p.mirror_option.enable_horizontal = v;
        }
        if let Some(v) = px.get("VerticalMirrorEnabled").map(as_bool) {
            p.mirror_option.enable_vertical = v;
        }
    }
    // Scatter axes of the primary brush (defaults are both ON; Krita writes
    // `Scattering/AxisX` / `Scattering/AxisY` only when the preset changes them).
    if let Some(v) = px.bool("Scattering/AxisX") {
        p.scatter_x = v;
        report.mapped_fields.push("scatter axis X".to_owned());
    }
    if let Some(v) = px.bool("Scattering/AxisY") {
        p.scatter_y = v;
        report.mapped_fields.push("scatter axis Y".to_owned());
    }
    // Spacing anisotropy (Krita `Spacing/Isotropic`): false = anisotropic
    // ellipse (default), true = same step on both axes.
    if let Some(v) = px.bool("Spacing/Isotropic") {
        p.isotropic_spacing = v;
        report.mapped_fields.push(format!("isotropic spacing {v}"));
    }
}
