use super::super::*;
use crate::Catalog;
use crita_brush_engine::{PaintingMode, SmudgeMode, TipShape};

fn presets_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/presets")
}

#[test]
fn mix_per_dab_and_amount_keys_parse_optional_and_clamped() {
    let base_xml = r#"<Preset name="t" paintopid="defaultbrush">
        <param name="MixPerDab" type="bool">true</param>
        <param name="ColorMixAmount" type="float">0.35</param>
    </Preset>"#;
    let (p, report) = map_preset_xml(base_xml, &mut Catalog::default(), Some("t")).unwrap();
    assert!(p.mix_per_dab);
    assert!((p.color_mix_amount - 0.35).abs() < 1e-6);
    assert!(
        report.unsupported_fields.is_empty(),
        "{:?}",
        report.unsupported_fields
    );
    assert!(
        report.unmapped_keys.is_empty(),
        "{:?}",
        report.unmapped_keys
    );

    for (raw, want) in [("1.5", 1.0f32), ("-0.25", 0.0f32), ("0.6", 0.6f32)] {
        let xml = format!(
            r#"<Preset name="t" paintopid="defaultbrush"><param name="ColorMixAmount" type="float">{raw}</param></Preset>"#
        );
        let (p, _) = map_preset_xml(&xml, &mut Catalog::default(), Some("t")).unwrap();
        assert!(
            (p.color_mix_amount - want).abs() < 1e-6,
            "{raw} -> {}",
            p.color_mix_amount
        );
        assert!(!p.mix_per_dab, "absent MixPerDab keeps default false");
    }

    let legacy_tag_xml = r#"<Preset name="t" paintopid="defaultbrush">
        <MixPerDab>true</MixPerDab><ColorMixAmount>0.5</ColorMixAmount>
    </Preset>"#;
    let (p, _) = map_preset_xml(legacy_tag_xml, &mut Catalog::default(), Some("t")).unwrap();
    assert!(p.mix_per_dab && (p.color_mix_amount - 0.5).abs() < 1e-6);
}

#[test]
fn shipped_gouache_presets_round_trip_cleanly() {
    let cases = [
        (
            "Gouache Smudge (Spectral).kpp",
            "colorsmudge",
            ColorMixMode::Spectral,
        ),
        ("Gouache Smudge (PBM).kpp", "colorsmudge", ColorMixMode::Pbm),
        (
            "Gouache Dirty (Spectral).kpp",
            "defaultbrush",
            ColorMixMode::Spectral,
        ),
        ("Gouache Dirty (PBM).kpp", "defaultbrush", ColorMixMode::Pbm),
    ];
    let dir = presets_dir();
    for (file, expected_id, expected_mix) in cases {
        let path = dir.join(file);
        let header = read_kpp_header(&path, &std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            header.paintop_id.as_deref(),
            Some(expected_id),
            "{file} header paintopid"
        );
        assert!(
            header.width >= 200 && header.height >= 200,
            "{file} preview dims"
        );

        let preset = read_kpp(&path).unwrap_or_else(|e| panic!("read_kpp {file}: {e}"));
        let (typed, report) =
            map_preset_xml_typed(&preset.xml, &mut Catalog::default(), Some(&preset.name))
                .unwrap_or_else(|e| panic!("map {file}: {e}"));
        assert!(
            report.unsupported_fields.is_empty(),
            "{file} unexpected unsupported_fields: {:?}",
            report.unsupported_fields
        );
        assert!(
            report.unmapped_keys.is_empty(),
            "{file} unexpected unmapped_keys: {:?}",
            report.unmapped_keys
        );

        if expected_id == "colorsmudge" {
            let ImportedPreset::ColorSmudge {
                params: cs, base, ..
            } = typed
            else {
                panic!("{file} expected ImportedPreset::ColorSmudge");
            };
            assert_eq!(cs.color_mix_mode, expected_mix, "{file} cs.color_mix_mode");
            assert_eq!(
                base.color_mix_mode, expected_mix,
                "{file} base.color_mix_mode"
            );
            assert!((cs.size - 110.0).abs() < 1e-4 && (base.size - 110.0).abs() < 1e-4);
            assert!((cs.spacing - 0.03).abs() < 1e-6 && (base.spacing - 0.03).abs() < 1e-6);
            assert!((base.tip.fade_h - 0.75).abs() < 1e-6 && (base.tip.fade_v - 0.75).abs() < 1e-6);
            assert!((base.tip.ratio - 0.65).abs() < 1e-6);
            assert_eq!(base.tip.shape, TipShape::Rectangle);
            assert!(!base.tip.auto_spacing);
            assert_eq!(cs.mode, SmudgeMode::Dulling);
            assert!(cs.use_new_engine);
            assert!(cs.smear_alpha);
            assert!(
                (cs.smudge_rate - 0.65).abs() < 1e-5,
                "smudge_rate = {}",
                cs.smudge_rate
            );
            assert!(
                (cs.color_rate - 0.20).abs() < 1e-5,
                "color_rate = {}",
                cs.color_rate
            );
            assert!(
                (cs.smudge_radius - 0.50).abs() < 1e-5,
                "smudge_radius = {}",
                cs.smudge_radius
            );
        } else {
            let ImportedPreset::Pixel(p) = typed else {
                panic!("{file} expected ImportedPreset::Pixel");
            };
            assert!((p.size - 110.0).abs() < 1e-4);
            assert!((p.spacing - 0.03).abs() < 1e-6);
            assert!((p.tip.fade_h - 0.75).abs() < 1e-6 && (p.tip.fade_v - 0.75).abs() < 1e-6);
            assert!((p.tip.ratio - 0.65).abs() < 1e-6);
            assert_eq!(p.tip.shape, TipShape::Rectangle);
            assert!(!p.tip.auto_spacing);
            assert_eq!(p.color_dynamics.painting_mode, PaintingMode::Wash);
            assert_eq!(p.color_mix_mode, expected_mix);
            assert!(p.mix_per_dab);
            assert!((p.color_mix_amount - 0.35).abs() < 1e-6);
            assert!((p.opacity - 0.95).abs() < 1e-5);
            assert!((p.flow_option.strength as f32 - 0.70).abs() < 1e-5);
        }
    }
}
