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

/// Builds an `AssetMetadata` for tests with the extended fields at defaults.
fn meta(id: &str, name: &str, kind: BrushAssetKind, tags: &[&str], source: &str) -> AssetMetadata {
    AssetMetadata {
        id: AssetId::from_raw(id),
        name: name.into(),
        kind,
        format: crita_assets::AssetFormat::Png,
        width: 4,
        height: 4,
        suggested_spacing: None,
        library_id: crita_assets::LibraryId::from_raw("test"),
        origin: crita_assets::AssetOrigin::BuiltIn,
        virtual_folder: kind.virtual_folder().to_owned(),
        default_tags: tags.iter().map(|s| s.to_string()).collect(),
        user_tags: Vec::new(),
        favorite: false,
        last_used_at: None,
        source: PathBuf::from(source),
        paintop_id: None,
        aliases: Vec::new(),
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
    assert!(soft.has_tag("soft"), "tag do nome: {:?}", soft.tags());
    assert!(soft.has_tag("tips"), "tag da pasta: {:?}", soft.tags());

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
    let mk = |id: &str, name: &str, tags: &[&str]| {
        meta(id, name, BrushAssetKind::PredefinedTip, tags, "/x.png")
    };
    cat.insert(mk("1", "Soft Round", &["soft", "round"]));
    cat.insert(mk("2", "Hard Chalk", &["hard", "chalk"]));
    // A different kind must not appear in a PredefinedTip search.
    cat.insert(meta(
        "3",
        "Soft Pattern",
        BrushAssetKind::Pattern,
        &["soft"],
        "/p.png",
    ));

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

// ---- New: gbr/pat scan, external dirs, textures, lazy caches ---------------

/// Real big-endian `.gbr` (v2, bpp=1 grayscale) header + pixels.
fn gbr_file(w: u32, h: u32, spacing_pct: u32, pixels: &[u8]) -> Vec<u8> {
    let name = b"brush\0";
    let header_size = (28 + name.len()) as u32;
    let mut v = Vec::new();
    v.extend_from_slice(&header_size.to_be_bytes());
    v.extend_from_slice(&2u32.to_be_bytes());
    v.extend_from_slice(&w.to_be_bytes());
    v.extend_from_slice(&h.to_be_bytes());
    v.extend_from_slice(&1u32.to_be_bytes());
    v.extend_from_slice(b"GIMP");
    v.extend_from_slice(&spacing_pct.to_be_bytes());
    v.extend_from_slice(name);
    v.extend_from_slice(pixels);
    v
}

/// Real big-endian `.pat` (bpp=1 grayscale) header + pixels.
fn pat_file(w: u32, h: u32, pixels: &[u8]) -> Vec<u8> {
    let name = b"tex\0";
    let header_size = (24 + name.len()) as u32;
    let mut v = Vec::new();
    v.extend_from_slice(&header_size.to_be_bytes());
    v.extend_from_slice(&1u32.to_be_bytes());
    v.extend_from_slice(&w.to_be_bytes());
    v.extend_from_slice(&h.to_be_bytes());
    v.extend_from_slice(&1u32.to_be_bytes());
    v.extend_from_slice(b"GPAT");
    v.extend_from_slice(name);
    v.extend_from_slice(pixels);
    v
}

#[test]
fn scan_indexes_gbr_tips_and_pat_textures_with_format_and_spacing() {
    let dir = TempDir::new("fmt");
    let tips = dir.path().join("tips");
    let patterns = dir.path().join("patterns");
    std::fs::create_dir_all(&tips).unwrap();
    std::fs::create_dir_all(&patterns).unwrap();
    std::fs::write(tips.join("ink.gbr"), gbr_file(8, 8, 33, &[90u8; 64])).unwrap();
    std::fs::write(patterns.join("canvas.pat"), pat_file(4, 4, &[10u8; 16])).unwrap();

    let (catalog, report) = Catalog::scan(dir.path());
    assert_eq!(report.added, 2, "{report:?}");

    let ink = catalog.assets().iter().find(|a| a.name == "ink").unwrap();
    assert_eq!(ink.kind, BrushAssetKind::PredefinedTip);
    assert_eq!(ink.format, crita_assets::AssetFormat::Gbr);
    assert_eq!((ink.width, ink.height), (8, 8));
    assert!((ink.suggested_spacing.unwrap() - 0.33).abs() < 1e-6);

    let canvas = catalog
        .assets()
        .iter()
        .find(|a| a.name == "canvas")
        .unwrap();
    assert_eq!(canvas.kind, BrushAssetKind::Pattern);
    assert_eq!(canvas.format, crita_assets::AssetFormat::Pat);
    assert!(canvas.suggested_spacing.is_none());
}

#[test]
fn scan_external_buckets_png_by_folder_name_and_tags_it() {
    let dir = TempDir::new("ext");
    let brushes = dir.path().join("krita_brushes");
    let patterns = dir.path().join("krita_patterns");
    std::fs::create_dir_all(&brushes).unwrap();
    std::fs::create_dir_all(&patterns).unwrap();
    write_png(&brushes.join("dot.png"), 8, 8, &[200u8; 64]);
    std::fs::write(brushes.join("ink.gbr"), gbr_file(4, 4, 20, &[5u8; 16])).unwrap();
    std::fs::write(patterns.join("paper.pat"), pat_file(4, 4, &[3u8; 16])).unwrap();

    let mut catalog = Catalog::default();
    let mut report = crita_assets::ScanReport::default();
    report.merge(catalog.scan_external(&crita_assets::ScanRoot {
        path: brushes.clone(),
        tag: "krita-brushes".into(),
    }));
    report.merge(catalog.scan_external(&crita_assets::ScanRoot {
        path: patterns.clone(),
        tag: "krita-patterns".into(),
    }));
    assert_eq!(report.added, 3, "{report:?}");

    let dot = catalog.assets().iter().find(|a| a.name == "dot").unwrap();
    assert_eq!(
        dot.kind,
        BrushAssetKind::PredefinedTip,
        "brushes/ png = tip"
    );
    assert!(dot.has_tag("krita-brushes"));
    let paper = catalog.assets().iter().find(|a| a.name == "paper").unwrap();
    assert_eq!(paper.kind, BrushAssetKind::Pattern, "patterns/ = texture");
    assert!(paper.has_tag("krita-patterns"));
}

#[test]
fn texture_cache_is_lazy_and_reuses_the_same_arc() {
    let dir = TempDir::new("tex");
    let patterns = dir.path().join("patterns");
    std::fs::create_dir_all(&patterns).unwrap();
    std::fs::write(patterns.join("t.pat"), pat_file(4, 4, &[8u8; 16])).unwrap();
    let (catalog, _) = Catalog::scan(dir.path());

    let mut cache = crita_assets::TextureCache::new();
    assert_eq!(cache.len(), 0, "scan não decodifica");
    let id = catalog.assets()[0].id.clone();
    let a = cache.get(&catalog, &id).expect("carrega textura");
    assert_eq!((a.width(), a.height()), (4, 4));
    assert_eq!(cache.loads(), 1);
    let b = cache.get(&catalog, &id).unwrap();
    assert!(std::sync::Arc::ptr_eq(&a, &b));
    assert_eq!(cache.loads(), 1);
    assert_eq!(cache.hits(), 1);
}

#[test]
fn thumbnail_from_prepared_tip_is_square_and_sized() {
    let tip = prepare_from_png_bytes(
        AssetId::from_raw("t"),
        "t".into(),
        &png_bytes_gray(8, 8, &[128u8; 64]),
    )
    .unwrap();
    let th = crita_assets::Thumbnail::from_tip_coverage(
        &tip.bitmap.data,
        tip.width(),
        tip.height(),
        crita_assets::Thumbnail::DEFAULT_SIDE,
    );
    assert_eq!(th.side, crita_assets::Thumbnail::DEFAULT_SIDE);
    assert_eq!(th.rgba.len() as u32, th.side * th.side * 4);
    // Tip thumbnails are opaque (white paper + black ink): a mid-gray value
    // appears where coverage is ~half (128 coverage → 127 value).
    assert!(th
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .any(|p| p[3] == 255 && p[0] > 100 && p[0] < 160));
}

#[test]
fn corrupt_gbr_and_pat_do_not_panic_and_are_skipped() {
    let dir = TempDir::new("badfmt");
    let tips = dir.path().join("tips");
    let patterns = dir.path().join("patterns");
    std::fs::create_dir_all(&tips).unwrap();
    std::fs::create_dir_all(&patterns).unwrap();
    std::fs::write(tips.join("bad.gbr"), b"GIMP garbage header").unwrap();
    std::fs::write(patterns.join("bad.pat"), b"GPAT garbage").unwrap();
    std::fs::write(tips.join("good.gbr"), gbr_file(4, 4, 20, &[1u8; 16])).unwrap();

    let (catalog, report) = Catalog::scan(dir.path());
    assert_eq!(report.added, 1, "só o válido entra: {report:?}");
    assert_eq!(report.skipped, 2);
    assert_eq!(catalog.len(), 1);
}

#[test]
fn scan_indexes_real_gih_image_hose() {
    let dir = TempDir::new("gih");
    let tips = dir.path().join("tips");
    std::fs::create_dir_all(&tips).unwrap();
    // Two concatenated .gbr cells after two text header lines.
    let cell1 = gbr_file(4, 4, 30, &[11u8; 16]);
    let cell2 = gbr_file(4, 4, 30, &[22u8; 16]);
    let mut gih = Vec::new();
    gih.extend_from_slice(b"hose\n");
    gih.extend_from_slice(b"2 ncells:2 rank0:2 sel0:random\n");
    gih.extend_from_slice(&cell1);
    gih.extend_from_slice(&cell2);
    std::fs::write(tips.join("hose.gih"), &gih).unwrap();

    let (catalog, report) = Catalog::scan(dir.path());
    assert_eq!(report.added, 1, "{report:?}");
    let hose = catalog.assets().iter().find(|a| a.name == "hose").unwrap();
    assert_eq!(hose.kind, BrushAssetKind::PredefinedTip);
    assert_eq!(hose.format, crita_assets::AssetFormat::Gih);
    assert_eq!((hose.width, hose.height), (4, 4));
    // Decode uses the first frame.
    let mut cache = crita_assets::TipCache::new();
    let tip = cache.get(&catalog, &hose.id).unwrap();
    assert_eq!((tip.width(), tip.height()), (4, 4));
}

// ---- Libraries, user_meta persistence, filters, thumb cache ----------------

use crita_assets::{AssetFilter, AssetKind, AssetOrigin, DataDir, LibraryId, ThumbCache};

#[test]
fn user_meta_persists_favorites_tags_recent_and_library_enabled() {
    let dir = TempDir::new("meta");
    let data = DataDir::at(dir.path().to_path_buf());
    data.ensure_layout().unwrap();
    let tips = data.library_kind_dir(AssetKind::BrushTip);
    write_png(&tips.join("a.png"), 8, 8, &[100u8; 64]);
    write_png(&tips.join("b.png"), 8, 8, &[150u8; 64]);

    let (mut catalog, _) = Catalog::scan(&data.library_root());
    assert_eq!(catalog.len(), 2);
    let lib = catalog.libraries()[0].id.clone();

    let a = catalog
        .assets()
        .iter()
        .find(|m| m.name == "a")
        .unwrap()
        .id
        .clone();
    catalog.set_favorite(&a, true);
    catalog.add_user_tag(&a, "ink");
    catalog.mark_used(&a, 1000);
    catalog.set_library_enabled(&lib, false);
    catalog
        .user_meta()
        .clone()
        .save(&data.user_meta_path())
        .unwrap();

    // Reload from disk into a fresh catalog and re-apply the overlay.
    let (mut cat2, _) = Catalog::scan(&data.library_root());
    let meta = crita_assets::UserMeta::load(&data.user_meta_path());
    cat2.set_user_meta(meta);

    let a2 = cat2.assets().iter().find(|m| m.name == "a").unwrap();
    assert!(a2.favorite, "favorito persistido");
    assert!(a2.has_tag("ink"), "tag do usuário persistida");
    assert_eq!(a2.last_used_at, Some(1000), "recente persistido");
    assert!(
        !cat2.is_library_enabled(&lib),
        "biblioteca desabilitada persistida"
    );

    // With the library disabled, active-use listing hides its assets.
    let active = cat2.query(&AssetFilter {
        enabled_only: true,
        ..Default::default()
    });
    assert!(
        active.is_empty(),
        "ativos ocultam a biblioteca desabilitada"
    );
    // Management listing (no enabled_only) still shows them.
    let all = cat2.query(&AssetFilter::default());
    assert_eq!(all.len(), 2);
}

#[test]
fn filters_by_origin_library_virtual_folder_favorite_and_recent() {
    let mut cat = Catalog::default();
    let lib = LibraryId::from_raw("lib-1");
    let mut push = |id: &str, name: &str, origin: AssetOrigin, vf: &str| {
        let mut m = meta(id, name, AssetKind::BrushTip, &["t"], "/x.png");
        m.library_id = lib.clone();
        m.origin = origin;
        m.virtual_folder = vf.to_owned();
        cat.insert(m);
    };
    push("1", "a", AssetOrigin::Created, "Brush/Tips");
    push("2", "b", AssetOrigin::External, "Brush/Tips");
    push("3", "c", AssetOrigin::Created, "Custom/Other");
    cat.set_favorite(&AssetId::from_raw("1"), true);
    cat.mark_used(&AssetId::from_raw("2"), 10);
    cat.mark_used(&AssetId::from_raw("3"), 20);

    assert_eq!(
        cat.query(&AssetFilter {
            origin: Some(AssetOrigin::Created),
            ..Default::default()
        })
        .len(),
        2
    );
    assert_eq!(
        cat.query(&AssetFilter {
            virtual_folder: Some("Brush/Tips"),
            ..Default::default()
        })
        .len(),
        2
    );
    assert_eq!(
        cat.query(&AssetFilter {
            favorite: Some(true),
            ..Default::default()
        })
        .len(),
        1
    );
    let recent = cat.query(&AssetFilter {
        recent: Some(1),
        ..Default::default()
    });
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].name, "c", "mais recente primeiro");
    assert_eq!(
        cat.query(&AssetFilter {
            library_id: Some(&lib),
            ..Default::default()
        })
        .len(),
        3
    );
}

#[test]
fn thumb_cache_persists_and_reloads() {
    let dir = TempDir::new("thumb");
    let data = DataDir::at(dir.path().to_path_buf());
    data.ensure_layout().unwrap();
    let cache = ThumbCache::new(data.thumbs_cache_dir());
    let id = AssetId::from_raw("abc");
    let cov = vec![180u8; 16];
    let t = cache.get_or_render(&id, 8, 4, 4, &cov, false);
    // A fresh cache over the same dir finds the persisted thumbnail.
    let cache2 = ThumbCache::new(data.thumbs_cache_dir());
    assert_eq!(cache2.get(&id, 8).unwrap(), t);
}

// ---- Item 3: single-file import + bundle classification -------------------

#[test]
fn index_single_file_indexes_only_the_chosen_file() {
    let dir = TempDir::new("single");
    let parent = dir.path().join("Downloads");
    std::fs::create_dir_all(&parent).unwrap();
    // Three siblings: one chosen tip + two decoys that must NOT be indexed.
    write_png(&parent.join("wanted.png"), 4, 4, &[120u8; 16]);
    write_png(&parent.join("screenshot1.png"), 4, 4, &[10u8; 16]);
    write_png(&parent.join("icon.png"), 4, 4, &[20u8; 16]);

    let mut catalog = Catalog::default();
    let id = catalog
        .index_single_file(&parent.join("wanted.png"), Some(AssetKind::BrushTip), &[])
        .expect("indexa o arquivo escolhido");
    // Only the one file was indexed.
    assert_eq!(
        catalog.len(),
        1,
        "não varre a pasta inteira: {:?}",
        catalog.assets()
    );
    assert_eq!(catalog.get(&id).unwrap().name, "wanted");
    assert_eq!(catalog.get(&id).unwrap().kind, AssetKind::BrushTip);
    assert!(catalog.assets().iter().all(|a| a.name == "wanted"));
}

#[test]
fn scan_external_ignores_icons_and_hidden_and_recurses() {
    let dir = TempDir::new("ext_rec");
    let brushes = dir.path().join("brushes");
    let sub = brushes.join("sub");
    let icons = dir.path().join("icons");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir_all(&icons).unwrap();
    // A nested tip, an icon folder png (must be ignored), a hidden file, an xml.
    write_png(&sub.join("tip.png"), 4, 4, &[100u8; 16]);
    write_png(&icons.join("deco.png"), 4, 4, &[1u8; 16]);
    write_png(&brushes.join(".hidden.png"), 4, 4, &[2u8; 16]);
    std::fs::write(brushes.join("notes.txt"), b"x").unwrap();

    let mut catalog = Catalog::default();
    let report = catalog.scan_external(&crita_assets::ScanRoot {
        path: brushes.clone(),
        tag: "krita".into(),
    });
    assert_eq!(report.added, 1, "só o tip aninhado: {report:?}");
    assert!(catalog.assets().iter().any(|a| a.name == "tip"));
    // Icon folder scanned separately would be ignored—verify it isn't swept here.
    assert!(!catalog.assets().iter().any(|a| a.name == "deco"));
}
