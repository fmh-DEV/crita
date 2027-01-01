use super::super::*;

#[test]
fn texture_subtract_mode_carves_grain_into_the_dab() {
    // SK2-06 uses TexturingMode=1 (SUBTRACT) with a high-contrast grain map:
    // the dark texels carve coverage out of the dab (reducing the average
    // coverage of the footprint), while the light texels leave it intact.
    // A neutral texture (strength 0) must leave the dab untouched. This
    // proves the importer+motor route the real SUBTRACT mode into the dab
    // (the old index mapping misread 1 as SUBTRACT already, but 2/3 were
    // wrongly Darken/Lighten; here we pin the actual coverage effect).
    use crita_brush_engine::{
        Image, PixelBrush, PixelBrushParams, Rgba, Texture, TexturePattern, TexturingMode,
    };

    // Mean alpha over the dab footprint (pixels the PLAIN dab covers).
    let mean_footprint = |strength: f32, footprint: &[(usize, usize)]| -> f32 {
        let tex = Texture {
            enabled: true,
            mode: TexturingMode::Subtract,
            strength,
            scale: 1.0,
            contrast: 1.53,
            neutral_point: 0.5,
            pattern: TexturePattern::Checker,
            ..Texture::default()
        };
        let mut p = PixelBrushParams {
            size: 24.0,
            opacity: 1.0,
            color: Rgba::BLACK,
            texture: tex,
            ..Default::default()
        };
        p.tip.auto_spacing = false;
        let mut img = Image::new(80, 80, Rgba::TRANSPARENT);
        let brush = PixelBrush::new(p);
        brush.dab(&mut img, 40.0, 40.0, 1.0);
        let mut sum = 0.0;
        for &(x, y) in footprint {
            sum += img.data[y * img.width + x].a;
        }
        sum / footprint.len() as f32
    };

    // Footprint = pixels the plain (strength 0) dab actually covers.
    let tex0 = Texture {
        enabled: true,
        mode: TexturingMode::Subtract,
        strength: 0.0,
        ..Texture::default()
    };
    let mut p0 = PixelBrushParams {
        size: 24.0,
        opacity: 1.0,
        color: Rgba::BLACK,
        texture: tex0,
        ..Default::default()
    };
    p0.tip.auto_spacing = false;
    let mut plain = Image::new(80, 80, Rgba::TRANSPARENT);
    let b0 = PixelBrush::new(p0);
    b0.dab(&mut plain, 40.0, 40.0, 1.0);
    let mut footprint = Vec::new();
    for y in 0..80 {
        for x in 0..80 {
            // Solid interior only (excludes the AA edge).
            if plain.data[y * 80 + x].a > 0.98 {
                footprint.push((x, y));
            }
        }
    }
    assert!(
        footprint.len() > 150,
        "footprint cobriu o dab: {}",
        footprint.len()
    );

    let carved = mean_footprint(1.0, &footprint);
    let neutral = mean_footprint(0.0, &footprint);
    assert!(
        carved < neutral - 0.15,
        "SUBTRACT + alto contraste cava o grão (média caiu: {carved} vs {neutral})"
    );
    assert!(
        (neutral - 1.0).abs() < 1e-3,
        "strength 0 mantém o dab intacto (média ~1: {neutral})"
    );
}

#[test]
fn opacity_option_strength_stays_one_with_pressure_opacity() {
    // OpacityValue=0.5 + PressureOpacity=true: the base lives in `p.opacity`
    // only; the curve option stays a pure 0..1 multiplier (strength 1.0), so
    // the base is never applied twice.
    let xml = r#"<Preset paintopid="paintbrush" name="O">
            <param name="OpacityValue" type="float">0.5</param>
            <param name="PressureOpacity" type="bool">true</param>
            <param name="OpacityUseCurve" type="bool">true</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("O")).unwrap();
    assert!((p.opacity - 0.5).abs() < 1e-6, "opacity {}", p.opacity);
    assert_eq!(p.opacity_option.strength, 1.0, "strength pinned to 1.0");
    assert_eq!(p.opacity_option.strength_min, 0.0);
    assert_eq!(p.opacity_option.strength_max, 1.0);
}

#[test]
fn flow_value_0_255_stays_normalized() {
    // FlowValue=128 (0..255) must normalize to ~128/255, never overwrite
    // `flow_option.strength` with a value > 1.0.
    let xml = r#"<Preset paintopid="paintbrush" name="F">
            <param name="FlowValue" type="float">128</param>
            <param name="PressureFlow" type="bool">true</param>
            <param name="FlowUseCurve" type="bool">true</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("F")).unwrap();
    assert!(
        (p.flow_option.strength - 128.0 / 255.0).abs() < 1e-6,
        "flow strength {} (esperado {})",
        p.flow_option.strength,
        128.0 / 255.0
    );
    assert!(p.flow_option.strength <= 1.0);
}

#[test]
fn scatter_strength_max_stays_5_on_primary_and_masked() {
    // Even with a low ScatterValue the range must stay 0..500 % on both the
    // primary and the masked brush.
    let xml = r#"<Preset paintopid="paintbrush" name="S">
            <param name="PressureScatter" type="bool">true</param>
            <param name="ScatterValue" type="float">0.33</param>
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureScatter" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterValue" type="float">0.33</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("S")).unwrap();
    assert_eq!(p.scatter_option.strength_max, 5.0);
    assert_eq!(p.masked_brush.scatter_option.strength_max, 5.0);
    assert!((p.scatter_option.strength - 0.33).abs() < 1e-6);
}

#[test]
fn single_letter_typos_are_not_swallowed_by_known_groups() {
    // Keys starting with lowercase h/s/v were silently absorbed by the old
    // 1-letter KNOWN_GROUPS prefixes; they must now surface as unmapped.
    let xml = r#"<Preset paintopid="paintbrush" name="Typos">
            <param name="hardness_typo" type="float">1</param>
            <param name="scatter_typo" type="float">1</param>
            <param name="version_typo" type="int">1</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (_, rep) = map_preset_xml(xml, &mut cat, Some("Typos")).unwrap();
    for k in ["hardness_typo", "scatter_typo", "version_typo"] {
        assert!(
            rep.unmapped_keys.iter().any(|u| u == k),
            "{k} deveria estar em unmapped_keys: {:?}",
            rep.unmapped_keys
        );
    }
    // The legitimate HSV color-dynamics family keys are recognized (exact,
    // not via a 1-letter prefix), and a bare `h`/`s`/`v` typo is gone from
    // recognition (so it would surface too).
    let ok = r#"<Preset paintopid="paintbrush" name="Ok">
            <param name="hValue" type="float">1</param>
            <param name="vSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"/>]]></param>
            <param name="Pressureh" type="bool">false</param>
            <param name="paintop" type="string"><![CDATA[paintbrush]]></param>
        </Preset>"#;
    let (_, rep2) = map_preset_xml(ok, &mut cat, Some("Ok")).unwrap();
    assert!(rep2.unmapped_keys.is_empty(), "{:?}", rep2.unmapped_keys);
}

#[test]
fn consumed_key_sharing_a_known_prefix_is_not_unsupported() {
    // `ColorSource/Type` is consumed (mapped) while `ColorSource` itself is
    // an unported feature group. The consumed key must not turn into an
    // unsupported/ unmapped entry.
    let xml = r#"<Preset paintopid="paintbrush" name="C">
            <param name="ColorSource/Type" type="string"><![CDATA[plain]]></param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (_, rep) = map_preset_xml(xml, &mut cat, Some("C")).unwrap();
    assert!(
        !rep.unmapped_keys.iter().any(|k| k == "ColorSource/Type"),
        "chave consumida em unmapped: {:?}",
        rep.unmapped_keys
    );
}

#[test]
fn predefined_size_is_scale_times_natural_tip_diameter() {
    // Real-world bug: a predefined `.gbr` brush imported at ~9 px because the
    // size used the DEFAULT 24 instead of the tip's natural width × scale.
    // Create a 40x20 grayscale `.gbr`, index it, and import a preset that
    // references it with scale=0.5 → size must be 40*0.5 = 20 (width), not
    // 24*0.5 = 12.
    let dir = std::env::temp_dir().join("crita_scale_predef_test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tip_path = dir.join("chisel.gbr");
    let px: Vec<u8> = (0..(40 * 20)).map(|i| (i % 256) as u8).collect();
    let gbr = crate::format::tests::gbr_bytes(40, 20, 1, 10, &px);
    std::fs::write(&tip_path, &gbr).unwrap();

    let mut cat = Catalog::default();
    cat.index_single_file(&tip_path, Some(crate::AssetKind::BrushTip), &[])
        .unwrap();

    let xml = r#"<Preset paintopid="paintbrush" name="Predef">
            <param name="brush_definition" type="string"><![CDATA[<Brush type="gbr_brush" filename="chisel.gbr" scale="0.5" spacing="0.1" BrushVersion="2"/>]]></param>
        </Preset>"#;
    let (p, rep) = map_preset_xml(xml, &mut cat, Some("Predef")).unwrap();
    assert!(
        rep.warnings.is_empty(),
        "tip should resolve: {:?}",
        rep.warnings
    );
    assert_eq!(p.brush_type, BrushType::Predefined);
    assert_eq!(
        (p.sampled.bitmap.width, p.sampled.bitmap.height),
        (40, 20),
        "tip decoded at natural size"
    );
    assert!(
        (p.size - 20.0).abs() < 0.01,
        "size = width × scale = 20, got {}",
        p.size
    );

    // Missing tip: warning emitted and size falls back (no panic, no 1x1
    // natural scale producing 0).
    let miss = r#"<Preset paintopid="paintbrush" name="Miss">
            <param name="brush_definition" type="string"><![CDATA[<Brush type="gbr_brush" filename="nope.gbr" scale="0.5"/>]]></param>
        </Preset>"#;
    let (pm, rm) = map_preset_xml(miss, &mut cat, Some("Miss")).unwrap();
    assert!(rm.warnings.iter().any(|w| w.contains("not found")));
    assert!(pm.size >= 1.0, "fallback size sane: {}", pm.size);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn brush_version_1_doubles_predefined_scale_only() {
    let dir = std::env::temp_dir().join("crita_brush_version_scale_test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tip_path = dir.join("chisel.gbr");
    let px: Vec<u8> = (0..(40 * 20)).map(|i| (i % 256) as u8).collect();
    let gbr = crate::format::tests::gbr_bytes(40, 20, 1, 10, &px);
    std::fs::write(&tip_path, &gbr).unwrap();

    let mut cat = Catalog::default();
    cat.index_single_file(&tip_path, Some(crate::AssetKind::BrushTip), &[])
        .unwrap();

    let make_xml = |version_attr: &str| {
        format!(
            r#"<Preset paintopid="paintbrush" name="Predef">
            <param name="brush_definition" type="string"><![CDATA[<Brush type="gbr_brush" filename="chisel.gbr" scale="0.5" {version_attr}/>]]></param>
        </Preset>"#
        )
    };
    for (attr, expected) in [
        (r#"BrushVersion="1""#, 40.0),
        (r#"BrushVersion="2""#, 20.0),
        ("", 40.0),
    ] {
        let xml = make_xml(attr);
        let (p, rep) = map_preset_xml(&xml, &mut cat, Some("Predef")).unwrap();
        assert!(rep.warnings.is_empty(), "{attr}: {:?}", rep.warnings);
        assert_eq!(p.brush_type, BrushType::Predefined);
        assert!(
            (p.size - expected).abs() < 0.01,
            "{attr}: expected size {expected}, got {}",
            p.size
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pressure_texture_strength_switch_is_mapped() {
    // `PressureTexture/Strength/` is the Texture Strength master switch in
    // real presets; it must be honoured and recognized (not unmapped).
    let on = r#"<Preset paintopid="paintbrush" name="T">
            <param name="Texture/Pattern/Enabled" type="bool">true</param>
            <param name="Texture/Pattern/PatternFileName" type="string">p.png</param>
            <param name="PressureTexture/Strength/" type="bool">true</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, rep) = map_preset_xml(on, &mut cat, Some("T")).unwrap();
    assert!(p.texture_option.is_checked, "switch ON → texture option ON");
    assert!(!rep
        .unmapped_keys
        .iter()
        .any(|k| k.starts_with("PressureTexture")));

    let off = r#"<Preset paintopid="paintbrush" name="T">
            <param name="Texture/Pattern/Enabled" type="bool">true</param>
            <param name="Texture/Pattern/PatternFileName" type="string">p.png</param>
            <param name="PressureTexture/Strength/" type="bool">false</param>
        </Preset>"#;
    let (p2, _) = map_preset_xml(off, &mut cat, Some("T")).unwrap();
    assert!(
        !p2.texture_option.is_checked,
        "switch OFF → texture option OFF"
    );

    // OFF with a RESIDUAL active sensor: `map_curve_option_params_into`
    // would set `is_checked = true` from the sensor, so the switch must be
    // re-imposed after it (clearing the sensors too).
    let off_sensor = r#"<Preset paintopid="paintbrush" name="T">
            <param name="Texture/Pattern/Enabled" type="bool">true</param>
            <param name="Texture/Pattern/PatternFileName" type="string">p.png</param>
            <param name="PressureTexture/Strength/" type="bool">false</param>
            <param name="Texture/Strength/Sensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"><curve>0,0;1,1;</curve></params>]]></param>
        </Preset>"#;
    let (p3, _) = map_preset_xml(off_sensor, &mut cat, Some("T")).unwrap();
    assert!(
        !p3.texture_option.is_checked,
        "switch OFF vence o sensor residual"
    );
    assert!(
        p3.texture_option.sensors.is_empty(),
        "sensores limpos quando OFF: {:?}",
        p3.texture_option.sensors
    );
}

#[test]
fn texturing_mode_unsupported_modes_are_reported() {
    let one = |idx: i32| {
        let xml = format!(
            r#"<Preset paintopid="paintbrush" name="M">
                    <param name="Texture/Pattern/Enabled" type="bool">true</param>
                    <param name="Texture/Pattern/PatternFileName" type="string">p.png</param>
                    <param name="Texture/Pattern/TexturingMode" type="int">{idx}</param>
                </Preset>"#
        );
        let mut cat = Catalog::default();
        let (p, rep) = map_preset_xml(&xml, &mut cat, Some("M")).unwrap();
        (p.texture.mode, rep)
    };
    // Every mode `apply_texture` implements is reported as supported (all 16):
    // ColorDodge=6 and Lightness=2 used to be reported, but their alpha effect
    // is modeled (`apply_texture` has a real arm for each) and `memileo 01`
    // needs Hard Mix Softer=11 accepted.
    for idx in 0..16 {
        let (mode, rep) = one(idx);
        assert!(mode.is_supported(), "idx {idx} deve ser suportado");
        assert!(
            !rep.unsupported_fields
                .iter()
                .any(|f| f.contains("TexturingMode")),
            "idx {idx} não deveria ser reportado: {:?}",
            rep.unsupported_fields
        );
    }
    // A representative subset keeps the explicit-name check readable.
    for idx in [1, 0, 7, 11, 15] {
        let (mode, rep) = one(idx);
        assert!(mode.is_supported(), "idx {idx} deve ser suportado");
        assert!(
            !rep.unsupported_fields
                .iter()
                .any(|f| f.contains("TexturingMode")),
            "idx {idx} não deveria ser reportado: {:?}",
            rep.unsupported_fields
        );
    }
}

#[test]
fn spacing_isotropic_is_imported_and_consumed() {
    let iso = r#"<Preset paintopid="paintbrush" name="I">
            <param name="SpacingValue" type="float">1</param>
            <param name="Spacing/Isotropic" type="bool">true</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, rep) = map_preset_xml(iso, &mut cat, Some("I")).unwrap();
    assert!(p.isotropic_spacing, "Spacing/Isotropic=true importado");
    assert!(
        !rep.unmapped_keys.iter().any(|k| k == "Spacing/Isotropic"),
        "chave consumida: {:?}",
        rep.unmapped_keys
    );

    let aniso = r#"<Preset paintopid="paintbrush" name="A">
            <param name="Spacing/Isotropic" type="bool">false</param>
        </Preset>"#;
    let (p2, _) = map_preset_xml(aniso, &mut cat, Some("A")).unwrap();
    assert!(!p2.isotropic_spacing, "Isotropic=false → anisotrópico");
    assert!(
        !PixelBrushParams::default().isotropic_spacing,
        "default off"
    );

    // Masked brush spacing isotropy.
    let m = r#"<Preset paintopid="paintbrush" name="M">
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/Spacing/Isotropic" type="bool">true</param>
        </Preset>"#;
    let (pm, _) = map_preset_xml(m, &mut cat, Some("M")).unwrap();
    assert!(pm.masked_brush.isotropic_spacing);
}

#[test]
fn masked_flow_master_switch_is_consumed() {
    // `MaskingBrush/Preset/PressureFlow` gates the masked Flow curve option;
    // it must be consumed (not left unmapped) and honoured.
    let xml = r#"<Preset paintopid="paintbrush" name="MF">
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureFlow" type="bool">false</param>
            <param name="MaskingBrush/Preset/FlowValue" type="float">0.5</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, rep) = map_preset_xml(xml, &mut cat, Some("MF")).unwrap();
    assert!(
        !p.masked_brush.flow_option.use_curve,
        "switch off → no curve"
    );
    assert!(
        !rep.unmapped_keys.iter().any(|k| k.contains("PressureFlow")),
        "{:?}",
        rep.unmapped_keys
    );
}

#[test]
fn hsv_dynamics_off_and_on_are_mapped_not_reported() {
    // Krita `KisHSVOption`: h/s/v + Pressureh/Pressures/Pressurev, mapped
    // into color_dynamics.hsv/sat/val. OFF => options disabled, no HSV
    // unsupported entry, no unmapped keys.
    let off = r#"<Preset paintopid="paintbrush" name="Off">
            <param name="Pressureh" type="bool">false</param>
            <param name="Pressures" type="bool">false</param>
            <param name="Pressurev" type="bool">false</param>
            <param name="hValue" type="float">1</param>
            <param name="sSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"/>]]></param>
            <param name="vUseCurve" type="bool">true</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, rep) = map_preset_xml(off, &mut cat, Some("Off")).unwrap();
    assert!(
        rep.unmapped_keys.is_empty(),
        "off unmapped: {:?}",
        rep.unmapped_keys
    );
    assert!(
        !rep.unsupported_fields
            .iter()
            .any(|f| f.contains("Hue/Saturation/Value")),
        "off não reporta HSV: {:?}",
        rep.unsupported_fields
    );
    assert!(!p.color_dynamics.hsv.is_checked, "hsv OFF");
    assert!(
        !p.color_dynamics.sat.is_checked,
        "sat OFF (residual sSensor ignorado)"
    );
    assert!(!p.color_dynamics.val.is_checked, "val OFF");
    assert!(p.color_dynamics.hsv.sensors.is_empty());

    // ON with an hSensor blob => hsv checked + sensor loaded, NOT reported.
    let on = r#"<Preset paintopid="paintbrush" name="On">
            <param name="Pressureh" type="bool">true</param>
            <param name="hSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"><curve>0,0;1,1;</curve></params>]]></param>
        </Preset>"#;
    let (p2, rep2) = map_preset_xml(on, &mut cat, Some("On")).unwrap();
    assert!(p2.color_dynamics.hsv.is_checked, "hsv ON");
    assert_eq!(p2.color_dynamics.hsv.sensors.len(), 1, "hSensor carregado");
    assert_eq!(p2.color_dynamics.hsv.sensors[0].id, SensorId::Pressure);
    assert!(
        !rep2
            .unsupported_fields
            .iter()
            .any(|f| f.contains("Hue/Saturation/Value")),
        "ON não reporta HSV (mapeado): {:?}",
        rep2.unsupported_fields
    );
    assert!(!rep2
        .unmapped_keys
        .iter()
        .any(|k| k == "Pressureh" || k == "hSensor"));
}

#[test]
fn darken_and_mix_are_mapped_with_master_switch() {
    // ON: Darken/Mix checked + sensors loaded; not reported.
    let on = r#"<Preset paintopid="paintbrush" name="DM">
            <param name="PressureDarken" type="bool">true</param>
            <param name="DarkenSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"/>]]></param>
            <param name="PressureMix" type="bool">true</param>
            <param name="MixValue" type="float">0.5</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, rep) = map_preset_xml(on, &mut cat, Some("DM")).unwrap();
    assert!(p.color_dynamics.darken.is_checked);
    assert!(p.color_dynamics.mix.is_checked);
    assert!(!p.color_dynamics.darken.sensors.is_empty());
    assert!(
        !rep.unsupported_fields
            .iter()
            .any(|f| f.contains("Darken") || f.contains("Mix")),
        "mapeados não reportados: {:?}",
        rep.unsupported_fields
    );
    assert!(rep.unmapped_keys.is_empty(), "{:?}", rep.unmapped_keys);

    // OFF with a residual sensor: master switch re-imposes OFF (clears).
    let off = r#"<Preset paintopid="paintbrush" name="DM">
            <param name="PressureDarken" type="bool">false</param>
            <param name="DarkenSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"/>]]></param>
            <param name="PressureMix" type="bool">false</param>
        </Preset>"#;
    let (p2, _) = map_preset_xml(off, &mut cat, Some("DM")).unwrap();
    assert!(
        !p2.color_dynamics.darken.is_checked,
        "Darken OFF vence sensor"
    );
    assert!(
        p2.color_dynamics.darken.sensors.is_empty(),
        "sensores limpos"
    );
    assert!(!p2.color_dynamics.mix.is_checked, "Mix OFF");
}

#[test]
fn color_dynamics_value_range_is_0_1() {
    // Krita 5 writes Darken/Mix/h/s/v `Value` in 0..1 (real-preset scan:
    // Darken/Mix = 1.0; h/s/v within 0.18..1.0). Lock that these import
    // verbatim (no unexpected normalization) so a future 0..255 regression
    // would surface here.
    let xml = r#"<Preset paintopid="paintbrush" name="CD">
            <param name="PressureDarken" type="bool">true</param>
            <param name="DarkenValue" type="float">1</param>
            <param name="PressureMix" type="bool">true</param>
            <param name="MixValue" type="float">1</param>
            <param name="Pressureh" type="bool">true</param>
            <param name="hValue" type="float">0.18</param>
            <param name="Pressures" type="bool">true</param>
            <param name="sValue" type="float">0.53</param>
            <param name="Pressurev" type="bool">true</param>
            <param name="vValue" type="float">0.48</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("CD")).unwrap();
    let cd = &p.color_dynamics;
    assert!((cd.darken.strength - 1.0).abs() < 1e-6);
    assert!((cd.mix.strength - 1.0).abs() < 1e-6);
    assert!(
        (cd.hsv.strength - 0.18).abs() < 1e-6,
        "hValue {}",
        cd.hsv.strength
    );
    assert!(
        (cd.sat.strength - 0.53).abs() < 1e-6,
        "sValue {}",
        cd.sat.strength
    );
    assert!(
        (cd.val.strength - 0.48).abs() < 1e-6,
        "vValue {}",
        cd.val.strength
    );
    // All within 0..1 (no 0..100 / 0..255 leak).
    for (name, o) in [
        ("darken", &cd.darken),
        ("mix", &cd.mix),
        ("hsv", &cd.hsv),
        ("sat", &cd.sat),
        ("val", &cd.val),
    ] {
        assert!(
            (0.0..=1.0).contains(&o.strength),
            "{name} strength {} fora de 0..1",
            o.strength
        );
    }
}

#[test]
fn rate_reported_as_airbrush_lightness_only_when_active() {
    // Rate is KisRateOption (airbrush), NOT Color dynamics: reported with the
    // "Airbrush: Rate" label only when PressureRate=true. LightnessStrength is
    // only reported when PressureLightnessStrength=true (here absent → silent).
    let xml = r#"<Preset paintopid="paintbrush" name="RL">
            <param name="PressureRate" type="bool">true</param>
            <param name="RateValue" type="float">1</param>
            <param name="LightnessStrengthValue" type="float">1</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (_, rep) = map_preset_xml(xml, &mut cat, Some("RL")).unwrap();
    assert!(
        rep.unsupported_fields.iter().any(|f| f == "Airbrush: Rate"),
        "{:?}",
        rep.unsupported_fields
    );
    assert!(
        !rep.unsupported_fields
            .iter()
            .any(|f| f.contains("Color dynamics")),
        "no 'Color dynamics' labels: {:?}",
        rep.unsupported_fields
    );
    // Lightness switch absent → silent.
    assert!(
        !rep.unsupported_fields
            .iter()
            .any(|f| f.contains("Lightness")),
        "inactive Lightness not reported: {:?}",
        rep.unsupported_fields
    );
}

#[test]
fn airbrush_option_on_and_off_are_mapped_and_consumed() {
    let on = r#"<Preset paintopid="paintbrush" name="AB">
            <param type="internal" name="AirbrushOption/isAirbrushing">true</param>
            <param type="internal" name="AirbrushOption/rate">1000</param>
            <param type="internal" name="PaintOpSettings/ignoreSpacing">true</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, rep) = map_preset_xml(on, &mut cat, Some("AB")).unwrap();
    assert!(p.airbrush.enabled, "AirbrushOption on → enabled");
    // 1000 ms == 1 dab/s (slow): converted ms -> Hz.
    assert!(
        (p.airbrush.rate - 1.0).abs() < 1e-4,
        "rate 1000 ms → 1.0 Hz, veio {}",
        p.airbrush.rate
    );
    assert!(
        p.airbrush.override_spacing,
        "ignoreSpacing → override_spacing"
    );
    for k in [
        "AirbrushOption/isAirbrushing",
        "AirbrushOption/rate",
        "PaintOpSettings/ignoreSpacing",
    ] {
        assert!(
            !rep.unmapped_keys.iter().any(|u| u == k),
            "{k} em unmapped: {:?}",
            rep.unmapped_keys
        );
    }

    // OFF: enabled false, but rate still consumed (no unmapped noise).
    let off = r#"<Preset paintopid="paintbrush" name="AB">
            <param type="internal" name="AirbrushOption/isAirbrushing">false</param>
            <param type="internal" name="AirbrushOption/rate">154</param>
        </Preset>"#;
    let (p2, rep2) = map_preset_xml(off, &mut cat, Some("AB")).unwrap();
    assert!(!p2.airbrush.enabled, "OFF → disabled");
    assert!(
        (p2.airbrush.rate - 1000.0 / 154.0).abs() < 1e-3,
        "rate 154 ms → ~6.49 Hz (mesmo OFF): {}",
        p2.airbrush.rate
    );
    assert!(rep2.unmapped_keys.is_empty(), "{:?}", rep2.unmapped_keys);
}

#[test]
fn airbrush_without_ignore_spacing_defaults_override_spacing_false() {
    // Opaque Brush: AirbrushOption on, no ignoreSpacing key.
    let xml = r#"<Preset paintopid="paintbrush" name="OB">
            <param type="internal" name="AirbrushOption/isAirbrushing">true</param>
            <param type="internal" name="AirbrushOption/rate">100</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("OB")).unwrap();
    assert!(p.airbrush.enabled);
    assert!((p.airbrush.rate - 10.0).abs() < 1e-4, "100 ms -> 10 Hz");
    assert!(
        !p.airbrush.override_spacing,
        "ignoreSpacing ausente -> override_spacing false (Krita default)"
    );
}

#[test]
fn paintopsettings_airbrush_family_is_mapped() {
    let xml = r#"<Preset paintopid="paintbrush" name="PS">
            <param type="internal" name="PaintOpSettings/isAirbrushing">true</param>
            <param type="internal" name="PaintOpSettings/rate">302.3</param>
            <param type="internal" name="PaintOpSettings/ignoreSpacing">false</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, rep) = map_preset_xml(xml, &mut cat, Some("PS")).unwrap();
    assert!(p.airbrush.enabled);
    assert!(
        (p.airbrush.rate - 1000.0 / 302.3).abs() < 1e-2,
        "rate 302.3 ms → ~3.31 Hz, veio {}",
        p.airbrush.rate
    );
    assert!(!p.airbrush.override_spacing);
    assert!(!rep
        .unmapped_keys
        .iter()
        .any(|k| k.starts_with("PaintOpSettings/")));
}

#[test]
fn airbrush_rate_converts_ms_to_hz_and_guards_invalid() {
    let one = |val: &str| {
        let xml = format!(
            r#"<Preset paintopid="paintbrush" name="R">
                    <param type="internal" name="PaintOpSettings/isAirbrushing">true</param>
                    <param type="internal" name="PaintOpSettings/rate">{val}</param>
                </Preset>"#
        );
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(&xml, &mut cat, Some("R")).unwrap();
        p.airbrush.rate
    };
    // 100 ms → 10 Hz.
    assert!((one("100") - 10.0).abs() < 1e-4);
    // 1000 ms → 1 Hz.
    assert!((one("1000") - 1.0).abs() < 1e-4);
    // 0 / negative / NaN → clamped at RATE_MIN (never inf/NaN).
    for bad in ["0", "-5", "NaN", "inf"] {
        let r = one(bad);
        assert!(
            r.is_finite() && (r - crita_brush_engine::AIRBRUSH_RATE_MIN).abs() < 1e-4,
            "rate inválido {bad} → {r}"
        );
    }
}

#[test]
fn airbrush_both_families_consumed_without_unmapped() {
    let xml = r#"<Preset paintopid="paintbrush" name="Both">
            <param type="internal" name="AirbrushOption/isAirbrushing">true</param>
            <param type="internal" name="AirbrushOption/rate">100</param>
            <param type="internal" name="PaintOpSettings/isAirbrushing">true</param>
            <param type="internal" name="PaintOpSettings/rate">100</param>
            <param type="internal" name="PaintOpSettings/ignoreSpacing">true</param>
            <param type="internal" name="AirbrushOption/ignoreSpacing">true</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, rep) = map_preset_xml(xml, &mut cat, Some("Both")).unwrap();
    assert!(p.airbrush.enabled);
    assert!(
        (p.airbrush.rate - 10.0).abs() < 1e-4,
        "rate {}",
        p.airbrush.rate
    );
    assert!(rep.unmapped_keys.is_empty(), "{:?}", rep.unmapped_keys);
}

#[test]
fn legacy_airbrush_rate_stays_hz() {
    let xml = r#"<Preset paintopid="paintbrush" name="Leg">
            <param name="airbrushEnabled" type="bool">true</param>
            <param name="airbrushRate" type="float">15</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("Leg")).unwrap();
    assert!(p.airbrush.enabled);
    assert!(
        (p.airbrush.rate - 15.0).abs() < 1e-4,
        "legado em Hz: {}",
        p.airbrush.rate
    );
}

#[test]
fn scattering_amount_is_recognized_and_does_not_override_scatter_value() {
    // `Scattering/Amount` is internal; `ScatterValue` drives the amount.
    let xml = r#"<Preset paintopid="paintbrush" name="SA">
            <param type="internal" name="ScatterValue">5</param>
            <param type="string" name="Scattering/Amount"><![CDATA[1]]></param>
            <param type="internal" name="Scattering/AxisX">true</param>
            <param type="internal" name="Scattering/AxisY">true</param>
            <param name="PressureScatter" type="bool">true</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, rep) = map_preset_xml(xml, &mut cat, Some("SA")).unwrap();
    assert!(
        (p.scatter_option.strength - 5.0).abs() < 1e-6,
        "ScatterValue=5 → strength 5"
    );
    assert_eq!(p.scatter_option.strength_max, 5.0, "ensure_scatter_range");
    assert!(
        !rep.unmapped_keys.iter().any(|k| k == "Scattering/Amount"),
        "{:?}",
        rep.unmapped_keys
    );
}

#[test]
fn unmapped_param_keys_are_reported() {
    // Any `<param>` key that is neither consumed nor recognized must appear
    // in `report.unmapped_keys` (so silently-ignored keys never hide).
    let xml = r#"<Preset paintopid="paintbrush" name="U">
            <param name="OpacityValue" type="float">0.8</param>
            <param name="UnknownKritaKey" type="int">1</param>
            <param name="AnotherTypoKey" type="string">x</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (_, rep) = map_preset_xml(xml, &mut cat, Some("U")).unwrap();
    assert!(
        rep.unmapped_keys.iter().any(|k| k == "UnknownKritaKey"),
        "UnknownKritaKey não reportada: {:?}",
        rep.unmapped_keys
    );
    assert!(rep.unmapped_keys.iter().any(|k| k == "AnotherTypoKey"));
    // A consumed key must NOT be listed.
    assert!(!rep.unmapped_keys.iter().any(|k| k == "OpacityValue"));
}

#[test]
fn sharpness_softness_and_precision_are_mapped() {
    let xml = r#"<Preset paintopid="paintbrush" name="SP">
            <param name="Sharpness/softness" type="int">88</param>
            <param name="KisPrecisionOption/precisionLevel" type="int">3</param>
            <param name="KisPresisionOption/precisionLevel" type="int">3</param>
            <param name="KisPrecisionOption/AutoPrecisionEnabled" type="bool">true</param>
            <param name="KisPresisionOption/AutoPrecisionEnabled" type="bool">true</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, rep) = map_preset_xml(xml, &mut cat, Some("SP")).unwrap();
    assert_eq!(p.sharpness_softness, 88);
    assert_eq!(p.precision.level, 3);
    assert!(p.precision.auto);
    // BrushPrecision no longer reported unsupported (mapped).
    assert!(!rep.unsupported_fields.iter().any(|f| f == "BrushPrecision"));
    // BOTH the correct and the typo'd prefixes must be fully consumed. The
    // old `contains("cisionOption")` check was WRONG: neither
    // "KisPrecisionOption" nor "KisPresisionOption" contains "cisionOption"
    // (they contain "cisionOption"/"sisionOption"), so it hid the bug.
    assert!(
        !rep.unmapped_keys
            .iter()
            .any(|k| k.starts_with("KisPrecisionOption") || k.starts_with("KisPresisionOption")),
        "chaves de precisão não consumidas: {:?}",
        rep.unmapped_keys
    );
}

#[test]
fn only_typo_precision_keys_still_populate_precision() {
    // A preset that carries ONLY the typo'd `KisPresisionOption/*` keys must
    // still fill `p.precision` (guards against the copy-paste that read
    // `KisPrecisionOption` for `level_typo`).
    let xml = r#"<Preset paintopid="paintbrush" name="TP">
            <param name="KisPresisionOption/precisionLevel" type="int">4</param>
            <param name="KisPresisionOption/AutoPrecisionEnabled" type="bool">true</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, rep) = map_preset_xml(xml, &mut cat, Some("TP")).unwrap();
    assert_eq!(p.precision.level, 4, "level do key com typo");
    assert!(p.precision.auto, "auto do key com typo");
    assert!(
        rep.unmapped_keys.is_empty(),
        "typo keys consumidas: {:?}",
        rep.unmapped_keys
    );
}

#[test]
fn masked_unknown_composite_is_reported() {
    let xml = r#"<Preset paintopid="paintbrush" name="X">
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/MaskingCompositeOp" type="string"><![CDATA[bogus_mode]]></param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (_, rep) = map_preset_xml(xml, &mut cat, Some("X")).unwrap();
    assert!(rep
        .unsupported_fields
        .iter()
        .any(|f| f.contains("MaskingCompositeOp (bogus_mode)")));
}
