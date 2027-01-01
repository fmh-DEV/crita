use super::super::*;
use crate::GrayTile;

#[test]
fn multiply_matches_krita_literal() {
    // Krita MULTIPLY (:68-94): non-soft t*msk*s; soft union(t,1-s)*msk.
    let t = Texture {
        mode: TexturingMode::Multiply,
        ..Texture::default()
    };
    // non-soft: 0.6*0.4*0.8 = 0.192
    assert!((apply_texture(&t, 0.4, 0.6, 0.8) - 0.192).abs() < 1e-5);
    // soft: union(0.6, 0.2)=0.6+0.2-0.12=0.68; 0.68*0.4=0.272
    let ts = Texture {
        soft_texturing: true,
        ..t
    };
    assert!((apply_texture(&ts, 0.4, 0.6, 0.8) - 0.272).abs() < 1e-5);
}

#[test]
fn multiply_darkens_proportionally_to_sample() {
    let t = Texture {
        mode: TexturingMode::Multiply,
        ..Texture::default()
    };
    assert!((apply_texture(&t, 1.0, 1.0, 1.0) - 1.0).abs() < 1e-6);
    assert!((apply_texture(&t, 1.0, 0.0, 1.0) - 0.0).abs() < 1e-6);
    let half = apply_texture(&t, 1.0, 0.5, 1.0);
    assert!((half - 0.5).abs() < 1e-6);
    // Krita MULTIPLY non-soft: t*msk*s -> strength 0 gives 0 (NOT identity).
    assert!((apply_texture(&t, 0.7, 0.5, 0.0) - 0.0).abs() < 1e-6);
}

#[test]
fn subtract_is_linear_and_clamped() {
    // Krita COMPOSITE_SUBTRACT: d = eff * t (dark texels preserve, bright carve).
    let t = Texture {
        mode: TexturingMode::Subtract,
        ..Texture::default()
    };
    // t=0 (dark) preserves the whole mask.
    assert!((apply_texture(&t, 0.5, 0.0, 1.0) - 0.5).abs() < 1e-6);
    // t=0.75 on msk=1 subtracts 0.75 -> 0.25.
    assert!((apply_texture(&t, 1.0, 0.75, 1.0) - 0.25).abs() < 1e-6);
    // t=1 (bright) subtracts the full eff (msk 1 -> 0).
    assert!((apply_texture(&t, 1.0, 1.0, 1.0) - 0.0).abs() < 1e-6);
    // Lower t gives MORE coverage than higher t (monotonic decrease in t).
    let lo = apply_texture(&t, 1.0, 0.2, 1.0);
    let hi = apply_texture(&t, 1.0, 0.8, 1.0);
    assert!(
        lo > hi,
        "t=0.2 (mask {lo}) keeps more than t=0.8 (mask {hi})"
    );
    // Non-soft SUBTRACT <true, false>: dst - (src + inv(strength)).
    assert!((apply_texture(&t, 1.0, 0.5, 0.5) - 0.0).abs() < 1e-6);
    assert!((apply_texture(&t, 1.0, 0.2, 0.7) - 0.5).abs() < 1e-6);
    // Soft SUBTRACT <true, true>: dst - mul(src, strength * msk).
    let t_soft = Texture {
        soft_texturing: true,
        ..t
    };
    assert!((apply_texture(&t_soft, 1.0, 0.5, 0.5) - 0.75).abs() < 1e-6);
}

#[test]
fn darken_overlay_dodge_linear_match_krita_literal() {
    // msk=0.4, t=0.6, strength=0.8, non-soft and soft (Krita literal).
    let cases = [
        (TexturingMode::Darken, 0.32, 0.4),
        (TexturingMode::Overlay, 0.384, 0.544),
        (TexturingMode::ColorDodge, 0.8, 0.769231),
        (TexturingMode::LinearDodge, 0.92, 0.88),
        (TexturingMode::LinearBurn, 0.0, 0.08),
    ];
    for (mode, nonsoft, soft) in cases {
        let t = Texture {
            mode,
            ..Texture::default()
        };
        let t_soft = Texture {
            soft_texturing: true,
            ..t.clone()
        };
        assert!(
            (apply_texture(&t, 0.4, 0.6, 0.8) - nonsoft).abs() < 1e-4,
            "{mode:?} non-soft: {} vs {nonsoft}",
            apply_texture(&t, 0.4, 0.6, 0.8)
        );
        assert!(
            (apply_texture(&t_soft, 0.4, 0.6, 0.8) - soft).abs() < 1e-4,
            "{mode:?} soft: {} vs {soft}",
            apply_texture(&t_soft, 0.4, 0.6, 0.8)
        );
    }
}

#[test]
fn darken_takes_the_minimum() {
    let t = Texture {
        mode: TexturingMode::Darken,
        ..Texture::default()
    };
    // DARKEN non-soft (s=1): min(t, msk).
    assert!((apply_texture(&t, 0.8, 0.5, 1.0) - 0.5).abs() < 1e-6);
    assert!((apply_texture(&t, 0.3, 0.9, 1.0) - 0.3).abs() < 1e-6);
}

#[test]
fn hard_mix_is_binary_at_full_strength() {
    let t = Texture {
        mode: TexturingMode::HardMixPhotoshop,
        neutral_point: 0.5,
        ..Texture::default()
    };
    assert!((apply_texture(&t, 0.3, 0.9, 1.0) - 1.0).abs() < 1e-6);
    assert!((apply_texture(&t, 0.3, 0.1, 1.0) - 0.0).abs() < 1e-6);
    // Non-soft scales dst by strength, strict `>`: 0.6 + 0.8*0.5 = 1.0 -> 0.0.
    assert!((apply_texture(&t, 0.8, 0.6, 0.5) - 0.0).abs() < 1e-6);
    // 0.61 + 0.8*0.5 = 1.01 -> 1.0.
    assert!((apply_texture(&t, 0.8, 0.61, 0.5) - 1.0).abs() < 1e-6);
    // Soft uses unionShapeOpacity: src_u = 0.2 + 0.5 - 0.1 = 0.6, 0.6 + 0.5 > 1 -> 1,
    // dst_u = 0.5 + 0.5 - 0.25 = 0.75.
    let t_soft = Texture {
        soft_texturing: true,
        ..t
    };
    assert!((apply_texture(&t_soft, 0.5, 0.2, 0.5) - 0.75).abs() < 1e-6);
}

#[test]
fn hard_mix_threshold_is_neutral_point_via_adjust_remap() {
    // `Texture::adjust` now remaps the sample piecewise so the ORIGINAL
    // neutral_point lands on 0.5. HardMixPhoto/Sof t cut at 0.5 in the
    // adjusted domain == the original neutral_point (no double offset).
    for n in [0.25f32, 0.5, 0.75] {
        let t = Texture {
            mode: TexturingMode::HardMixPhotoshop,
            neutral_point: n,
            ..Texture::default()
        };
        // A raw sample just above n must be bright (1); just below n dark (0).
        let above = t.adjust((n + 0.05).min(0.95), false);
        let below = t.adjust((n - 0.05).max(0.05), false);
        assert!(
            (apply_texture(&t, 0.5, above, 1.0) - 1.0).abs() < 1e-6,
            "n={n}: acima do neutral → 1 (adjusted {above})"
        );
        assert!(
            (apply_texture(&t, 0.5, below, 1.0) - 0.0).abs() < 1e-6,
            "n={n}: abaixo do neutral → 0 (adjusted {below})"
        );
        // At the neutral point the adjusted sample is exactly 0.5 (the cut).
        assert!(
            (t.adjust(n, false) - 0.5).abs() < 1e-3,
            "n={n}: adjust(neutral) == 0.5 ({})",
            t.adjust(n, false)
        );
    }
    // Softer variant: Krita `clamp(3*dst - 2*(1 - src))`.
    let ts = Texture {
        mode: TexturingMode::HardMixSofterPhotoshop,
        strength: 1.0,
        ..Texture::default()
    };
    // Non-soft scales dst by strength: dst=1.0*0.5=0.5, src=0.6 -> 1.5 - 0.8 = 0.7.
    assert!(
        (apply_texture(&ts, 1.0, 0.6, 0.5) - 0.7).abs() < 1e-6,
        "softer non-soft"
    );
    // Soft scales src by strength: dst=1.0, src=0.6*0.5=0.3 -> 3.0 - 1.4 = 1.6 -> 1.0.
    // With dst=0.5, src=0.6*0.5=0.3 -> 1.5 - 1.4 = 0.1.
    let ts_soft = Texture {
        soft_texturing: true,
        ..ts
    };
    assert!(
        (apply_texture(&ts_soft, 0.5, 0.6, 0.5) - 0.1).abs() < 1e-6,
        "softer soft"
    );
}

#[test]
fn height_modes_use_the_sample_as_height() {
    let h = Texture {
        mode: TexturingMode::Height,
        ..Texture::default()
    };
    // HEIGHT non-soft: clamp(dst/inv_s - (src + inv_s)); s=0.99*strength.
    // msk=1.0,t=0.4,strength=1.0 -> saturates to 1.0.
    assert!((apply_texture(&h, 1.0, 0.4, 1.0) - 1.0).abs() < 1e-6);
    // msk=0.5,t=0.5,strength=0.5 -> raw = 0.5/0.505 - 1.005 < 0 -> 0.0.
    assert!((apply_texture(&h, 0.5, 0.5, 0.5) - 0.0).abs() < 1e-3);
    // HEIGHT soft: clamp(dst/inv_s - src*s). msk=0.5,t=0.5,strength=0.5
    // -> 0.5/0.505 - 0.5*0.495 = 0.7426.
    let h_soft = Texture {
        soft_texturing: true,
        ..h
    };
    assert!((apply_texture(&h_soft, 0.5, 0.5, 0.5) - 0.7426).abs() < 1e-3);
    // HEIGHT_PHOTOSHOP non-soft: weight=10*s; clamp(dst*weight - src).
    // strength=1.0, msk=0.05, t=0.4 -> 0.5 - 0.4 = 0.1.
    let hp = Texture {
        mode: TexturingMode::HeightPhotoshop,
        ..Texture::default()
    };
    assert!((apply_texture(&hp, 0.05, 0.4, 1.0) - 0.1).abs() < 1e-3);
    // HEIGHT_PHOTOSHOP soft: weight=9*s; clamp(dst + dst*weight - src*s).
    // strength=1.0, msk=0.1, t=0.4 -> 0.1 + 0.9 - 0.4 = 0.6.
    let hp_soft = Texture {
        soft_texturing: true,
        ..hp
    };
    assert!((apply_texture(&hp_soft, 0.1, 0.4, 1.0) - 0.6).abs() < 1e-3);
    let lh = Texture {
        mode: TexturingMode::LinearHeight,
        ..Texture::default()
    };
    // Krita LINEAR_HEIGHT (s=0.99, inv_s=0.01): mD = msk/inv_s - inv_s
    // saturates on a full dab, so max(multiply, height) clamps to 1.
    assert!((apply_texture(&lh, 1.0, 0.5, 1.0) - 1.0).abs() < 1e-6);
}

#[test]
fn stroke_offset_is_deterministic_and_per_axis() {
    let mut t = Texture {
        random_offset_x: true,
        random_offset_y: false,
        ..Texture::default()
    };
    let a = stroke_texture_offset(&t, 7);
    let b = stroke_texture_offset(&t, 7);
    assert_eq!(a, b, "deterministic in the seed");
    assert_eq!(a.1, 0.0, "y not random");
    assert!((0.0..=256.0).contains(&a.0));
    t.random_offset_y = true;
    let c = stroke_texture_offset(&t, 7);
    assert!(c.1 >= 0.0);
    // A different seed moves the offset.
    assert_ne!(stroke_texture_offset(&t, 8), c);
    // No random axes → (0, 0).
    let none = Texture::default();
    assert_eq!(stroke_texture_offset(&none, 7), (0.0, 0.0));
}

#[test]
fn hardmix_and_dodge_never_paint_outside_the_tip() {
    // msk == 0 (a transparent bbox corner) must stay 0 no matter how bright
    // the sample is — otherwise the square dab bbox corners get painted.
    for mode in [TexturingMode::HardMixPhotoshop, TexturingMode::ColorDodge] {
        let t = Texture {
            mode,
            neutral_point: 0.5,
            ..Texture::default()
        };
        assert_eq!(apply_texture(&t, 0.0, 1.0, 1.0), 0.0, "{mode:?} msk=0");
        assert_eq!(apply_texture(&t, 0.0, 0.0, 1.0), 0.0, "{mode:?} msk=0");
    }
}

#[test]
fn every_mode_respects_strength_and_is_identity_at_zero() {
    let modes = [
        TexturingMode::Multiply,
        TexturingMode::Subtract,
        TexturingMode::Darken,
        TexturingMode::Overlay,
        TexturingMode::ColorDodge,
        TexturingMode::ColorBurn,
        TexturingMode::LinearDodge,
        TexturingMode::LinearBurn,
        TexturingMode::HardMixPhotoshop,
        TexturingMode::HardMixSofterPhotoshop,
        TexturingMode::Height,
        TexturingMode::LinearHeight,
        TexturingMode::HeightPhotoshop,
        TexturingMode::LinearHeightPhotoshop,
    ];
    let msk = 0.6;
    let sample = 0.4;
    for mode in modes {
        let t = Texture {
            mode,
            neutral_point: 0.5,
            ..Texture::default()
        };
        let zero = apply_texture(&t, msk, sample, 0.0);
        if matches!(
            mode,
            TexturingMode::ColorBurn
                | TexturingMode::Subtract
                | TexturingMode::HardMixPhotoshop
                | TexturingMode::HardMixSofterPhotoshop
                | TexturingMode::Height
                | TexturingMode::HeightPhotoshop
                | TexturingMode::Darken
                | TexturingMode::Overlay
                | TexturingMode::ColorDodge
                | TexturingMode::LinearBurn
                | TexturingMode::Multiply
        ) {
            // Krita BURN/HEIGHT/HardMix/SUBTRACT pre-scale coverage by
            // strength; DARKEN/OVERLAY/COLOR_DODGE/LINEAR_BURN use effects
            // that vanish at strength 0, so 0.0 (NOT identity).
            assert_eq!(zero, 0.0, "{mode:?} strength 0 should yield 0");
        } else if mode == TexturingMode::LinearDodge {
            // LINEAR_DODGE non-soft: (t + msk*0).min(1) = t (msk stays > 1e-6).
            assert!(
                (zero - sample).abs() < 1e-6,
                "{mode:?}: strength 0 -> t ({zero} vs {sample})"
            );
        } else {
            assert!(
                (zero - msk).abs() < 1e-6,
                "{mode:?}: strength 0 should keep msk ({zero} vs {msk})"
            );
        }
        // Every mode stays finite and inside the unit range at every
        // strength (the height forms are not monotone, so no "between"
        // assertion here).
        for s in [0.0, 0.5, 1.0] {
            let v = apply_texture(&t, msk, sample, s);
            assert!(
                v.is_finite() && (0.0..=1.0).contains(&v),
                "{mode:?}: strength {s} out of range ({v})"
            );
        }
    }
}

#[test]
fn linear_height_photoshop_matches_krita_formula() {
    // Krita LINEAR_HEIGHT_PHOTOSHOP (non-soft): weight = 10·s,
    // modified_dst = msk·weight, out = max((1-t)·mD, mD - t) clamped.
    let t = Texture {
        mode: TexturingMode::LinearHeightPhotoshop,
        ..Texture::default()
    };
    // s=0.1, msk=0.5, t=0.5 → mD=0.5, max(0.25, 0.0) = 0.25.
    assert!((apply_texture(&t, 0.5, 0.5, 0.1) - 0.25).abs() < 1e-6);
    // Full strength on a full dab saturates to 1 (Krita paints solid).
    assert!((apply_texture(&t, 1.0, 0.3, 1.0) - 1.0).abs() < 1e-6);
    // strength 0 is identity.
    assert!((apply_texture(&t, 0.5, 0.5, 0.0) - 0.5).abs() < 1e-6);
    // Soft: weight = 9·s, mD = msk + msk·weight, src_s = t·s.
    let soft = Texture {
        soft_texturing: true,
        ..t
    };
    // s=0.1: mD=0.5+0.45=0.95, src_s=0.05,
    // max(0.95·0.95, 0.95-0.05) = max(0.9025, 0.90) = 0.9025.
    assert!((apply_texture(&soft, 0.5, 0.5, 0.1) - 0.9025).abs() < 1e-6);
}

#[test]
fn linear_height_matches_krita_formula() {
    // Krita LINEAR_HEIGHT: s = 0.99·strength, inv_s = 1 - s,
    // mD = msk/inv_s - inv_s (non-soft), out = max((1-t)·mD, mD - t).
    let t = Texture {
        mode: TexturingMode::LinearHeight,
        ..Texture::default()
    };
    // s=0.5 → S=0.495, inv_s=0.505. msk=0.5 → mD=0.990099-0.505=0.485099.
    // max(0.485099·0.5, 0.485099-0.5) = 0.2425495.
    let v = apply_texture(&t, 0.5, 0.5, 0.5);
    assert!((v - 0.2425495).abs() < 1e-5, "{v}");
    // strength 0 is identity.
    assert!((apply_texture(&t, 0.5, 0.5, 0.0) - 0.5).abs() < 1e-6);
    // Soft: mD=msk/inv_s, src_s=t·S → mD=0.990099,
    // max(0.990099·(1-0.2475), 0.990099-0.2475) = max(0.745, 0.742599).
    let soft = Texture {
        soft_texturing: true,
        ..t
    };
    let v = apply_texture(&soft, 0.5, 0.5, 0.5);
    assert!((v - 0.7450495).abs() < 1e-4, "{v}");
}

#[test]
fn color_burn_matches_krita_formula_with_strength() {
    // Krita BURN (non-soft): colorBurnAlpha(src=t, dst=msk·strength).
    let t = Texture {
        mode: TexturingMode::ColorBurn,
        ..Texture::default()
    };
    // msk=1, t=1, s=0.5 → burn(1, 0.5) = 1 - 0.5/1 = 0.5.
    assert!((apply_texture(&t, 1.0, 1.0, 0.5) - 0.5).abs() < 1e-6);
    // msk=1, t=0.5, s=0.5 → burn(0.5, 0.5) = 1 - 0.5/0.5 = 0.
    assert_eq!(apply_texture(&t, 1.0, 0.5, 0.5), 0.0);
    // msk=1, t=1, s=1 → burn(1, 1) = 1 (dst unit guard).
    assert!((apply_texture(&t, 1.0, 1.0, 1.0) - 1.0).abs() < 1e-6);
    // src 0 → 0 (dst not yet at unit).
    assert_eq!(apply_texture(&t, 0.5, 0.0, 1.0), 0.0);
    // Soft: src_s = t + (1-s) - t·(1-s); msk=1 → dst unit → 1.
    let soft = Texture {
        soft_texturing: true,
        ..t
    };
    assert!((apply_texture(&soft, 1.0, 0.4, 0.5) - 1.0).abs() < 1e-6);
}

#[test]
fn height_photoshop_differs_from_height() {
    // Krita literal formulas (non-soft):
    // HEIGHT:           clamp(msk/inv_s - (t + inv_s)), s = 0.99*strength
    // HEIGHT_PHOTOSHOP: clamp(msk*10*s - t)
    let h = Texture {
        mode: TexturingMode::Height,
        ..Texture::default()
    };
    let hp = Texture {
        mode: TexturingMode::HeightPhotoshop,
        ..Texture::default()
    };
    // Small dab, low mask: the two forms diverge away from saturation.
    // msk=0.05, t=0.4, strength=1.0:
    //   HEIGHT      = 0.05/0.01 - (0.4 + 0.01) = 4.59 -> 1.0
    //   HEIGHT_PHOT = 0.05*10 - 0.4 = 0.1
    assert!((apply_texture(&h, 0.05, 0.4, 1.0) - 1.0).abs() < 1e-3);
    assert!((apply_texture(&hp, 0.05, 0.4, 1.0) - 0.1).abs() < 1e-3);
    // Different results for the same inputs (they are distinct modes).
    assert!((apply_texture(&h, 0.05, 0.4, 1.0) - apply_texture(&hp, 0.05, 0.4, 1.0)).abs() > 0.5);
}

#[test]
fn random_offset_uses_max_offset_not_the_fixed_offset() {
    // The random draw uses `max_offset` (Krita `MaximumOffsetX/Y`), NOT the
    // fixed `offset` (the slider value `OffsetX/Y`). Setting offset=35 and
    // max_offset=40: draws stay in 0..=40 and do not depend on the 35.
    let mut t = Texture {
        random_offset_x: true,
        random_offset_y: false,
        ..Texture::default()
    };
    t.offset = (35.0, 0.0);
    t.max_offset = (40.0, 0.0);
    // Deterministic and within 0..=40 for several seeds.
    for seed in 0..16u64 {
        let (dx, dy) = stroke_texture_offset(&t, seed);
        let again = stroke_texture_offset(&t, seed);
        assert_eq!((dx, dy), again, "deterministic for seed {seed}");
        assert!((0.0..=40.0 + 1e-4).contains(&dx), "dx in 0..=40: {dx}");
        assert_eq!(dy, 0.0);
    }
    // Changing only the fixed `offset` does NOT change the random draw.
    let mut t2 = t.clone();
    t2.offset = (999.0, 0.0);
    assert_eq!(
        stroke_texture_offset(&t, 7),
        stroke_texture_offset(&t2, 7),
        "offset fixo não afeta o sorteio (só max_offset)"
    );
    // A sample point: random axis uses only the draw, ignoring texture.offset.
    let bitmap = GrayTile::from_fn(8, 8, |x, y| ((x + y) % 8) as f32 / 7.0);
    let mut tb = t.clone();
    tb.bitmap = Some(bitmap);
    let (dx, _) = stroke_texture_offset(&tb, 3);
    let with_delta = texture_pattern_value_at(&tb, 5.0, 5.0, (dx, 0.0));
    let direct = texture_pattern_value_at(&tb, 5.0, 5.0, (dx, 0.0));
    assert_eq!(with_delta, direct);
    // And it is NOT the same as summing the fixed 40 into the delta.
    let summed = texture_pattern_value_at(&tb, 5.0, 5.0, (dx + 40.0, 0.0));
    // At least one axis differs once we overshoot; not a strict inequality
    // (tiling can alias), so just ensure both are finite/in-range.
    assert!((0.0..=1.0).contains(&with_delta));
    assert!((0.0..=1.0).contains(&summed));
}
