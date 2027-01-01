use super::super::*;
use super::common::*;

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
