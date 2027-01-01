use super::super::*;
use super::common::*;

#[test]
fn texture_strength_option_maps_without_double_multiply() {
    // Krita 5 `Texture/Strength/*`: base slider = `Texture/Strength/Value`;
    // the curve option carries sensors/curve/useSameCurve/curveMode with its
    // OWN strength pinned to 1.0 (so `texture.strength * dynamic` does not
    // multiply 0.92 by itself).
    let xml = r#"<Preset paintopid="paintbrush" name="T">
            <param name="Texture/Pattern/Enabled" type="bool">true</param>
            <param name="Texture/Strength/Value" type="float">0.92</param>
            <param name="Texture/Strength/UseCurve" type="bool">true</param>
            <param name="Texture/Strength/UseSameCurve" type="bool">false</param>
            <param name="Texture/Strength/curveMode" type="int">2</param>
            <param name="Texture/Strength/Sensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"> <curve>0,0.5;1,0.5;</curve> </params> ]]></param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("T")).unwrap();
    assert!((p.texture.strength - 0.92).abs() < 1e-6, "base slider 0.92");
    assert!(p.texture_option.is_checked, "Strength curva presente");
    assert_eq!(p.texture_option.strength, 1.0, "sem dupla multiplicação");
    assert_eq!(p.texture_option.strength_min, 0.0);
    assert_eq!(p.texture_option.strength_max, 1.0);
    assert!(!p.texture_option.use_same_curve, "UseSameCurve=false");
    assert_eq!(p.texture_option.sensors.len(), 1, "um sensor (pressure)");
    assert!((p.texture_option.common_curve.value(0.5) - 0.5).abs() < 0.1);
}

#[test]
fn masked_brush_maps_real_krita_keys() {
    // Real Krita 5 Masked Brush (SK2-02-like): Brush Tip off, Rotation +
    // Scatter on, Size/Ratio/Mirror off; Size follows the master; dodge.
    let xml = r#"<Preset paintopid="paintbrush" name="SK2">
            <param name="MaskingBrush/Enabled" type="bool">false</param>
            <param name="MaskingBrush/MaskingCompositeOp" type="string"><![CDATA[dodge]]></param>
            <param name="MaskingBrush/UseMasterSize" type="bool">true</param>
            <param name="MaskingBrush/MasterSizeCoeff" type="float">0.306</param>
            <param name="MaskingBrush/Preset/PressureSize" type="bool">false</param>
            <param name="MaskingBrush/Preset/PressureRatio" type="bool">false</param>
            <param name="MaskingBrush/Preset/PressureRotation" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureScatter" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureMirror" type="bool">false</param>
            <param name="MaskingBrush/Preset/RotationUseCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterUseCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/OpacityUseCurve" type="bool">true</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, rep) = map_preset_xml(xml, &mut cat, Some("SK2")).unwrap();
    let mb = &p.masked_brush;
    assert!(!mb.enabled, "Brush Tip OFF");
    assert_eq!(
        mb.composite_op,
        crita_brush_engine::MaskingCompositeOp::ColorDodge
    );
    assert!(mb.use_master_size);
    assert!((mb.master_size_ratio - 0.306).abs() < 1e-6);
    // Only Rotation + Scatter checked; Size/Ratio/Mirror OFF.
    assert!(!mb.size_option.is_checked, "Size OFF");
    assert!(!mb.ratio_option.is_checked, "Ratio OFF");
    assert!(mb.rotation_option.is_checked, "Rotation ON");
    assert!(mb.scatter_option.is_checked, "Scatter ON");
    assert!(!mb.mirror_option.option.is_checked, "Mirror OFF");
    // Opacity "not checkable": always active, use_curve honored.
    assert!(mb.opacity_option.is_checked);
    assert!(mb.opacity_option.use_curve);
    assert!(!rep.unsupported_fields.iter().any(|f| f == "MaskedBrush"));
}

#[test]
fn sensors_from_blob_textual_fallback_does_not_steal_next_curve() {
    // Malformed XML (unclosed `<params` with an invalid attribute value) so
    // the roxmltree pass fails and the textual fallback runs: the first
    // sensor has NO curve and must not take the second sensor's curve.
    let broken = r#"<params id="fuzzy"></params><params id="pressure" x=%><curve>0,0;0.1,1;1,1;</curve></params>"#;
    let parsed = sensors_from_blob(broken);
    assert_eq!(parsed.len(), 2, "dois sensores: {parsed:?}");
    assert_eq!(parsed[0].id, SensorId::FuzzyPerDab);
    assert!(
        parsed[0].curve.is_none(),
        "fuzzy sem <curve> fica None: {:?}",
        parsed[0].curve
    );
    assert_eq!(parsed[1].id, SensorId::Pressure);
    let curve = parsed[1]
        .curve
        .as_ref()
        .expect("pressure tem a própria curva");
    assert!(
        (curve.value(0.1) - 1.0).abs() < 0.05,
        "curva do pressure value(0.1)≈1 ({})",
        curve.value(0.1)
    );
}

#[test]
fn sensors_from_blob_parses_childsensor_is_active() {
    // real Krita 5 `sensorslist` shape uses `<ChildSensor>` (SK2-06). The
    // XML path must accept it AND preserve `is_active="false"` (which the
    // textual fallback used to force to `true`).
    let blob = r#"<!DOCTYPE params><params id="sensorslist">
            <ChildSensor id="pressure" is_active="false"><curve>0,0;1,1;</curve></ChildSensor>
            <ChildSensor id="declination" is_active="true"><curve>0,1;1,0;</curve></ChildSensor>
        </params>"#;
    let parsed = sensors_from_blob(blob);
    assert_eq!(parsed.len(), 2, "{parsed:?}");
    assert_eq!(parsed[0].id, SensorId::Pressure);
    assert!(!parsed[0].active, "pressure is_active=false preservado");
    assert_eq!(parsed[1].id, SensorId::TiltElevation);
    assert!(parsed[1].active, "declination is_active=true");
}

#[test]
fn sensors_from_blob_childsensor_textual_fallback_scopes_curves() {
    // Broken XML → textual fallback with `<ChildSensor>` siblings: the first
    // (fuzzy) has no curve and must not steal pressure's curve; is_active
    // flags are also preserved in the fallback.
    let broken = r#"<ChildSensor id="fuzzy"></ChildSensor><ChildSensor id="pressure" x=%><curve>0,0;0.1,1;1,1;</curve></ChildSensor>"#;
    let parsed = sensors_from_blob(broken);
    assert_eq!(parsed.len(), 2, "{parsed:?}");
    assert_eq!(parsed[0].id, SensorId::FuzzyPerDab);
    assert!(
        parsed[0].curve.is_none(),
        "fuzzy sem curva: {:?}",
        parsed[0].curve
    );
    assert_eq!(parsed[1].id, SensorId::Pressure);
    let c = parsed[1].curve.as_ref().expect("pressure tem curva");
    assert!((c.value(0.1) - 1.0).abs() < 0.05);

    // is_active=false in the textual fallback.
    let broken2 =
        r#"<ChildSensor id='pressure' is_active='0' x=%><curve>0,0;1,1;</curve></ChildSensor>"#;
    let p2 = sensors_from_blob(broken2);
    assert_eq!(p2.len(), 1);
    assert!(!p2[0].active, "is_active=0 no fallback textual");
}

#[test]
fn common_curve_promotion_prefers_active_sensor() {
    // No `commonCurve`, UseSameCurve=true: the promoted curve must come from
    // the ACTIVE sensor (fuzzy), not the inactive one (pressure, listed first).
    let xml = r#"<Preset paintopid="paintbrush" name="C">
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureScatter" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterUseSameCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterSensor" type="string"><![CDATA[<!DOCTYPE params><params id="sensorslist">
                <params id="pressure" is_active="false"><curve>0,1;1,0;</curve></params>
                <params id="fuzzy" is_active="true"><curve>0,0;0.2,1;1,1;</curve></params>
            </params>]]></param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("C")).unwrap();
    let sc = &p.masked_brush.scatter_option;
    assert!(sc.use_same_curve);
    // fuzzy curve: value(0.2) ≈ 1 and value(0.0) ≈ 0; the pressure curve
    // value(0.0) would be 1 — so the two are distinguishable.
    assert!(
        (sc.common_curve.value(0.0) - 0.0).abs() < 0.05,
        "curva promovida é a do sensor ativo (value(0)≈0, veio {})",
        sc.common_curve.value(0.0)
    );
    assert!(
        (sc.common_curve.value(0.2) - 1.0).abs() < 0.05,
        "curva do fuzzy value(0.2)≈1 ({})",
        sc.common_curve.value(0.2)
    );
}

#[test]
fn masked_rotation_fuzzy_only_does_not_activate_pressure() {
    // SK2-03-like: Rotation on, driven by a `fuzzy` sensor blob. In Krita 5
    // `PressureRotation` is the master switch (isChecked), NOT a Pressure
    // sensor — only FuzzyPerDab must be active.
    let xml = r#"<Preset paintopid="paintbrush" name="SK2-03">
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureRotation" type="bool">true</param>
            <param name="MaskingBrush/Preset/RotationValue" type="float">1</param>
            <param name="MaskingBrush/Preset/RotationUseCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/RotationUseSameCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/RotationSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="fuzzy"><curve>0,0;1,1;</curve></params>]]></param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("SK2-03")).unwrap();
    let rot = &p.masked_brush.rotation_option;
    assert!(rot.is_checked, "PressureRotation=true → Rotation ON");
    assert!((rot.strength - 1.0).abs() < 1e-6, "strength = 1.0");
    assert!(
        rot.sensors
            .iter()
            .any(|s| s.id == SensorId::FuzzyPerDab && s.is_active),
        "FuzzyPerDab ativo"
    );
    assert!(
        !rot.sensors.iter().any(|s| s.id == SensorId::Pressure),
        "PressureRotation NÃO vira sensor Pressure: {:?}",
        rot.sensors.iter().map(|s| s.id).collect::<Vec<_>>()
    );
    assert_eq!(rot.sensors.len(), 1, "apenas um sensor: {:?}", rot.sensors);
    assert!(rot.use_same_curve);
    assert!(
        (rot.common_curve.value(0.5) - 0.5).abs() < 0.05,
        "curva comum importada (identidade vinda do blob)"
    );
}

#[test]
fn masked_scatter_preserves_curve_and_500_percent_range() {
    // Scatter 33 %, Strength range 0..500 %, curve with a steep start. Test
    // both curve channels: `ScattercommonCurve` and a `ScatterSensor` blob.
    let common_curve = r#"<Preset paintopid="paintbrush" name="S">
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureScatter" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterValue" type="float">0.33</param>
            <param name="MaskingBrush/Preset/ScatterUseCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterUseSameCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScattercommonCurve" type="string"><![CDATA[0,0;0.1,1;1,1;]]></param>
            <param name="MaskingBrush/Preset/Scattering/AxisX" type="bool">true</param>
            <param name="MaskingBrush/Preset/Scattering/AxisY" type="bool">true</param>
        </Preset>"#;
    let sensor_curve = r#"<Preset paintopid="paintbrush" name="S">
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureScatter" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterValue" type="float">0.33</param>
            <param name="MaskingBrush/Preset/ScatterUseCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterUseSameCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"><curve>0,0;0.1,1;1,1;</curve></params>]]></param>
            <param name="MaskingBrush/Preset/Scattering/AxisX" type="bool">true</param>
            <param name="MaskingBrush/Preset/Scattering/AxisY" type="bool">true</param>
        </Preset>"#;
    for xml in [common_curve, sensor_curve] {
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(xml, &mut cat, Some("S")).unwrap();
        let sc = &p.masked_brush.scatter_option;
        assert!(sc.is_checked, "Scatter ON");
        assert!(
            (sc.strength - 0.33).abs() < 1e-6,
            "strength 0.33 ({})",
            sc.strength
        );
        assert_eq!(sc.strength_max, 5.0, "range 0..500 % preservado");
        assert!(
            p.masked_brush.scatter_x && p.masked_brush.scatter_y,
            "eixos X/Y"
        );
        assert!(sc.use_same_curve);
        assert!(
            (sc.common_curve.value(0.1) - 1.0).abs() < 0.05,
            "curva comum: value(0.1)≈1 ({})",
            sc.common_curve.value(0.1)
        );
        assert!(
            (sc.common_curve.value(0.0) - 0.0).abs() < 0.05,
            "curva comum: value(0)≈0 ({})",
            sc.common_curve.value(0.0)
        );
        assert_eq!(sc.sensors.len(), 1, "um sensor: {:?}", sc.sensors);
        assert_eq!(sc.sensors[0].id, SensorId::Pressure);
        assert!(sc.sensors[0].is_active);
    }
}

#[test]
fn sensor_blob_parses_krita_ids_and_sensorslist() {
    // A `sensorslist` blob with the real Krita ids, single quotes, per-sensor
    // curves and whitespace inside the curves.
    let blob = r#"<!DOCTYPE params><params id="sensorslist">
            <params id="fuzzy"><curve> 0, 0; 0.5, 1; 1, 1; </curve></params>
            <params id='fuzzystroke'><curve>0,0;1,1;</curve></params>
            <params id="ascension"><curve>0,0;1,0.5;</curve></params>
            <params id="declination"><curve>0,0;1,1;</curve></params>
            <params id="pressure" is_active="false"><curve>0,1;1,0;</curve></params>
        </params>"#;
    let parsed = sensors_from_blob(blob);
    let ids: Vec<SensorId> = parsed.iter().map(|s| s.id).collect();
    assert_eq!(
        ids,
        vec![
            SensorId::FuzzyPerDab,
            SensorId::FuzzyPerStroke,
            SensorId::TiltDirection,
            SensorId::TiltElevation,
            SensorId::Pressure,
        ]
    );
    assert!((parsed[0].curve.as_ref().unwrap().value(0.5) - 1.0).abs() < 0.05);
    assert!(!parsed[4].active, "is_active=false respeitado");
    assert!((parsed[4].curve.as_ref().unwrap().value(0.0) - 1.0).abs() < 0.05);

    // Single-sensor blob.
    let one = sensors_from_blob(r#"<params id="fuzzy"><curve>0,0;1,1;</curve></params>"#);
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].id, SensorId::FuzzyPerDab);
    assert_eq!(
        sensor_id_from_blob(r#"<params id='declination'/>"#),
        Some(SensorId::TiltElevation),
        "wrapper lê aspas simples"
    );

    // Legacy aliases.
    assert_eq!(map_sensor_id("fuzzyperdab"), Some(SensorId::FuzzyPerDab));
    assert_eq!(map_sensor_id("fuzzydab"), Some(SensorId::FuzzyPerDab));
    assert_eq!(
        map_sensor_id("fuzzyperstroke"),
        Some(SensorId::FuzzyPerStroke)
    );
    assert_eq!(
        map_sensor_id("tiltdirection"),
        Some(SensorId::TiltDirection)
    );
    assert_eq!(
        map_sensor_id("tiltelevation"),
        Some(SensorId::TiltElevation)
    );

    // Textual fallback when the XML is malformed.
    let broken = r#"<params id=fuzzy><curve>0,0;1,1;</curve>"#;
    let fb = sensors_from_blob(broken);
    assert!(fb.is_empty(), "id sem aspas não é lido: {fb:?}");
}

#[test]
fn masked_mirror_maps_curve_sensors_and_axes() {
    let on = r#"<Preset paintopid="paintbrush" name="M">
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureMirror" type="bool">true</param>
            <param name="MaskingBrush/Preset/MirrorSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="fuzzy"><curve>0,0;1,1;</curve></params>]]></param>
            <param name="MaskingBrush/Preset/HorizontalMirrorEnabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/VerticalMirrorEnabled" type="bool">false</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(on, &mut cat, Some("M")).unwrap();
    let mir = &p.masked_brush.mirror_option;
    assert!(mir.option.is_checked, "PressureMirror=true");
    assert!(mir
        .option
        .sensors
        .iter()
        .any(|s| s.id == SensorId::FuzzyPerDab));
    assert!(!mir
        .option
        .sensors
        .iter()
        .any(|s| s.id == SensorId::Pressure));
    assert!(mir.enable_horizontal);
    assert!(!mir.enable_vertical);

    // PressureMirror=false clears the sensors.
    let off = r#"<Preset paintopid="paintbrush" name="M">
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/Preset/PressureMirror" type="bool">false</param>
            <param name="MaskingBrush/Preset/MirrorSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="fuzzy"><curve>0,0;1,1;</curve></params>]]></param>
        </Preset>"#;
    let (p2, _) = map_preset_xml(off, &mut cat, Some("M")).unwrap();
    assert!(!p2.masked_brush.mirror_option.option.is_checked);
    assert!(p2.masked_brush.mirror_option.option.sensors.is_empty());
}

#[test]
fn legacy_pressure_size_without_sensor_blob_still_works() {
    // Old presets only carry `PressureSize=true` (no SizeSensor blob): the
    // legacy fallback must still activate the Pressure sensor/curve.
    let xml = r#"<Preset paintopid="paintbrush" name="Legacy">
            <param name="PressureSize" type="bool">true</param>
            <param name="SizeValue" type="float">1.0</param>
            <param name="SizeUseCurve" type="bool">true</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("Legacy")).unwrap();
    assert!(p.size_option.is_checked, "Size ON");
    assert!(
        p.size_option
            .sensors
            .iter()
            .any(|s| s.id == SensorId::Pressure && s.is_active),
        "Pressure ativo via fallback legado (sem SizeSensor): {:?}",
        p.size_option
            .sensors
            .iter()
            .map(|s| s.id)
            .collect::<Vec<_>>()
    );
    assert_eq!(p.size_option.sensors.len(), 1);

    // And with a SizeSensor blob, PressureSize must NOT add Pressure.
    let modern = r#"<Preset paintopid="paintbrush" name="Modern">
            <param name="PressureSize" type="bool">true</param>
            <param name="SizeSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="fuzzy"><curve>0,0;1,1;</curve></params>]]></param>
        </Preset>"#;
    let (p2, _) = map_preset_xml(modern, &mut cat, Some("Modern")).unwrap();
    assert_eq!(p2.size_option.sensors.len(), 1);
    assert_eq!(p2.size_option.sensors[0].id, SensorId::FuzzyPerDab);
}

#[test]
fn kpp_roundtrip_loads_masked_brush_from_png_chunk() {
    // Full `.kpp` (PNG with the `preset` text chunk) → read_kpp_bytes →
    // map_preset_xml: the Masked Brush fields must survive the load path.
    let xml = r#"<Preset paintopid="paintbrush" name="SK2-03 Masked">
            <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.03"><MaskGenerator type="circle" diameter="60" ratio="1" spikes="2" hfade="1" vfade="1" antialiasEdges="1"/></Brush>]]></param>
            <param name="MaskingBrush/Enabled" type="bool">true</param>
            <param name="MaskingBrush/MaskingCompositeOp" type="string"><![CDATA[multiply]]></param>
            <param name="MaskingBrush/Preset/PressureSize" type="bool">false</param>
            <param name="MaskingBrush/Preset/PressureRotation" type="bool">true</param>
            <param name="MaskingBrush/Preset/RotationValue" type="float">1</param>
            <param name="MaskingBrush/Preset/RotationUseCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/RotationUseSameCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/RotationSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="fuzzy"><curve>0,0;1,1;</curve></params>]]></param>
            <param name="MaskingBrush/Preset/PressureScatter" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterValue" type="float">0.33</param>
            <param name="MaskingBrush/Preset/ScatterUseSameCurve" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScattercommonCurve" type="string"><![CDATA[0,0;0.1,1;1,1;]]></param>
            <param name="MaskingBrush/Preset/Scattering/AxisX" type="bool">true</param>
            <param name="MaskingBrush/Preset/Scattering/AxisY" type="bool">false</param>
        </Preset>"#;
    let bytes = kpp_png(xml);
    let KppPreset { xml: loaded, name } = read_kpp_bytes(&bytes).unwrap();
    assert_eq!(name, "SK2-03 Masked");
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(&loaded, &mut cat, Some("SK2-03 Masked")).unwrap();
    let mb = &p.masked_brush;
    assert!(mb.enabled);
    assert_eq!(
        mb.composite_op,
        crita_brush_engine::MaskingCompositeOp::Multiply
    );
    assert!(!mb.size_option.is_checked);
    assert!(mb.rotation_option.is_checked);
    assert_eq!(mb.rotation_option.sensors.len(), 1);
    assert_eq!(mb.rotation_option.sensors[0].id, SensorId::FuzzyPerDab);
    assert!(mb.scatter_option.is_checked);
    assert!((mb.scatter_option.strength - 0.33).abs() < 1e-6);
    assert_eq!(mb.scatter_option.strength_max, 5.0);
    assert!(mb.scatter_option.use_same_curve, "UseSameCurve=true");
    assert!(mb.scatter_x);
    assert!(!mb.scatter_y);
}

#[test]
fn sk2_06_imports_ratio_sensors_texture_and_masked_brush() {
    // Verbatim-reduced "c) SK2-06 Sketch Grainy Shader TILT": the visible
    // params of the real .kpp (brush_definition diameter 200, ratio 1,
    // spikes 2, angle 4.71239; tilt/thinning driven by Ratio sensors;
    // TexturingMode=1 == SUBTRACT). Imports must match field-for-field.
    let xml = r#"<Preset name="c) SK2-06 Sketch Grainy Shader TILT " paintopid="paintbrush">
            <param name="brush_definition" type="string"><![CDATA[<Brush spacing="0.1" autoSpacingCoeff="0.39" BrushVersion="2" useAutoSpacing="1" density="1" type="auto_brush" randomness="0" angle="4.71239"> <MaskGenerator antialiasEdges="1" vfade="0.5" diameter="200" spikes="2" ratio="1" type="circle" hfade="0.5" id="default"/> </Brush>]]></param>
            <param name="OpacityValue" type="float">1</param>
            <param name="FlowValue" type="float">1</param>
            <param name="PaintOpAction" type="int">2</param>
            <param name="PressureSize" type="bool">true</param>
            <param name="SizeSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="sensorslist"> <ChildSensor id="pressure"> <curve>0,0;0.236181,0.251256;0.351759,0.58794;0.939698,0.98995;0.959799,0.944724;1,0.221106;</curve> </ChildSensor> <ChildSensor id="declination"> <curve>0,1;0.261307,0.879397;0.427136,0.356784;0.698492,0.145728;</curve> </ChildSensor> </params>]]></param>
            <param name="SizeUseCurve" type="bool">true</param>
            <param name="SizeUseSameCurve" type="bool">false</param>
            <param name="PressureRatio" type="bool">true</param>
            <param name="RatioSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"/>]]></param>
            <param name="RatiocommonCurve" type="string"><![CDATA[0,1;0.231156,0.889448;0.457287,0.452261;1,0.236181;]]></param>
            <param name="RatioUseCurve" type="bool">true</param>
            <param name="RatioUseSameCurve" type="bool">true</param>
            <param name="PressureRotation" type="bool">true</param>
            <param name="RotationSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="sensorslist"> <ChildSensor id="fuzzystroke"> <curve>0,0.462312;1,0.532663;</curve> </ChildSensor> <ChildSensor id="ascension"/> </params>]]></param>
            <param name="RotationUseCurve" type="bool">true</param>
            <param name="RotationUseSameCurve" type="bool">false</param>
            <param name="SpacingValue" type="float">1</param>
            <param name="Spacing/Isotropic" type="bool">false</param>
            <param name="Texture/Pattern/Enabled" type="bool">true</param>
            <param name="Texture/Pattern/PatternFileName" type="string"><![CDATA[Graphite_RealGrain_01.png]]></param>
            <param name="Texture/Pattern/TexturingMode" type="int">1</param>
            <param name="Texture/Pattern/Scale" type="float">1</param>
            <param name="Texture/Pattern/Brightness" type="float">0</param>
            <param name="Texture/Pattern/Contrast" type="float">1.53</param>
            <param name="Texture/Pattern/NeutralPoint" type="float">0.41</param>
            <param name="Texture/Pattern/CutoffPolicy" type="int">0</param>
            <param name="Texture/Pattern/CutoffLeft" type="int">0</param>
            <param name="Texture/Pattern/CutoffRight" type="int">254</param>
            <param name="Texture/Pattern/SoftTexturing" type="bool">false</param>
            <param name="Texture/Pattern/Invert" type="bool">false</param>
            <param name="Texture/Strength/Value" type="float">1</param>
            <param name="Texture/Strength/UseCurve" type="bool">true</param>
            <param name="Texture/Strength/UseSameCurve" type="bool">false</param>
            <param name="Texture/Strength/curveMode" type="int">1</param>
            <param name="Texture/Strength/Sensor" type="string"><![CDATA[<!DOCTYPE params> <params id="sensorslist"> <ChildSensor id="pressure"> <curve>0,0;0.306533,0.20603;0.834171,0.814071;1,1;</curve> </ChildSensor> <ChildSensor id="declination"> <curve>0,0;0.437186,0.115578;1,0.502513;</curve> </ChildSensor> </params>]]></param>
            <param name="MaskingBrush/Enabled" type="bool">false</param>
            <param name="MaskingBrush/MaskingCompositeOp" type="string"><![CDATA[dodge]]></param>
            <param name="MaskingBrush/UseMasterSize" type="bool">true</param>
            <param name="MaskingBrush/MasterSizeCoeff" type="float">0.15881492</param>
            <param name="MaskingBrush/Preset/PressureRotation" type="bool">true</param>
            <param name="MaskingBrush/Preset/RotationSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="fuzzy"/> ]]></param>
            <param name="MaskingBrush/Preset/PressureScatter" type="bool">true</param>
            <param name="MaskingBrush/Preset/ScatterValue" type="float">0.33</param>
            <param name="MaskingBrush/Preset/Scattering/AxisX" type="bool">true</param>
            <param name="MaskingBrush/Preset/Scattering/AxisY" type="bool">true</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, rep) = map_preset_xml(xml, &mut cat, Some("SK2-06")).unwrap();

    // Tip: 200 px circle, ratio 1.0, spikes 2, angle 270° (4.71239 rad),
    // anisotropic spacing (Spacing/Isotropic=false).
    assert!((p.size - 200.0).abs() < 1e-3, "size {}", p.size);
    assert!(
        (p.tip.ratio - 1.0).abs() < 1e-6,
        "tip.ratio {}",
        p.tip.ratio
    );
    assert_eq!(p.tip.spikes, 2);
    assert!(
        (p.tip.angle - 4.71239).abs() < 1e-4,
        "angle {}",
        p.tip.angle
    );
    assert!(p.tip.auto_spacing, "useAutoSpacing=1");
    assert!((p.tip.auto_spacing_coeff - 0.39).abs() < 1e-6);

    // Size dynamics: pressure + declination (tilt), UseSameCurve=false so
    // each sensor keeps its own curve.
    assert!(p.size_option.is_checked, "Size ON");
    assert!(!p.size_option.use_same_curve);
    let size_ids: Vec<_> = p.size_option.sensors.iter().map(|s| s.id).collect();
    assert!(
        size_ids.contains(&SensorId::Pressure),
        "Size pressure: {size_ids:?}"
    );
    assert!(
        size_ids.contains(&SensorId::TiltElevation),
        "Size declination: {size_ids:?}"
    );

    // Ratio: pressure sensor + its own common curve (the tilt-driven thinning).
    assert!(p.ratio_option.is_checked, "Ratio ON");
    assert!(p.ratio_option.use_same_curve);
    assert_eq!(p.ratio_option.sensors.len(), 1);
    assert_eq!(p.ratio_option.sensors[0].id, SensorId::Pressure);
    assert!(
        (p.ratio_option.common_curve.value(0.0) - 1.0).abs() < 0.02,
        "Ratio curve(0)≈1 ({})",
        p.ratio_option.common_curve.value(0.0)
    );
    assert!(
        (p.ratio_option.common_curve.value(1.0) - 0.236181).abs() < 0.05,
        "Ratio curve(1)≈0.236 ({})",
        p.ratio_option.common_curve.value(1.0)
    );

    // Rotation: fuzzystroke + ascension (tilt direction).
    assert!(p.rotation_option.is_checked, "Rotation ON");
    let rot_ids: Vec<_> = p.rotation_option.sensors.iter().map(|s| s.id).collect();
    assert!(
        rot_ids.contains(&SensorId::FuzzyPerStroke),
        "Rotation fuzzystroke: {rot_ids:?}"
    );
    assert!(
        rot_ids.contains(&SensorId::TiltDirection),
        "Rotation ascension: {rot_ids:?}"
    );

    // Texture: SUBTRACT (index 1), scale 1, contrast 1.53, neutral 0.41,
    // cutoff right 254, disabled cutoff; missing pattern in empty catalog disables texture.
    assert!(!p.texture.enabled);
    assert_eq!(
        p.texture.mode,
        crita_brush_engine::TexturingMode::Subtract,
        "TexturingMode=1 == SUBTRACT"
    );
    assert!((p.texture.scale - 1.0).abs() < 1e-6);
    assert!((p.texture.contrast - 1.53).abs() < 1e-6);
    assert!((p.texture.neutral_point - 0.41).abs() < 1e-6);
    assert_eq!(
        p.texture.cutoff_policy,
        crita_brush_engine::CutoffPolicy::Disabled
    );
    assert_eq!(p.texture.cutoff_left, 0);
    assert_eq!(p.texture.cutoff_right, 254);
    assert!(!p.texture.invert);
    // The pattern name is reported (not silently dropped): with an empty
    // catalog the texture cannot resolve, so it warns about the file.
    assert!(
        rep.warnings
            .iter()
            .any(|w| w.contains("Graphite_RealGrain_01.png")),
        "texture pattern name reported: {:?}",
        rep.warnings
    );
    // Texture Strength dynamics: pressure + declination, own curves.
    assert!(p.texture_option.is_checked, "Texture Strength ON");
    let tex_ids: Vec<_> = p.texture_option.sensors.iter().map(|s| s.id).collect();
    assert!(
        tex_ids.contains(&SensorId::Pressure),
        "tex strength pressure: {tex_ids:?}"
    );
    assert!(
        tex_ids.contains(&SensorId::TiltElevation),
        "tex strength declination: {tex_ids:?}"
    );
    // SUBTRACT is modeled, so it is NOT reported unsupported.
    assert!(
        !rep.unsupported_fields
            .iter()
            .any(|f| f.contains("TexturingMode")),
        "SUBTRACT suportado: {:?}",
        rep.unsupported_fields
    );

    // Masked Brush: disabled, dodge, rotation(fuzzy) + scatter 0.33, both axes.
    let mb = &p.masked_brush;
    assert!(!mb.enabled, "Masked Brush OFF");
    assert_eq!(
        mb.composite_op,
        crita_brush_engine::MaskingCompositeOp::ColorDodge
    );
    assert!(mb.use_master_size);
    assert!(
        (mb.master_size_ratio - 0.158_814_92).abs() < 1e-5,
        "master coeff {}",
        mb.master_size_ratio
    );
    assert!(mb.rotation_option.is_checked);
    assert!(mb
        .rotation_option
        .sensors
        .iter()
        .any(|s| s.id == SensorId::FuzzyPerDab));
    assert!(mb.scatter_option.is_checked);
    assert!((mb.scatter_option.strength - 0.33).abs() < 1e-6);
    assert!(mb.scatter_x && mb.scatter_y);

    // Contract: this reduced-SK2-06 fixture has NO key left silently
    // unmapped. (The full preset's only unmapped-adjacent keys are the
    // unported color dynamics, which are explicitly reported instead.)
    assert!(
        rep.unmapped_keys.is_empty(),
        "chaves silenciosamente ignoradas: {:?}",
        rep.unmapped_keys
    );
}
