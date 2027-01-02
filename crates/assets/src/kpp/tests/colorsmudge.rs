use super::super::*;
use super::common::*;

#[test]
fn color_rate_silenced_for_pixel_reported_for_smudge() {
    let keys = r#"
        <param name="ColorRateValue" type="float">0.28</param>
        <param name="ColorRateUseCurve" type="bool">true</param>
        <param name="ColorRateSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"/>]]></param>"#;
    // paintbrush → silent (inert leftover; ColorRate is Color Smudge-only).
    let px = format!("<Preset paintopid=\"paintbrush\" name=\"P\">{keys}</Preset>");
    let mut cat = Catalog::default();
    let (_, rep) = map_preset_xml(&px, &mut cat, Some("P")).unwrap();
    assert!(
        !rep.unsupported_fields.iter().any(|f| f == "ColorRate"),
        "pixel: ColorRate silenciado: {:?}",
        rep.unsupported_fields
    );
    assert!(
        !rep.unmapped_keys.iter().any(|k| k.starts_with("ColorRate")),
        "pixel: não unmapped: {:?}",
        rep.unmapped_keys
    );
    // colorsmudge → now mapped (CS6a): neither reported nor unmapped.
    let sm = format!("<Preset paintopid=\"colorsmudge\" name=\"S\">{keys}</Preset>");
    let (_, rep2) = map_preset_xml(&sm, &mut cat, Some("S")).unwrap();
    assert!(
        !rep2.unsupported_fields.iter().any(|f| f == "ColorRate"),
        "smudge: ColorRate agora é mapeado: {:?}",
        rep2.unsupported_fields
    );
    assert!(
        !rep2
            .unmapped_keys
            .iter()
            .any(|k| k.starts_with("ColorRate")),
        "smudge: ColorRate não pode ficar unmapped: {:?}",
        rep2.unmapped_keys
    );
    // ColorRate scalar/curve semantics verified against live Krita 6.0.2.1:
    // - `ColorRateValue=0` + curve active (memileo 07 shape): `cs.color_rate=0`,
    //   `curves.color_rate.is_checked=true`, curve evaluates to 1.0 at p=1, and
    //   `strategy.rs` multiplies scalar × curve → eff_cr = 0 (matches Krita).
    // - `ColorRateValue=1` + `UseCurve=false` (23_i_wet_paint real XML): scalar 1
    //   is preserved and curve `size_like_value` with use_curve=false is 1.
    // - `PressureColorRate=false` (blender puro): `cs.color_rate` forced to 0 and
    //   `is_checked=false`.
    for (label, cr_val, use_curve, pressure_flag, expected_scalar, expected_checked) in [
        ("memileo07_shape", "0", "true", "true", 0.0f32, true),
        ("wet_paint_shape", "1", "false", "true", 1.0, true),
        ("pure_blender_shape", "1", "true", "false", 0.0, false),
    ] {
        let xml = format!(
            r#"<Preset paintopid="colorsmudge" name="{label}">
                <param name="SmudgeRateValue" type="string">1</param>
                <param name="PressureColorRate" type="string">{pressure_flag}</param>
                <param name="ColorRateValue" type="string">{cr_val}</param>
                <param name="ColorRateUseCurve" type="string">{use_curve}</param>
                <param name="ColorRateUseSameCurve" type="string">true</param>
                <param name="ColorRatecommonCurve" type="string">0,0;1,1;</param>
                <param name="ColorRateSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"> <curve>0,0.0562249;1,1;</curve> </params> ]]></param>
            </Preset>"#
        );
        let mut cat = Catalog::default();
        let (imported, _) = map_preset_xml_typed(&xml, &mut cat, Some(label)).unwrap();
        let ImportedPreset::ColorSmudge { params, curves, .. } = imported else {
            panic!("{label}: expected ColorSmudge preset");
        };
        assert!(
            (params.color_rate - expected_scalar).abs() < 1e-6,
            "{label}: color_rate expected {expected_scalar}, got {}",
            params.color_rate
        );
        assert_eq!(
            curves.color_rate.is_checked, expected_checked,
            "{label}: is_checked"
        );
        assert!((curves.color_rate.strength - 1.0).abs() < 1e-6);
    }

    // Other non-pixel engines (who do not map ColorRate) still report it.
    let sp = format!("<Preset paintopid=\"spraybrush\" name=\"R\">{keys}</Preset>");
    let (_, rep3) = map_preset_xml(&sp, &mut cat, Some("R")).unwrap();
    assert!(
        rep3.unsupported_fields.iter().any(|f| f == "ColorRate"),
        "spraybrush: ColorRate ainda reportado: {:?}",
        rep3.unsupported_fields
    );
}

#[test]
fn masked_hard_mix_photoshop_op_imports_not_unsupported() {
    for (op, want) in [
        (
            "hard_mix_photoshop",
            crita_brush_engine::MaskingCompositeOp::HardMix,
        ),
        (
            "hard_mix_softer_photoshop",
            crita_brush_engine::MaskingCompositeOp::HardMixSofter,
        ),
    ] {
        let xml = format!(
            r#"<Preset name="M" paintopid="paintbrush">
                <param name="MaskingBrush/Enabled" type="bool">true</param>
                <param name="MaskingBrush/MaskingCompositeOp" type="string"><![CDATA[{op}]]></param>
            </Preset>"#
        );
        let mut cat = Catalog::default();
        let (p, rep) = map_preset_xml(&xml, &mut cat, Some("M")).unwrap();
        assert_eq!(p.masked_brush.composite_op, want, "{op} mapped");
        assert_ne!(
            p.masked_brush.composite_op,
            crita_brush_engine::MaskingCompositeOp::Multiply
        );
        assert!(
            !rep.unsupported_fields
                .iter()
                .any(|f| f.to_lowercase().contains("composite")),
            "{op} not unsupported: {:?}",
            rep.unsupported_fields
        );
    }
}

#[test]
fn map_preset_xml_typed_dispatches_by_paintop_id() {
    let make = |id: &str| {
        format!(
            r#"<Preset name="T" paintopid="{id}">
                <param name="brush_definition" type="string"><![CDATA[<Brush type="auto_brush" spacing="0.25"><MaskGenerator type="circle" diameter="60" ratio="1" spikes="2"/></Brush>]]></param>
                <param name="OpacityValue" type="float">0.5</param>
            </Preset>"#
        )
    };
    let mut cat = Catalog::default();

    // Pixel
    let (px, _) = map_preset_xml_typed(&make("paintbrush"), &mut cat, Some("T")).unwrap();
    let (px_leg, _) = map_preset_xml(&make("paintbrush"), &mut cat, Some("T")).unwrap();
    assert_eq!(px.engine_id(), "defaultbrush");
    assert!(px.is_supported());
    assert!(px.as_pixel().is_some());
    assert_eq!(px.into_pixel().unwrap().size, px_leg.size);

    // ColorSmudge (both canonical and Krita alias)
    assert!(is_colorsmudge_paintop("colorsmudge"));
    assert!(is_colorsmudge_paintop("ColorSmudgeOp"));
    assert!(paintop_matches_engine(Some("ColorSmudgeOp"), "colorsmudge"));
    assert!(paintop_matches_engine(Some("colorsmudge"), "ColorSmudgeOp"));
    assert!(!paintop_matches_engine(Some("paintbrush"), "colorsmudge"));
    let (cs, _) = map_preset_xml_typed(&make("ColorSmudgeOp"), &mut cat, Some("T")).unwrap();
    let (cs_leg, _) = map_preset_xml(&make("ColorSmudgeOp"), &mut cat, Some("T")).unwrap();
    assert_eq!(cs.engine_id(), "colorsmudge");
    assert!(cs.is_supported());
    assert!(cs.as_pixel().is_none());
    match &cs {
        ImportedPreset::ColorSmudge { params, base, .. } => {
            assert!((params.size - 60.0).abs() < 1e-4, "size {}", params.size);
            assert!(
                (params.opacity - 0.5).abs() < 1e-4,
                "opacity {}",
                params.opacity
            );
            assert!(
                (params.spacing - 0.25).abs() < 1e-4,
                "spacing {}",
                params.spacing
            );
            assert!(
                params.krita_engine,
                "preset colorsmudge importado deve usar krita_engine"
            );
            assert_eq!(base.size, cs_leg.size);
            assert_eq!(base.opacity, cs_leg.opacity);
        }
        other => panic!("esperado ColorSmudge, veio {other:?}"),
    }

    // Unsupported
    let (un, _) = map_preset_xml_typed(&make("spraybrush"), &mut cat, Some("T")).unwrap();
    let (un_leg, _) = map_preset_xml(&make("spraybrush"), &mut cat, Some("T")).unwrap();
    assert_eq!(un.engine_id(), "spraybrush");
    assert!(!un.is_supported());
    assert!(un.as_pixel().is_none());
    assert_eq!(un.into_pixel_or_fallback().size, un_leg.size);
}

#[test]
fn colorsmudge_maps_modes_engines_and_radius_versions() {
    use crita_brush_engine::SmudgeMode;

    let extract = |xml: &str| {
        let mut cat = Catalog::default();
        let (preset, report) = map_preset_xml_typed(xml, &mut cat, Some("CS")).unwrap();
        match preset {
            ImportedPreset::ColorSmudge { params, .. } => (params, report),
            other => panic!("esperado ColorSmudge, veio {other:?}"),
        }
    };

    // 1. Legacy v1 (no SmudgeRadiusVersion → v1 percentages, radius up to 3.0).
    let legacy_v1 = r#"<Preset paintopid="colorsmudge" name="CS">
        <param name="SmudgeRateMode" type="int">1</param>
        <param name="SmudgeRateUseNewEngine" type="bool">false</param>
        <param name="SmudgeRateSmearAlpha" type="bool">false</param>
        <param name="SmudgeRateValue" type="float">0.6</param>
        <param name="ColorRateValue" type="float">0.35</param>
        <param name="SmudgeRadiusValue" type="float">250.0</param>
        <ColorMixMode>pbm</ColorMixMode>
    </Preset>"#;
    let (cs, rep) = extract(legacy_v1);
    assert!(cs.krita_engine);
    assert_eq!(cs.mode, SmudgeMode::Dulling);
    assert!(!cs.use_new_engine);
    assert!(!cs.smear_alpha);
    assert!(
        (cs.smudge_rate - 0.6).abs() < 1e-6,
        "smudge_rate {}",
        cs.smudge_rate
    );
    assert!(
        (cs.max_smudge_rate - 0.6).abs() < 1e-6,
        "max_smudge_rate {}",
        cs.max_smudge_rate
    );
    assert!(
        (cs.color_rate - 0.35).abs() < 1e-6,
        "color_rate {}",
        cs.color_rate
    );
    assert!(
        (cs.smudge_radius - 2.5).abs() < 1e-4,
        "radius {} (v1 divide by 100, legacy allows up to 3.0)",
        cs.smudge_radius
    );
    assert_eq!(cs.color_mix_mode, ColorMixMode::Pbm);
    for key in [
        "SmudgeRateMode",
        "SmudgeRateUseNewEngine",
        "SmudgeRateSmearAlpha",
        "SmudgeRateValue",
        "ColorRateValue",
        "SmudgeRadiusValue",
    ] {
        assert!(
            !rep.unmapped_keys.iter().any(|k| k == key),
            "{key} não deve ficar unmapped: {:?}",
            rep.unmapped_keys
        );
    }

    // 2. NewEngine v2 with an out-of-range radius → clamped to 1.0.
    let new_v2_clamped = r#"<Preset paintopid="colorsmudge" name="CS">
        <param name="SmudgeRadiusVersion" type="int">2</param>
        <param name="SmudgeRadiusValue" type="float">1.5</param>
        <param name="SmudgeRateMode" type="int">0</param>
        <param name="SmudgeRateUseNewEngine" type="bool">true</param>
    </Preset>"#;
    let (cs, _) = extract(new_v2_clamped);
    assert_eq!(cs.mode, SmudgeMode::Smearing);
    assert!(cs.use_new_engine);
    assert!(
        cs.smear_alpha,
        "SmudgeRateSmearAlpha ausente → default true"
    );
    assert!(
        (cs.smudge_radius - 1.0).abs() < 1e-6,
        "radius {} (NewEngine clampa em 1.0)",
        cs.smudge_radius
    );

    // 3. NewEngine v2 inside the range → not divided by 100.
    let new_v2_in_range = r#"<Preset paintopid="colorsmudge" name="CS">
        <param name="SmudgeRadiusVersion" type="int">2</param>
        <param name="SmudgeRadiusValue" type="float">0.45</param>
        <param name="SmudgeRateUseNewEngine" type="bool">true</param>
    </Preset>"#;
    let (cs, _) = extract(new_v2_in_range);
    assert!(
        (cs.smudge_radius - 0.45).abs() < 1e-6,
        "radius {} (v2 não divide por 100)",
        cs.smudge_radius
    );
}

#[test]
fn colorsmudge_pressure_switches_gate_rates() {
    let extract = |xml: &str| {
        let mut cat = Catalog::default();
        let (preset, report) = map_preset_xml_typed(xml, &mut cat, Some("CS")).unwrap();
        match preset {
            ImportedPreset::ColorSmudge { params, .. } => (params, report),
            other => panic!("esperado ColorSmudge, veio {other:?}"),
        }
    };

    // Both switches false: Krita `kis_colorsmudgeop.cpp:198-199` falls back to
    // smudgeRate = 1.0 (and maxSmudgeRate = strengthValue() is never gated),
    // while colorRate falls back to 0.0; `kis_colorsmudgeop.cpp:172` gates the
    // smudge radius to 0.0. All three keys are consumed.
    let gated = r#"<Preset paintopid="colorsmudge" name="CS">
        <param name="SmudgeRateValue" type="float">0.8</param>
        <param name="PressureSmudgeRate" type="bool">false</param>
        <param name="ColorRateValue" type="float">0.5</param>
        <param name="PressureColorRate" type="bool">false</param>
        <param name="SmudgeRadiusValue" type="float">0.4</param>
        <param name="SmudgeRadiusVersion" type="int">2</param>
        <param name="PressureSmudgeRadius" type="bool">false</param>
    </Preset>"#;
    let (params, report) = extract(gated);
    assert_eq!(params.smudge_rate, 1.0, "smudge_rate unchecked -> 1.0");
    assert!(
        (params.max_smudge_rate - 0.8).abs() < 1e-6,
        "max_smudge_rate não é gated: {}",
        params.max_smudge_rate
    );
    assert_eq!(params.color_rate, 0.0, "color_rate gated");
    assert_eq!(params.smudge_radius, 0.0, "smudge_radius gated");
    for key in [
        "PressureSmudgeRate",
        "PressureColorRate",
        "PressureSmudgeRadius",
    ] {
        assert!(
            !report.unmapped_keys.iter().any(|k| k == key),
            "{key} não deve ficar unmapped: {:?}",
            report.unmapped_keys
        );
    }

    // Both switches true → preset values preserved.
    let on = r#"<Preset paintopid="colorsmudge" name="CS">
        <param name="SmudgeRateValue" type="float">0.8</param>
        <param name="PressureSmudgeRate" type="bool">true</param>
        <param name="ColorRateValue" type="float">0.5</param>
        <param name="PressureColorRate" type="bool">true</param>
        <param name="SmudgeRadiusValue" type="float">0.4</param>
        <param name="SmudgeRadiusVersion" type="int">2</param>
        <param name="PressureSmudgeRadius" type="bool">true</param>
    </Preset>"#;
    let (params, _) = extract(on);
    assert!((params.smudge_rate - 0.8).abs() < 1e-6);
    assert!((params.max_smudge_rate - 0.8).abs() < 1e-6);
    assert!((params.color_rate - 0.5).abs() < 1e-6);
    assert!((params.smudge_radius - 0.4).abs() < 1e-6);

    // Switches absent → same as true (values preserved).
    let absent = r#"<Preset paintopid="colorsmudge" name="CS">
        <param name="SmudgeRateValue" type="float">0.8</param>
        <param name="ColorRateValue" type="float">0.5</param>
        <param name="SmudgeRadiusValue" type="float">0.4</param>
        <param name="SmudgeRadiusVersion" type="int">2</param>
    </Preset>"#;
    let (params, _) = extract(absent);
    assert!((params.smudge_rate - 0.8).abs() < 1e-6);
    assert!((params.color_rate - 0.5).abs() < 1e-6);
    assert!((params.smudge_radius - 0.4).abs() < 1e-6);
}

#[test]
fn colorsmudge_maps_pressure_curves_without_double_strength() {
    use crita_brush_engine::SensorId;

    let xml = r#"<Preset paintopid="colorsmudge" name="CS">
        <param name="ColorRateValue" type="float">0.8</param>
        <param name="PressureColorRate" type="bool">true</param>
        <param name="ColorRateUseCurve" type="bool">true</param>
        <param name="ColorRateUseSameCurve" type="bool">true</param>
        <param name="ColorRateValue" type="float">0.8</param>
        <param name="ColorRateSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"> <curve>0,0;0.5,0;1,1;</curve> </params>]]></param>
    </Preset>"#;
    let mut cat = Catalog::default();
    let (preset, report) = map_preset_xml_typed(xml, &mut cat, Some("CS")).unwrap();
    let curves = match preset {
        ImportedPreset::ColorSmudge { curves, .. } => curves,
        other => panic!("esperado ColorSmudge, veio {other:?}"),
    };
    let cr = &curves.color_rate;
    assert!(
        cr.is_checked,
        "PressureColorRate=true deve habilitar a opção"
    );
    assert!(
        (cr.strength - 1.0).abs() < 1e-9,
        "strength forçado a 1.0 (sem dupla multiplicação): {}",
        cr.strength
    );
    // Curve: 0 at p<=0.5, 1 at p=1.
    let at = |p: f32| {
        let mut metrics = crita_brush_engine::StrokeMetrics::new(0);
        let mut sample = crita_brush_engine::PenSample::mouse(0.0, 0.0);
        sample.pressure = p;
        let input = metrics.register_dab(&sample);
        cr.size_like_value(&input, &metrics, true)
    };
    let _ = SensorId::Pressure;
    assert!(at(0.3) < 1e-6, "p=0.3 → 0.0, veio {}", at(0.3));
    assert!(
        (at(1.0) - 1.0).abs() < 1e-6,
        "p=1.0 → 1.0, veio {}",
        at(1.0)
    );
    for key in ["ColorRateValue", "ColorRateSensor", "ColorRateUseCurve"] {
        assert!(
            !report.unmapped_keys.iter().any(|k| k == key),
            "{key} deve ser consumido: {:?}",
            report.unmapped_keys
        );
    }
}

#[test]
fn paint_thickness_keys_are_mapped_to_params_and_curves() {
    use crita_brush_engine::PaintThicknessMode;
    let xml = r#"<Preset paintopid="colorsmudge" name="PT">
        <param name="PaintThicknessValue" type="float">0.8</param>
        <param name="PaintThicknessThicknessMode" type="int">2</param>
        <param name="PressurePaintThickness" type="bool">true</param>
        <param name="PaintThicknessUseCurve" type="bool">false</param>
    </Preset>"#;
    let mut cat = Catalog::default();
    let (preset, rep) = map_preset_xml_typed(xml, &mut cat, Some("PT")).unwrap();
    let ImportedPreset::ColorSmudge { params, curves, .. } = preset else {
        panic!("expected ColorSmudge preset");
    };
    assert!((params.paint_thickness - 0.8).abs() < 1e-5);
    assert_eq!(params.paint_thickness_mode, PaintThicknessMode::Overlay);
    assert!(curves.paint_thickness.is_checked);
    assert!(!curves.paint_thickness.use_curve);
    for key in [
        "PaintThicknessValue",
        "PaintThicknessThicknessMode",
        "PressurePaintThickness",
        "PaintThicknessUseCurve",
    ] {
        assert!(
            !rep.unmapped_keys.iter().any(|k| k == key),
            "{key} must be mapped (not in unmapped_keys): {:?}",
            rep.unmapped_keys
        );
    }

    for (raw_mode, want) in [
        ("1", PaintThicknessMode::Overwrite),
        ("0", PaintThicknessMode::Overlay),
    ] {
        let x = format!(
            r#"<Preset paintopid="colorsmudge" name="PT"><param name="PaintThicknessThicknessMode" type="int">{raw_mode}</param></Preset>"#
        );
        let (p, _) = map_preset_xml_typed(&x, &mut cat, Some("PT")).unwrap();
        let ImportedPreset::ColorSmudge { params, .. } = p else {
            panic!("cs")
        };
        assert_eq!(params.paint_thickness_mode, want);
    }

    let use_curve_xml = r#"<Preset paintopid="colorsmudge" name="PTC">
        <param name="PaintThicknessValue" type="float">0.75</param>
        <param name="PressurePaintThickness" type="bool">true</param>
        <param name="PaintThicknessUseCurve" type="bool">false</param>
        <param name="PaintThicknessSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"> <curve>0,0;1,0;</curve> </params>]]></param>
    </Preset>"#;
    let (p_off, _) = map_preset_xml_typed(use_curve_xml, &mut cat, Some("PTC")).unwrap();
    let ImportedPreset::ColorSmudge {
        params: p_a,
        curves: c_a,
        ..
    } = p_off
    else {
        panic!("cs")
    };
    assert!(!c_a.paint_thickness.use_curve);
    let mut m_a = crita_brush_engine::StrokeMetrics::new(1);
    let pen = crita_brush_engine::PenSample::mouse(0.0, 0.0);
    let inp_a = m_a.register_dab(&pen);
    let mult_a = c_a.paint_thickness.size_like_value(&inp_a, &m_a, true) as f32;
    assert!(
        (p_a.paint_thickness * mult_a - 0.75).abs() < 1e-4,
        "sensor skipped -> 0.75, got {}",
        p_a.paint_thickness * mult_a
    );

    let use_curve_on = use_curve_xml.replace(
        r#""PaintThicknessUseCurve" type="bool">false"#,
        r#""PaintThicknessUseCurve" type="bool">true"#,
    );
    let (p_on, _) = map_preset_xml_typed(&use_curve_on, &mut cat, Some("PTC")).unwrap();
    let ImportedPreset::ColorSmudge { curves: c_b, .. } = p_on else {
        panic!("cs")
    };
    assert!(c_b.paint_thickness.use_curve);
    let mut m_b = crita_brush_engine::StrokeMetrics::new(1);
    let inp_b = m_b.register_dab(&pen);
    let mult_b = c_b.paint_thickness.size_like_value(&inp_b, &m_b, true) as f32;
    assert!(
        mult_b < 0.01,
        "sensor evaluated at use_curve=true -> ~0, got {mult_b}"
    );

    let unchecked_xml = use_curve_xml.replace(
        r#""PressurePaintThickness" type="bool">true"#,
        r#""PressurePaintThickness" type="bool">false"#,
    );
    let (p_un, _) = map_preset_xml_typed(&unchecked_xml, &mut cat, Some("PTC")).unwrap();
    let ImportedPreset::ColorSmudge { curves: c_c, .. } = p_un else {
        panic!("cs")
    };
    assert!(!c_c.paint_thickness.is_checked);
    assert!(c_c.paint_thickness.sensors.is_empty());
}

#[test]
fn colorsmudge_strategy_fallback_is_explicit_and_non_pixel_warning_removed() {
    let make = |paintop: &str, app: &str| {
        format!(
            r#"<Preset paintopid="{paintop}" name="S">
                <param name="brush_definition" type="string"><![CDATA[<Brush type="gbr_brush" filename="missing_tip.gbr" scale="0.5" brushApplication="{app}"/>]]></param>
            </Preset>"#
        )
    };
    let mut cat = Catalog::default();

    // All four brushApplication strategies (0=ALPHAMASK, 1=IMAGESTAMP,
    // 2=LIGHTNESSMAP, 3=GRADIENTMAP) are ported: no strategy fallback warning
    // and no generic non-pixel warning.
    for app in ["0", "1", "2", "3"] {
        let xml = make("colorsmudge", app);
        let (preset, rep) = map_preset_xml_typed(&xml, &mut cat, Some("S")).unwrap();
        assert_eq!(preset.engine_id(), "colorsmudge");
        assert!(
            !rep.unsupported_fields.iter().any(|f| f.contains("strategy")
                || f.contains("KisColorSmudgeStrategy")
                || f.contains("non-pixel")),
            "brushApplication={app} must not report unported strategy/non-pixel: {:?}",
            rep.unsupported_fields
        );
    }

    // Pixel supports LightnessMap itself; unrelated engines still get non-pixel.
    let (_, px_rep) = map_preset_xml_typed(&make("paintbrush", "2"), &mut cat, Some("P")).unwrap();
    assert!(
        !px_rep
            .unsupported_fields
            .iter()
            .any(|f| f.contains("KisColorSmudge")),
        "Pixel brushApplication=LightnessMap must not warn about smudge strategies"
    );
    let (_, spray_rep) =
        map_preset_xml_typed(&make("spraybrush", "0"), &mut cat, Some("X")).unwrap();
    assert!(spray_rep
        .unsupported_fields
        .iter()
        .any(|f| f == "paintop 'spraybrush' (non-pixel)"));
}

#[test]
fn texture_lightness_and_gradient_modes_supported_for_pixel_and_colorsmudge() {
    let make = |paintop: &str, idx: i32| {
        format!(
            r#"<Preset paintopid="{paintop}" name="T">
                <param name="Texture/Pattern/Enabled" type="bool">true</param>
                <param name="Texture/Pattern/PatternFileName" type="string">p.png</param>
                <param name="Texture/Pattern/TexturingMode" type="int">{idx}</param>
            </Preset>"#
        )
    };
    let mut cat = Catalog::default();
    for (idx, want_mode) in [(2, TexturingMode::Lightness), (3, TexturingMode::Gradient)] {
        let (px, px_rep) = map_preset_xml(&make("paintbrush", idx), &mut cat, Some("T")).unwrap();
        assert!(
            !px_rep
                .unsupported_fields
                .iter()
                .any(|f| f.contains("TexturingMode")),
            "Pixel models Lightness/Gradient texture recolor: {:?}",
            px_rep.unsupported_fields
        );
        assert_eq!(px.texture.mode, want_mode);

        // ColorSmudge: Krita's flag-less KisTextureOption coerces Lightness and
        // Gradient to Subtract (`kis_texture_option.cpp:70-76`), which Crita's
        // ColorSmudge engine applies — so neither mode is reported unsupported.
        let (cs, cs_rep) = map_preset_xml(&make("colorsmudge", idx), &mut cat, Some("T")).unwrap();
        assert!(
            !cs_rep
                .unsupported_fields
                .iter()
                .any(|f| f.contains("TexturingMode")),
            "ColorSmudge supports Lightness/Gradient via Krita Subtract coercion (idx {idx}): {:?}",
            cs_rep.unsupported_fields
        );
        assert_eq!(
            cs.texture.mode, want_mode,
            "texture mode metadata preserved"
        );
        assert!(cs_rep.mapped_fields.iter().any(|f| f == "texture mode"));

        // Typed import with a resolvable pattern emits zero warnings AND zero
        // unsupported fields for ColorSmudge at modes 2 and 3.
        let mut dir = std::env::temp_dir();
        dir.push(format!("crita_kpp_texmode_{}_{}", std::process::id(), idx));
        let _ = std::fs::remove_dir_all(&dir);
        let pdir = dir.join("patterns");
        std::fs::create_dir_all(&pdir).unwrap();
        {
            let file = std::fs::File::create(pdir.join("p.png")).unwrap();
            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), 4, 4);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[
                30, 120, 200, 240, 90, 40, 160, 210, 60, 180, 20, 230, 110, 70, 190, 140,
            ])
            .unwrap();
        }
        let (mut real_cat, _) = Catalog::scan(&dir);
        let (tp, trep) =
            map_preset_xml_typed(&make("colorsmudge", idx), &mut real_cat, Some("T")).unwrap();
        let ImportedPreset::ColorSmudge { base, .. } = tp else {
            panic!("expected ColorSmudge typed preset for idx {idx}");
        };
        assert_eq!(base.texture.mode, want_mode);
        assert!(base.texture.enabled);
        assert!(
            trep.unsupported_fields.is_empty(),
            "no unsupported_fields for colorsmudge TexturingMode {idx}: {:?}",
            trep.unsupported_fields
        );
        assert!(
            trep.warnings.is_empty(),
            "no warnings at all: {:?}",
            trep.warnings
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Hard Mix Softer (11) IS modeled by apply_texture in ColorSmudge too.
    let (_, cs_hm) = map_preset_xml(&make("colorsmudge", 11), &mut cat, Some("T")).unwrap();
    assert!(
        !cs_hm
            .unsupported_fields
            .iter()
            .any(|f| f.contains("TexturingMode")),
        "ColorSmudge models HardMixSofter alpha via apply_texture: {:?}",
        cs_hm.unsupported_fields
    );
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    super::super::resolve::base64_decode(s)
}

fn b64encode(data: &[u8]) -> String {
    const ALPH: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPH[((n >> 18) & 63) as usize] as char);
        out.push(ALPH[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            ALPH[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPH[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn tiny_gbr_4x4() -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&32u32.to_be_bytes());
    b.extend_from_slice(&2u32.to_be_bytes());
    b.extend_from_slice(&4u32.to_be_bytes());
    b.extend_from_slice(&4u32.to_be_bytes());
    b.extend_from_slice(&1u32.to_be_bytes());
    b.extend_from_slice(b"GIMP");
    b.extend_from_slice(&15u32.to_be_bytes());
    b.extend_from_slice(b"tip\0");
    b.extend_from_slice(&[
        200u8, 220, 240, 255, 200, 220, 240, 255, 200, 220, 240, 255, 200, 220, 240, 255,
    ]);
    b
}

fn tiny_tex_png() -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), 4, 4);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[90u8; 16]).unwrap();
    }
    out
}

#[test]
fn kpp_with_raw_binary_md5_cdata_imports_cleanly() {
    // Real Krita bug: PatternMD5 stores raw 16-byte MD5 inside CDATA and some
    // hashes contain XML-illegal bytes (0x1b, 0x1d). Must not fail whole XML.
    let xml = "<Preset name=\"MD5 Ctrl\" paintopid=\"colorsmudge\">\
        <param name=\"Texture/Pattern/Enabled\" type=\"bool\">true</param>\
        <param name=\"Texture/Pattern/PatternFileName\" type=\"string\">missing.png</param>\
        <param name=\"Texture/Pattern/PatternMD5\" type=\"string\"><![CDATA[\u{1b}\u{1d}G<Cb]]></param>\
        <param name=\"Texture/Pattern/PatternMD5Sum\" type=\"string\">e2a3f5bb47dc1d3c4362135c6b856f40</param>\
        </Preset>";
    let png_bytes = kpp_png(xml);
    let preset = read_kpp_bytes(&png_bytes).expect("preset chunk read");
    assert!(
        preset.xml.contains("PatternMD5Sum"),
        "clean params preserved"
    );
    assert!(preset.xml.contains("<Preset"), "xml intact");
    assert!(!preset.xml.contains('\u{1b}') && !preset.xml.contains('\u{1d}'));
    let mut cat = Catalog::default();
    let (_preset, rep) = map_preset_xml_typed(&preset.xml, &mut cat, Some("MD5 Ctrl"))
        .expect("roxmltree must accept sanitized Krita preset");
    assert_eq!(rep.paintop_id, "colorsmudge");

    // Clean base64 PatternMD5 without control chars stays byte-identical.
    let clean_b64 = b64encode(&[0x11u8; 16]);
    assert_eq!(b64encode(&base64_decode(&clean_b64).unwrap()), clean_b64);
}

#[test]
fn standalone_kpp_uses_embedded_tip_and_texture_when_catalog_empty() {
    let gbr = tiny_gbr_4x4();
    let tex = tiny_tex_png();
    let tip_b64 = b64encode(&gbr);
    let tex_b64 = b64encode(&tex);
    let brush_xml = "<Brush type=\"gbr_brush\" filename=\"standalone-tip.gbr\" md5sum=\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\" scale=\"2.0\" BrushVersion=\"2\" brushApplication=\"0\" spacing=\"0.25\" useAutoSpacing=\"0\"/>";
    let brush_esc = brush_xml.replace('<', "&lt;").replace('>', "&gt;");
    let xml = format!(
        "<Preset name=\"Standalone\" paintopid=\"colorsmudge\">\
            <resources>\
              <resource name=\"standalone-tip\" md5sum=\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\" filename=\"standalone-tip.gbr\" type=\"brushes\">{tip_b64}</resource>\
              <resource name=\"tex\" md5sum=\"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\" filename=\"standalone-tex.png\" type=\"patterns\">{tex_b64}</resource>\
            </resources>\
            <param name=\"brush_definition\" type=\"string\"><![CDATA[{brush_xml}]]></param>\
            <param name=\"brush_definition_unesc\" type=\"string\">{brush_esc}</param>\
            <param name=\"Texture/Pattern/Enabled\" type=\"bool\">true</param>\
            <param name=\"Texture/Pattern/PatternFileName\" type=\"string\">standalone-tex.png</param>\
            <param name=\"Texture/Pattern/PatternMD5\" type=\"string\"><![CDATA[\u{1b}bad]]></param>\
            <param name=\"Texture/Pattern/PatternMD5Sum\" type=\"string\">bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb</param>\
            <param name=\"SmudgeRateValue\" type=\"float\">0.33</param>\
        </Preset>"
    );
    let png_bytes = kpp_png(&xml);
    let mut cat = Catalog::default();
    let kp = read_kpp_bytes(&png_bytes).expect("read kpp bytes");
    let (preset, rep) = map_preset_xml_typed(&kp.xml, &mut cat, Some("Standalone"))
        .expect("standalone kpp imports");
    match preset {
        ImportedPreset::ColorSmudge { params, base, .. } => {
            assert_eq!(base.brush_type, crita_brush_engine::BrushType::Predefined);
            assert_eq!(base.sampled.bitmap.width, 4, "embedded tip decoded (4x4)");
            assert!(
                (base.size - 8.0).abs() < 1e-4,
                "size from embedded tip * scale: {}",
                base.size
            );
            assert!(base.texture.bitmap.is_some(), "embedded texture decoded");
            assert!((params.smudge_rate - 0.33).abs() < 1e-4);
            assert!(
                !rep.warnings
                    .iter()
                    .any(|w| w.contains("not found in catalog")),
                "embedded resources avoid catalog-miss warnings: {:?}",
                rep.warnings
            );
        }
        other => panic!("expected ColorSmudge, got {other:?}"),
    }
}

#[test]
fn colorsmudge_merged_paint_maps_overlay_mode_without_warnings() {
    let mut cat = Catalog::default();
    for (raw, want) in [("true", true), ("false", false)] {
        let xml = format!(
            r#"<Preset name="CSOverlay" paintopid="colorsmudge">
                <param name="MergedPaint" type="string">{raw}</param>
                <param name="SmudgeRateUseNewEngine" type="string">true</param>
                <param name="SmudgeRateMode" type="string">0</param>
            </Preset>"#
        );
        let (preset, report) = map_preset_xml_typed(&xml, &mut cat, None).unwrap();
        let ImportedPreset::ColorSmudge { params, .. } = preset else {
            panic!("expected ColorSmudge preset");
        };
        assert_eq!(params.overlay_mode, want, "MergedPaint={raw}");
        assert!(
            report
                .mapped_fields
                .iter()
                .any(|f| f == &format!("smudge overlay mode: {want}")),
            "mapped_fields records overlay mode: {:?}",
            report.mapped_fields
        );
        assert!(
            !report.unmapped_keys.iter().any(|k| k == "MergedPaint"),
            "MergedPaint key consumed"
        );
        assert!(
            report.unsupported_fields.is_empty(),
            "{:?}",
            report.unsupported_fields
        );
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    }

    // Default when omitted is false (`KisSmudgeOverlayModeOptionData.h:21`).
    let xml_default = r#"<Preset name="CSNoMerged" paintopid="colorsmudge">
        <param name="SmudgeRateUseNewEngine" type="string">true</param>
    </Preset>"#;
    let (preset, _) = map_preset_xml_typed(xml_default, &mut cat, None).unwrap();
    let ImportedPreset::ColorSmudge { params, .. } = preset else {
        panic!("expected ColorSmudge preset");
    };
    assert!(!params.overlay_mode);
}
