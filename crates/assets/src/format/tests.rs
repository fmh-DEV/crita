use super::*;

/// Real GIMP 2.0 brush: big-endian header, `header_size` at 0, `"GIMP"` at
/// 20, `spacing` at 24, NUL-terminated name from 28.
pub(crate) fn gbr_bytes(w: u32, h: u32, bpp: u32, spacing_pct: u32, pixels: &[u8]) -> Vec<u8> {
    let name = b"test\0";
    let header_size = (28 + name.len()) as u32;
    let mut v = Vec::new();
    v.extend_from_slice(&header_size.to_be_bytes()); // 0..4
    v.extend_from_slice(&2u32.to_be_bytes()); // 4..8 version
    v.extend_from_slice(&w.to_be_bytes()); // 8..12
    v.extend_from_slice(&h.to_be_bytes()); // 12..16
    v.extend_from_slice(&bpp.to_be_bytes()); // 16..20
    v.extend_from_slice(b"GIMP"); // 20..24
    v.extend_from_slice(&spacing_pct.to_be_bytes()); // 24..28
    v.extend_from_slice(name); // 28..header_size
    v.extend_from_slice(pixels);
    v
}

/// Legacy GIMP 1.x brush: header_size at 0, no magic/spacing.
pub(crate) fn gbr_bytes_v1(w: u32, h: u32, bpp: u32, pixels: &[u8]) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(&20u32.to_be_bytes()); // header_size
    v.extend_from_slice(&1u32.to_be_bytes()); // version 1
    v.extend_from_slice(&w.to_be_bytes());
    v.extend_from_slice(&h.to_be_bytes());
    v.extend_from_slice(&bpp.to_be_bytes());
    v.extend_from_slice(pixels);
    v
}

/// Real `.gih`: two text lines, then `cells` concatenated `.gbr` blocks.
pub(crate) fn gih_bytes(name: &str, cells: &[Vec<u8>]) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(name.as_bytes());
    v.push(b'\n');
    let n = cells.len().max(1);
    v.extend_from_slice(format!("{n} ncells:{n} rank0:{n} sel0:random\n").as_bytes());
    for c in cells {
        v.extend_from_slice(c);
    }
    v
}

/// Real GPAT: header_size at 0, `"GPAT"` at 20, name from 24.
pub(crate) fn pat_bytes(w: u32, h: u32, bpp: u32, pixels: &[u8]) -> Vec<u8> {
    let name = b"tile\0";
    let header_size = (24 + name.len()) as u32;
    let mut v = Vec::new();
    v.extend_from_slice(&header_size.to_be_bytes());
    v.extend_from_slice(&1u32.to_be_bytes());
    v.extend_from_slice(&w.to_be_bytes());
    v.extend_from_slice(&h.to_be_bytes());
    v.extend_from_slice(&bpp.to_be_bytes());
    v.extend_from_slice(b"GPAT");
    v.extend_from_slice(name);
    v.extend_from_slice(pixels);
    v
}

#[test]
fn gbr_v2_bpp1_parses_dimensions_and_pixels() {
    let bytes = gbr_bytes(4, 4, 1, 25, &[10u8; 16]);
    let (w, h, sp) = read_dimensions(Path::new("x.gbr"), &bytes).unwrap();
    assert_eq!((w, h), (4, 4));
    assert!((sp - 0.25).abs() < 1e-6);
    let img = decode(Path::new("x.gbr"), &bytes).unwrap();
    assert_eq!((img.width, img.height), (4, 4));
    assert_eq!(img.coverage, vec![10u8; 16]);
    assert_eq!(img.spacing, Some(0.25));
    assert!(!img.is_color);
    assert!(img.rgba.is_none(), "monochrome .gbr has no RGBA");
}

#[test]
fn gbr_v2_bpp4_black_ink_with_alpha_keeps_coverage() {
    // Black ink (R=G=B=0) with a half-alpha pixel and a transparent pixel.
    // The shape is the alpha channel: must NOT be zeroed by luminance.
    let mut px = Vec::new();
    px.extend_from_slice(&[0, 0, 0, 200]); // black, A=200
    px.extend_from_slice(&[0, 0, 0, 0]); // transparent
    px.extend_from_slice(&[0, 0, 0, 255]); // black, opaque
    px.extend_from_slice(&[10, 20, 30, 120]); // coloured, A=120
    let bytes = gbr_bytes(2, 2, 4, 0, &px);
    let img = decode(Path::new("x.gbr"), &bytes).unwrap();
    assert!(img.is_color);
    assert_eq!(img.coverage, vec![200, 0, 255, 120]);
    assert!(img.rgba.is_some(), "colour .gbr must carry straight RGBA");
}

#[test]
fn gbr_v2_bpp4_opaque_inverts_black_on_white() {
    // Fully opaque RGBA grayscale (alpha all 255, black-on-white brush):
    // ink is black → coverage 255; light gray is background → 165.
    let mut px = Vec::new();
    px.extend_from_slice(&[0, 0, 0, 255]); // black ink → 255
    px.extend_from_slice(&[90, 90, 90, 255]); // gray → 255-90 = 165
    let bytes = gbr_bytes(2, 1, 4, 0, &px);
    let img = decode(Path::new("x.gbr"), &bytes).unwrap();
    assert_eq!(img.coverage, vec![255, 165]);
    assert!(!img.is_color);
}

#[test]
fn gbr_v1_legacy_parses_with_default_spacing() {
    let bytes = gbr_bytes_v1(3, 2, 1, &[1u8, 2, 3, 4, 5, 6]);
    let (w, h, sp) = read_dimensions(Path::new("x.gbr"), &bytes).unwrap();
    assert_eq!((w, h), (3, 2));
    assert!((sp - 0.25).abs() < 1e-6, "v1 sem spacing -> default 0.25");
    let img = decode(Path::new("x.gbr"), &bytes).unwrap();
    assert_eq!(img.coverage, vec![1, 2, 3, 4, 5, 6]);
}

#[test]
fn gbr_bad_magic_truncation_and_small_header_are_errors() {
    // Wrong magic at 20..24.
    let mut bad = gbr_bytes(2, 2, 1, 0, &[1u8; 4]);
    bad[20..24].copy_from_slice(b"XXXX");
    assert_eq!(
        read_dimensions(Path::new("x.gbr"), &bad),
        Err(FormatError::BadHeader("missing GIMP magic"))
    );
    // Truncated pixels.
    let trunc = gbr_bytes(8, 8, 1, 0, &[0u8; 4]);
    assert_eq!(
        decode(Path::new("x.gbr"), &trunc),
        Err(FormatError::Truncated)
    );
    // header_size below the minimum.
    let mut small = gbr_bytes(2, 2, 1, 0, &[1u8; 4]);
    small[0..4].copy_from_slice(&4u32.to_be_bytes());
    assert_eq!(
        read_dimensions(Path::new("x.gbr"), &small),
        Err(FormatError::BadHeader("gbr header_size < 28"))
    );
    // Too short overall.
    assert_eq!(
        decode(Path::new("x.gbr"), b"GIMP"),
        Err(FormatError::Truncated)
    );
}

#[test]
fn gbr_absurd_dimensions_are_rejected() {
    let mut bytes = gbr_bytes(1, 1, 1, 0, &[0]);
    bytes[8..12].copy_from_slice(&u32::MAX.to_be_bytes()); // width
    assert_eq!(
        read_dimensions(Path::new("x.gbr"), &bytes),
        Err(FormatError::BadDimensions)
    );
}

#[test]
fn gih_multi_cell_uses_first_frame() {
    let cell1 = gbr_bytes(3, 3, 1, 40, &[7u8; 9]);
    let cell2 = gbr_bytes(3, 3, 1, 40, &[9u8; 9]);
    let bytes = gih_bytes("hose", &[cell1, cell2]);
    let (w, h, sp) = read_dimensions(Path::new("x.gih"), &bytes).unwrap();
    assert_eq!((w, h), (3, 3));
    assert!((sp - 0.40).abs() < 1e-6, "spacing da primeira célula");
    let img = decode(Path::new("x.gih"), &bytes).unwrap();
    assert_eq!((img.width, img.height), (3, 3));
    assert_eq!(img.coverage, vec![7u8; 9], "primeiro frame");
}

#[test]
fn gih_missing_or_bad_header_is_error() {
    // No newlines at all.
    assert!(matches!(
        read_dimensions(Path::new("x.gih"), b"no newlines here"),
        Err(FormatError::BadHeader(_))
    ));
    // ncells == 0.
    assert!(matches!(
        read_dimensions(Path::new("x.gih"), b"name\n0 ncells:0\n"),
        Err(FormatError::BadHeader(_))
    ));
    // Only one line (second line missing).
    assert!(matches!(
        read_dimensions(Path::new("x.gih"), b"name\n"),
        Err(FormatError::BadHeader(_))
    ));
}

#[test]
fn pat_parses_dimensions_and_pixels_bpp1() {
    let bytes = pat_bytes(2, 3, 1, &[7u8, 8, 9, 10, 11, 12]);
    let (w, h, _) = read_dimensions(Path::new("p.pat"), &bytes).unwrap();
    assert_eq!((w, h), (2, 3));
    let img = decode(Path::new("p.pat"), &bytes).unwrap();
    assert_eq!(img.coverage, vec![7, 8, 9, 10, 11, 12]);
    assert_eq!(img.spacing, None);
    assert!(!img.is_color);
}

#[test]
fn pat_bpp3_and_bpp4_average_rgb() {
    let rgb = [10u8, 20, 30, 40, 50, 60]; // two 3-channel pixels
    let img = decode(Path::new("p.pat"), &pat_bytes(2, 1, 3, &rgb)).unwrap();
    assert_eq!(img.coverage, vec![20, 50]);
    assert!(img.is_color);
    let rgba = [10u8, 20, 30, 255, 40, 50, 60, 0];
    let img = decode(Path::new("p.pat"), &pat_bytes(2, 1, 4, &rgba)).unwrap();
    assert_eq!(img.coverage[0], 20); // lum 20, a 255 → 20
    assert_eq!(img.coverage[1], 255); // a 0 → composto sobre branco (paper)
}

#[test]
fn pat_bad_magic_and_small_header_are_errors() {
    let mut bad = pat_bytes(2, 2, 1, &[1u8; 4]);
    bad[20..24].copy_from_slice(b"XXXX");
    assert_eq!(
        read_dimensions(Path::new("p.pat"), &bad),
        Err(FormatError::BadHeader("missing GPAT magic"))
    );
    let mut small = pat_bytes(2, 2, 1, &[1u8; 4]);
    small[0..4].copy_from_slice(&20u32.to_be_bytes());
    assert_eq!(
        read_dimensions(Path::new("p.pat"), &small),
        Err(FormatError::BadHeader("pat header_size < 24"))
    );
}

#[test]
fn unknown_extension_is_unknown_format() {
    assert_eq!(
        read_dimensions(Path::new("x.bmp"), b"...."),
        Err(FormatError::UnknownFormat)
    );
}

// ---- PNG decode role tests (item 1) ----------------------------------

fn png_rgba(w: u32, h: u32, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = ::png::Encoder::new(std::io::Cursor::new(&mut out), w, h);
        enc.set_color(::png::ColorType::Rgba);
        enc.set_depth(::png::BitDepth::Eight);
        let mut wr = enc.write_header().unwrap();
        wr.write_image_data(data).unwrap();
    }
    out
}
fn png_rgb(w: u32, h: u32, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = ::png::Encoder::new(std::io::Cursor::new(&mut out), w, h);
        enc.set_color(::png::ColorType::Rgb);
        enc.set_depth(::png::BitDepth::Eight);
        let mut wr = enc.write_header().unwrap();
        wr.write_image_data(data).unwrap();
    }
    out
}

#[test]
fn tip_rgba_black_ink_on_transparent_uses_alpha() {
    // 2×1: black ink with A=200 and fully transparent.
    let px = [0, 0, 0, 200, 0, 0, 0, 0];
    let bytes = png_rgba(2, 1, &px);
    let img = decode_for_tip(Path::new("t.png"), &bytes).unwrap();
    assert_eq!(img.coverage, vec![200, 0], "coverage = alpha (não 0)");
}

#[test]
fn tip_opaque_black_on_white_inverts() {
    // 3×1 grayscale-in-RGBA: black centre, white sides (opaque).
    let px = [255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255];
    let bytes = png_rgba(3, 1, &px);
    let img = decode_for_tip(Path::new("t.png"), &bytes).unwrap();
    assert_eq!(img.coverage, vec![0, 255, 0], "preto=255, branco=0");
    assert!(!img.is_color);
}

#[test]
fn texture_png_keeps_luminance_no_inversion() {
    // White / mid-gray / black grayscale texture.
    let bytes = png_rgb(3, 1, &[255, 255, 255, 128, 128, 128, 0, 0, 0]);
    let img = decode_for_texture(Path::new("p.png"), &bytes).unwrap();
    assert_eq!(img.coverage, vec![255, 128, 0], "luminância preservada");
}

#[test]
fn indexed_and_16bit_png_decode() {
    // Indexed (palette): 2×1 all palette colour 0 = (200,50,50) → lum ~100.
    let mut idx = Vec::new();
    {
        let mut enc = ::png::Encoder::new(std::io::Cursor::new(&mut idx), 2, 1);
        enc.set_color(::png::ColorType::Indexed);
        enc.set_depth(::png::BitDepth::Eight);
        enc.set_palette(vec![200, 50, 50]);
        let mut wr = enc.write_header().unwrap();
        wr.write_image_data(&[0u8, 0]).unwrap();
    }
    let img = decode_for_texture(Path::new("i.png"), &idx).unwrap();
    assert_eq!(img.coverage.len(), 2);
    assert!(
        img.coverage[0] > 90 && img.coverage[0] < 110,
        "lum {}",
        img.coverage[0]
    );
    // 16-bit grayscale: 0xFFFF → 255 after STRIP_16.
    let mut deep = Vec::new();
    {
        let mut enc = ::png::Encoder::new(std::io::Cursor::new(&mut deep), 1, 1);
        enc.set_color(::png::ColorType::Grayscale);
        enc.set_depth(::png::BitDepth::Sixteen);
        let mut wr = enc.write_header().unwrap();
        wr.write_image_data(&[0xFF, 0xFF]).unwrap();
    }
    let img2 = decode_for_texture(Path::new("d.png"), &deep).unwrap();
    assert_eq!(img2.coverage, vec![255]);
}

#[test]
fn truncated_png_is_error_not_panic() {
    let bytes = png_rgb(4, 4, &[0u8; 48]);
    let truncated = &bytes[..bytes.len() - 10];
    assert!(decode_for_tip(Path::new("t.png"), truncated).is_err());
}

#[test]
fn gih_cell_count_and_frame0_decode() {
    // Two 4x3 BPP=1 frames: frame 0 fully black ink (0), frame 1 white (255).
    let f0 = gbr_bytes(4, 3, 1, 10, &[0u8; 12]);
    let f1 = gbr_bytes(4, 3, 1, 10, &[255u8; 12]);
    let gih = gih_bytes("two cell hose", &[f0.clone(), f1]);
    assert_eq!(gih_cell_count(&gih), Some(2), "declares 2 cells");
    // Decoding uses only cell 0 → coverage must be the first frame (all 0),
    // NOT a frame-1 all-white (255) or a bogus opaque square.
    let img = decode_for_tip(Path::new("h.gih"), &gih).unwrap();
    assert_eq!((img.width, img.height), (4, 3));
    assert!(img.coverage.iter().all(|&c| c == 0), "frame 0 preserved");
    // A single-cell hose is reported as 1 (not flagged multi-frame).
    let one = gih_bytes("one", &[f0]);
    assert_eq!(gih_cell_count(&one), Some(1));
}

#[cfg(test)]
#[test]
fn gih_rgba_grayscale_luma_with_alpha_detail_keeps_rgba() {
    // memileo-style tip: R=G=B (grayscale) but the luma varies (80 vs 220)
    // while the alpha carries the shape (255 / 0). The dibble of bristle
    // texture lives in RGB, so the decoder must keep `rgba` (an Image tip)
    // even though no pixel is colour (R==G==B).
    let mut px = Vec::new();
    px.extend_from_slice(&[80, 80, 80, 255]);
    px.extend_from_slice(&[220, 220, 220, 255]);
    px.extend_from_slice(&[80, 80, 80, 0]);
    px.extend_from_slice(&[220, 220, 220, 0]);
    let cell = gbr_bytes(2, 2, 4, 15, &px);
    let bytes = gih_bytes("membrush", &[cell]);
    let decoded = decode_gih_all(&bytes).unwrap();
    let f = &decoded.frames[0];
    assert!(f.is_color, "luma detail among a>0 texels => Image tip");
    let rgba = f
        .rgba
        .as_ref()
        .expect("grayscale-luma .gih must preserve RGBA");
    assert_eq!(&rgba[0..4], &[80, 80, 80, 255]);
    assert_eq!(&rgba[4..8], &[220, 220, 220, 255]);
}

#[test]
fn gih_rgba_constant_black_with_alpha_shape_stays_mask() {
    // Pure mask `.gih`: RGB constant black, only alpha carries the shape.
    // Cover comes from alpha (black ink on transparent); no lightness detail,
    // so `rgba` must stay `None` (AlphaMask).
    let mut px = Vec::new();
    for a in [255u8, 128, 64, 0] {
        px.extend_from_slice(&[0, 0, 0, a]);
    }
    let cell = gbr_bytes(2, 2, 4, 15, &px);
    let bytes = gih_bytes("blackmask", &[cell]);
    let decoded = decode_gih_all(&bytes).unwrap();
    let f = &decoded.frames[0];
    assert!(!f.is_color, "constant black RGB + alpha shape => AlphaMask");
    assert!(f.rgba.is_none(), "pure mask .gih must not carry RGBA");
    assert_eq!(f.coverage, vec![255, 128, 64, 0]);
}

#[test]
fn gih_luma_noise_in_low_alpha_fringe_does_not_promote_to_rgba() {
    // Two opaque mask texels have near-identical luma (100 vs 101); two nearly
    // transparent fringe texels carry wildly different RGB luma. Ignoring
    // a < 128 texels keeps this a pure alpha mask instead of an Image tip.
    let mut px = Vec::new();
    px.extend_from_slice(&[100, 100, 100, 255]);
    px.extend_from_slice(&[101, 101, 101, 255]);
    px.extend_from_slice(&[0, 0, 0, 3]);
    px.extend_from_slice(&[250, 250, 250, 20]);
    let cell = gbr_bytes(2, 2, 4, 15, &px);
    let bytes = gih_bytes("fringe", &[cell]);
    let decoded = decode_gih_all(&bytes).unwrap();
    let f = &decoded.frames[0];
    assert!(
        !f.is_color,
        "fringe RGB noise must not promote to colour tip"
    );
    assert!(f.rgba.is_none());
    assert_eq!(f.coverage, vec![255, 255, 3, 20]);
}

mod gih_multi_tests {
    use super::*;

    #[test]
    fn parse_gih_header_multi_dim_ranks_modes() {
        // dim:2 with two ranks; sel0:random, sel1:pressure.
        let f = gbr_bytes(4, 4, 1, 10, &[0u8; 16]);
        let mut gih =
            b"hose\n4 ncells:4 dim:2 rank0:2 sel0:random rank1:2 sel1:pressure\n".to_vec();
        for _ in 0..4 {
            gih.extend_from_slice(&f);
        }
        let h = parse_gih_header(&gih).unwrap();
        assert_eq!(h.ncells, 4);
        assert_eq!(h.dim, 2);
        assert_eq!(h.ranks.len(), 2);
        assert_eq!(h.ranks[0].count, 2);
        assert_eq!(h.ranks[0].mode, GihSelectMode::Random);
        assert_eq!(h.ranks[1].count, 2);
        assert_eq!(h.ranks[1].mode, GihSelectMode::Pressure);
    }

    #[test]
    fn parse_gih_header_unknown_mode() {
        let f = gbr_bytes(4, 4, 1, 10, &[0u8; 16]);
        let mut gih = b"h\n2 ncells:2 dim:1 rank0:2 sel0:weirdmode\n".to_vec();
        gih.extend_from_slice(&f);
        gih.extend_from_slice(&f);
        let h = parse_gih_header(&gih).unwrap();
        assert_eq!(h.ranks[0].mode, GihSelectMode::Unknown);
    }

    #[test]
    fn decode_gih_all_distinct_frames() {
        // 3 frames with distinct coverage so we can prove they're all decoded.
        let f0 = gbr_bytes(4, 3, 1, 10, &[0u8; 12]);
        let f1 = gbr_bytes(4, 3, 1, 10, &[128u8; 12]);
        let f2 = gbr_bytes(4, 3, 1, 10, &[255u8; 12]);
        let mut gih = b"h\n3 ncells:3 dim:1 rank0:3 sel0:incremental\n".to_vec();
        for f in [&f0, &f1, &f2] {
            gih.extend_from_slice(f);
        }
        let all = decode_gih_all(&gih).unwrap();
        assert_eq!(all.frames.len(), 3);
        assert!(all.frames[0].coverage.iter().all(|&c| c == 0));
        assert!(all.frames[1].coverage.iter().all(|&c| c == 128));
        assert!(all.frames[2].coverage.iter().all(|&c| c == 255));
    }

    #[test]
    fn decode_gih_all_variable_frame_dims_does_not_panic() {
        // Real G_Sparks.gih has one frame with a different size — must not panic.
        let f0 = gbr_bytes(4, 4, 1, 10, &[10u8; 16]);
        let f1 = gbr_bytes(3, 4, 1, 10, &[20u8; 12]); // 3x4 vs 4x4
        let mut gih = b"h\n2 ncells:2 dim:1 rank0:2 sel0:random\n".to_vec();
        gih.extend_from_slice(&f0);
        gih.extend_from_slice(&f1);
        let all = decode_gih_all(&gih).unwrap();
        assert_eq!(all.frames.len(), 2);
        assert_eq!((all.frames[0].width, all.frames[0].height), (4, 4));
        assert_eq!((all.frames[1].width, all.frames[1].height), (3, 4));
    }
}

#[cfg(test)]
mod svg_tests {
    use super::*;
    use std::path::Path;

    // A filled black triangle on a transparent (no background rect) canvas.
    const TRANSPARENT_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30" viewBox="0 0 40 30">
    <path d="M20 2 L38 28 L2 28 Z" fill="#000000"/></svg>"##;

    // A black shape on an opaque white background (no transparency).
    const OPAQUE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20" viewBox="0 0 20 20">
    <rect width="20" height="20" fill="#ffffff"/>
    <rect x="5" y="5" width="10" height="10" fill="#000000"/></svg>"##;

    #[test]
    fn svg_dimensions_from_width_height_and_viewbox() {
        assert_eq!(
            svg_dimensions(TRANSPARENT_SVG.as_bytes()).unwrap(),
            (40, 30)
        );
        // Only a viewBox (no width/height) is accepted by usvg too.
        let vb_only = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 24"><rect width="32" height="24" fill="#000"/></svg>"##;
        assert_eq!(svg_dimensions(vb_only.as_bytes()).unwrap(), (32, 24));
    }

    #[test]
    fn svg_transparent_preserves_alpha_as_coverage() {
        let img = decode_for_tip(Path::new("t.svg"), TRANSPARENT_SVG.as_bytes()).unwrap();
        assert_eq!((img.width, img.height), (40, 30));
        let min = *img.coverage.iter().min().unwrap();
        let max = *img.coverage.iter().max().unwrap();
        assert_eq!(min, 0, "outside the triangle is transparent (0)");
        assert!(max > 200, "inside the triangle is ink ({max})");
        // Not treated as a colour tip.
        assert!(!img.is_color);
    }

    #[test]
    fn svg_opaque_black_on_white_inverts_for_tip_and_texture_keeps_luma() {
        let tip = decode_for_tip(Path::new("o.svg"), OPAQUE_SVG.as_bytes()).unwrap();
        // Centre (in the black square) is ink (255 after inversion); the white
        // border is 0.
        let c = tip.coverage[(10 * 20 + 10) as usize];
        let corner = tip.coverage[0];
        assert!(c > 200, "black square inverts to ink ({c})");
        assert!(corner < 40, "white background inverts to ~0 ({corner})");
        // Texture role keeps luminance (black square stays dark).
        let tex = decode_for_texture(Path::new("o.svg"), OPAQUE_SVG.as_bytes()).unwrap();
        assert!(
            tex.coverage[(10 * 20 + 10) as usize] < 40,
            "texture keeps black dark"
        );
        assert!(tex.coverage[0] > 200, "texture keeps white bright");
    }

    #[test]
    fn svg_invalid_returns_clean_error() {
        assert!(decode_for_tip(Path::new("bad.svg"), b"<svg><not closed").is_err());
        assert!(svg_dimensions(b"not an svg").is_err());
    }

    #[test]
    fn svg_extension_maps_to_format_and_dimensions() {
        assert_eq!(
            AssetFormat::from_extension(Path::new("a.svg")),
            Some(AssetFormat::Svg)
        );
        let (w, h, sp) = read_dimensions(Path::new("a.svg"), TRANSPARENT_SVG.as_bytes()).unwrap();
        assert_eq!((w, h), (40, 30));
        assert!((sp - 1.0).abs() < 1e-6);
    }
}

#[cfg(test)]
mod jpeg_tests {
    use super::*;
    use std::path::Path;

    // A minimal valid 8x8 grey JPEG (all 128) generated with libjpeg.
    const JPEG8X8: &[u8] = &[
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

    #[test]
    fn jpeg_dimensions_and_decode() {
        assert_eq!(jpeg_dimensions(JPEG8X8).unwrap(), (8, 8));
        // Texture role keeps luminance (~128).
        let tex = decode_for_texture(Path::new("t.jpg"), JPEG8X8).unwrap();
        assert_eq!((tex.width, tex.height), (8, 8));
        let mean = tex.coverage.iter().map(|&c| c as f64).sum::<f64>() / tex.coverage.len() as f64;
        assert!((mean - 128.0).abs() < 12.0, "grey ~128 (got {mean})");
        // Tip role inverts (black-on-white => ink).
        let tip = decode_for_tip(Path::new("t.jpg"), JPEG8X8).unwrap();
        let tmean = tip.coverage.iter().map(|&c| c as f64).sum::<f64>() / tip.coverage.len() as f64;
        assert!(
            (tmean - 127.0).abs() < 12.0,
            "tip inverts grey to ~127 ({tmean})"
        );
        // Extension mapping + dimensions via read_dimensions.
        assert_eq!(
            AssetFormat::from_extension(Path::new("a.jpg")),
            Some(AssetFormat::Jpeg)
        );
        assert_eq!(read_dimensions(Path::new("a.jpeg"), JPEG8X8).unwrap().0, 8);
    }

    #[test]
    fn decode_jpeg_rejects_oversized_dimensions_before_allocating() {
        // SOF0 declares 20000x20000 (400M px > MAX_PIXELS) -> Err from
        // guard_pixels BEFORE decode() is called (no huge allocation).
        const HUGE: &[u8] = &[
            255, 216, 255, 224, 0, 16, 74, 70, 73, 70, 0, 1, 1, 0, 0, 1, 0, 1, 0, 0, 255, 219, 0,
            67, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
            1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
            1, 1, 1, 1, 1, 1, 1, 1, 255, 192, 0, 17, 8, 78, 32, 78, 32, 3, 1, 17, 0, 2, 17, 0, 3,
            17, 0, 255, 196, 0, 19, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 218, 0,
            12, 3, 1, 0, 2, 17, 3, 17, 0, 63, 0, 255, 217,
        ];
        assert!(
            decode_for_texture(Path::new("huge.jpg"), HUGE).is_err(),
            "oversized JPEG must be rejected"
        );
        assert!(jpeg_dimensions(HUGE).is_err(), "dimensions guard too");
    }
    #[test]
    fn invalid_jpeg_returns_clean_error() {
        assert!(jpeg_dimensions(b"not a jpeg").is_err());
        assert!(decode_for_texture(Path::new("bad.jpg"), b"\xff\xd8garbage").is_err());
    }
}
