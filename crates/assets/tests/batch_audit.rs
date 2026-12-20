//! Layer 1 — automated batch audit across ALL local pixel `.kpp` presets.
//!
//! No Krita and no network: it indexes the local Krita install with
//! `Catalog::scan_with_data` (bundles are extracted into Crita's OWN temp data
//! dir, never mutating Krita's folder), imports every pixel-engine preset, runs
//! a short deterministic max-pressure stroke on a 512x512 white canvas, and
//! prints a compact grouped summary.
//!
//! Run with:
//! `cargo test -p crita-assets --release --test batch_audit -- --ignored --nocapture`
//!
//! The Krita resource dir defaults to `~/Library/Application Support/krita`
//! (macOS); override with `KRITA_ASSETS_DIR`. Zero new dependencies.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crita_assets::{import_kpp, is_pixel_paintop, read_kpp_bytes, AssetKind, Catalog, DataDir};
use crita_brush_engine::{Image, PaintOp, PenSample, PixelBrush, Rgba};

const CANVAS: usize = 512;
const SIZE_CLAMP: f32 = 100.0;
const SK2_03: &str = "SK2-03 2B Shader";

#[test]
#[ignore]
fn batch_audit() {
    let base = std::env::var("KRITA_ASSETS_DIR").unwrap_or_else(|_| {
        format!(
            "{}/Library/Application Support/krita",
            std::env::var("HOME").unwrap_or_default()
        )
    });
    let base = PathBuf::from(base);
    if !base.is_dir() {
        println!(
            "batch_audit: Krita dir not found at {} (set KRITA_ASSETS_DIR)",
            base.display()
        );
        return;
    }

    let tmp = std::env::temp_dir().join(format!("crita_batch_audit_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let data = DataDir::at(tmp.clone());
    let _ = data.ensure_layout();
    let (mut cat, _rep) = Catalog::scan_with_data(&base, &data);

    // Collect PNG-embedded pixel presets (from bundles + loose paintoppresets/).
    let presets: Vec<_> = cat
        .assets()
        .to_vec()
        .into_iter()
        .filter(|m| m.kind == AssetKind::BrushPreset)
        .collect();

    // ---- buckets ----
    let mut import_errors: Vec<String> = Vec::new();
    let mut warn_tip_svg = 0usize;
    let mut warn_tip_other = 0usize;
    let mut warn_tip_other_eg: Vec<String> = Vec::new();
    let mut decode_errors = 0usize;
    let mut cov_all_zero: Vec<String> = Vec::new();
    let mut cov_all_255: Vec<String> = Vec::new();
    let mut cov_dot: Vec<String> = Vec::new();
    let mut size_anomalies: Vec<(String, f32, &'static str)> = Vec::new();
    let mut unmapped_freq: BTreeMap<String, usize> = BTreeMap::new();
    let mut unsupported_freq: BTreeMap<String, usize> = BTreeMap::new();
    let mut render_dab0: Vec<String> = Vec::new();
    let mut render_blank: Vec<String> = Vec::new();
    let mut render_faint: Vec<(String, f32, f32, f32)> = Vec::new(); // (id, min, p5, median)
    let mut sk2_03_line = String::new();

    let mut total_pixel = 0usize;

    for m in &presets {
        let bytes = match std::fs::read(&m.source) {
            Ok(b) => b,
            Err(e) => {
                import_errors.push(format!("{}: read {e}", m.name));
                continue;
            }
        };
        // Only pixel-engine presets.
        let paintop = crita_assets::read_kpp_header(&m.source, &bytes)
            .ok()
            .and_then(|h| h.paintop_id);
        if !paintop.as_deref().is_some_and(is_pixel_paintop) {
            continue;
        }
        total_pixel += 1;

        let preset = match read_kpp_bytes(&bytes) {
            Ok(p) => p,
            Err(e) => {
                import_errors.push(format!("{}: {e}", m.name));
                continue;
            }
        };
        let (mut params, rep) = match import_kpp(&m.source, &mut cat) {
            Ok(v) => v,
            Err(e) => {
                import_errors.push(format!("{}: {e:?}", preset.name));
                continue;
            }
        };

        // ---- warnings ----
        for w in &rep.warnings {
            if w.contains("not found in catalog") {
                if w.contains(".svg") {
                    warn_tip_svg += 1;
                } else {
                    warn_tip_other += 1;
                    if warn_tip_other_eg.len() < 5 {
                        warn_tip_other_eg.push(w.clone());
                    }
                }
            } else if w.to_lowercase().contains("decode") {
                decode_errors += 1;
            }
        }

        // ---- coverage of the resolved tip ----
        if params.brush_type == crita_brush_engine::BrushType::Predefined {
            let bmp = &params.sampled.bitmap;
            let mn = bmp.data.iter().copied().min().unwrap_or(0);
            let mx = bmp.data.iter().copied().max().unwrap_or(0);
            if bmp.width <= 1 || bmp.height <= 1 {
                cov_dot.push(preset.name.clone());
            } else if mn == 0 && mx == 0 {
                cov_all_zero.push(preset.name.clone());
            } else if mn == 255 && mx == 255 {
                cov_all_255.push(preset.name.clone());
            }
        }

        // ---- size anomalies ----
        if params.size <= 2.0 {
            size_anomalies.push((preset.name.clone(), params.size, "<=2"));
        } else if params.size > 500.0 {
            size_anomalies.push((preset.name.clone(), params.size, ">500"));
        }

        // ---- unmapped / unsupported ----
        for k in &rep.unmapped_keys {
            *unmapped_freq.entry(k.clone()).or_insert(0) += 1;
        }
        for f in &rep.unsupported_fields {
            *unsupported_freq.entry(f.clone()).or_insert(0) += 1;
        }

        // ---- deterministic max-pressure render smoke ----
        let orig_size = params.size;
        let size = params.size.min(SIZE_CLAMP).max(1.0);
        params.size = size;
        params.color = Rgba::rgb(0.0, 0.0, 0.0);
        let opacity = params.opacity;
        let flow = params.flow_option.strength;
        let density = params.tip.density;
        let masked = params.masked_brush.enabled;
        let tex = params.texture.enabled;
        let cdo = &params.color_dynamics;
        let cd = [&cdo.darken, &cdo.mix, &cdo.hsv, &cdo.sat, &cdo.val]
            .iter()
            .filter(|o| o.is_checked)
            .count();
        let mut img = Image::new(CANVAS, CANVAS, Rgba::rgb(1.0, 1.0, 1.0));
        let mut brush = PixelBrush::new(params);
        // Short diagonal from (128,128) to (384,384), 1 pass, pressure 1.
        for i in 0..=64 {
            let t = i as f32 / 64.0;
            let x = 128.0 + t * 256.0;
            let y = 128.0 + t * 256.0;
            let s = PenSample {
                pressure: 1.0,
                time_ms: (i as f64) * 4.0,
                ..PenSample::mouse(x, y)
            };
            brush.line_to(&mut img, &s);
        }
        let dabs = brush.dab_count();

        // luminance stats over touched pixels
        let mut lumas: Vec<f32> = Vec::new();
        for px in &img.data {
            let l = (px.r + px.g + px.b) / 3.0 * 255.0;
            if l < 254.5 {
                lumas.push(l);
            }
        }
        if dabs == 0 {
            render_dab0.push(preset.name.clone());
        } else if lumas.is_empty() {
            render_blank.push(preset.name.clone());
        } else {
            lumas.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let min = lumas[0];
            let p5 = lumas[(lumas.len() as f32 * 0.05) as usize];
            let med = lumas[lumas.len() / 2];
            if min >= 250.0 {
                render_blank.push(format!("{} (min {min:.0})", preset.name));
            }
            if opacity >= 0.8 && p5 >= 150.0 {
                render_faint.push((preset.name.clone(), min, p5, med));
            }
            if preset.name.contains(SK2_03) {
                sk2_03_line = format!(
                    "{}\n  opacity={:.3} flow={:.3} tex={} masked={} color_dynamics={} density={:.3} dabs={} min={:.0} p5={:.0} median={:.0} orig_size={:.1} size={:.1}",
                    preset.name, opacity, flow, tex, masked, cd, density, dabs, min, p5, med, orig_size, size
                );
            }
        }
    }

    // ---- print grouped ----
    println!("\n================ LAYER 1 BATCH AUDIT ================");
    println!("pixel presets audited: {total_pixel}\n");

    println!("1) Import/parse errors: {}", import_errors.len());
    for e in import_errors.iter().take(5) {
        println!("   - {e}");
    }

    println!("\n2) Warnings — tip not found: svg={warn_tip_svg}  other(gbr/gih/png)={warn_tip_other}  decode_errors={decode_errors}");
    for e in warn_tip_other_eg.iter() {
        println!("   - {e}");
    }

    println!("\n3) Coverage anomalies:");
    println!(
        "   all-0: {}  all-255: {}  1x1-dot: {}",
        cov_all_zero.len(),
        cov_all_255.len(),
        cov_dot.len()
    );
    for (label, v) in [
        ("all-0", &cov_all_zero),
        ("all-255", &cov_all_255),
        ("dot", &cov_dot),
    ] {
        for n in v.iter().take(5) {
            println!("   - [{label}] {n}");
        }
    }

    println!("\n4) Size anomalies: {}", size_anomalies.len());
    for (n, s, why) in size_anomalies.iter().take(5) {
        println!("   - {n}: size={s:.2} ({why})");
    }

    println!(
        "\n5) unmapped_keys (top 10, {} distinct):",
        unmapped_freq.len()
    );
    let mut uf: Vec<_> = unmapped_freq.iter().collect();
    uf.sort_by(|a, b| b.1.cmp(a.1));
    for (k, c) in uf.iter().take(10) {
        println!("   {c:4}  {k}");
    }

    println!(
        "\n6) unsupported_fields (top 10, {} distinct):",
        unsupported_freq.len()
    );
    let mut sf: Vec<_> = unsupported_freq.iter().collect();
    sf.sort_by(|a, b| b.1.cmp(a.1));
    for (k, c) in sf.iter().take(10) {
        println!("   {c:4}  {k}");
    }

    println!("\n7) Render smoke (pressure=1.0):");
    println!(
        "   dabs==0: {}  blank(min>=250): {}  faint(opacity>=0.8 & p5>=150): {}",
        render_dab0.len(),
        render_blank.len(),
        render_faint.len()
    );
    for n in render_dab0.iter().take(5) {
        println!("   - [dab0] {n}");
    }
    for n in render_blank.iter().take(5) {
        println!("   - [blank] {n}");
    }
    let mut rf = render_faint.clone();
    rf.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap());
    for (n, min, p5, med) in rf.iter().take(8) {
        println!("   - [faint] {n}: min={min:.0} p5={p5:.0} median={med:.0}");
    }

    println!(
        "\n★ SK2-03 max-pressure diagnostic:{}",
        if sk2_03_line.is_empty() {
            " (not found locally)"
        } else {
            ""
        }
    );
    if !sk2_03_line.is_empty() {
        println!("{sk2_03_line}");
    }
    println!("=====================================================\n");

    let _ = std::fs::remove_dir_all(&tmp);
}
