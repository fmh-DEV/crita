//! Compositing e mistura de cores (extraído de libs/pigment do Krita).

use crate::surface::Rgba;

/// Porter-Duff src-over com straight alpha.
pub fn src_over(dst: Rgba, src: Rgba) -> Rgba {
    let a = src.a + dst.a * (1.0 - src.a);
    if a <= f32::EPSILON {
        return Rgba::TRANSPARENT;
    }
    Rgba {
        r: (src.r * src.a + dst.r * dst.a * (1.0 - src.a)) / a,
        g: (src.g * src.a + dst.g * dst.a * (1.0 - src.a)) / a,
        b: (src.b * src.a + dst.b * dst.a * (1.0 - src.a)) / a,
        a,
    }
}

/// Composite "alpha darken" — o modo Normal dos brushes do Krita
/// (port de libs/pigment/compositeops/KoCompositeOpAlphaDarken.h, variante
/// wash, com KoAlphaDarkenParamsWrapperCreamy — o default desde 2019.
/// Autores originais: Boudewijn Rempt, Dmitry Kazakov et al.; original
/// GPL-2.0-or-later, o projeto é GPL-3.0-or-later).
///
/// Diferente do src-over:
/// - o ALFA do destino converge para `opacity` e nunca a ultrapassa —
///   repintar o mesmo ponto com a mesma opacidade não acumula;
/// - `flow` é a taxa de aproximação por dab: flow < 1 faz o alfa subir
///   geometricamente a cada dab sobreposto (o "build-up" do manual do
///   Krita — é o que separa Flow de Opacity);
/// - a COR é interpolada por mask × opacity (flow não afeta a cor).
///
/// Divergência consciente: o Krita usa averageOpacity (média móvel da
/// opacidade do traço) na convergência quando ela muda no meio do traço;
/// aqui averageOpacity == opacity (o branch `else` de calculateAlpha).
///
/// O Pixel op usa a mesma fórmula por dab (ver `paintops::pixel::
/// alpha_darken_alpha`, que acrescenta a média móvel `averageOpacity` do
/// traço). Esta porta genérica (averageOpacity == opacity) fica para os
/// outros paint ops que compõem por dab e para os testes da fórmula.
pub fn alpha_darken(dst: Rgba, src: Rgba, mask: f32, opacity: f32, flow: f32) -> Rgba {
    let msk = (mask * src.a).clamp(0.0, 1.0);
    let src_alpha = msk * opacity;
    let (r, g, b) = if dst.a > f32::EPSILON {
        (
            dst.r + (src.r - dst.r) * src_alpha,
            dst.g + (src.g - dst.g) * src_alpha,
            dst.b + (src.b - dst.b) * src_alpha,
        )
    } else {
        (src.r, src.g, src.b)
    };
    let full_flow_alpha = if opacity > dst.a {
        dst.a + (opacity - dst.a) * msk
    } else {
        dst.a
    };
    let a = if flow >= 1.0 {
        full_flow_alpha
    } else {
        dst.a + (full_flow_alpha - dst.a) * flow.clamp(0.0, 1.0)
    };
    Rgba { r, g, b, a }
}

/// Mistura linear (usada pelo color smudge e pelo depósito por pixel).
pub fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

/// Composite a dab's colour over the destination with a non-Normal
/// [`BrushCompositeOp`](crate::BrushCompositeOp), straight alpha.
///
/// `b = op.blend_rgb(dst.rgb, src.rgb)` is the blend function; then Porter-Duff
/// over with coverage `sa = src_alpha`:
/// `out_a = sa + dst.a·(1−sa)`, and
/// `rgb = ((1−sa)·dst.a·dst.rgb + sa·(1−dst.a)·src.rgb + sa·dst.a·b) / out_a`.
/// Over a transparent destination the source is placed as-is. `Erase` is handled
/// by the caller (destination-out), never here.
#[inline]
pub fn blend_pixel_with_op(
    op: crate::composite::BrushCompositeOp,
    dst: Rgba,
    src: Rgba,
    src_alpha: f32,
) -> Rgba {
    let sa = src_alpha.clamp(0.0, 1.0);
    let da = dst.a.clamp(0.0, 1.0);
    let omsa = 1.0 - sa;
    let out_a = (sa + da * omsa).clamp(0.0, 1.0);
    if out_a <= f32::EPSILON {
        return Rgba::TRANSPARENT;
    }
    if da <= f32::EPSILON {
        return Rgba {
            r: src.r,
            g: src.g,
            b: src.b,
            a: sa,
        };
    }
    let b = op.blend_rgb([dst.r, dst.g, dst.b], [src.r, src.g, src.b]);
    let w_dst = omsa * da;
    let w_src = sa * (1.0 - da);
    let w_both = sa * da;
    let mix = |d: f32, s: f32, bb: f32| -> f32 {
        let v = (w_dst * d + w_src * s + w_both * bb) / out_a;
        if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    Rgba {
        r: mix(dst.r, src.r, b[0]),
        g: mix(dst.g, src.g, b[1]),
        b: mix(dst.b, src.b, b[2]),
        a: out_a,
    }
}
