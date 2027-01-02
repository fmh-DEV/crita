use crita_brush_engine::{
    factory_for, mix, registry, src_over, AutoBrushMask, AutoMix, BrushPreset, BrushTip,
    ColorMixMode, ColorSmudgeBrush, ColorSmudgeParams, CurveOption, Image, MaskType, PaintOp,
    PenSample, PixelBrush, PixelBrushParams, Rgba, SampleMode, SensorData, SensorId, Surface,
    TipShape,
};

const EPS: f32 = 1e-5;

#[test]
fn mask_center_opaque_edge_transparent() {
    let m = AutoBrushMask::new(10.0, 0.8);
    assert!((m.at(10, 10) - 1.0).abs() < EPS);
    assert_eq!(m.at(0, 0), 0.0);
    let inner = 8.0f32;
    let d = (inner + 10.0) / 2.0;
    let v = m.at((10.0 + d).round() as usize, 10);
    assert!(v > 0.1 && v < 0.9, "falloff parcial esperado, obteve {v}");
}

#[test]
fn blend_semantics() {
    let r = src_over(Rgba::rgb(0.0, 0.0, 1.0), Rgba::rgb(1.0, 0.0, 0.0));
    assert!((r.r - 1.0).abs() < EPS && (r.a - 1.0).abs() < EPS);
    let m = mix(Rgba::rgb(1.0, 0.0, 0.0), Rgba::rgb(0.0, 0.0, 1.0), 0.5);
    assert!((m.r - 0.5).abs() < EPS && (m.b - 0.5).abs() < EPS);
}

#[test]
fn dab_pinta_centro() {
    let mut img = Image::new(64, 64, Rgba::WHITE);
    let brush = PixelBrush::new(PixelBrushParams {
        color: Rgba::rgb(1.0, 0.0, 0.0),
        ..Default::default()
    });
    brush.dab(&mut img, 32.0, 32.0, 1.0);
    let c = img.get(32, 32);
    assert!(
        c.r > 0.9 && c.g < 0.2,
        "centro do dab deveria ser vermelho: {c:?}"
    );
}

#[test]
fn pixel_brush_nao_arrasta_tinta() {
    // pixel brush puro: pintar azul sobre vermelho cobre com azul (src-over),
    // nunca mistura com o que está no canvas
    let mut img = Image::new(64, 64, Rgba::rgb(0.9, 0.1, 0.1));
    let brush = PixelBrush::new(PixelBrushParams {
        color: Rgba::rgb(0.1, 0.2, 0.9),
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        ..Default::default()
    });
    brush.dab(&mut img, 32.0, 32.0, 1.0);
    let c = img.get(32, 32);
    assert!(
        c.b > 0.8 && c.r < 0.2,
        "pixel brush deve cobrir, não misturar: {c:?}"
    );
}

#[test]
fn smudge_mistura_cor_do_canvas_e_do_pincel() {
    // canvas vermelho, pincel azul com smudge: o 1º dab ancora (m_firstRun) e o
    // 2º deposita algo entre vermelho e azul (nunca cobrir de uma vez)
    let mut img = Image::new(64, 64, Rgba::rgb(0.9, 0.1, 0.1));
    let mut brush = ColorSmudgeBrush::new(ColorSmudgeParams {
        color: Rgba::rgb(0.1, 0.2, 0.9),
        smudge_rate: 0.7,
        color_rate: 0.4,
        hardness: 1.0,
        ..Default::default()
    });
    brush.dab(&mut img, 30.0, 32.0, 1.0);
    brush.dab(&mut img, 32.0, 32.0, 1.0);
    let c = img.get(32, 32);
    assert!(
        c.r < 0.9 && c.b > 0.1,
        "esperava mistura do canvas vermelho com o pincel azul (não intocado), obteve {c:?}"
    );
    assert!(
        c.r > 0.1 && c.b < 0.9,
        "esperava que o vermelho original continuasse presente (não cobre 100%), obteve {c:?}"
    );
}

#[test]
fn size_option_escala_raio_com_pressao() {
    // default do Krita: Size com sensor Pressure — pressão 0.25 → raio ¼.
    // size default 24 (raio 12 a p=1): pixel a 8px do centro só é pintado
    // com pressão cheia. Usa um tip duro (fade 1.0) para que o teste meça só
    // a geometria do raio, independente do fade default do brush.
    let hard = BrushTip {
        fade_h: 1.0,
        fade_v: 1.0,
        ..Default::default()
    };
    let mut cheio = Image::new(64, 64, Rgba::TRANSPARENT);
    let mut b1 = PixelBrush::new(PixelBrushParams {
        tip: hard.clone(),
        ..Default::default()
    });
    b1.line_to(&mut cheio, &PenSample::mouse(32.0, 32.0));
    assert!(
        cheio.get(40, 32).a > 0.9,
        "p=1: raio 12 cobre 8px do centro"
    );

    let mut fraco = Image::new(64, 64, Rgba::TRANSPARENT);
    let mut b2 = PixelBrush::new(PixelBrushParams {
        tip: hard,
        ..Default::default()
    });
    b2.line_to(
        &mut fraco,
        &PenSample {
            pressure: 0.25,
            ..PenSample::mouse(32.0, 32.0)
        },
    );
    assert!(fraco.get(32, 32).a > 0.9, "p=0.25: centro ainda pinta");
    assert_eq!(fraco.get(40, 32).a, 0.0, "p=0.25: raio 3 não alcança 8px");
}

#[test]
fn opacity_option_escala_alfa_com_pressao() {
    let mut img = Image::new(64, 64, Rgba::TRANSPARENT);
    let mut brush = PixelBrush::new(PixelBrushParams {
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        opacity_option: CurveOption::new("Opacity").with_pressure_default(),
        ..Default::default()
    });
    brush.line_to(
        &mut img,
        &PenSample {
            pressure: 0.5,
            ..PenSample::mouse(32.0, 32.0)
        },
    );
    let a = img.get(32, 32).a;
    assert!(
        (a - 0.5).abs() < 1e-3,
        "alfa = opacidade × pressão, obteve {a}"
    );
}

#[test]
fn flow_option_escala_alfa_com_pressao() {
    // Flow is checkable: with the checkbox on, the curve modulates the base
    // Flow % (strength × curve). Here pressure drives it.
    let mut flow_option = CurveOption::new("Flow").with_pressure_default();
    flow_option.is_checked = true;
    let mut img = Image::new(64, 64, Rgba::TRANSPARENT);
    let mut brush = PixelBrush::new(PixelBrushParams {
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        flow_option,
        ..Default::default()
    });
    brush.line_to(
        &mut img,
        &PenSample {
            pressure: 0.5,
            ..PenSample::mouse(32.0, 32.0)
        },
    );
    let a = img.get(32, 32).a;
    assert!((a - 0.5).abs() < 1e-3, "alfa = flow × pressão, obteve {a}");
}

#[test]
fn flow_sem_sensores_usa_strength_e_multiplica_opacidade() {
    // sem sensores ativos: a strength é o valor; o alfa final do dab é
    // opacidade × flow (Krita: dabOpacity × dabFlow)
    let mut flow_option = CurveOption::new("Flow");
    flow_option.strength = 0.5;
    let mut img = Image::new(64, 64, Rgba::TRANSPARENT);
    let mut brush = PixelBrush::new(PixelBrushParams {
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        opacity: 0.8,
        flow_option,
        ..Default::default()
    });
    brush.line_to(&mut img, &PenSample::mouse(32.0, 32.0));
    let a = img.get(32, 32).a;
    assert!(
        (a - 0.4).abs() < 1e-3,
        "alfa = opacidade × flow, obteve {a}"
    );
}

#[test]
fn alpha_darken_converge_na_opacidade_sem_acumular() {
    // modo wash do Krita: repintar o mesmo ponto com a mesma opacidade NÃO
    // acumula alfa (src-over daria 0.5 → 0.75 → 0.875)
    let mut img = Image::new(64, 64, Rgba::TRANSPARENT);
    let brush = PixelBrush::new(PixelBrushParams {
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        opacity: 0.5,
        ..Default::default()
    });
    brush.dab(&mut img, 32.0, 32.0, 1.0);
    brush.dab(&mut img, 32.0, 32.0, 1.0);
    brush.dab(&mut img, 32.0, 32.0, 1.0);
    let a = img.get(32, 32).a;
    assert!(
        (a - 0.5).abs() < 1e-3,
        "alfa converge para a opacidade, obteve {a}"
    );
}

#[test]
fn flow_baixo_acumula_alfa_geometricamente() {
    // flow < 1: cada dab aproxima o alfa do alvo pela fração flow — alvo
    // 1.0 com flow 0.5: 0.5, 0.75, 0.875... (o "build-up" do manual do
    // Krita; é o que separa Flow de Opacity)
    let mut flow_option = CurveOption::new("Flow");
    flow_option.strength = 0.5;
    let mut img = Image::new(64, 64, Rgba::TRANSPARENT);
    let brush = PixelBrush::new(PixelBrushParams {
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        flow_option,
        ..Default::default()
    });
    brush.dab(&mut img, 32.0, 32.0, 1.0);
    assert!(
        (img.get(32, 32).a - 0.5).abs() < 1e-3,
        "dab 1: {}",
        img.get(32, 32).a
    );
    brush.dab(&mut img, 32.0, 32.0, 1.0);
    assert!(
        (img.get(32, 32).a - 0.75).abs() < 1e-3,
        "dab 2: {}",
        img.get(32, 32).a
    );
    brush.dab(&mut img, 32.0, 32.0, 1.0);
    assert!(
        (img.get(32, 32).a - 0.875).abs() < 1e-3,
        "dab 3: {}",
        img.get(32, 32).a
    );
}

#[test]
fn opcao_desmarcada_e_noop() {
    // Size desmarcado: pressão baixa NÃO encolhe o dab (o checkbox do
    // brush editor do Krita desligado)
    let mut size_option = CurveOption::new("Size").with_pressure_default();
    size_option.is_checked = false;
    let mut img = Image::new(64, 64, Rgba::TRANSPARENT);
    let hard = BrushTip {
        fade_h: 1.0,
        fade_v: 1.0,
        ..Default::default()
    };
    let mut brush = PixelBrush::new(PixelBrushParams {
        size_option,
        tip: hard,
        ..Default::default()
    });
    brush.line_to(
        &mut img,
        &PenSample {
            pressure: 0.25,
            ..PenSample::mouse(32.0, 32.0)
        },
    );
    assert!(
        img.get(40, 32).a > 0.9,
        "opção off: raio cheio mesmo a p=0.25"
    );
}

#[test]
fn ratio_option_achata_o_dab() {
    // Ratio com strength fixa 0.5 (sem sensores): ry = rx/2 — o dab fica
    // mais largo que alto (Krita: KisDabShape scaleY = scale·ratio)
    let mut ratio_option = CurveOption::new("Ratio");
    ratio_option.strength = 0.5;
    let mut img = Image::new(64, 64, Rgba::TRANSPARENT);
    let brush = PixelBrush::new(PixelBrushParams {
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        ratio_option,
        ..Default::default()
    });
    brush.dab(&mut img, 32.0, 32.0, 1.0);
    let mut max_dx = 0i32;
    let mut max_dy = 0i32;
    for y in 0..64 {
        for x in 0..64 {
            if img.get(x, y).a > 0.5 {
                max_dx = max_dx.max((x as i32 - 32).abs());
                max_dy = max_dy.max((y as i32 - 32).abs());
            }
        }
    }
    // size default 24 → rx 12, ry 6 (bordas de AA ficam abaixo de 0.5)
    assert!(
        max_dx >= 10 && max_dy <= 7,
        "ratio 0.5: esperava ~11×5, obteve {max_dx}×{max_dy}"
    );
}

#[test]
fn rotation_option_alinha_elipse_ao_traco() {
    // Ratio 0.5 + Rotation com sensor DrawingAngle: o eixo longo da elipse
    // acompanha a direção do traço (Krita: drawingangle → rotationLikeValue
    // → ângulo do dab). Traço vertical: sem Rotation a banda é larga;
    // com Rotation ela fica estreita (dabs girados 90°).
    let params = |with_rotation: bool| {
        let mut ratio_option = CurveOption::new("Ratio");
        ratio_option.strength = 0.5;
        let mut rotation_option = CurveOption::new("Rotation");
        rotation_option.is_checked = with_rotation;
        let mut da = SensorData::new(SensorId::DrawingAngle);
        da.is_active = true;
        rotation_option.sensors.push(da);
        PixelBrushParams {
            tip: BrushTip {
                fade_h: 1.0,
                fade_v: 1.0,
                ..Default::default()
            },
            ratio_option,
            rotation_option,
            ..Default::default()
        }
    };
    let band_width = |with_rotation: bool| {
        let mut img = Image::new(64, 64, Rgba::TRANSPARENT);
        let mut brush = PixelBrush::new(params(with_rotation));
        brush.line_to(&mut img, &PenSample::mouse(32.0, 20.0));
        brush.line_to(&mut img, &PenSample::mouse(32.0, 44.0));
        // longe do primeiro dab (que ainda não tem drawing angle)
        (0..64).filter(|&x| img.get(x, 40).a > 0.5).count()
    };
    let sem = band_width(false);
    let com = band_width(true);
    assert!(sem >= 20, "sem rotation: banda larga (~22px), obteve {sem}");
    assert!(
        com + 8 <= sem,
        "com rotation: banda estreita (~12px), obteve {com} vs {sem}"
    );
}

#[test]
fn spacing_option_encolhe_o_passo_dos_dabs() {
    // Krita: KisSpacingOption multiplica o spacing base por
    // computeSizeLikeValue (aqui strength 0.5, sem sensores). size 8,
    // spacing 1.0: passo 8 (buracos entre dabs em y+3) vs passo 4 (cobre).
    let paint = |spacing_option: CurveOption| {
        let mut img = Image::new(64, 64, Rgba::TRANSPARENT);
        let mut brush = PixelBrush::new(PixelBrushParams {
            size: 8.0,
            // Teste de spacing MANUAL: desliga o Auto (default do app = ligado).
            tip: BrushTip {
                fade_h: 1.0,
                fade_v: 1.0,
                auto_spacing: false,
                ..Default::default()
            },
            spacing: 1.0,
            spacing_option,
            ..Default::default()
        });
        brush.line_to(&mut img, &PenSample::mouse(4.0, 32.0));
        brush.line_to(&mut img, &PenSample::mouse(60.0, 32.0));
        img
    };
    let mut off = CurveOption::new("Spacing");
    off.is_checked = false;
    let mut denso = CurveOption::new("Spacing");
    denso.is_checked = true;
    denso.strength = 0.5;
    let cheio = paint(off);
    let denso = paint(denso);
    // Measure the shallowest point of the stroke: with step 8 (size 8) the
    // dabs only touch, leaving a visible valley; with step 4 they overlap.
    let valley = |img: &Image| (2..58).map(|x| img.get(x, 32).a).fold(1.0f32, f32::min);
    assert!(
        valley(&cheio) < 0.5,
        "passo 8px deixa vale: {}",
        valley(&cheio)
    );
    assert!(valley(&denso) > 0.9, "passo 4px cobre: {}", valley(&denso));
}

#[test]
fn scatter_desloca_o_dab_aleatoriamente() {
    // Krita: KisScatterOption::apply — jitter = (2r−1)·diâmetro·valor.
    // Sem scatter o dab fica centrado; ligado, o centro de massa se desloca
    // (RNG determinístico do StrokeMetrics, seed 1 no dab isolado).
    fn centro_de_massa(img: &Image) -> (f32, f32) {
        let (mut sx, mut sy, mut w) = (0.0f32, 0.0f32, 0.0f32);
        for y in 0..img.height() {
            for x in 0..img.width() {
                let a = img.get(x, y).a;
                if a > 0.0 {
                    sx += x as f32 * a;
                    sy += y as f32 * a;
                    w += a;
                }
            }
        }
        (sx / w, sy / w)
    }
    let mut scatter_option = CurveOption::new("Scatter");
    scatter_option.is_checked = true;
    scatter_option.strength = 5.0;
    let mut img = Image::new(256, 256, Rgba::TRANSPARENT);
    let brush = PixelBrush::new(PixelBrushParams {
        size: 16.0,
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        scatter_option,
        ..Default::default()
    });
    brush.dab(&mut img, 128.0, 128.0, 1.0);
    let (cx, cy) = centro_de_massa(&img);
    let dist = ((cx - 128.0).powi(2) + (cy - 128.0).powi(2)).sqrt();
    assert!(
        dist > 1.0,
        "scatter deveria deslocar o dab, centro em ({cx}, {cy})"
    );
}

#[test]
fn sharpness_limita_o_alfa_da_mascara() {
    // Krita: KisSharpnessOption::applyThreshold — strength 1.0, sem
    // softness: qualquer alfa > 0 vira 1 e o resto vira 0 (dab sem
    // gradiente). Desmarcado mantém o falloff suave.
    fn conta_intermediarios(img: &Image) -> usize {
        let mut n = 0;
        for y in 0..img.height() {
            for x in 0..img.width() {
                let a = img.get(x, y).a;
                if a > 1e-4 && a < 0.999 {
                    n += 1;
                }
            }
        }
        n
    }
    let paint = |sharpness_option: CurveOption| {
        let mut img = Image::new(64, 64, Rgba::TRANSPARENT);
        let brush = PixelBrush::new(PixelBrushParams {
            size: 32.0,
            tip: BrushTip {
                fade_h: 0.2,
                fade_v: 0.2,
                ..Default::default()
            },
            sharpness_option,
            ..Default::default()
        });
        brush.dab(&mut img, 32.0, 32.0, 1.0);
        img
    };
    let mut off = CurveOption::new("Sharpness");
    off.is_checked = false;
    let mut on = CurveOption::new("Sharpness");
    on.is_checked = true;
    let suave = paint(off);
    let duro = paint(on);
    assert!(
        conta_intermediarios(&suave) > 10,
        "máscara soft deveria ter falloff"
    );
    assert_eq!(
        conta_intermediarios(&duro),
        0,
        "sharpness torna o alfa binário"
    );
    assert!(duro.get(32, 32).a > 0.9, "centro continua opaco");
}

#[test]
fn auto_mix_mistura_azul_com_amarelo_do_canvas() {
    // Brush azul passando sobre tinta amarela: a cor do traço suja com o
    // canvas e vira verde (K-M), mantendo borda nítida (não é smudge).
    let mut img = Image::new(64, 64, Rgba::rgb(1.0, 1.0, 0.0));
    let brush = PixelBrush::new(PixelBrushParams {
        size: 24.0,
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        opacity: 1.0,
        color: Rgba::rgb(0.0, 0.0, 1.0),
        color_mix_mode: ColorMixMode::Spectral,
        auto_mix: Some(AutoMix {
            amount: 0.5,
            sample_radius: 8.0,
            sample_mode: SampleMode::RegionMean,
        }),
        ..Default::default()
    });
    brush.dab(&mut img, 32.0, 32.0, 1.0);
    let c = img.get(32, 32);
    assert!(
        c.g > c.r && c.g > c.b,
        "azul + amarelo deveria dar verde: {c:?}"
    );
    assert!(c.r < 0.6 && c.b < 0.6, "mistura não pode ser cinza: {c:?}");
}

#[test]
fn auto_mix_nao_suja_em_canvas_vazio() {
    let mut img = Image::new(64, 64, Rgba::TRANSPARENT);
    let brush = PixelBrush::new(PixelBrushParams {
        size: 24.0,
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        color: Rgba::rgb(0.0, 0.0, 1.0),
        auto_mix: Some(AutoMix {
            amount: 1.0,
            sample_radius: 8.0,
            sample_mode: SampleMode::RegionMean,
        }),
        ..Default::default()
    });
    brush.dab(&mut img, 32.0, 32.0, 1.0);
    let c = img.get(32, 32);
    assert!(
        c.b > 0.9 && c.r < 0.1 && c.g < 0.1,
        "papel vazio mantém a cor pura: {c:?}"
    );
}

#[test]
fn auto_mix_amount_zero_e_noop() {
    let mut img = Image::new(64, 64, Rgba::rgb(1.0, 1.0, 0.0));
    let brush = PixelBrush::new(PixelBrushParams {
        size: 24.0,
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        color: Rgba::rgb(0.0, 0.0, 1.0),
        auto_mix: Some(AutoMix {
            amount: 0.0,
            sample_radius: 8.0,
            sample_mode: SampleMode::RegionMean,
        }),
        ..Default::default()
    });
    brush.dab(&mut img, 32.0, 32.0, 1.0);
    let c = img.get(32, 32);
    assert!(c.b > 0.9 && c.r < 0.1, "amount 0 = cor pura: {c:?}");
}

#[test]
fn auto_mix_uses_brush_color_mix_mode_pbm() {
    // `color_mix_mode` é propriedade do brush: Pbm deve fazer azul+amarelo →
    // verde pelo caminho do auto-mix, igual ao espectral mas com outro modelo.
    let mut img = Image::new(64, 64, Rgba::rgb(1.0, 1.0, 0.0));
    let brush = PixelBrush::new(PixelBrushParams {
        size: 24.0,
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        opacity: 1.0,
        color: Rgba::rgb(0.0, 0.0, 1.0),
        color_mix_mode: ColorMixMode::Pbm,
        auto_mix: Some(AutoMix {
            amount: 0.5,
            sample_radius: 8.0,
            sample_mode: SampleMode::RegionMean,
        }),
        ..Default::default()
    });
    brush.dab(&mut img, 32.0, 32.0, 1.0);
    let c = img.get(32, 32);
    assert!(
        c.g > c.r && c.g > c.b,
        "PBM: azul + amarelo deveria dar verde: {c:?}"
    );
    // Compara com a mixagem direta da engine para garantir o mesmo modelo.
    let mixed = crita_brush_engine::pbm_mix([0.0, 0.0, 1.0], [1.0, 1.0, 0.0], 0.5);
    assert!(
        (c.g - mixed[1]).abs() < 0.2,
        "brush usa PBM (esperado ~{mixed:?}, veio {c:?})"
    );
}

#[test]
fn per_dab_mix_picks_up_canvas_under_each_dab() {
    // Cenário do usuário: num canvas com metade esquerda vazia e metade
    // direita amarela, um traço de pincel azul com "mix per dab" pinta AZUL
    // no vazio e VERDE ao entrar na zona amarela — cada dab mistura com o que
    // está embaixo dele. `amount` 1.0 → o dab assume a cor misturada.
    use crita_brush_engine::Stabilization;
    use crita_brush_engine::StrokeSample;
    use crita_brush_engine::StrokeSession;
    let mut img = Image::new(120, 40, Rgba::TRANSPARENT);
    for y in 0..40 {
        for x in 60..120 {
            img.set_pixel(x, y, Rgba::rgb(1.0, 1.0, 0.0));
        }
    }
    let brush = PixelBrushParams {
        size: 16.0,
        spacing: 0.1,
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        opacity: 1.0,
        color: Rgba::rgb(0.0, 0.0, 1.0),
        color_mix_mode: ColorMixMode::Pbm,
        mix_per_dab: true,
        color_mix_amount: 0.5,
        ..Default::default()
    };
    let mut session = StrokeSession::new(
        Box::new(PixelBrush::new(brush)),
        Stabilization::csp_default(),
    );
    // Traço horizontal de x=20 (vazio) a x=100 (amarelo), y=20.
    session.point(
        &mut img,
        StrokeSample::new(PenSample::mouse(20.0, 20.0), 0.0, 0.0),
    );
    for x in (20..=100).step_by(4) {
        session.point(
            &mut img,
            StrokeSample::new(PenSample::mouse(x as f32, 20.0), 0.0, 0.0),
        );
    }
    session.finish(&mut img);
    // No vazio: azul puro (sem pickup).
    let blue = img.get(25, 20);
    assert!(
        blue.b > blue.r && blue.b > blue.g,
        "vazio deveria ser azul: {blue:?}"
    );
    // Na zona amarela: azul + amarelo = verde por dab.
    let green = img.get(95, 20);
    // Misturou (não é azul puro nem amarelo puro): G/R sobem e B cai vs. o azul.
    assert!(
        green.g > 0.25 && green.b < blue.b - 0.2 && green.r > 0.1,
        "sobre amarelo deveria misturar (esverdear): {green:?} vs azul {blue:?}"
    );
}

#[test]
fn per_dab_mix_single_dab_blends_canvas_toward_tint() {
    // Dab isolado sobre amarelo puro com amount 0.5: a carga começa no puro
    // (azul), absorve o canvas por `amount` → pbm(azul, amarelo, 0.5), e a
    // reposição inicial é pequena. Resultado: esverdeado (G sobe, B cai vs.
    // azul puro), próximo do blend mas puxado um tico para o azul.
    use crita_brush_engine::Stabilization;
    use crita_brush_engine::StrokeSample;
    use crita_brush_engine::StrokeSession;
    let mut img = Image::new(48, 48, Rgba::rgb(1.0, 1.0, 0.0));
    let brush = PixelBrushParams {
        size: 16.0,
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        opacity: 1.0,
        color: Rgba::rgb(0.0, 0.0, 1.0),
        color_mix_mode: ColorMixMode::Pbm,
        mix_per_dab: true,
        color_mix_amount: 0.5,
        ..Default::default()
    };
    let mut session = StrokeSession::new(
        Box::new(PixelBrush::new(brush)),
        Stabilization::csp_default(),
    );
    session.point(
        &mut img,
        StrokeSample::new(PenSample::mouse(24.0, 24.0), 0.0, 0.0),
    );
    session.finish(&mut img);
    let c = img.get(24, 24);
    let blend = crita_brush_engine::pbm_mix([0.0, 0.0, 1.0], [1.0, 1.0, 0.0], 0.5);
    assert!(
        c.g > 0.3 && c.b < 0.95,
        "deveria misturar p/ verde, veio {c:?}"
    );
    assert!(
        (c.g - blend[1]).abs() < 0.2 && (c.b - blend[2]).abs() < 0.2,
        "próximo do blend {blend:?}, veio {c:?}"
    );
}

#[test]
fn per_dab_mix_off_paints_brush_color_everywhere() {
    // Com mix_per_dab desligado, o traço pinta a cor do pincel também sobre a
    // zona colorida (fast path: nenhuma coleta por dab).
    use crita_brush_engine::Stabilization;
    use crita_brush_engine::StrokeSample;
    use crita_brush_engine::StrokeSession;
    let mut img = Image::new(120, 40, Rgba::rgb(1.0, 1.0, 0.0));
    let brush = PixelBrushParams {
        size: 16.0,
        spacing: 0.1,
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        opacity: 1.0,
        color: Rgba::rgb(0.0, 0.0, 1.0),
        color_mix_mode: ColorMixMode::Pbm,
        mix_per_dab: false,
        ..Default::default()
    };
    let mut session = StrokeSession::new(
        Box::new(PixelBrush::new(brush)),
        Stabilization::csp_default(),
    );
    session.point(
        &mut img,
        StrokeSample::new(PenSample::mouse(20.0, 20.0), 0.0, 0.0),
    );
    for x in (20..=100).step_by(4) {
        session.point(
            &mut img,
            StrokeSample::new(PenSample::mouse(x as f32, 20.0), 0.0, 0.0),
        );
    }
    session.finish(&mut img);
    // Sobre o amarelo continua AZUL (sem pickup).
    let c = img.get(95, 20);
    assert!(c.b > c.g, "mix_per_dab off não deveria esverdear: {c:?}");
}

#[test]
fn per_dab_mix_long_stroke_keeps_blend_not_pure_cyan() {
    // Cenário do bug: traço longo de CIANO sobre AMARELO, brush 120, spacing
    // 0.09, Opacity 100%, Mix amount 50. Antes, a mistura colapsava para ciano
    // puro em poucos dabs. Com o estado de carga persistente, o traço deve
    // permanecer esverdeado (G alto, B < ciano puro 0.8) ao longo de TODO o
    // percurso, não só no primeiro dab.
    use crita_brush_engine::Stabilization;
    use crita_brush_engine::StrokeSample;
    use crita_brush_engine::StrokeSession;
    let mut img = Image::new(900, 200, Rgba::rgb(1.0, 1.0, 0.0));
    let brush = PixelBrushParams {
        size: 120.0,
        spacing: 0.09,
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        opacity: 1.0,
        color: Rgba::rgb(0.0, 0.7, 0.8), // ciano
        color_mix_mode: ColorMixMode::Pbm,
        mix_per_dab: true,
        color_mix_amount: 0.5,
        ..Default::default()
    };
    let mut session = StrokeSession::new(
        Box::new(PixelBrush::new(brush)),
        Stabilization::csp_default(),
    );
    // Traço horizontal de x=100 a x=800, y=100 (bem dentro do amarelo).
    session.point(
        &mut img,
        StrokeSample::new(PenSample::mouse(100.0, 100.0), 0.0, 0.0),
    );
    for x in (100..=800).step_by(8) {
        session.point(
            &mut img,
            StrokeSample::new(PenSample::mouse(x as f32, 100.0), 0.0, 0.0),
        );
    }
    session.finish(&mut img);
    let cyan = [0.0f32, 0.7, 0.8];
    // Em três pontos ao longo do traço: nenhum deve ser ciano puro (B colado
    // em 0.8 com R=0); todos devem mostrar mistura (G alto e/ou B reduzido e R
    // acima de zero).
    for x in [150usize, 450, 750] {
        let c = img.get(x, 100);
        let is_pure_cyan = c.r < 0.05 && (c.b - cyan[2]).abs() < 0.05;
        assert!(!is_pure_cyan, "x={x}: colapsou para ciano puro {c:?}");
        assert!(c.g > 0.3, "x={x}: perdeu o verde da mistura {c:?}");
    }
    // Compara com o ciano puro do pincel: B deve ter caído (tinta amarela
    // entrou) e R deve ter subido em boa parte do traço.
    let mid = img.get(450, 100);
    assert!(
        mid.b < cyan[2] - 0.1 && mid.r > 0.1,
        "meio do traço pouco misturado: {mid:?}"
    );
}

#[test]
fn per_dab_mix_amount_zero_is_pure_brush_color() {
    // Mix amount = 0 → fast path sem amostragem: pinta a cor pura do pincel,
    // mesmo sobre uma zona colorida.
    use crita_brush_engine::Stabilization;
    use crita_brush_engine::StrokeSample;
    use crita_brush_engine::StrokeSession;
    let mut img = Image::new(300, 100, Rgba::rgb(1.0, 1.0, 0.0));
    let brush = PixelBrushParams {
        size: 60.0,
        spacing: 0.09,
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        opacity: 1.0,
        color: Rgba::rgb(0.0, 0.7, 0.8),
        color_mix_mode: ColorMixMode::Pbm,
        mix_per_dab: true,
        color_mix_amount: 0.0,
        ..Default::default()
    };
    let mut session = StrokeSession::new(
        Box::new(PixelBrush::new(brush)),
        Stabilization::csp_default(),
    );
    session.point(
        &mut img,
        StrokeSample::new(PenSample::mouse(60.0, 50.0), 0.0, 0.0),
    );
    for x in (60..=240).step_by(8) {
        session.point(
            &mut img,
            StrokeSample::new(PenSample::mouse(x as f32, 50.0), 0.0, 0.0),
        );
    }
    session.finish(&mut img);
    let c = img.get(150, 50);
    assert!(
        c.r < 0.05 && (c.b - 0.8).abs() < 0.05 && (c.g - 0.7).abs() < 0.05,
        "amount 0 = ciano puro em todo o traço: {c:?}"
    );
}

#[test]
fn per_dab_mix_amount_full_takes_canvas() {
    // Mix amount = 100 → o dab assume a cor do canvas (amarelo puro) logo no
    // primeiro dab; na região amarela o traço fica amarelo.
    use crita_brush_engine::Stabilization;
    use crita_brush_engine::StrokeSample;
    use crita_brush_engine::StrokeSession;
    let mut img = Image::new(300, 100, Rgba::rgb(1.0, 1.0, 0.0));
    let brush = PixelBrushParams {
        size: 40.0,
        spacing: 0.09,
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        opacity: 1.0,
        color: Rgba::rgb(0.0, 0.7, 0.8),
        color_mix_mode: ColorMixMode::Pbm,
        mix_per_dab: true,
        color_mix_amount: 1.0,
        ..Default::default()
    };
    let mut session = StrokeSession::new(
        Box::new(PixelBrush::new(brush)),
        Stabilization::csp_default(),
    );
    session.point(
        &mut img,
        StrokeSample::new(PenSample::mouse(60.0, 50.0), 0.0, 0.0),
    );
    for x in (60..=240).step_by(8) {
        session.point(
            &mut img,
            StrokeSample::new(PenSample::mouse(x as f32, 50.0), 0.0, 0.0),
        );
    }
    session.finish(&mut img);
    let c = img.get(150, 50);
    // Assume o amarelo do canvas (B baixo); a reposição é 0 (1-amount=0).
    assert!(
        c.b < 0.2 && c.r > 0.8,
        "amount 100 = pega a cor do canvas (amarelo): {c:?}"
    );
}

#[test]
fn per_dab_mix_at_canvas_edges_does_not_panic() {
    // Limites do canvas: traço encostado nas bordas (amostragem clampada e
    // sem tinta fora) não pode entrar em pânico nem gerar NaN.
    use crita_brush_engine::Stabilization;
    use crita_brush_engine::StrokeSample;
    use crita_brush_engine::StrokeSession;
    let mut img = Image::new(80, 80, Rgba::rgb(1.0, 1.0, 0.0));
    let brush = PixelBrushParams {
        size: 40.0,
        spacing: 0.2,
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            ..Default::default()
        },
        opacity: 1.0,
        color: Rgba::rgb(0.0, 0.7, 0.8),
        color_mix_mode: ColorMixMode::Pbm,
        mix_per_dab: true,
        color_mix_amount: 0.5,
        ..Default::default()
    };
    let mut session = StrokeSession::new(
        Box::new(PixelBrush::new(brush)),
        Stabilization::csp_default(),
    );
    // Diagonal de canto a canto (fora da imagem nas pontas).
    session.point(
        &mut img,
        StrokeSample::new(PenSample::mouse(0.0, 0.0), 0.0, 0.0),
    );
    for i in (0..=80).step_by(6) {
        session.point(
            &mut img,
            StrokeSample::new(PenSample::mouse(i as f32, i as f32), 0.0, 0.0),
        );
    }
    session.finish(&mut img);
    for y in [10usize, 40, 70] {
        let c = img.get(40, y);
        assert!(
            c.r.is_finite() && c.g.is_finite() && c.b.is_finite() && c.a.is_finite(),
            "NaN em {y}: {c:?}"
        );
    }
}

#[test]
fn color_mix_mode_default_is_none() {
    // Sem mistura por padrão (fast path); o usuário escolhe Spectral/Pbm.
    assert_eq!(
        PixelBrushParams::default().color_mix_mode,
        ColorMixMode::None
    );
    assert!(!ColorMixMode::None.is_active());
}

#[test]
fn brush_tip_ratio_e_angle_base_compõem_com_o_paint_op() {
    use std::f32::consts::FRAC_PI_2;
    fn bbox(img: &Image) -> (usize, usize) {
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        for y in 0..img.height() {
            for x in 0..img.width() {
                if img.get(x, y).a > 0.01 {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x);
                    y1 = y1.max(y);
                }
            }
        }
        (x1 - x0 + 1, y1 - y0 + 1)
    }
    let paint = |tip: BrushTip| {
        let mut img = Image::new(64, 64, Rgba::TRANSPARENT);
        let brush = PixelBrush::new(PixelBrushParams {
            size: 40.0,
            tip,
            ..Default::default()
        });
        brush.dab(&mut img, 32.0, 32.0, 1.0);
        bbox(&img)
    };
    let (w, h) = paint(BrushTip {
        ratio: 0.5,
        ..Default::default()
    });
    assert!(w > h, "ratio base 0.5 achata: {w}x{h}");
    let (w, h) = paint(BrushTip {
        ratio: 0.5,
        angle: FRAC_PI_2,
        ..Default::default()
    });
    assert!(h > w, "angle base 90° gira a elipse: {w}x{h}");
}

#[test]
fn dab_usa_posicao_subpixel() {
    // Krita: `center = hotSpot − 0.5 + subPixel` and `floor` placement
    // (kis_auto_brush.cpp / KisPaintOp::splitCoordinate). So a dab at an
    // integer cursor is centred half a pixel up-left of it, and a fractional
    // cursor moves the whole dab by that fraction — it never snaps to pixels.
    fn centroid(x: f32) -> (f32, (f32, f32)) {
        let mut img = Image::new(64, 40, Rgba::TRANSPARENT);
        // radius 10 → no supersampling (Krita: only below 10 px).
        let brush = PixelBrush::new(PixelBrushParams {
            size: 20.0,
            ..Default::default()
        });
        brush.dab(&mut img, x, 20.0, 1.0);
        let (mut sx, mut sy, mut w) = (0.0f32, 0.0f32, 0.0f32);
        for y in 0..img.height() {
            for cx in 0..img.width() {
                let a = img.get(cx, y).a;
                if a > 0.0 {
                    sx += cx as f32 * a;
                    sy += y as f32 * a;
                    w += a;
                }
            }
        }
        (w, (sx / w, sy / w))
    }
    let (_, integer) = centroid(30.0);
    // Krita's intentional half-pixel: device centre at cursor − 0.5.
    assert!(
        (integer.0 - 29.5).abs() < 0.2,
        "centro inteiro em cursor−0.5: {:?}",
        integer
    );
    let (_, half) = centroid(30.5);
    let shift = half.0 - integer.0;
    assert!(
        (shift - 0.5).abs() < 0.2,
        "cursor 30→30.5 move o dab ~0.5px: {shift}"
    );
}

#[test]
fn dab_grid_cresce_com_a_fracao_subpixel() {
    // Krita: maskWidth/maskHeight take subPixel; an even grid grows by one
    // pixel when the fractional part pushes past the aligned rect.
    use crita_brush_engine::dab_mask_size;
    assert_eq!(dab_mask_size(10.0, 10.0, [0.0, 0.0]), (20, 20));
    assert_eq!(dab_mask_size(10.0, 10.0, [0.5, 0.5]), (21, 21));
    // `2·extent` integral stays integral (roundRect/toAlignedRect): an odd
    // diameter keeps its size instead of growing via ceil.
    assert_eq!(dab_mask_size(10.5, 10.5, [0.0, 0.0]), (21, 21));
}

#[test]
fn auto_spacing_usa_raiz_do_diametro() {
    // Krita: calcAutoSpacing = coeff·(d<1 ? d : √d). Para size 64, step ≈ 8
    // em vez de 64 (spacing 1.0), então cobre o traço sem vales.
    let paint = |auto: bool| {
        let mut img = Image::new(200, 64, Rgba::TRANSPARENT);
        let mut brush = PixelBrush::new(PixelBrushParams {
            size: 64.0,
            spacing: 1.0,
            tip: BrushTip {
                auto_spacing: auto,
                ..Default::default()
            },
            ..Default::default()
        });
        brush.line_to(&mut img, &PenSample::mouse(32.0, 32.0));
        brush.line_to(&mut img, &PenSample::mouse(168.0, 32.0));
        img
    };
    let linear = paint(false);
    let auto = paint(true);
    let sum = |img: &Image| (0..img.width()).map(|x| img.get(x, 32).a).sum::<f32>();
    assert!(
        sum(&auto) > sum(&linear) + 10.0,
        "auto spacing cobre mais: {} vs {}",
        sum(&auto),
        sum(&linear)
    );
}

#[test]
fn paintop_ids_batem_com_krita() {
    // os ids do registry são os paintopids dos presets .kpp (ADR-0002)
    assert!(factory_for("defaultbrush").is_some());
    assert!(factory_for("colorsmudge").is_some());
    assert!(factory_for("deformbrush").is_some());
    assert!(
        factory_for("mypaintbrush").is_none(),
        "engine ainda não portada"
    );
}

#[test]
fn registry_factories_produzem_engine_com_mesmo_id() {
    // toda factory registrada produz uma engine cuja identidade bate com a
    // entrada — é o que garante que preset carrega a engine certa (ADR-0006)
    for f in registry() {
        let op = (f.create)();
        assert_eq!(
            op.id(),
            f.id,
            "factory {} produziu engine com id divergente",
            f.id
        );
    }
}

#[test]
fn presets_exist() {
    let p = BrushPreset::pixel_default();
    assert_eq!(p.name, "Pixel");
    assert_eq!(p.paintop_id, "defaultbrush");
    let s = BrushPreset::smudge_default();
    assert_eq!(s.paintop_id, "colorsmudge");
}

#[test]
fn factory_cria_engine_pelo_registry() {
    // Krita: KisPaintOpRegistry::factory(paintopid) — o chamador recebe só
    // Box<dyn PaintOp> e a identidade vem do paintopid do preset
    let op = BrushPreset::pixel_default()
        .create_paint_op()
        .expect("pixel registrado");
    assert_eq!(op.id(), "defaultbrush");
    let op = BrushPreset::smudge_default()
        .create_paint_op()
        .expect("smudge registrado");
    assert_eq!(op.id(), "colorsmudge");
}

#[test]
fn tip_retangular_rotacionado_cabe_no_dirty_rect() {
    // O dirty rect do canvas recebe `BrushTip::max_alpha_half_extent(raio)`.
    // Um retângulo rotacionado 45° pinta até o canto, raio·√2 do centro; se
    // o padding fosse só o raio, os cantos ficariam fora do upload e a borda
    // externa das curvas apareceria cortada.
    let tip = BrushTip {
        shape: TipShape::Rectangle,
        ratio: 1.0,
        ..Default::default()
    };
    let extent = tip.max_alpha_half_extent(40.0, true);
    assert!(
        (extent - 40.0 * 2.0f32.sqrt()).abs() < 1e-4,
        "extent {extent}"
    );
    // Sem rotação variável, um tip a 0° tem suporte exato = raio.
    let fixed = tip.max_alpha_half_extent(40.0, false);
    assert!((fixed - 40.0).abs() < 1e-4, "fixed extent {fixed}");

    // O dab pintado em 45° confirma o alcance: nenhum alpha acima do extent.
    // (fade 1 = borda dura; sem AA o limite é o próprio canto.)
    let mut img = Image::new(160, 160, Rgba::TRANSPARENT);
    let brush = PixelBrush::new(PixelBrushParams {
        size: 80.0,
        color: Rgba::BLACK,
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            angle: std::f32::consts::FRAC_PI_4,
            ..tip
        },
        ..Default::default()
    });
    brush.dab(&mut img, 80.0, 80.0, 1.0);
    let mut reach = 0.0f32;
    for y in 0..160 {
        for x in 0..160 {
            if img.get(x, y).a > 0.0 {
                let dx = x as f32 + 0.5 - 80.0;
                let dy = y as f32 + 0.5 - 80.0;
                reach = reach.max(dx.abs().max(dy.abs()));
            }
        }
    }
    assert!(
        reach <= extent + 1.0,
        "dab alcançou {reach}px > extent {extent}px"
    );
    // E o retângulo a 45° realmente passa do raio (o padding antigo falhava).
    assert!(
        reach > 40.0 + 5.0,
        "esperava canto além do raio, obteve {reach}px"
    );
}

#[test]
fn dab_pintado_respeita_o_ratio_com_spikes() {
    // Regression: `dynamics()` used to overwrite geometry.ratio with 1.0 for
    // spikes > 2, so the canvas painted a full square while the tip preview
    // showed the squashed polygon. The grid is squared; the mask is not.
    fn paint(ratio: f32) -> Image {
        let params = PixelBrushParams {
            size: 80.0,
            color: Rgba::BLACK,
            tip: BrushTip {
                shape: TipShape::Rectangle,
                mask_type: MaskType::Default,
                spikes: 4,
                ratio,
                fade_h: 1.0,
                fade_v: 1.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let brush = PixelBrush::new(params);
        let mut img = Image::new(200, 200, Rgba::WHITE);
        brush.dab(&mut img, 100.0, 100.0, 1.0);
        img
    }
    let wide = paint(1.0);
    let squashed = paint(0.5);
    assert!(squashed.get(100, 100).r < 0.5, "centro deve estar pintado");
    assert_ne!(
        wide.data, squashed.data,
        "o dab pintado deve depender do ratio"
    );
}

#[test]
fn antebraco_do_golden_usa_a_convencao_de_meio_pixel() {
    // F1 regression: Krita's dab centre is `cursor − 0.5`. For a symmetric
    // hard disc at an integer cursor, the pixels straddling the centre have
    // equal alpha; a `round`-based placement made one side dominate.
    let mut img = Image::new(64, 64, Rgba::TRANSPARENT);
    let brush = PixelBrush::new(PixelBrushParams {
        size: 20.0,
        tip: BrushTip {
            fade_h: 1.0,
            fade_v: 1.0,
            antialias: false,
            ..Default::default()
        },
        ..Default::default()
    });
    brush.dab(&mut img, 30.0, 30.0, 1.0);
    // centre 29.5: the diagonal pixels straddling the centre are symmetric.
    let a = img.get(29, 29).a;
    let b = img.get(30, 30).a;
    assert!(
        (a - b).abs() < 0.02,
        "dab simétrico em cursor−0.5: {a} vs {b}"
    );
    // The disc stops at r = 10 from 29.5: pixel 39 at x is the last column
    // that can be touched, pixel 40 never is.
    assert_eq!(img.get(40, 29).a, 0.0, "fora do raio (29.5 + 10)");
}

#[test]
fn dab_subpixel_move_a_borda_continuamente() {
    // Deslocar o dab por frações de pixel deve redistribuir a cobertura AA,
    // não saltar de 0 para 1. Cada offset é um dab isolado (traço novo).
    let base = PixelBrushParams {
        size: 20.0,
        tip: BrushTip {
            mask_type: MaskType::Default,
            shape: TipShape::Rectangle,
            antialias: true,
            fade_h: 0.5,
            fade_v: 0.5,
            ..Default::default()
        },
        ..Default::default()
    };
    // Pixels na rampa do bordo direito do retângulo (raio 10, fade 50%).
    let probes = [38usize, 39, 40, 41];
    let mut previous = vec![0.0f32; probes.len()];
    let mut sums = Vec::new();
    let mut first = vec![0.0f32; probes.len()];
    let mut last = vec![0.0f32; probes.len()];
    for i in 0..=8 {
        let f = i as f32 / 8.0;
        let mut img = Image::new(64, 64, Rgba::TRANSPARENT);
        PixelBrush::new(base.clone()).dab(&mut img, 30.0 + f, 32.0, 1.0);
        sums.push(img.data.iter().map(|p| p.a).sum::<f32>());
        for (k, &x) in probes.iter().enumerate() {
            let a = img.get(x, 32).a;
            if i == 0 {
                first[k] = a;
            }
            last[k] = a;
            if i > 0 {
                assert!(
                    (a - previous[k]).abs() < 0.15,
                    "alfa saltou no pixel {x} ao mover o dab em 1/8 px: {} -> {a}",
                    previous[k]
                );
            }
            previous[k] = a;
        }
    }
    // A área total coberta é invariante ao subpixel (AA só redistribui).
    let min = sums.iter().cloned().fold(f32::INFINITY, f32::min);
    let max = sums.iter().cloned().fold(0.0f32, f32::max);
    assert!(
        (max - min) / max < 0.01,
        "área total variou com o subpixel: {min}..{max}"
    );
    // E a borda de fato varre os pixels sonda (o dab se moveu).
    assert!(
        first.iter().zip(&last).any(|(a, b)| (a - b).abs() > 0.1),
        "nenhum pixel da borda mudou ao mover o dab 1 px: {first:?} -> {last:?}"
    );
}

#[test]
fn traco_com_spacing_denso_nao_passa_da_opacidade() {
    // Comportamento Krita (AlphaDarken Creamy): em espaçamento denso e flow=1,
    // o alfa do traço converge para a opacidade; nunca a ultrapassa. A suavidade
    // da rampa é controlada pelo Flow (ver o teste de flow abaixo), não pelo clamp.
    let mut params = PixelBrushParams {
        size: 47.0,
        opacity: 1.0,
        ..Default::default()
    };
    params.tip.mask_type = MaskType::Default;
    params.tip.shape = TipShape::Rectangle;
    params.tip.antialias = true;
    params.tip.fade_h = 0.5;
    params.tip.fade_v = 0.5;
    params.tip.auto_spacing = true;
    params.tip.auto_spacing_coeff = 0.10;

    let mut img = Image::new(512, 256, Rgba::TRANSPARENT);
    let mut op = PixelBrush::new(params);
    op.reset_stroke();
    let mut x = 80.0;
    while x <= 430.0 {
        op.line_to(&mut img, &PenSample::mouse(x, 128.0));
        x += 1.0;
    }
    for y in 0..img.height {
        for px in 0..img.width {
            let a = img.get(px, y).a;
            assert!(a <= 1.0 + 1e-5, "alfa passou de 1 em ({px},{y}): {a}");
        }
    }
    // O centro do traço chega à opacidade (união dos dabs).
    assert!(img.get(250, 128).a > 0.99, "centro não atingiu a opacidade");
}

#[test]
fn flow_baixo_abre_a_rampa_do_bordo() {
    // Krita: com Flow baixo, o alpha-darken não converge para a opacidade num
    // dab e o bordo externo fica suave (vários pixels de alfa parcial).
    let mut params = PixelBrushParams {
        size: 47.0,
        opacity: 1.0,
        ..Default::default()
    };
    params.tip.mask_type = MaskType::Default;
    params.tip.shape = TipShape::Rectangle;
    params.tip.antialias = true;
    params.tip.fade_h = 0.5;
    params.tip.fade_v = 0.5;
    params.tip.auto_spacing = true;
    params.tip.auto_spacing_coeff = 0.10;
    params.flow_option.strength = 0.1;

    let mut img = Image::new(512, 256, Rgba::TRANSPARENT);
    let mut op = PixelBrush::new(params);
    op.reset_stroke();
    let mut x = 80.0;
    while x <= 430.0 {
        op.line_to(&mut img, &PenSample::mouse(x, 128.0));
        x += 1.0;
    }
    let profile: Vec<f32> = (96..128).map(|y| img.get(250, y).a).collect();
    let partial = profile.iter().filter(|a| **a > 0.02 && **a < 0.98).count();
    assert!(
        partial >= 5,
        "flow baixo deveria manter uma rampa: {profile:?}"
    );
}

#[test]
fn ratio_baixo_traco_vertical_sem_fresta() {
    // Reproduz o sintoma reportado: Shape=Rectangle, Ratio=0.19, size grande.
    // Num traço vertical os dabs precisam se sobrepor no eixo curto; com
    // spacing isotrópico (só a largura) sobravam fatias horizontais claras.
    // Dab pequeno (baixa pressão reduz o diâmetro): é o regime em que o
    // spacing isotrópico √D ultrapassa a altura D·ratio e abre a fresta.
    let mut img = Image::new(80, 200, Rgba::TRANSPARENT);
    let mut p = PixelBrushParams {
        size: 24.0, // px físicos; altura = 24·0.19 ≈ 4.56
        device_scale: 1.0,
        opacity: 1.0,
        ..Default::default()
    };
    p.tip.auto_spacing = true;
    p.tip.auto_spacing_coeff = 1.0;
    p.tip.ratio = 0.19;
    p.tip.spikes = 2;
    let mut brush = PixelBrush::new(p);
    for i in 0..=80 {
        let y = 40.0 + i as f32 * 1.5;
        brush.line_to(&mut img, &PenSample::mouse(40.0, y));
    }
    // A coluna central deve ficar praticamente opaca de ponta a ponta — sem
    // "fresta" horizontal (queda de alfa) entre dabs consecutivos.
    let mut min_a = 1.0f32;
    for y in 45..155 {
        min_a = min_a.min(img.get(40, y).a);
    }
    assert!(
        min_a > 0.95,
        "fresta no traço vertical: alfa mínimo {min_a}"
    );
}

#[test]
fn spacing_acompanha_a_pressao_dentro_do_segmento() {
    // Item 2: o espaçamento é reavaliado POR DAB (Krita: effectiveSpacing em
    // paintAt), não congelado no início do segmento. Com Size ligado à pressão
    // e spacing manual (= diâmetro), o passo acompanha o diâmetro corrente.
    let mut p = PixelBrushParams {
        size: 40.0,
        opacity: 1.0,
        ..Default::default()
    };
    p.tip.auto_spacing = true;
    p.tip.auto_spacing_coeff = 0.5;
    p.tip.shape = TipShape::Circle;
    p.tip.ratio = 1.0;
    p.tip.antialias = true;
    p.size_option = p.size_option.with_pressure_default();

    // Um único segmento de 400 px cuja pressão vai de 1.0 para 0.5.
    let mut img = Image::new(500, 200, Rgba::TRANSPARENT);
    let mut op = PixelBrush::new(p);
    op.reset_stroke();
    op.line_to(
        &mut img,
        &PenSample {
            pressure: 1.0,
            ..PenSample::mouse(40.0, 100.0)
        },
    );
    op.line_to(
        &mut img,
        &PenSample {
            pressure: 0.5,
            ..PenSample::mouse(440.0, 100.0)
        },
    );

    // Alcança o fim (com pressão 0.5 o dab final ainda cobre a linha do eixo).
    let mut last_nonzero = 0;
    for x in 0..img.width {
        if img.get(x, 100).a > 0.05 {
            last_nonzero = x;
        }
    }
    assert!(last_nonzero > 435, "traço cobre até o fim: {last_nonzero}");

    // Traço contínuo (sem lacunas no miolo) e mais estreito no fim, sinal de
    // que o spacing acompanha o diâmetro reavaliado por dab.
    let mut min_axis = 1.0f32;
    for x in 80..420 {
        min_axis = min_axis.min(img.get(x, 100).a);
    }
    assert!(
        min_axis > 0.3,
        "traço contínuo no eixo: alfa mínimo {min_axis}"
    );
    let width_at = |x: usize| (0..img.height).filter(|&y| img.get(x, y).a > 0.5).count();
    assert!(
        width_at(85) > width_at(430) + 2,
        "largura cai com a pressão"
    );
}
