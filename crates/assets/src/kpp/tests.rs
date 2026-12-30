use super::*;

/// Builds a `.kpp`: a grayscale PNG with a `tEXt` chunk keyword "preset".
fn kpp_png(xml: &str) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), 8, 8);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        enc.add_text_chunk("preset".to_string(), xml.to_string())
            .unwrap();
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[128u8; 64]).unwrap();
    }
    out
}

const PRESET: &str = r#"<Preset name="Ink Brush" paintopid="paintbrush">
        <Opacity>0.8</Opacity>
        <Flow>0.6</Flow>
        <Spacing>10</Spacing>
        <PaintingMode>Wash</PaintingMode>
        <Eraser>false</Eraser>
        <ColorMixMode>spectral</ColorMixMode>
        <Size isChecked="true" useCurve="true" curveMode="0" strength="1.0" curve="0,0;1,1">
            <Pressure isActive="true" curve="0,0;1,1"/>
        </Size>
        <Texture isEnabled="true" textureName="paper.pat">
            <strength>0.4</strength>
            <scale>0.5</scale>
        </Texture>
        <MaskedBrush/>
        <ColorSource>2</ColorSource>
    </Preset>"#;

#[test]
fn header_extracts_paintop_id() {
    let h = read_kpp_header(Path::new("x.kpp"), &kpp_png(PRESET)).unwrap();
    assert_eq!(h.paintop_id.as_deref(), Some("paintbrush"));
    // A preset without paintopid yields None (no panic).
    let h2 = read_kpp_header(Path::new("x.kpp"), &kpp_png("<Preset name=\"N\"></Preset>")).unwrap();
    assert_eq!(h2.paintop_id, None);
}

#[test]
fn missing_antialias_edges_defaults_off() {
    // Krita writes `antialiasEdges` only when ON; a MaskGenerator without it
    // (e.g. the Opaque Brush) must yield `antialias = false`, NOT inherit
    // `BrushTip::default()`'s true.
    let no_aa = r#"<Preset paintopid="paintbrush" name="Opaque">
            <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.03" angle="0.174533"><MaskGenerator type="rect" ratio="0.5" diameter="50" spikes="2" hfade="0.89" vfade="0.89"/></Brush>]]></param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(no_aa, &mut cat, Some("Opaque")).unwrap();
    assert!(!p.tip.antialias, "ausência de antialiasEdges = OFF");

    let aa = r#"<Preset paintopid="paintbrush" name="Eraser">
            <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.1"><MaskGenerator type="circle" diameter="50" ratio="1" spikes="2" hfade="1" vfade="1" antialiasEdges="1"/></Brush>]]></param>
        </Preset>"#;
    let (p2, _) = map_preset_xml(aa, &mut cat, Some("Eraser")).unwrap();
    assert!(p2.tip.antialias, "antialiasEdges=1 = ON");
}

#[test]
fn empty_preset_falls_back_to_krita_import_defaults() {
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(
        r#"<Preset paintopid="paintbrush" name="Empty"></Preset>"#,
        &mut cat,
        Some("Empty"),
    )
    .unwrap();
    let d = krita_import_defaults();
    assert_eq!(
        (
            p.tip.antialias,
            p.tip.auto_spacing,
            p.tip.auto_spacing_coeff,
            p.airbrush.override_spacing
        ),
        (false, false, 1.0, false),
        "defaults Krita ausentes no XML"
    );
    assert_eq!(p.size, d.size);
    assert_eq!(p.spacing, d.spacing);
    assert_eq!(p.color, d.color);
}

#[test]
fn brush_angle_is_read_as_radians_not_degrees() {
    // Krita's `<Brush angle>` is in RADIANS: 0.174533 rad = 10°, 1.5708 = 90°.
    // The parser must store it as-is (previously it did `.to_radians()`, a
    // second conversion that collapsed 10° to ~0.18° — the Opaque Brush bug).
    let xml = r#"<Preset paintopid="paintbrush" name="Opaque">
            <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.03" angle="0.174533"><MaskGenerator type="rect" ratio="0.5" diameter="50" spikes="2" hfade="0.89" vfade="0.89"/></Brush>]]></param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("Opaque")).unwrap();
    assert!(
        (p.tip.angle.to_degrees() - 10.0).abs() < 0.05,
        "angle = 10°, veio {:.2}°",
        p.tip.angle.to_degrees()
    );
}

#[test]
fn pressure_size_false_turns_size_dynamics_off() {
    // Krita's `PressureSize` is the on/off flag. The default params enable
    // Size dynamics, so a preset with `PressureSize=false` (like the Opaque
    // Brush) must end with Size OFF and no sensors — matching Krita.
    let xml = r#"<Preset paintopid="paintbrush" name="Opaque">
            <param name="PressureSize" type="string"><![CDATA[false]]></param>
            <param name="SizeUseCurve" type="string"><![CDATA[true]]></param>
            <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.03"><MaskGenerator type="rect" ratio="0.5" diameter="50" spikes="2" hfade="0.89" vfade="0.89"/></Brush>]]></param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("Opaque")).unwrap();
    assert!(!p.size_option.is_checked, "PressureSize=false desliga Size");
    assert!(
        p.size_option.sensors.is_empty(),
        "sem sensoriamento de pressão"
    );

    // `PressureSize=true` keeps it on, with a single (deduped) Pressure sensor.
    let xml2 = r#"<Preset paintopid="paintbrush" name="Pencil">
            <param name="PressureSize" type="string"><![CDATA[true]]></param>
        </Preset>"#;
    let (p2, _) = map_preset_xml(xml2, &mut cat, Some("Pencil")).unwrap();
    assert!(p2.size_option.is_checked);
    assert_eq!(
        p2.size_option
            .sensors
            .iter()
            .filter(|s| s.id == crita_brush_engine::SensorId::Pressure)
            .count(),
        1,
        "um único sensor de pressão (deduplicado)"
    );
}

#[test]
fn pressure_size_false_survives_residual_sensor_flags() {
    // A residual `<Sensor>` flag (e.g. `DrawingAngleSize="1"`) must NOT
    // re-enable Size when `PressureSize="false"`: Krita's `PressureSize`
    // is the master switch. Regression for the re-assert-OFF ordering.
    let xml = r#"<Preset paintopid="paintbrush" name="Opaque">
            <param name="PressureSize" type="string"><![CDATA[false]]></param>
            <param name="DrawingAngleSize" type="string"><![CDATA[true]]></param>
            <param name="SizeUseCurve" type="string"><![CDATA[true]]></param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("Opaque")).unwrap();
    assert!(
        !p.size_option.is_checked,
        "PressureSize=false vence o sensor residual DrawingAngleSize=1"
    );
    assert!(
        p.size_option.sensors.is_empty(),
        "sem sensores quando PressureSize=false"
    );
}

#[test]
fn softrect_and_gaussrect_derive_shape_and_mask_type() {
    // `type="softrect"` sem `maskType` → Rectangle + Soft.
    let soft = r#"<Preset paintopid="paintbrush" name="S"><param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.1"><MaskGenerator type="softrect" diameter="40" ratio="1" spikes="2" hfade="1" vfade="1"/></Brush>]]></param></Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(soft, &mut cat, Some("S")).unwrap();
    assert_eq!(p.tip.shape, TipShape::Rectangle);
    assert_eq!(p.tip.mask_type, MaskType::Soft);

    // `type="gaussrect"` sem `maskType` → Rectangle + Gaussian.
    let gauss = r#"<Preset paintopid="paintbrush" name="G"><param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.1"><MaskGenerator type="gaussrect" diameter="40" ratio="1" spikes="2" hfade="1" vfade="1"/></Brush>]]></param></Preset>"#;
    let (g, _) = map_preset_xml(gauss, &mut cat, Some("G")).unwrap();
    assert_eq!(g.tip.shape, TipShape::Rectangle);
    assert_eq!(g.tip.mask_type, MaskType::Gaussian);

    // `id="gaussrect"` (sem type/shape/maskType) → Rectangle + Gaussian.
    let by_id = r#"<Preset paintopid="paintbrush" name="I"><param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.1"><MaskGenerator id="gaussrect" diameter="40" ratio="1" spikes="2" hfade="1" vfade="1"/></Brush>]]></param></Preset>"#;
    let (i, _) = map_preset_xml(by_id, &mut cat, Some("I")).unwrap();
    assert_eq!(i.tip.shape, TipShape::Rectangle);
    assert_eq!(i.tip.mask_type, MaskType::Gaussian);

    // `type="rect"` com `maskType="gaussian"` → o explicito vence.
    let explicit = r#"<Preset paintopid="paintbrush" name="E"><param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.1"><MaskGenerator type="rect" maskType="gaussian" diameter="40" ratio="1" spikes="2" hfade="1" vfade="1"/></Brush>]]></param></Preset>"#;
    let (e, _) = map_preset_xml(explicit, &mut cat, Some("E")).unwrap();
    assert_eq!(e.tip.shape, TipShape::Rectangle);
    assert_eq!(e.tip.mask_type, MaskType::Gaussian);
}

#[test]
fn auto_brush_imports_density_and_randomness() {
    // SK2-03-like: `density="0.7"` on the `<Brush>` (not the MaskGenerator),
    // `randomness="0"`.
    let xml = r#"<Preset paintopid="paintbrush" name="SK2-03">
            <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush BrushVersion="2" type="auto_brush" useAutoSpacing="1" autoSpacingCoeff="0.63" angle="1.5708" randomness="0.3" spacing="0.1" density="0.7"><MaskGenerator vfade="0.5" type="circle" ratio="0.32" antialiasEdges="1" spikes="2" id="default" hfade="0.5" diameter="100"/></Brush>]]></param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("SK2-03")).unwrap();
    assert!((p.tip.density - 0.7).abs() < 1e-6, "density 0.7");
    assert!((p.tip.randomness - 0.3).abs() < 1e-6, "randomness 0.3");
    assert!((p.size - 100.0).abs() < 1e-6, "diameter 100");
}

#[test]
fn pressure_spacing_toggles_spacing_option() {
    // `PressureSpacing=true` enables spacing_option; `=false` keeps it off
    // even with a residual sensor flag.
    let on = r#"<Preset paintopid="paintbrush" name="S">
            <param name="PressureSpacing" type="bool">true</param>
            <param name="SpacingUseCurve" type="bool">true</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(on, &mut cat, Some("S")).unwrap();
    assert!(p.spacing_option.is_checked, "PressureSpacing=true liga");

    let off = r#"<Preset paintopid="paintbrush" name="S">
            <param name="PressureSpacing" type="bool">false</param>
            <param name="DrawingAngleSpacing" type="bool">true</param>
        </Preset>"#;
    let (p2, _) = map_preset_xml(off, &mut cat, Some("S")).unwrap();
    assert!(!p2.spacing_option.is_checked, "PressureSpacing=false vence");
    assert!(p2.spacing_option.sensors.is_empty());
}

#[test]
fn texture_offset_and_max_offset_are_distinct() {
    // SK2-03: OffsetX/Y are the slider values; MaximumOffsetX/Y the spread.
    let xml = r#"<Preset paintopid="paintbrush" name="SK2-03">
            <param name="Texture/Pattern/Enabled" type="bool">true</param>
            <param name="Texture/Pattern/OffsetX" type="float">35</param>
            <param name="Texture/Pattern/OffsetY" type="float">121</param>
            <param name="Texture/Pattern/MaximumOffsetX" type="float">256</param>
            <param name="Texture/Pattern/MaximumOffsetY" type="float">256</param>
            <param name="Texture/Pattern/isRandomOffsetX" type="bool">true</param>
            <param name="Texture/Pattern/isRandomOffsetY" type="bool">true</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, rep) = map_preset_xml(xml, &mut cat, Some("SK2-03")).unwrap();
    assert_eq!(p.texture.offset, (35.0, 121.0));
    assert_eq!(p.texture.max_offset, (256.0, 256.0));
    assert!(p.texture.random_offset_x && p.texture.random_offset_y);
    assert!(!rep.unsupported_fields.iter().any(|f| f == "Texture offset"));
}

#[test]
fn legacy_mirror_sharpness_tags_are_not_reported_unsupported() {
    // `Mirror`/`Sharpness` are mapped now; a legacy `<Mirror/>`/`<Sharpness/>`
    // tag must not produce a false positive.
    let xml = r#"<Preset paintopid="paintbrush" name="X">
            <param name="SharpnessValue" type="float">0.5</param>
            <param name="SharpnessUseCurve" type="bool">true</param>
            <Mirror/>
            <Sharpness/>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (_, rep) = map_preset_xml(xml, &mut cat, Some("X")).unwrap();
    assert!(!rep.unsupported_fields.iter().any(|f| f == "Mirror"));
    assert!(!rep.unsupported_fields.iter().any(|f| f == "Sharpness"));
}

#[test]
fn mirror_curve_without_pressure_mirror_is_imported() {
    // A Mirror curve/sensor but NO explicit `PressureMirror`: import the
    // dynamics (sensor active).
    let xml = r#"<Preset paintopid="paintbrush" name="M">
            <param name="MirrorUseCurve" type="bool">true</param>
            <param name="DrawingAngleMirror" type="bool">true</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("M")).unwrap();
    assert!(
        !p.mirror_option.option.sensors.is_empty(),
        "sensor importado"
    );

    // `PressureMirror=false` stays off and clears sensors.
    let xml2 = r#"<Preset paintopid="paintbrush" name="M">
            <param name="MirrorUseCurve" type="bool">true</param>
            <param name="DrawingAngleMirror" type="bool">true</param>
            <param name="PressureMirror" type="bool">false</param>
        </Preset>"#;
    let (p2, _) = map_preset_xml(xml2, &mut cat, Some("M")).unwrap();
    assert!(!p2.mirror_option.option.is_checked);
    assert!(p2.mirror_option.option.sensors.is_empty());
}

#[test]
fn use_auto_spacing_is_read_from_its_own_attribute() {
    // `useAutoSpacing="0"` must NOT enable auto spacing (the old bug read
    // `spacing != 0`), and the coefficient comes from `autoSpacingCoeff`.
    let xml = r#"<Preset paintopid="paintbrush" name="Basic">
            <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.1" useAutoSpacing="0" autoSpacingCoeff="1"><MaskGenerator type="circle" diameter="40" ratio="1" spikes="2" hfade="1" vfade="1"/></Brush>]]></param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("Basic")).unwrap();
    assert!(
        !p.tip.auto_spacing,
        "useAutoSpacing=0 não liga auto spacing"
    );
    assert!((p.spacing - 0.1).abs() < 1e-6);
    assert!((p.tip.auto_spacing_coeff - 1.0).abs() < 1e-6);

    // `useAutoSpacing="1"` enables it, with the real coefficient (0.8 here,
    // NOT the spacing 0.1 — the old bug put spacing in the coeff).
    let xml2 = r#"<Preset paintopid="paintbrush" name="Auto">
            <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.1" useAutoSpacing="1" autoSpacingCoeff="0.8"><MaskGenerator type="circle" diameter="40" ratio="1" spikes="2" hfade="1" vfade="1"/></Brush>]]></param>
        </Preset>"#;
    let (p2, _) = map_preset_xml(xml2, &mut cat, Some("Auto")).unwrap();
    assert!(p2.tip.auto_spacing, "useAutoSpacing=1 liga auto spacing");
    assert!(
        (p2.tip.auto_spacing_coeff - 0.8).abs() < 1e-6,
        "coeff = autoSpacingCoeff"
    );
}

#[test]
fn rect_mask_generator_is_a_rectangle() {
    // Real Krita `.kpp` use `type="rect"` (not "rectangle"), and the
    // soft/gauss rect variants too — all must map to a Rectangle tip.
    for ty in ["rect", "rectangle", "softrect", "gaussrect"] {
        let xml = format!(
            r#"<Preset paintopid="paintbrush" name="R"><param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.1"><MaskGenerator type="{ty}" diameter="40" ratio="1" spikes="2" hfade="1" vfade="1"/></Brush>]]></param></Preset>"#
        );
        let mut cat = Catalog::default();
        let (p, _) = map_preset_xml(&xml, &mut cat, Some("R")).unwrap();
        assert_eq!(
            p.tip.shape,
            TipShape::Rectangle,
            "type=\"{ty}\" -> Rectangle"
        );
    }
}

#[test]
fn composite_op_param_maps_to_brush_mode() {
    let xml = r#"<Preset paintopid="paintbrush" name="M">
            <param name="CompositeOp" type="string">multiply</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (params, report) = map_preset_xml(xml, &mut cat, Some("M")).unwrap();
    assert_eq!(
        params.composite_op,
        crita_brush_engine::BrushCompositeOp::Multiply
    );
    assert!(
        !report
            .unsupported_fields
            .iter()
            .any(|f| f.contains("CompositeOp")),
        "CompositeOp não pode ir para unsupported: {:?}",
        report.unsupported_fields
    );
    assert!(report
        .mapped_fields
        .iter()
        .any(|f| f.starts_with("composite_op")));
    // An unknown id reports unsupported instead.
    let xml2 = r#"<Preset paintopid="paintbrush" name="U">
            <param name="CompositeOp" type="string">not_a_mode</param>
        </Preset>"#;
    let (_, rep2) = map_preset_xml(xml2, &mut cat, Some("U")).unwrap();
    assert!(rep2
        .unsupported_fields
        .iter()
        .any(|f| f.contains("CompositeOp (not_a_mode)")));
}

#[test]
fn paintop_helpers_display_and_engine_match() {
    assert!(is_pixel_paintop("defaultbrush"));
    assert!(is_pixel_paintop("KisBrushOp"));
    assert!(!is_pixel_paintop("colorsmudge"));
    assert_eq!(paintop_display_name("defaultbrush"), "Pixel Engine");
    assert_eq!(paintop_display_name("deformbrush"), "Deform");
    assert_eq!(paintop_display_name("colorsmudge"), "Color Smudge");
    assert_eq!(paintop_display_name("unknownx"), "unknownx");
    // Pixel engine accepts None + pixel ids, rejects other engines.
    assert!(paintop_matches_engine(None, "defaultbrush"));
    assert!(paintop_matches_engine(Some("paintbrush"), "defaultbrush"));
    assert!(!paintop_matches_engine(Some("deformbrush"), "defaultbrush"));
    assert!(!paintop_matches_engine(Some("filter"), "defaultbrush"));
    assert!(!paintop_matches_engine(Some("colorsmudge"), "defaultbrush"));
    // A non-pixel engine accepts only its own id.
    assert!(paintop_matches_engine(Some("colorsmudge"), "colorsmudge"));
    assert!(!paintop_matches_engine(Some("paintbrush"), "colorsmudge"));
}

#[test]
fn header_reads_dims_and_preset_chunk_presence() {
    let png = kpp_png(PRESET);
    let h = read_kpp_header(Path::new("x.kpp"), &png).unwrap();
    assert_eq!((h.width, h.height), (8, 8));
    assert!(h.has_preset_chunk);
}

#[test]
fn reads_preset_xml_and_name() {
    let png = kpp_png(PRESET);
    let p = read_kpp_bytes(&png).unwrap();
    assert_eq!(p.name, "Ink Brush");
    assert!(p.xml.contains("paintbrush"));
}

fn test_crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn raw_png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + data.len());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut body = Vec::with_capacity(4 + data.len());
    body.extend_from_slice(kind);
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend_from_slice(&test_crc32(&body).to_be_bytes());
    out
}

/// Walks PNG chunks (bounds-checked) and returns `(kind, start, end)` spans.
fn png_chunk_spans(png: &[u8]) -> Vec<([u8; 4], usize, usize)> {
    let mut out = Vec::new();
    let mut pos = 8usize;
    while pos + 12 <= png.len() {
        let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
        let kind: [u8; 4] = png[pos + 4..pos + 8].try_into().unwrap();
        let end = pos + 12 + len;
        if end > png.len() {
            break;
        }
        out.push((kind, pos, end));
        pos = end;
        if &kind == b"IEND" {
            break;
        }
    }
    out
}

#[test]
fn read_kpp_reads_text_chunks_after_idat_without_inflating_idat() {
    // Large-ish image payload so decoding IDAT would be non-trivial; the point
    // is that post-IDAT text chunks must still be found with IDAT stripped.
    let side = 256usize;
    let pixels: Vec<u8> = (0..side * side).map(|i| ((i * 37) % 251) as u8).collect();
    let mut base = Vec::new();
    {
        let mut enc = png::Encoder::new(std::io::Cursor::new(&mut base), side as u32, side as u32);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&pixels).unwrap();
    }
    let spans = png_chunk_spans(&base);
    assert!(spans.iter().any(|(k, _, _)| k == b"IDAT"));
    let iend_start = spans.iter().find(|(k, _, _)| k == b"IEND").unwrap().1;

    // Case 1: uncompressed iTXt after IDAT.
    let mut itxt = b"preset".to_vec();
    itxt.extend_from_slice(&[0, 0, 0, 0, 0]);
    itxt.extend_from_slice(PRESET.as_bytes());
    let mut png_itxt = base[..iend_start].to_vec();
    png_itxt.extend_from_slice(&raw_png_chunk(b"iTXt", &itxt));
    png_itxt.extend_from_slice(&base[iend_start..]);
    let p = read_kpp_bytes(&png_itxt).expect("iTXt after IDAT read");
    assert_eq!(p.name, "Ink Brush");
    assert_eq!(p.xml, PRESET);

    // Root `name` extraction must not confuse `templateName` or single quotes.
    let tricky = r#"<Preset templateName="Wrong" paintopid="colorsmudge" name='Right'><param name="name" type="string">not root</param></Preset>"#;
    let png_tricky = kpp_png(tricky);
    let pt = read_kpp_bytes(&png_tricky).expect("single-quoted name read");
    assert_eq!(pt.name, "Right");

    // `<PresetInfo` prefix must never match `<Preset`, and entities fall back
    // to roxmltree decoding (`&amp;` -> `&`).
    assert_eq!(
        preset_root_attr(
            "<PresetInfo name=\"errado\"/><Preset name=\"certo\"/>",
            "name"
        ),
        Some("certo".to_owned())
    );
    assert_eq!(preset_root_attr("<Preset/>", "name"), None);
    let entity_xml = r#"<Preset name="Pen &amp; Ink"/>"#;
    assert_eq!(preset_root_attr(entity_xml, "name"), None);
    assert_eq!(
        preset_name_from_xml(entity_xml).as_deref(),
        Some("Pen & Ink")
    );
    let p_ent = read_kpp_bytes(&kpp_png(entity_xml)).unwrap();
    assert_eq!(p_ent.name, "Pen & Ink");

    // Case 2: tEXt after IDAT as well.
    let mut ttxt = b"preset\0".to_vec();
    ttxt.extend_from_slice(PRESET.as_bytes());
    let mut png_ttxt = base[..iend_start].to_vec();
    png_ttxt.extend_from_slice(&raw_png_chunk(b"tEXt", &ttxt));
    png_ttxt.extend_from_slice(&base[iend_start..]);
    let p2 = read_kpp_bytes(&png_ttxt).expect("tEXt after IDAT read");
    assert_eq!(p2.xml, PRESET);
}

#[test]
fn read_kpp_truncated_or_huge_chunk_len_fails_cleanly() {
    assert!(read_kpp_bytes(b"not a png file").is_err());
    assert!(read_kpp_bytes(b"\x89PNG\r\n\x1a\n").is_err());
    // Signature + IHDR only (no IEND): IEND is synthesized, but missing preset chunk fails cleanly.
    let png = kpp_png(PRESET);
    for cut in [8usize, 20, 33, png.len() / 2, png.len() - 1] {
        let truncated = &png[..cut];
        let _ = read_kpp_bytes(truncated); // must never panic
    }
    // Forged chunk length u32::MAX right after signature.
    let mut forged = b"\x89PNG\r\n\x1a\n".to_vec();
    forged.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
    forged.extend_from_slice(b"iTXt");
    forged.extend_from_slice(&[0u8; 8]);
    assert!(matches!(
        read_kpp_bytes(&forged),
        Err(KppError::NoPreset(_))
    ));
}

#[test]
fn maps_pixel_fields_and_reports_unsupported() {
    let png = kpp_png(PRESET);
    let preset = read_kpp_bytes(&png).unwrap();
    let mut cat = Catalog::default();
    let (params, report) = map_preset_xml(&preset.xml, &mut cat, Some("Ink Brush")).unwrap();
    assert_eq!(report.preset_name, "Ink Brush");
    assert_eq!(report.paintop_id, "paintbrush");
    assert!((params.opacity - 0.8).abs() < 1e-6);
    assert!((params.flow_option.strength - 0.6).abs() < 1e-6);
    assert!((params.spacing - 0.10).abs() < 1e-6);
    assert_eq!(params.color_dynamics.painting_mode, PaintingMode::Wash);
    assert_eq!(params.color_mix_mode, ColorMixMode::Spectral);
    assert!(params.size_option.is_checked);
    assert!(!params.size_option.sensors.is_empty());
    assert!(
        !params.texture.enabled,
        "missing paper.pat must disable texture (no Checker fallback)"
    );
    assert!((params.texture.strength - 0.4).abs() < 1e-6);
    assert!((params.texture.scale - 0.5).abs() < 1e-6);
    // No paper.pat in the (empty) catalog → a warning, texture not resolved.
    assert!(report.warnings.iter().any(|w| w.contains("paper.pat")));
    // Unsupported dynamics are reported.
    assert!(report.unsupported_fields.iter().any(|f| f == "MaskedBrush"));
    assert!(report.unsupported_fields.iter().any(|f| f == "ColorSource"));
    assert!(report
        .mapped_fields
        .iter()
        .any(|f| f.starts_with("opacity")));
}

#[test]
fn malformed_or_missing_preset_is_error() {
    // A PNG without a preset chunk.
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), 4, 4);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[0u8; 16]).unwrap();
    }
    assert!(matches!(read_kpp_bytes(&out), Err(KppError::NoPreset(_))));

    // Bad XML in the preset chunk.
    let png = kpp_png("<Preset><unclosed>");
    let p = read_kpp_bytes(&png).unwrap();
    let mut cat = Catalog::default();
    assert!(matches!(
        map_preset_xml(&p.xml, &mut cat, None),
        Err(KppError::BadXml(_))
    ));
}

#[test]
fn auto_tip_maps_inline_attributes() {
    let xml = r#"<Preset name="A" paintopid="paintbrush">
            <brush_definition ratio="0.5" angle="0.785398" spikes="6" hfade="0.8" vfade="0.7" antialias="true" shape="rectangle"/>
            <Opacity>1.0</Opacity>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _r) = map_preset_xml(xml, &mut cat, None).unwrap();
    assert_eq!(p.brush_type, BrushType::Auto);
    assert!((p.tip.ratio - 0.5).abs() < 1e-6);
    // Krita angle is radians (0.785398 rad = 45°); stored as-is.
    assert!((p.tip.angle - std::f32::consts::FRAC_PI_4).abs() < 1e-5);
    assert_eq!(p.tip.spikes, 6);
    assert_eq!(p.tip.shape, TipShape::Rectangle);
    assert!(p.tip.antialias);
}

#[test]
fn predefined_tip_resolves_from_catalog_by_name() {
    // Catalog a tip named "ink" from a temp dir, then reference it.
    let mut dir = std::env::temp_dir();
    dir.push(format!("crita_kpp_tip_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let tips = dir.join("tips");
    std::fs::create_dir_all(&tips).unwrap();
    let gbr = crate::format::tests::gbr_bytes(4, 4, 1, 25, &[80u8; 16]);
    std::fs::write(tips.join("ink.gbr"), gbr).unwrap();
    let (mut cat, _) = Catalog::scan(&dir);

    let xml = r#"<Preset name="P" paintopid="paintbrush">
            <brush_definition type="gbr" filename="ink.gbr"/>
        </Preset>"#;
    let (p, report) = map_preset_xml(xml, &mut cat, None).unwrap();
    assert_eq!(p.brush_type, BrushType::Predefined);
    assert_eq!(p.sampled.bitmap.width, 4);
    assert!(report.warnings.is_empty(), "resolveu o tip: {report:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A real Krita 5.x `.kpp` XML: `<param name=…>` shape with an escaped
/// inner `brush_definition` XML carrying a `<MaskGenerator>`.
const REAL_PRESET: &str = r#"<Preset paintopid="paintbrush" name="Wet Ink">
        <param name="OpacityValue" type="float">204</param>
        <param name="FlowValue" type="float">0.75</param>
        <param name="PaintOpAction" type="int">2</param>
        <param name="PressureSize" type="bool">true</param>
        <param name="CurveSize" type="string">0,0;1,1</param>
        <param name="SizeUseCurve" type="bool">true</param>
        <param name="SizeCurveMode" type="int">0</param>
        <param name="SizeStrength" type="float">1.0</param>
        <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="auto_brush" spacing="0.15" angle="0.523599"><MaskGenerator type="circle" diameter="40" ratio="0.5" spikes="4" hfade="0.9" vfade="0.8" antialiasEdges="1"/></Brush>]]></param>
        <param name="Texture/Pattern/Enabled" type="bool">true</param>
        <param name="Texture/Pattern/PatternFileName" type="string">paper.pat</param>
        <param name="Texture/Pattern/Strength" type="float">0.4</param>
        <param name="Texture/Pattern/Scale" type="float">0.98</param>
        <param name="Texture/Pattern/TexturingMode" type="int">12</param>
        <param name="Texture/Pattern/SoftTexturing" type="bool">true</param>
        <param name="Texture/Pattern/Brightness" type="float">-0.25</param>
        <param name="Texture/Pattern/Contrast" type="float">1.03</param>
        <param name="Texture/Pattern/NeutralPoint" type="float">0.4</param>
        <param name="Texture/Pattern/CutoffPolicy" type="int">2</param>
        <param name="Texture/Pattern/CutoffLeft" type="int">91</param>
        <param name="Texture/Pattern/CutoffRight" type="int">255</param>
        <param name="Texture/Pattern/OffsetX" type="float">3</param>
        <param name="Texture/Pattern/OffsetY" type="float">4</param>
        <param name="Texture/Pattern/MaximumOffsetX" type="float">256</param>
        <param name="Texture/Pattern/MaximumOffsetY" type="float">128</param>
        <param name="Texture/Pattern/isRandomOffsetX" type="bool">true</param>
        <param name="Texture/Pattern/isRandomOffsetY" type="bool">false</param>
        <param name="Texture/Pattern/Invert" type="bool">true</param>
        <param name="Texture/Pattern/AutoInvertForEraser" type="bool">true</param>
        <param name="smoothingType" type="int">3</param>
        <param name="smoothnessDistanceMax" type="float">80</param>
        <param name="tailAggressiveness" type="float">0.3</param>
        <param name="airbrushEnabled" type="bool">true</param>
        <param name="airbrushRate" type="float">15</param>
        <param name="MaskedBrush" type="string">x</param>
    </Preset>"#;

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

#[test]
fn real_krita_param_xml_maps_core_fields() {
    let mut cat = Catalog::default();
    let (p, report) = map_preset_xml(REAL_PRESET, &mut cat, Some("Wet Ink")).unwrap();
    assert_eq!(report.preset_name, "Wet Ink");
    assert_eq!(report.paintop_id, "paintbrush");
    // OpacityValue 204 (0..255) → 0.8.
    assert!((p.opacity - 0.8).abs() < 1e-3, "opacity {}", p.opacity);
    assert!((p.flow_option.strength - 0.75).abs() < 1e-6);
    assert_eq!(p.color_dynamics.painting_mode, PaintingMode::Wash);
    // brush_definition → Auto tip (MaskGenerator).
    assert_eq!(p.brush_type, BrushType::Auto);
    assert!((p.size - 40.0).abs() < 1e-3, "diameter→size: {}", p.size);
    assert!((p.tip.ratio - 0.5).abs() < 1e-6);
    assert_eq!(p.tip.spikes, 4);
    assert!(p.tip.antialias, "antialiasEdges=1");
    assert!(
        (p.tip.angle - std::f32::consts::FRAC_PI_6).abs() < 1e-5,
        "angle em radianos (π/6=30°)"
    );
    // Size dynamics from prefix params.
    assert!(p.size_option.use_curve);
    assert!(!p.size_option.sensors.is_empty(), "PressureSize sensor");
    // Texture params map, but missing paper.pat in empty catalog disables texture (no Checker).
    assert!(!p.texture.enabled);
    assert!((p.texture.strength - 0.4).abs() < 1e-6);
    assert!((p.texture.scale - 0.98).abs() < 1e-6);
    // All Texture/Pattern/* options map faithfully. Index 12 == HEIGHT in
    // Krita 5's `KisTextureOptionData::TexturingMode` (6 is COLOR_DODGE).
    assert_eq!(p.texture.mode, crita_brush_engine::TexturingMode::Height);
    assert!(p.texture.soft_texturing);
    assert!((p.texture.brightness - -0.25).abs() < 1e-6);
    assert!((p.texture.contrast - 1.03).abs() < 1e-6);
    assert!((p.texture.neutral_point - 0.4).abs() < 1e-6);
    assert_eq!(
        p.texture.cutoff_policy,
        crita_brush_engine::CutoffPolicy::CutoffPattern
    );
    assert_eq!(p.texture.cutoff_left, 91);
    assert_eq!(p.texture.cutoff_right, 255);
    // `offset` keeps the slider values (OffsetX=3, OffsetY=4); the random
    // spread is `max_offset` (MaximumOffsetX=256, MaximumOffsetY=128).
    assert!((p.texture.offset.0 - 3.0).abs() < 1e-6);
    assert!((p.texture.offset.1 - 4.0).abs() < 1e-6);
    assert!((p.texture.max_offset.0 - 256.0).abs() < 1e-6);
    assert!((p.texture.max_offset.1 - 128.0).abs() < 1e-6);
    assert!(p.texture.random_offset_x);
    assert!(!p.texture.random_offset_y);
    assert!(p.texture.invert);
    assert!(p.texture.auto_invert_for_eraser);
    assert!(report.warnings.iter().any(|w| w.contains("paper.pat")));
    // Stabilization + airbrush.
    assert_eq!(
        p.stabilization.mode,
        crita_brush_engine::StabilizationMode::Stabilizer
    );
    assert!((p.stabilization.smoothness_distance_max - 80.0).abs() < 1e-6);
    assert!(p.airbrush.enabled);
    // `MaskedBrush` is no longer a blanket-unsupported field (Masked Brush is
    // mapped from the real `MaskingBrush/*` keys); the fixture's bogus
    // `name="MaskedBrush"` param carries no data and is correctly not
    // reported. Genuinely unsupported fields are still surfaced.
    assert!(!report.unsupported_fields.iter().any(|f| f == "MaskedBrush"));
    // `OffsetX/Y` is mapped now (into `texture.offset`), not unsupported.
    assert!(!report
        .unsupported_fields
        .iter()
        .any(|f| f == "Texture offset"));
    assert!((p.texture.offset.0 - 3.0).abs() < 1e-6);
}

#[test]
fn real_krita_gbr_brush_definition_resolves_tip() {
    // Catalog a `.gbr` tip named "ink" then reference it via brush_definition.
    let mut dir = std::env::temp_dir();
    dir.push(format!("crita_kpp_gbr_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let tips = dir.join("tips");
    std::fs::create_dir_all(&tips).unwrap();
    std::fs::write(
        tips.join("ink.gbr"),
        crate::format::tests::gbr_bytes(4, 4, 1, 25, &[80u8; 16]),
    )
    .unwrap();
    let (mut cat, _) = Catalog::scan(&dir);

    let xml = r#"<Preset paintopid="paintbrush" name="Gbr">
            <param name="brush_definition" type="string"><![CDATA[<!DOCTYPE Brush><Brush type="gbr_brush" filename="ink.gbr" spacing="0.2" angle="0.174533" BrushApplication="1"/>]]></param>
            <param name="OpacityValue" type="float">1.0</param>
        </Preset>"#;
    let (p, report) = map_preset_xml(xml, &mut cat, None).unwrap();
    assert_eq!(p.brush_type, BrushType::Predefined);
    assert_eq!(p.sampled.bitmap.width, 4);
    // A grayscale (.gbr) tip is a MASK tip, so even though the preset asked
    // for LightnessMap, the engine coerces it to AlphaMask (its only app).
    assert_eq!(p.sampled.kind, crita_brush_engine::TipKind::Mask);
    assert_eq!(p.sampled.application, BrushApplication::AlphaMask);
    assert!((p.spacing - 0.2).abs() < 1e-6);
    assert!(report.warnings.is_empty(), "{report:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn real_krita_pressure_opacity_and_eraser() {
    let xml = r#"<Preset paintopid="paintbrush" name="E">
            <param name="PressureOpacity" type="bool">true</param>
            <param name="CurveOpacity" type="string">0,0;1,1</param>
            <param name="OpacityStrength" type="float">1.0</param>
            <param name="EraserMode" type="bool">true</param>
        </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _r) = map_preset_xml(xml, &mut cat, None).unwrap();
    assert!(p.opacity_option.use_curve || !p.opacity_option.sensors.is_empty());
    assert_eq!(p.color_dynamics.painting_mode, PaintingMode::Erase);
}

#[test]
fn thumbnail_from_kpp_keeps_colour() {
    // A colour PNG (RGB) carrying a preset chunk → colour thumbnail.
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), 4, 4);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.add_text_chunk(
            "preset".to_string(),
            "<Preset paintopid=\"paintbrush\" name=\"C\"/>".to_string(),
        )
        .unwrap();
        let mut w = enc.write_header().unwrap();
        // Solid red 4×4.
        let mut px = Vec::new();
        for _ in 0..16 {
            px.extend_from_slice(&[220, 10, 10]);
        }
        w.write_image_data(&px).unwrap();
    }
    let t = thumbnail_from_kpp_bytes(&out, 8).expect("thumb");
    assert_eq!(t.side, 8);
    // Somewhere in the square the pixel is red (R high, G/B low).
    let mut red_seen = false;
    for p in t.rgba.as_chunks::<4>().0 {
        if p[3] > 0 && p[0] > 150 && p[1] < 60 && p[2] < 60 {
            red_seen = true;
            break;
        }
    }
    assert!(red_seen, "a miniatura preserva a cor do .kpp");
}

#[test]
fn external_doctype_and_xml_prolog_are_handled() {
    // Real Krita exports open the chunk with <!DOCTYPE Preset> (sometimes
    // preceded by an XML declaration).
    let with_doctype = r#"<!DOCTYPE Preset>
<Preset paintopid="paintbrush" name="Doc">
    <param name="OpacityValue" type="float">0.5</param>
</Preset>"#;
    let with_prolog = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE Preset>\n<Preset paintopid=\"paintbrush\" name=\"Pro\">\n  <param name=\"OpacityValue\" type=\"float\">0.25</param>\n</Preset>";

    // read_kpp_bytes fills the name.
    let png = kpp_png(with_doctype);
    let p = read_kpp_bytes(&png).unwrap();
    assert_eq!(p.name, "Doc");
    let png2 = kpp_png(with_prolog);
    let p2 = read_kpp_bytes(&png2).unwrap();
    assert_eq!(p2.name, "Pro");

    // map_preset_xml succeeds for both.
    let mut cat = Catalog::default();
    let (params, _r) = map_preset_xml(with_doctype, &mut cat, None).unwrap();
    assert!((params.opacity - 0.5).abs() < 1e-6);
    let (params2, _r) = map_preset_xml(with_prolog, &mut cat, None).unwrap();
    assert!((params2.opacity - 0.25).abs() < 1e-6);
}

#[test]
fn thumbnail_supports_indexed_and_16bit_png() {
    // Indexed (palette) PNG: a 4×4 red palette entry.
    let mut indexed = Vec::new();
    {
        let mut enc = png::Encoder::new(std::io::Cursor::new(&mut indexed), 4, 4);
        enc.set_color(png::ColorType::Indexed);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_palette(vec![220, 10, 10]); // one palette colour (RGB)
        enc.add_text_chunk(
            "preset".to_string(),
            "<Preset paintopid=\"paintbrush\" name=\"I\"/>".to_string(),
        )
        .unwrap();
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[0u8; 16]).unwrap();
    }
    let t = thumbnail_from_kpp_bytes(&indexed, 8).expect("indexed thumb");
    assert!(
        t.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[3] > 0 && p[0] > 150),
        "indexed → cor preservada"
    );

    // 16-bit RGB PNG: solid green.
    let mut deep = Vec::new();
    {
        let mut enc = png::Encoder::new(std::io::Cursor::new(&mut deep), 4, 4);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Sixteen);
        enc.add_text_chunk(
            "preset".to_string(),
            "<Preset paintopid=\"paintbrush\" name=\"D\"/>".to_string(),
        )
        .unwrap();
        let mut w = enc.write_header().unwrap();
        let mut px = Vec::new();
        for _ in 0..16 {
            // Green pixel at 16-bit (big-endian samples).
            px.extend_from_slice(&[0x00, 0x00, 0xFF, 0xFF, 0x00, 0x00]);
        }
        w.write_image_data(&px).unwrap();
    }
    let t = thumbnail_from_kpp_bytes(&deep, 8).expect("16-bit thumb");
    assert!(
        t.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[3] > 0 && p[1] > 150 && p[0] < 60),
        "16-bit → verde preservado"
    );
}

#[test]
fn texture_resolves_by_pattern_md5_base64_and_hex() {
    // A real grayscale .pat pattern; its MD5 identifies it when the preset has
    // no filename (SK2/SK3 store only PatternMD5/PatternMD5Sum).
    let mut dir = std::env::temp_dir();
    dir.push(format!("crita_kpp_texmd5_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let pats = dir.join("patterns");
    std::fs::create_dir_all(&pats).unwrap();
    let pat = crate::format::tests::pat_bytes(4, 4, 1, &[90u8; 16]);
    std::fs::write(pats.join("grain.pat"), &pat).unwrap();
    let (mut cat, _) = Catalog::scan(&dir);

    let md5_bytes = crate::md5::md5(&pat);
    let hex: String = md5_bytes.iter().map(|b| format!("{b:02x}")).collect();
    // Standard base64 of the 16 raw bytes.
    let b64 = {
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for c in md5_bytes.chunks(3) {
            let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            s.push(T[(n >> 18) as usize & 63] as char);
            s.push(T[(n >> 12) as usize & 63] as char);
            s.push(if c.len() > 1 {
                T[(n >> 6) as usize & 63] as char
            } else {
                '='
            });
            s.push(if c.len() > 2 {
                T[n as usize & 63] as char
            } else {
                '='
            });
        }
        s
    };

    // base64 PatternMD5
    let xml = format!(
        r#"<Preset name="P" paintopid="paintbrush">
            <param name="Texture/Pattern/Enabled" type="bool">true</param>
            <param name="Texture/Pattern/PatternFileName" type="string"></param>
            <param name="Texture/Pattern/PatternMD5" type="string">{b64}</param>
        </Preset>"#
    );
    let (p, rep) = map_preset_xml(&xml, &mut cat, None).unwrap();
    assert!(
        p.texture.bitmap.is_some(),
        "resolved by base64 MD5: {rep:?}"
    );
    assert!(rep.warnings.is_empty(), "no warning: {rep:?}");

    // hex PatternMD5Sum
    let xml2 = format!(
        r#"<Preset name="P" paintopid="paintbrush">
            <param name="Texture/Pattern/Enabled" type="bool">true</param>
            <param name="Texture/Pattern/PatternMD5Sum" type="string">{hex}</param>
        </Preset>"#
    );
    let (p2, rep2) = map_preset_xml(&xml2, &mut cat, None).unwrap();
    assert!(p2.texture.bitmap.is_some(), "resolved by hex MD5: {rep2:?}");

    // Unknown MD5 → warning (never silently Checker).
    let xml3 = r#"<Preset name="P" paintopid="paintbrush">
            <param name="Texture/Pattern/Enabled" type="bool">true</param>
            <param name="Texture/Pattern/PatternMD5" type="string">AAAAAAAAAAAAAAAAAAAAAA==</param>
        </Preset>"#;
    let (p3, rep3) = map_preset_xml(xml3, &mut cat, None).unwrap();
    assert!(
        !p3.texture.enabled,
        "unknown MD5 must disable texture instead of Checker"
    );
    assert!(
        rep3.warnings
            .iter()
            .any(|w| w.contains("texture not found")),
        "missing MD5 warns: {:?}",
        rep3.warnings
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn brush_application_camelcase_and_enum_indices() {
    use crita_brush_engine::BrushApplication;
    // Krita: 0=ALPHAMASK, 1=IMAGESTAMP, 2=LIGHTNESSMAP, 3=GRADIENTMAP, spelled
    // `brushApplication` (camelCase). Guard against the old off-by-one + case bug.
    // A real RGBA .gbr (Image kind) is needed so the app isn't coerced to
    // AlphaMask (Mask tips only support AlphaMask).
    let mut dir = std::env::temp_dir();
    dir.push(format!("crita_kpp_app_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let tips = dir.join("tips");
    std::fs::create_dir_all(&tips).unwrap();
    // RGBA bpp=4 with varying alpha → decoded as Image/Mask? A colour tip is Image.
    let px: Vec<u8> = (0..16).flat_map(|i| [i as u8 * 10, 0, 0, 255]).collect();
    std::fs::write(
        tips.join("x.gbr"),
        crate::format::tests::gbr_bytes(4, 4, 4, 25, &px),
    )
    .unwrap();
    let (mut cat, _) = Catalog::scan(&dir);

    let cases = [
        ("0", BrushApplication::AlphaMask),
        ("1", BrushApplication::ColorImage),
        ("2", BrushApplication::LightnessMap),
        ("3", BrushApplication::GradientMap),
    ];
    for (v, want) in cases {
        let xml = format!(
            r#"<Preset name="P" paintopid="paintbrush">
                <param name="brush_definition" type="string"><![CDATA[<Brush type="gbr_brush" filename="x.gbr" brushApplication="{v}"/>]]></param>
            </Preset>"#
        );
        let (p, _) = map_preset_xml(&xml, &mut cat, None).unwrap();
        assert_eq!(
            p.sampled.application, want,
            "brushApplication={v} (camelCase) maps to {want:?} (got kind {:?})",
            p.sampled.kind
        );
    }
    // PascalCase alias still accepted.
    let xml = r#"<Preset name="P" paintopid="paintbrush">
            <param name="brush_definition" type="string"><![CDATA[<Brush type="gbr_brush" filename="x.gbr" BrushApplication="2"/>]]></param>
        </Preset>"#;
    let (p, _) = map_preset_xml(xml, &mut cat, None).unwrap();
    assert_eq!(p.sampled.application, BrushApplication::LightnessMap);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn predefined_tip_reads_use_auto_spacing_and_coeff() {
    // A predefined (.gbr) tip carries useAutoSpacing/autoSpacingCoeff on <Brush>
    // (e.g. cd_hsv_impressionism: useAutoSpacing=1 coeff=0.11). Previously the
    // predefined branch ignored them, leaving coeff at the default.
    let mut dir = std::env::temp_dir();
    dir.push(format!("crita_kpp_autosp_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let tips = dir.join("tips");
    std::fs::create_dir_all(&tips).unwrap();
    std::fs::write(
        tips.join("t.gbr"),
        crate::format::tests::gbr_bytes(8, 8, 1, 10, &[128u8; 64]),
    )
    .unwrap();
    let (mut cat, _) = Catalog::scan(&dir);

    // ON: coeff 0.11 read; auto_spacing true.
    let xml = r#"<Preset name="P" paintopid="paintbrush">
        <param name="brush_definition" type="string"><![CDATA[<Brush type="gbr_brush" filename="t.gbr" spacing="0.1" useAutoSpacing="1" autoSpacingCoeff="0.11"/>]]></param>
    </Preset>"#;
    let (p, _) = map_preset_xml(xml, &mut cat, None).unwrap();
    assert_eq!(p.brush_type, BrushType::Predefined);
    assert!(p.tip.auto_spacing, "useAutoSpacing=1 → auto_spacing true");
    assert!(
        (p.tip.auto_spacing_coeff - 0.11).abs() < 1e-6,
        "coeff=0.11 (got {})",
        p.tip.auto_spacing_coeff
    );

    // OFF: auto_spacing false, spacing 0.83 honoured, coeff back to default 1.0.
    let xml2 = r#"<Preset name="P" paintopid="paintbrush">
        <param name="brush_definition" type="string"><![CDATA[<Brush type="gbr_brush" filename="t.gbr" spacing="0.83" useAutoSpacing="0"/>]]></param>
    </Preset>"#;
    let (p2, _) = map_preset_xml(xml2, &mut cat, None).unwrap();
    assert!(
        !p2.tip.auto_spacing,
        "useAutoSpacing=0 → auto_spacing false (não herda o default true)"
    );
    assert!(
        (p2.spacing - 0.83).abs() < 1e-6,
        "spacing 0.83 (got {})",
        p2.spacing
    );
    assert!(
        (p2.tip.auto_spacing_coeff - 1.0).abs() < 1e-6,
        "coeff default 1.0"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn masked_tip_rct_maps_to_rectangle_and_size_copied() {
    // Real Krita 5/6 writes the rectangle generator as `type="rct"` (NOT "rect").
    // A masked 2nd tip with type="rct" must become a Rectangle (not a soft
    // circle), and its own diameter/spacing must be kept from the brush_definition.
    let xml = r#"<Preset name="M" paintopid="paintbrush">
        <param name="brush_definition" type="string"><![CDATA[<Brush type="auto_brush" spacing="0.1"><MaskGenerator type="circle" diameter="200" ratio="1" spikes="2"/></Brush>]]></param>
        <param name="MaskingBrush/Enabled" type="bool">true</param>
        <param name="MaskingBrush/UseMasterSize" type="bool">false</param>
        <param name="MaskingBrush/Preset/brush_definition" type="string"><![CDATA[<Brush type="auto_brush" spacing="0.1" useAutoSpacing="0"><MaskGenerator type="rct" diameter="110.02" ratio="0.42" spikes="2" hfade="0.81" vfade="0.59"/></Brush>]]></param>
    </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("M")).unwrap();
    let m = &p.masked_brush;
    assert_eq!(
        m.tip.shape,
        crita_brush_engine::TipShape::Rectangle,
        "type=\"rct\" → Rectangle"
    );
    assert!((m.tip.ratio - 0.42).abs() < 1e-6, "ratio 0.42");
    assert!(
        (m.size - 110.02).abs() < 0.5,
        "2nd tip size from brush_definition={}",
        m.size
    );
    assert!((m.spacing - 0.1).abs() < 1e-6);
}

#[test]
fn predefined_svg_tip_resolves_with_scale_times_max_dimension() {
    let mut dir = std::env::temp_dir();
    dir.push(format!("crita_kpp_svg_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let brushes = dir.join("tips");
    std::fs::create_dir_all(&brushes).unwrap();
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30" viewBox="0 0 40 30"><path d="M20 2 L38 28 L2 28 Z" fill="#000"/></svg>"##;
    std::fs::write(brushes.join("tri.svg"), svg).unwrap();
    let (mut cat, _rep2) = Catalog::scan(&dir);

    let xml = r#"<Preset name="P" paintopid="paintbrush">
        <param name="brush_definition" type="string"><![CDATA[<Brush type="gbr_brush" filename="tri.svg" scale="0.5" spacing="0.1" BrushVersion="2"/>]]></param>
    </Preset>"#;
    let (p, rep) = map_preset_xml(xml, &mut cat, Some("P")).unwrap();
    assert!(
        rep.warnings.is_empty(),
        "svg tip resolved: {:?}",
        rep.warnings
    );
    assert_eq!(p.brush_type, BrushType::Predefined);
    assert_eq!((p.sampled.bitmap.width, p.sampled.bitmap.height), (40, 30));
    assert!(
        (p.size - 20.0).abs() < 0.5,
        "size = scale * max(w,h) = 40*0.5 = 20 (got {})",
        p.size
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rate_and_lightness_are_gated_by_their_switches() {
    // Rate keys present but PressureRate=false → silent (recognized, not
    // unsupported, not unmapped). It is KisRateOption (airbrush), not Color
    // dynamics, so even when ON the label must be "Airbrush: Rate".
    let off = r#"<Preset paintopid="paintbrush" name="R">
        <param name="PressureRate" type="bool">false</param>
        <param name="RateValue" type="float">1</param>
        <param name="RateSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"/>]]></param>
        <param name="PressureLightnessStrength" type="bool">false</param>
        <param name="LightnessStrengthValue" type="float">1</param>
        <param name="LightnessStrengthSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"/>]]></param>
    </Preset>"#;
    let mut cat = Catalog::default();
    let (p_off, rep) = map_preset_xml(off, &mut cat, Some("R")).unwrap();
    assert!(
        !rep.unsupported_fields
            .iter()
            .any(|f| f.contains("Rate") || f.contains("Lightness")),
        "OFF: no Rate/Lightness unsupported: {:?}",
        rep.unsupported_fields
    );
    assert!(
        !p_off.lightness_strength_option.is_checked,
        "OFF: LightnessStrength option must stay unchecked (switch false wins over residual sensor)"
    );
    assert!(
        !rep.unmapped_keys.iter().any(|k| k.starts_with("Rate")
            || k.starts_with("Lightness")
            || k == "PressureRate"
            || k == "PressureLightnessStrength"),
        "OFF: not unmapped: {:?}",
        rep.unmapped_keys
    );

    // ON → the CORRECT labels.
    let on = r#"<Preset paintopid="paintbrush" name="R">
        <param name="PressureRate" type="bool">true</param>
        <param name="RateValue" type="float">1</param>
        <param name="PressureLightnessStrength" type="bool">true</param>
        <param name="LightnessStrengthValue" type="float">1</param>
    </Preset>"#;
    let (p_on, rep2) = map_preset_xml(on, &mut cat, Some("R")).unwrap();
    assert!(
        rep2.unsupported_fields
            .iter()
            .any(|f| f == "Airbrush: Rate"),
        "Rate ON → 'Airbrush: Rate': {:?}",
        rep2.unsupported_fields
    );
    assert!(
        !rep2
            .unsupported_fields
            .iter()
            .any(|f| f.contains("Color dynamics")),
        "never 'Color dynamics' for Rate/Lightness: {:?}",
        rep2.unsupported_fields
    );
    assert!(
        p_on.lightness_strength_option.is_checked,
        "Lightness ON → option mapped/checked"
    );
    assert!(
        !rep2
            .unsupported_fields
            .iter()
            .any(|f| f == "Lightness strength"),
        "Lightness strength is now mapped (not unsupported): {:?}",
        rep2.unsupported_fields
    );

    // ABSENT switch: LightnessStrength keys with a residual sensor but NO
    // PressureLightnessStrength must resolve to OFF (sensors cleared).
    let absent = r#"<Preset paintopid="paintbrush" name="R">
        <param name="LightnessStrengthValue" type="float">1</param>
        <param name="LightnessStrengthSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="pressure"/>]]></param>
    </Preset>"#;
    let (p_absent, _rep3) = map_preset_xml(absent, &mut cat, Some("R")).unwrap();
    assert!(
        !p_absent.lightness_strength_option.is_checked,
        "absent PressureLightnessStrength → LightnessStrength OFF"
    );
    assert!(
        p_absent.lightness_strength_option.sensors.is_empty(),
        "absent switch → residual sensors cleared: {:?}",
        p_absent.lightness_strength_option.sensors
    );
}

#[test]
fn content_identical_tips_resolve_under_both_names() {
    // Two byte-identical files under different names (Krita ships
    // U_Circle_shape_5.gbr == bokey_circle.gbr). One AssetId (one card), but a
    // preset asking for EITHER name must resolve.
    let mut dir = std::env::temp_dir();
    dir.push(format!("crita_alias_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let tips = dir.join("tips");
    std::fs::create_dir_all(&tips).unwrap();
    let bytes = crate::format::tests::gbr_bytes(8, 8, 1, 10, &[200u8; 64]);
    std::fs::write(tips.join("U_Circle_shape_5.gbr"), &bytes).unwrap();
    std::fs::write(tips.join("bokey_circle.gbr"), &bytes).unwrap();
    let (mut cat, _) = Catalog::scan(&dir);

    // ONE card (same content => same AssetId), with the other name as an alias.
    let tips_count = cat.assets().iter().filter(|m| m.kind.is_tip()).count();
    assert_eq!(tips_count, 1, "byte-identical tips collapse to one card");
    let names: Vec<String> = cat
        .assets()
        .iter()
        .flat_map(|m| {
            let mut v = vec![m.name.to_ascii_lowercase()];
            v.extend(m.aliases.iter().cloned());
            v
        })
        .collect();
    assert!(
        names.contains(&"u_circle_shape_5".to_string()),
        "alias present: {names:?}"
    );
    assert!(
        names.contains(&"bokey_circle".to_string()),
        "alias present: {names:?}"
    );

    // Either name resolves to the same bitmap.
    for want in ["U_Circle_shape_5.gbr", "bokey_circle.gbr"] {
        let xml = format!(
            r#"<Preset name="P" paintopid="paintbrush">
                <param name="brush_definition" type="string"><![CDATA[<Brush type="gbr_brush" filename="{want}" scale="1" spacing="0.1"/>]]></param>
            </Preset>"#
        );
        let (p, rep) = map_preset_xml(&xml, &mut cat, Some(want)).unwrap();
        assert!(
            rep.warnings.is_empty(),
            "{want} resolved: {:?}",
            rep.warnings
        );
        assert_eq!(p.brush_type, BrushType::Predefined);
        assert_eq!((p.sampled.bitmap.width, p.sampled.bitmap.height), (8, 8));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn find_asset_by_name_prefers_requested_extension() {
    let mut dir = std::env::temp_dir();
    dir.push(format!("crita_ext_pref_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let tips = dir.join("tips");
    std::fs::create_dir_all(&tips).unwrap();
    // Same stem "foo", different extensions, DIFFERENT sizes (so we can tell them
    // apart): foo.png 8x8, foo.gbr 12x12.
    let mut png = Vec::new();
    {
        let mut enc = png::Encoder::new(std::io::Cursor::new(&mut png), 8, 8);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[90u8; 64]).unwrap();
    }
    std::fs::write(tips.join("foo.png"), &png).unwrap();
    std::fs::write(
        tips.join("foo.gbr"),
        crate::format::tests::gbr_bytes(12, 12, 1, 10, &[10u8; 144]),
    )
    .unwrap();
    let (mut cat, _) = Catalog::scan(&dir);

    for (want, w) in [("foo.png", 8u32), ("foo.gbr", 12u32)] {
        let xml = format!(
            r#"<Preset name="P" paintopid="paintbrush">
                <param name="brush_definition" type="string"><![CDATA[<Brush type="gbr_brush" filename="{want}" scale="1" spacing="0.1"/>]]></param>
            </Preset>"#
        );
        let (p, rep) = map_preset_xml(&xml, &mut cat, Some(want)).unwrap();
        assert!(rep.warnings.is_empty(), "{want}: {:?}", rep.warnings);
        assert_eq!(
            p.sampled.bitmap.width, w,
            "{want} resolved to the requested extension ({}x{})",
            p.sampled.bitmap.width, p.sampled.bitmap.height
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tip_found_but_undecodable_reports_decode_warning() {
    // A .gbr file with a valid header but truncated pixel data → decode fails.
    let mut dir = std::env::temp_dir();
    dir.push(format!("crita_decode_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let tips = dir.join("tips");
    std::fs::create_dir_all(&tips).unwrap();
    // Valid 8x8 header but only 4 pixel bytes (truncated) → decode error.
    let bytes = crate::format::tests::gbr_bytes(8, 8, 1, 10, &[7u8; 4]);
    std::fs::write(tips.join("broken.gbr"), &bytes).unwrap();
    let (mut cat, _) = Catalog::scan(&dir);

    let xml = r#"<Preset name="P" paintopid="paintbrush">
        <param name="brush_definition" type="string"><![CDATA[<Brush type="gbr_brush" filename="broken.gbr" scale="1" spacing="0.1"/>]]></param>
    </Preset>"#;
    let (_, rep) = map_preset_xml(xml, &mut cat, Some("P")).unwrap();
    assert!(
        rep.warnings.iter().any(|w| w.contains("failed to decode")),
        "decode warning (not 'not found'): {:?}",
        rep.warnings
    );
    assert!(
        !rep.warnings.iter().any(|w| w.contains("not found")),
        "must NOT say 'not found': {:?}",
        rep.warnings
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn jpeg_pattern_resolves_by_name_and_md5() {
    let mut dir = std::env::temp_dir();
    dir.push(format!("crita_jpg_pat_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let pats = dir.join("patterns");
    std::fs::create_dir_all(&pats).unwrap();
    const JPG: &[u8] = &[
        255, 216, 255, 224, 0, 16, 74, 70, 73, 70, 0, 1, 1, 0, 0, 1, 0, 1, 0, 0, 255, 219, 0, 67,
        0, 8, 6, 6, 7, 6, 5, 8, 7, 7, 7, 9, 9, 8, 10, 12, 20, 13, 12, 11, 11, 12, 25, 18, 19, 15,
        20, 29, 26, 31, 30, 29, 26, 28, 28, 32, 36, 46, 39, 32, 34, 44, 35, 28, 28, 40, 55, 41, 44,
        48, 49, 52, 52, 52, 31, 39, 57, 61, 56, 50, 60, 46, 51, 52, 50, 255, 192, 0, 11, 8, 0, 8,
        0, 8, 1, 1, 17, 0, 255, 196, 0, 31, 0, 0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0,
        1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 255, 196, 0, 181, 16, 0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4,
        4, 0, 0, 1, 125, 1, 2, 3, 0, 4, 17, 5, 18, 33, 49, 65, 6, 19, 81, 97, 7, 34, 113, 20, 50,
        129, 145, 161, 8, 35, 66, 177, 193, 21, 82, 209, 240, 36, 51, 98, 114, 130, 9, 10, 22, 23,
        24, 25, 26, 37, 38, 39, 40, 41, 42, 52, 53, 54, 55, 56, 57, 58, 67, 68, 69, 70, 71, 72, 73,
        74, 83, 84, 85, 86, 87, 88, 89, 90, 99, 100, 101, 102, 103, 104, 105, 106, 115, 116, 117,
        118, 119, 120, 121, 122, 131, 132, 133, 134, 135, 136, 137, 138, 146, 147, 148, 149, 150,
        151, 152, 153, 154, 162, 163, 164, 165, 166, 167, 168, 169, 170, 178, 179, 180, 181, 182,
        183, 184, 185, 186, 194, 195, 196, 197, 198, 199, 200, 201, 202, 210, 211, 212, 213, 214,
        215, 216, 217, 218, 225, 226, 227, 228, 229, 230, 231, 232, 233, 234, 241, 242, 243, 244,
        245, 246, 247, 248, 249, 250, 255, 218, 0, 8, 1, 1, 0, 0, 63, 0, 43, 255, 217,
    ];
    std::fs::write(pats.join("paper.jpg"), JPG).unwrap();
    let (mut cat, _) = Catalog::scan(&dir);

    // Indexed as a Pattern despite being .jpg.
    assert!(
        cat.assets()
            .iter()
            .any(|m| m.kind == crate::AssetKind::Pattern && m.name.eq_ignore_ascii_case("paper")),
        "jpeg pattern indexed: {:?}",
        cat.assets()
            .iter()
            .map(|m| (m.name.clone(), m.kind))
            .collect::<Vec<_>>()
    );

    // By filename.
    let by_name = r#"<Preset name="P" paintopid="paintbrush">
        <param name="Texture/Pattern/Enabled" type="bool">true</param>
        <param name="Texture/Pattern/PatternFileName" type="string"><![CDATA[paper.jpg]]></param>
    </Preset>"#;
    let (pn, repn) = map_preset_xml(by_name, &mut cat, Some("P")).unwrap();
    assert!(
        pn.texture.bitmap.is_some(),
        "resolved .jpg by name: {:?}",
        repn.warnings
    );
    assert!(repn.warnings.is_empty(), "{:?}", repn.warnings);

    // By MD5 (base64 of the file's md5).
    let md5 = crate::md5::md5(JPG);
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let b64 = {
        let mut s = String::new();
        for c in md5.chunks(3) {
            let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            s.push(T[(n >> 18) as usize & 63] as char);
            s.push(T[(n >> 12) as usize & 63] as char);
            s.push(if c.len() > 1 {
                T[(n >> 6) as usize & 63] as char
            } else {
                '='
            });
            s.push(if c.len() > 2 {
                T[n as usize & 63] as char
            } else {
                '='
            });
        }
        s
    };
    let by_md5 = format!(
        r#"<Preset name="P" paintopid="paintbrush">
            <param name="Texture/Pattern/Enabled" type="bool">true</param>
            <param name="Texture/Pattern/PatternMD5" type="string">{b64}</param>
        </Preset>"#
    );
    let (pm, repm) = map_preset_xml(&by_md5, &mut cat, Some("P")).unwrap();
    assert!(
        pm.texture.bitmap.is_some(),
        "resolved .jpg by md5: {:?}",
        repm.warnings
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pattern_md5_handles_single_and_double_base64() {
    // Single base64 of a 16-byte MD5 stays as before.
    // 16 bytes 0x11..0x22 -> base64.
    let single16 = [
        0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
        0x01,
    ];
    let b64 = b64_encode(&single16);
    let hex = base64_to_hex(&b64).expect("single base64");
    assert_eq!(
        hex,
        single16
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );

    // Double base64: base64 of the base64 string (24 ASCII chars).
    let inner = b64_encode(&single16);
    let outer = b64_encode(inner.as_bytes());
    let hex2 = base64_to_hex(&outer).expect("double base64");
    assert_eq!(hex2, hex, "double base64 decodes to the same md5");

    // Garbage / wrong length -> None.
    assert!(base64_to_hex("AAAA").is_none());
    assert!(base64_to_hex("not base64!!!").is_none());
}

// Small base64 encoder for the test.
fn b64_encode(bytes: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in bytes.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        s.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    s
}

#[test]
fn childsensor_drawingangle_propagates_extra_attrs() {
    let xml = r#"<Preset name="P" paintopid="paintbrush">
        <param name="PressureRotation" type="bool">true</param>
        <param name="RotationSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="sensorslist"> <ChildSensor id="drawingangle" angleOffset="90" lockedAngleMode="1" fanCornersEnabled="1" fanCornersStep="15"/> </params>]]></param>
    </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("P")).unwrap();
    let da = p
        .rotation_option
        .sensors
        .iter()
        .find(|s| s.id == SensorId::DrawingAngle)
        .expect("DrawingAngle present");
    assert_eq!(da.angle_offset, 90.0, "angleOffset 90");
    assert!(da.locked_angle_mode, "lockedAngleMode 1");
    assert!(da.fan_corners, "fanCornersEnabled 1");
    assert_eq!(da.fan_corners_step, 15, "fanCornersStep 15");
}

#[test]
fn textual_fallback_preserves_drawingangle_attrs() {
    // Malformed XML → textual fallback must still read the attributes.
    let blob = r#"<ChildSensor id="drawingangle" angleOffset="45" lockedAngleMode="1" fanCornersEnabled="1" fanCornersStep="20" x=%/>"#;
    let parsed = sensors_from_blob(blob);
    assert_eq!(parsed.len(), 1);
    let s = &parsed[0];
    assert_eq!(s.id, SensorId::DrawingAngle);
    assert_eq!(s.angle_offset, 45.0);
    assert!(s.locked_angle_mode);
    assert!(s.fan_corners);
    assert_eq!(s.fan_corners_step, 20);
}

#[test]
fn length_and_periodic_propagate_for_fade() {
    let xml = r#"<Preset name="P" paintopid="paintbrush">
        <param name="PressureSize" type="bool">true</param>
        <param name="SizeSensor" type="string"><![CDATA[<!DOCTYPE params> <params id="sensorslist"> <ChildSensor id="fade" length="60" is_periodic="1"/> </params>]]></param>
    </Preset>"#;
    let mut cat = Catalog::default();
    let (p, _) = map_preset_xml(xml, &mut cat, Some("P")).unwrap();
    let fade = p
        .size_option
        .sensors
        .iter()
        .find(|s| s.id == SensorId::Fade)
        .expect("Fade present");
    assert_eq!(fade.length, 60, "length propagated");
    assert!(fade.is_periodic, "is_periodic propagated");
}

#[test]
fn real_texture_spellings_set_flags() {
    // Krita writes UseSoftTexturing + AutoInvertOnErase.
    let xml = r#"<Preset name="P" paintopid="paintbrush">
        <param name="Texture/Pattern/Enabled" type="bool">true</param>
        <param name="Texture/Pattern/PatternFileName" type="string"><![CDATA[Graphite_RealGrain_01.png]]></param>
        <param name="Texture/Pattern/UseSoftTexturing" type="bool">true</param>
        <param name="Texture/Pattern/AutoInvertOnErase" type="bool">true</param>
    </Preset>"#;
    let mut cat = Catalog::default();
    let (p, rep) = map_preset_xml(xml, &mut cat, Some("P")).unwrap();
    assert!(
        p.texture.soft_texturing,
        "UseSoftTexturing → soft_texturing"
    );
    assert!(
        p.texture.auto_invert_for_eraser,
        "AutoInvertOnErase → auto_invert_for_eraser"
    );
    assert!(
        !rep.unmapped_keys
            .iter()
            .any(|k| k.contains("SoftTexturing") || k.contains("AutoInvert")),
        "consumed, not unmapped: {:?}",
        rep.unmapped_keys
    );
}

#[test]
fn predefined_imports_brush_mode_adjustments() {
    let mut dir = std::env::temp_dir();
    dir.push(format!("crita_adj_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let tips = dir.join("tips");
    std::fs::create_dir_all(&tips).unwrap();
    std::fs::write(
        tips.join("t.gbr"),
        crate::format::tests::gbr_bytes(8, 8, 1, 10, &[128u8; 64]),
    )
    .unwrap();
    let (mut cat, _) = Catalog::scan(&dir);

    // Manual midpoint + brightness/contrast (autoAdjustMidPoint=0).
    let xml = r#"<Preset name="P" paintopid="paintbrush">
        <param name="brush_definition" type="string"><![CDATA[<Brush type="gbr_brush" filename="t.gbr" brushApplication="2" AutoAdjustMidPoint="0" AdjustmentMidPoint="180" BrightnessAdjustment="0.25" ContrastAdjustment="-0.4"/>]]></param>
    </Preset>"#;
    let (p, _) = map_preset_xml(xml, &mut cat, Some("P")).unwrap();
    // (application is coerced to AlphaMask because this is a grayscale MASK tip;
    // the adjustments are still imported and only take effect for Lightness/
    // Gradient app on an IMAGE tip.)
    assert!(!p.sampled.auto_midpoint, "AutoAdjustMidPoint=0 → manual");
    assert_eq!(p.sampled.midpoint, 180, "AdjustmentMidPoint 180");
    assert!(
        (p.sampled.brightness - 0.25).abs() < 1e-6,
        "brightness 0.25"
    );
    assert!((p.sampled.contrast - (-0.4)).abs() < 1e-6, "contrast -0.4");

    // Auto midpoint: cache refreshed (non-zero), value in 0..=1.
    let xml2 = r#"<Preset name="P" paintopid="paintbrush">
        <param name="brush_definition" type="string"><![CDATA[<Brush type="gbr_brush" filename="t.gbr" brushApplication="2" AutoAdjustMidPoint="1" BrightnessAdjustment="0.1"/>]]></param>
    </Preset>"#;
    let (p2, _) = map_preset_xml(xml2, &mut cat, Some("P")).unwrap();
    assert!(p2.sampled.auto_midpoint, "AutoAdjustMidPoint=1 → auto");
    assert!(
        (0.0..=1.0).contains(&p2.sampled.auto_midpoint_value)
            && p2.sampled.auto_midpoint_value > 0.0,
        "auto midpoint refreshed to the tip mean ({})",
        p2.sampled.auto_midpoint_value
    );
    assert!((p2.sampled.brightness - 0.1).abs() < 1e-6);

    // camelCase spelling also accepted.
    let xml3 = r#"<Preset name="P" paintopid="paintbrush">
        <param name="brush_definition" type="string"><![CDATA[<Brush type="gbr_brush" filename="t.gbr" brushApplication="2" autoAdjustMidPoint="0" adjustmentMidPoint="90" brightnessAdjustment="-0.2"/>]]></param>
    </Preset>"#;
    let (p3, _) = map_preset_xml(xml3, &mut cat, Some("P")).unwrap();
    assert!(!p3.sampled.auto_midpoint);
    assert_eq!(p3.sampled.midpoint, 90);
    assert!((p3.sampled.brightness - (-0.2)).abs() < 1e-6);
    let _ = std::fs::remove_dir_all(&dir);
}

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
    //   `krita.rs` multiplies scalar × curve → eff_cr = 0 (matches Krita).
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
    super::resolve::base64_decode(s)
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
