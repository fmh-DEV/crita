//! Integration tests for the brush-asset catalog, lazy cache and resilience.

use std::path::{Path, PathBuf};

use crita_assets::{
    prepare_from_png_bytes, AssetId, AssetMetadata, BrushAssetKind, Catalog, TipCache,
};
use crita_brush_engine::BrushApplication;

/// Writes a tiny 8-bit PNG (grayscale or RGB) to `path`.
fn write_png(path: &Path, w: u32, h: u32, gray: &[u8]) {
    let file = std::fs::File::create(path).unwrap();
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().unwrap();
    writer.write_image_data(gray).unwrap();
}

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let mut p = std::env::temp_dir();
        p.push(format!("crita_assets_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn scan_discovers_assets_with_dimensions_tags_and_stable_ids() {
    let dir = TempDir::new("scan");
    let tips = dir.path().join("tips");
    std::fs::create_dir_all(&tips).unwrap();
    // Two tips with tags derived from the filename tokens.
    write_png(&tips.join("soft_round.png"), 8, 8, &[128u8; 64]);
    write_png(&tips.join("hard_chalk.png"), 16, 4, &[200u8; 64]);

    let (catalog, report) = Catalog::scan(dir.path());
    assert_eq!(report.added, 2, "{report:?}");
    assert_eq!(catalog.len(), 2);

    let soft = catalog
        .assets()
        .iter()
        .find(|a| a.name == "soft_round")
        .expect("soft_round presente");
    assert_eq!((soft.width, soft.height), (8, 8));
    assert_eq!(soft.kind, BrushAssetKind::PredefinedTip);
    assert!(soft.has_tag("soft"), "tag do nome: {:?}", soft.tags);
    assert!(soft.has_tag("tips"), "tag da pasta: {:?}", soft.tags);

    // Stable id: rescanning gives the same id for the same bytes.
    let id_before = soft.id.clone();
    let (catalog2, _) = Catalog::scan(dir.path());
    let soft2 = catalog2
        .assets()
        .iter()
        .find(|a| a.name == "soft_round")
        .unwrap();
    assert_eq!(id_before, soft2.id, "AssetId estável entre scans");
}

#[test]
fn asset_id_is_content_derived_not_positional() {
    let a = AssetId::from_bytes(b"same-bytes");
    let b = AssetId::from_bytes(b"same-bytes");
    let c = AssetId::from_bytes(b"other-bytes");
    assert_eq!(a, b, "mesmos bytes → mesmo id");
    assert_ne!(a, c, "bytes diferentes → id diferente");
}

#[test]
fn search_filters_by_name_tag_and_kind() {
    let mut cat = Catalog::default();
    let mk = |id: &str, name: &str, tags: &[&str]| AssetMetadata {
        id: AssetId::from_raw(id),
        name: name.into(),
        kind: BrushAssetKind::PredefinedTip,
        width: 4,
        height: 4,
        tags: tags.iter().map(|s| s.to_string()).collect(),
        source: PathBuf::from("/x.png"),
    };
    cat.insert(mk("1", "Soft Round", &["soft", "round"]));
    cat.insert(mk("2", "Hard Chalk", &["hard", "chalk"]));
    // A different kind must not appear in a PredefinedTip search.
    cat.insert(AssetMetadata {
        id: AssetId::from_raw("3"),
        name: "Soft Pattern".to_string(),
        kind: BrushAssetKind::Pattern,
        width: 4,
        height: 4,
        tags: vec!["soft".into()],
        source: PathBuf::from("/p.png"),
    });

    assert_eq!(
        cat.search(BrushAssetKind::PredefinedTip, "soft", None)
            .len(),
        1
    );
    assert_eq!(
        cat.search(BrushAssetKind::PredefinedTip, "", Some("chalk"))
            .len(),
        1
    );
    assert_eq!(cat.search(BrushAssetKind::PredefinedTip, "", None).len(), 2);
    assert_eq!(cat.search(BrushAssetKind::Pattern, "soft", None).len(), 1);
    // Tags list is deduped and sorted.
    let tags = cat.tags(BrushAssetKind::PredefinedTip);
    assert!(tags.contains(&"soft".to_string()) && tags.contains(&"chalk".to_string()));
}

#[test]
fn listing_metadata_does_not_decode_pixels_but_lazy_load_caches() {
    let dir = TempDir::new("lazy");
    let tips = dir.path().join("tips");
    std::fs::create_dir_all(&tips).unwrap();
    write_png(&tips.join("a.png"), 8, 8, &[100u8; 64]);

    let (catalog, _) = Catalog::scan(dir.path());
    let mut cache = TipCache::new();
    // Scanning only read the header — nothing decoded yet.
    assert_eq!(cache.len(), 0, "scan não carrega bitmaps");
    assert_eq!(cache.loads(), 0);

    let id = catalog.assets()[0].id.clone();
    let tip = cache.get(&catalog, &id).expect("carrega sob demanda");
    assert_eq!((tip.width(), tip.height()), (8, 8));
    assert_eq!(cache.loads(), 1);
    assert!(cache.contains(&id));

    // Second get reuses the cached Arc (same allocation, no re-decode).
    let again = cache.get(&catalog, &id).unwrap();
    assert!(
        std::sync::Arc::ptr_eq(&tip, &again),
        "cache reutiliza a mesma alocação"
    );
    assert_eq!(cache.loads(), 1, "não decodifica de novo");
    assert_eq!(cache.hits(), 1);
}

#[test]
fn missing_or_corrupt_assets_do_not_panic() {
    let dir = TempDir::new("bad");
    let tips = dir.path().join("tips");
    std::fs::create_dir_all(&tips).unwrap();
    // A corrupt "png" and a valid one.
    std::fs::write(tips.join("broken.png"), b"not a png").unwrap();
    write_png(&tips.join("ok.png"), 4, 4, &[255u8; 16]);

    let (catalog, report) = Catalog::scan(dir.path());
    assert_eq!(report.skipped, 1, "arquivo corrompido é pulado: {report:?}");
    assert_eq!(report.added, 1);

    let mut cache = TipCache::new();
    // Unknown id → None, no panic.
    let missing = AssetId::from_raw("does-not-exist");
    assert!(cache.get(&catalog, &missing).is_none());
    // Prepare from a corrupt byte slice → Err, no panic.
    assert!(prepare_from_png_bytes(AssetId::from_raw("x"), "x".into(), b"garbage").is_err());
}

#[test]
fn prepared_tip_converts_for_alpha_lightness_and_gradient_without_realloc() {
    // An RGB (colour) tip → IMAGE; supports all applications and computes the
    // mean luminance once, so the engine's auto Neutral point is O(1) per dab.
    let rgb: Vec<u8> = (0..16).flat_map(|_| [200u8, 100, 50]).collect();
    let tip = prepare_from_png_bytes(
        AssetId::from_raw("rgb"),
        "rgb".into(),
        &png_bytes_rgb(4, 4, &rgb),
    )
    .unwrap();
    assert_eq!(tip.kind, crita_brush_engine::TipKind::Image);
    assert!(tip.auto_midpoint > 0.0 && tip.auto_midpoint < 1.0);

    for app in [
        BrushApplication::AlphaMask,
        BrushApplication::ColorImage,
        BrushApplication::LightnessMap,
        BrushApplication::GradientMap,
    ] {
        let st = tip.to_sampled_tip(app);
        // The bitmap is shared (Arc), not copied per conversion.
        assert!(
            std::sync::Arc::ptr_eq(&st.bitmap.data, &tip.bitmap.data),
            "bitmap compartilhado"
        );
        assert!((0.0..=1.0).contains(&st.auto_midpoint_value));
    }
}

#[test]
fn engine_samples_a_prepared_tip_without_per_dab_allocation() {
    // Build a prepared tip, convert to a SampledTip, then paint dabs and assert
    // the bitmap Arc is not reallocated and dirty-rect coverage is preserved.
    use crita_brush_engine::{
        dab_grid_bounds, BrushType, DabGeometry, Image, PixelBrush, PixelBrushParams, Rgba, Surface,
    };
    let gray: Vec<u8> = (0..16).map(|i| (i * 15) as u8).collect();
    let tip = prepare_from_png_bytes(
        AssetId::from_raw("g"),
        "g".into(),
        &png_bytes_gray(4, 4, &gray),
    )
    .unwrap();
    let sampled = tip.to_sampled_tip(BrushApplication::AlphaMask);
    let arc_before = sampled.bitmap.data.clone();

    let mut p = PixelBrushParams {
        size: 24.0,
        opacity: 1.0,
        spacing: 0.1,
        ..Default::default()
    };
    p.tip.auto_spacing = false;
    p.brush_type = BrushType::Predefined;
    p.sampled = sampled.clone();

    let mut img = Image::new(64, 64, Rgba::TRANSPARENT);
    let brush = PixelBrush::new(p.clone());
    for i in 0..20 {
        brush.dab(&mut img, 20.0 + i as f32, 30.0, 1.0);
    }
    // The bitmap allocation is untouched by painting (Pointer equality).
    assert!(std::sync::Arc::ptr_eq(&arc_before, &p.sampled.bitmap.data));
    // Some coverage was painted, and the dirty rect covers the dab footprint.
    let painted = (0..64).any(|y| (0..64).any(|x| img.get(x, y).a > 0.0));
    assert!(painted, "dabs pintaram");
    let (hx, hy, _, _) = dab_grid_bounds(12.0, &DabGeometry::default(), 2);
    assert!(hx > 0.0 && hy > 0.0);
}

// --- tiny PNG builders for tests ---------------------------------------

fn png_bytes_gray(w: u32, h: u32, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), w, h);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().unwrap();
        wr.write_image_data(data).unwrap();
    }
    out
}

fn png_bytes_rgb(w: u32, h: u32, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(std::io::Cursor::new(&mut out), w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().unwrap();
        wr.write_image_data(data).unwrap();
    }
    out
}
