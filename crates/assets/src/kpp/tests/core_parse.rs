use super::super::*;
use super::common::*;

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
