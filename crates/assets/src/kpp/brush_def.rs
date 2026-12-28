use super::*;

pub(crate) fn map_brush_definition(
    inner: &str,
    catalog: &mut Catalog,
    p: &mut PixelBrushParams,
    report: &mut KppImportReport,
    colorsmudge_main_tip: bool,
    preset_doc: Option<&roxmltree::Document<'_>>,
) {
    // Krita prefixes the brush XML with a `<!DOCTYPE Brush>` — roxmltree
    // refuses documents with a DTD, so strip the prolog before parsing.
    let cleaned = strip_doctype(inner);
    let Ok(doc) = roxmltree::Document::parse(&cleaned) else {
        report
            .warnings
            .push("brush_definition: unparsable inner XML".to_owned());
        return;
    };
    let Some(brush) = doc.descendants().find(|n| n.tag_name().name() == "Brush") else {
        report
            .warnings
            .push("brush_definition: no <Brush>".to_owned());
        return;
    };
    let btype = brush.attribute("type").unwrap_or("");
    let filename = brush.attribute("filename").unwrap_or("");
    // Krita stores `<Brush angle>` in RADIANS (e.g. 0.174533 = 10°, 1.5708 = 90°),
    // not degrees — so it is assigned to `tip.angle` (already radians) as-is.
    let angle_rad = brush.attribute("angle").and_then(|s| s.parse::<f32>().ok());
    let brush_version = brush
        .attribute("BrushVersion")
        .or_else(|| brush.attribute("brushVersion"))
        .and_then(|s| s.trim().parse::<u32>().ok());
    let scale = brush
        .attribute("scale")
        .and_then(|s| s.parse::<f32>().ok())
        .map(|sc| {
            // Krita `libs/brush/kis_predefined_brush_factory.cpp:106-110`: legacy
            // `BrushVersion="1"` (and omitted, which defaults to `"1"`)
            // predefined brushes store half the v2 scale.
            if brush_version.unwrap_or(1) == 1 {
                sc * 2.0
            } else {
                sc
            }
        });

    let is_gbr = filename.to_ascii_lowercase().ends_with(".gbr");
    let is_gih = filename.to_ascii_lowercase().ends_with(".gih");
    let is_png = filename.to_ascii_lowercase().ends_with(".png");
    let predefined = matches!(btype, "gbr_brush" | "png_brush" | "gih_brush")
        || !filename.is_empty()
        || is_gbr
        || is_gih
        || is_png;

    let application = map_brush_application(&brush);
    // Krita `KisColorSmudgeOp` picks one of four strategies from
    // `m_brush->brushApplication()` (`kis_colorsmudgeop.cpp:81-110`, v6.0.2.1).
    // Crita v0.1 only models Mask (`use_new_engine=true`) and MaskLegacy
    // (`use_new_engine=false`); LightnessMap and ImageStamp/GradientMap need
    // strategies with their own math and fall back to our Mask path. Report the
    // fallback explicitly so the brush never applies silently with different
    // physics. Read the XML attribute before `SampledTip::effective_application`
    // coercion, like Krita's `brush->brushApplication()`.
    if colorsmudge_main_tip {
        let fallback_msg = match application {
            BrushApplication::LightnessMap => Some(
                "colorsmudge strategy LightnessMap (KisColorSmudgeStrategyLightness) not ported; using Mask/MaskLegacy fallback",
            ),
            BrushApplication::ColorImage => Some(
                "colorsmudge strategy ColorImage/IMAGESTAMP (KisColorSmudgeStrategyStamp) not ported; using Mask/MaskLegacy fallback",
            ),
            BrushApplication::GradientMap => Some(
                "colorsmudge strategy GradientMap (KisColorSmudgeStrategyStamp) not ported; using Mask/MaskLegacy fallback",
            ),
            BrushApplication::AlphaMask => None,
        };
        if let Some(msg) = fallback_msg {
            if !report.unsupported_fields.iter().any(|f| f == msg) {
                report.unsupported_fields.push(msg.to_owned());
            }
        }
    }

    if predefined {
        // Krita's predefined size = `scale` × the tip's NATURAL diameter (max of
        // width/height of the decoded bitmap), NOT the default brush size (24).
        // Track whether the tip really resolved so a missing tip falls back to
        // the old default instead of scaling a leftover 1x1 dot.
        let mut resolved = false;
        let resolved_tip = resolve_tip_with_app(catalog, filename, application).or_else(|err| {
            if let Some(doc) = preset_doc {
                super::embedded::embedded_tip(doc, filename, brush.attribute("md5sum"), application)
                    .ok_or(err)
            } else {
                Err(err)
            }
        });
        match resolved_tip {
            Ok((sampled, name)) => {
                p.sampled = sampled;
                p.brush_type = BrushType::Predefined;
                resolved = true;
                report.mapped_fields.push(format!("tip: {btype} {name}"));
                // Multi-frame `.gih` (image hose): all cells are now decoded and
                // selected per dab. Only report if a rank uses a mode we don't
                // support (Unknown) — otherwise it is fully handled.
                if is_gih {
                    if let Some(meta) = find_asset_by_name(catalog, filename, |k| k.is_tip()) {
                        if let Ok(bytes) = std::fs::read(&meta.source) {
                            if let Ok(hdr) = crate::format::parse_gih_header(&bytes) {
                                if hdr
                                    .ranks
                                    .iter()
                                    .any(|r| r.mode == crate::format::GihSelectMode::Unknown)
                                {
                                    report
                                        .unsupported_fields
                                        .push(format!("gih unknown select mode ({})", hdr.ncells));
                                }
                            }
                        }
                    }
                }
            }
            Err(why) => report.warnings.push(format!("tip '{filename}' {why}")),
        }
        // Predefined tips ALSO carry `useAutoSpacing`/`autoSpacingCoeff` on the
        // <Brush> (e.g. cd_hsv_impressionism: useAutoSpacing=1 coeff=0.11).
        // Without this the coefficient stayed at the BrushTip default and the
        // stroke fired far too few dabs. Same helper as the auto branch.
        apply_brush_spacing(&brush, p);
        if let Some(sc) = scale {
            if sc > 0.0 {
                let base = if resolved {
                    let (w, h) = (p.sampled.bitmap.width, p.sampled.bitmap.height);
                    w.max(h).max(1) as f32
                } else {
                    // No tip decoded: keep the default-relative behaviour.
                    p.size
                };
                p.size = (base * sc).clamp(1.0, 1000.0);
            }
        }
        // Brush Mode adjustments (Krita KisColorfulBrush): only meaningful for
        // LightnessMap/GradientMap (`uses_lightness_adjustments`), but harmless
        // otherwise (adjust() ignores them for AlphaMask/ColorImage). Krita
        // writes PascalCase (`AutoAdjustMidPoint`/`AdjustmentMidPoint`/…); accept
        // camelCase too.
        let attr =
            |pascal: &str, camel: &str| brush.attribute(pascal).or_else(|| brush.attribute(camel));
        if let Some(v) = attr("AutoAdjustMidPoint", "autoAdjustMidPoint") {
            p.sampled.auto_midpoint = v == "1" || v.eq_ignore_ascii_case("true");
        }
        if let Some(v) = attr("AdjustmentMidPoint", "adjustmentMidPoint")
            .and_then(|s| s.trim().parse::<i64>().ok())
        {
            p.sampled.midpoint = v.clamp(0, 255) as u8;
        }
        if let Some(v) = attr("BrightnessAdjustment", "brightnessAdjustment")
            .and_then(|s| s.trim().parse::<f32>().ok())
        {
            p.sampled.brightness = v.clamp(-1.0, 1.0);
        }
        if let Some(v) = attr("ContrastAdjustment", "contrastAdjustment")
            .and_then(|s| s.trim().parse::<f32>().ok())
        {
            p.sampled.contrast = v.clamp(-1.0, 1.0);
        }
        // Refresh the auto midpoint cache so `adjust()` does not use a stale
        // estimate after the tip/application changed.
        if p.sampled.auto_midpoint {
            p.sampled.refresh_auto_midpoint();
        }
        if let Some(a) = angle_rad {
            p.tip.angle = a;
        }
        return;
    }

    // auto_brush (or a MaskGenerator-bearing Brush): map the generator.
    p.brush_type = BrushType::Auto;
    // Krita's per-MaskGenerator default for `antialiasEdges` is FALSE (the
    // attribute is only written when on). `BrushTip::default()` is `true` (a
    // sensible app default for a NEW brush), so reset it here before reading the
    // generator — otherwise a preset with no `antialiasEdges` (e.g. the Opaque
    // Brush) shows Anti-alias checked when Krita shows it off.
    p.tip.antialias = false;
    // Krita keeps `density`/`randomness` on the `<Brush>` element (not the
    // MaskGenerator): `density` (0..1, e.g. 0.7 = 70%) gives the grainy tip and
    // `randomness` (0..1) randomises coverage per cell. Map both so a preset
    // like SK2-03 (density 0.7) reproduces the granular tip.
    if let Some(v) = brush
        .attribute("density")
        .and_then(|s| s.parse::<f32>().ok())
    {
        p.tip.density = v.clamp(0.0, 1.0);
    }
    if let Some(v) = brush
        .attribute("randomness")
        .and_then(|s| s.parse::<f32>().ok())
    {
        p.tip.randomness = v.clamp(0.0, 1.0);
    }
    if let Some(mg) = brush
        .descendants()
        .find(|n| n.tag_name().name() == "MaskGenerator")
    {
        map_auto_tip(mg, &mut p.tip);
        if let Some(d) = mg.attribute("diameter").and_then(|s| s.parse::<f32>().ok()) {
            p.size = d.clamp(1.0, 1000.0);
        }
        // Some presets put density/randomness on the MaskGenerator instead.
        if let Some(v) = mg.attribute("density").and_then(|s| s.parse::<f32>().ok()) {
            p.tip.density = v.clamp(0.0, 1.0);
        }
        if let Some(v) = mg
            .attribute("randomness")
            .and_then(|s| s.parse::<f32>().ok())
        {
            p.tip.randomness = v.clamp(0.0, 1.0);
        }
    }
    apply_brush_spacing(&brush, p);
    if let Some(a) = angle_rad {
        p.tip.angle = a;
    }
    report.mapped_fields.push("tip: Auto".to_owned());
}

/// Maps `Brush@BrushApplication` / `preserveColor` to a `BrushApplication`.
pub(super) fn map_brush_application(brush: &roxmltree::Node<'_, '_>) -> BrushApplication {
    // Krita writes the attribute as `brushApplication` (camelCase) — see
    // kis_brush.cpp (`e.setAttribute("brushApplication", ...)`); accept the
    // PascalCase spelling too. Enum (libs/brush/kis_brush.h):
    //   0 = ALPHAMASK, 1 = IMAGESTAMP, 2 = LIGHTNESSMAP, 3 = GRADIENTMAP
    if let Some(v) = brush
        .attribute("brushApplication")
        .or_else(|| brush.attribute("BrushApplication"))
    {
        let v = v.trim();
        return match v {
            "0" | "alphamask" | "AlphaMask" => BrushApplication::AlphaMask,
            "1" | "imagestamp" | "ImageStamp" | "colorimage" | "ColorImage" => {
                BrushApplication::ColorImage
            }
            "2" | "lightnessmap" | "LightnessMap" => BrushApplication::LightnessMap,
            "3" | "gradientmap" | "GradientMap" => BrushApplication::GradientMap,
            _ => BrushApplication::AlphaMask,
        };
    }
    if brush
        .attribute("preserveColor")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        || brush
            .attribute("ColorAsMask")
            .or_else(|| brush.attribute("useColorAsMask"))
            .is_some_and(|v| v == "0" || v.eq_ignore_ascii_case("false"))
    {
        return BrushApplication::ColorImage;
    }
    BrushApplication::AlphaMask
}

/// Removes a leading `<!DOCTYPE …>` prolog (roxmltree rejects DTDs).
/// Applies Krita's spacing/auto-spacing attributes from `<Brush>` onto `p`.
///
/// Krita stores `useAutoSpacing` (a SEPARATE boolean, default 0 — NOT
/// "spacing != 0") and `autoSpacingCoeff` (default 1.0). Both live on `<Brush>`
/// for BOTH auto and predefined (`gbr/gih/png`) tips, so this is shared by both
/// branches. `spacing` (a fraction, e.g. 0.83) is applied when present.
///
/// `::default().auto_spacing` is TRUE (a sensible app default for a NEW brush),
/// so we must explicitly set it from the preset (default false) to avoid
/// inheriting it.
pub(crate) fn apply_brush_spacing(brush: &roxmltree::Node<'_, '_>, p: &mut PixelBrushParams) {
    let use_auto = brush
        .attribute("useAutoSpacing")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let coeff = brush
        .attribute("autoSpacingCoeff")
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(1.0)
        .clamp(0.01, 10.0);
    p.tip.auto_spacing = use_auto;
    p.tip.auto_spacing_coeff = coeff;
    if let Some(sp) = brush
        .attribute("spacing")
        .and_then(|s| s.parse::<f32>().ok())
    {
        p.spacing = sp.clamp(0.01, 5.0);
    }
}

pub(super) fn strip_doctype(s: &str) -> String {
    // Remove a leading BOM, then walk past any leading `<?xml …?>` prolog and
    // whitespace before a `<!DOCTYPE …>` directive. Only the DOCTYPE is dropped;
    // everything before/after is preserved (roxmltree rejects documents with a
    // DTD, but tolerates the XML declaration, which we keep if it precedes the
    // doctype only by re-emitting nothing since it is itself a prolog — we
    // simply drop the DOCTYPE and any prolog before it, keeping the rest).
    let mut rest = s.strip_prefix('\u{feff}').unwrap_or(s).trim_start();
    // Drop an XML declaration if present (it, like the DOCTYPE, is a prolog).
    if let Some(after) = rest.strip_prefix("<?xml") {
        if let Some(end) = after.find("?>") {
            // `end` is relative to `after`; skip the `<?xml` prefix (5) + `?>` (2).
            rest = after[end + 2..].trim_start();
        }
    }
    if let Some(after) = rest.strip_prefix("<!DOCTYPE") {
        if let Some(end) = after.find('>') {
            return after[end + 1..].trim_start().to_owned();
        }
    }
    s.to_owned()
}

/// Serialises a `<Brush>` node back to a string (for the legacy nested path).
pub(super) fn brush_doc_of(brush: roxmltree::Node<'_, '_>) -> String {
    // roxmltree has no pretty-printer; build a minimal `<Brush ...>` start tag
    // plus its main attributes (enough for `map_brush_definition`).
    let mut s = String::from("<Brush");
    for a in brush.attributes() {
        s.push_str(&format!(" {}=\"{}\"", a.name(), a.value()));
    }
    s.push_str("></Brush>");
    s
}

/// Legacy inline `<brush_definition ratio=…>` element (old invented shape).
pub(super) fn map_legacy_inline_tip(
    def: roxmltree::Node<'_, '_>,
    catalog: &mut Catalog,
    p: &mut PixelBrushParams,
    report: &mut KppImportReport,
) {
    let a = |k: &str| def.attribute(k);
    let filename = a("filename").unwrap_or("");
    let def_type = a("type").unwrap_or("");
    if !filename.is_empty() || matches!(def_type, "gbr" | "gih" | "png" | "svg") {
        match resolve_tip_with_app(catalog, filename, BrushApplication::AlphaMask) {
            Ok((sampled, name)) => {
                p.sampled = sampled;
                p.brush_type = BrushType::Predefined;
                report.mapped_fields.push(format!("tip: {def_type} {name}"));
            }
            Err(why) => report.warnings.push(format!("tip '{filename}' {why}")),
        }
    } else {
        map_auto_attrs(def, &mut p.tip);
        p.brush_type = BrushType::Auto;
        report.mapped_fields.push("tip: Auto".to_owned());
    }
}

/// Maps auto-brush attributes (both `MaskGenerator` and legacy inline shapes).
pub(super) fn map_auto_tip(mg: roxmltree::Node<'_, '_>, tip: &mut BrushTip) {
    let a = |k: &str| mg.attribute(k);
    if let Some(v) = a("ratio").and_then(|s| s.parse::<f32>().ok()) {
        tip.ratio = v.clamp(0.01, 1.0);
    }
    if let Some(v) = a("spikes").and_then(|s| s.parse::<u32>().ok()) {
        tip.spikes = v.max(2);
    }
    if let Some(v) = a("hfade").and_then(|s| s.parse::<f32>().ok()) {
        tip.fade_h = v.clamp(0.0, 1.0);
    }
    if let Some(v) = a("vfade").and_then(|s| s.parse::<f32>().ok()) {
        tip.fade_v = v.clamp(0.0, 1.0);
    }
    if let Some(v) = a("antialiasEdges").or_else(|| a("antialias")) {
        tip.antialias = v == "1" || v.eq_ignore_ascii_case("true");
    }
    // Krita writes the generator family in `type` (and sometimes `id`, e.g.
    // `id="gaussrect"` / `id="softrect"`); fall back to `shape`.
    let kind = a("type")
        .or_else(|| a("shape"))
        .or_else(|| a("id"))
        .map(|s| s.to_ascii_lowercase());
    if let Some(s) = &kind {
        // Krita generator ids: `circle`, `rct` (rectangle — note the Krita
        // shorthand is `rct`, NOT `rect`), `softrect`, `gaussrect`. Any non-circle
        // rect variant is a Rectangle footprint (soft/gauss distinguished by the
        // falloff below). `rct` must map to Rectangle or a 2nd masked tip with
        // `type="rct"` silently becomes a soft CIRCLE.
        if s.contains("rect") || s == "rct" {
            tip.shape = TipShape::Rectangle;
        } else if s.contains("circle") {
            tip.shape = TipShape::Circle;
        }
    }
    // `maskType`/`softness` take precedence; otherwise derive the falloff from
    // the generator family: `gauss*` → Gaussian, `soft*` → Soft, else Default.
    // This makes `type="softrect"`/`type="gaussrect"` (often with no `maskType`)
    // map correctly instead of staying `Default`.
    if let Some(mask) = a("maskType").or_else(|| a("softness")) {
        tip.mask_type = match mask.to_ascii_lowercase().as_str() {
            "gaussian" | "gauss" => MaskType::Gaussian,
            "soft" => MaskType::Soft,
            _ => MaskType::Default,
        };
    } else if let Some(s) = &kind {
        tip.mask_type = if s.contains("gauss") {
            MaskType::Gaussian
        } else if s.contains("soft") {
            MaskType::Soft
        } else {
            MaskType::Default
        };
    }
}

/// Legacy inline auto-brush attributes (no MaskGenerator).
pub(super) fn map_auto_attrs(def: roxmltree::Node<'_, '_>, tip: &mut BrushTip) {
    let a = |k: &str| def.attribute(k);
    if let Some(v) = a("ratio").and_then(|s| s.parse::<f32>().ok()) {
        tip.ratio = v.clamp(0.01, 1.0);
    }
    if let Some(v) = a("angle").and_then(|s| s.parse::<f32>().ok()) {
        // Radians in Krita's `<Brush angle>` (see map_brush_definition).
        tip.angle = v;
    }
    if let Some(v) = a("spikes").and_then(|s| s.parse::<u32>().ok()) {
        tip.spikes = v.max(2);
    }
    if let Some(v) = a("hfade").and_then(|s| s.parse::<f32>().ok()) {
        tip.fade_h = v.clamp(0.0, 1.0);
    }
    if let Some(v) = a("vfade").and_then(|s| s.parse::<f32>().ok()) {
        tip.fade_v = v.clamp(0.0, 1.0);
    }
    if let Some(v) = a("antialias").map(|s| s == "true") {
        tip.antialias = v;
    }
    if let Some(v) = a("spacing").and_then(|s| s.parse::<f32>().ok()) {
        tip.auto_spacing_coeff = v;
    }
    if let Some(shape) = a("shape") {
        tip.shape = if shape.to_ascii_lowercase().contains("rect") {
            TipShape::Rectangle
        } else {
            TipShape::Circle
        };
    }
    if let Some(v) = a("density").and_then(|s| s.parse::<f32>().ok()) {
        tip.density = v.clamp(0.0, 1.0);
    }
    if let Some(v) = a("randomness").and_then(|s| s.parse::<f32>().ok()) {
        tip.randomness = v.clamp(0.0, 1.0);
    }
    if let Some(mask) = a("maskType") {
        tip.mask_type = match mask.to_ascii_lowercase().as_str() {
            "gaussian" => MaskType::Gaussian,
            "soft" => MaskType::Soft,
            _ => MaskType::Default,
        };
    }
}

/// Builds a `Stabilization` from real `smoothingType` + distance params.
pub(super) fn map_stabilization_params(params: &[(String, String)], kind: i32) -> Stabilization {
    let param = |key: &str| -> Option<&str> {
        params
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };
    let mut st = Stabilization::off();
    st.mode = match kind {
        1 => crita_brush_engine::StabilizationMode::Basic,
        2 => crita_brush_engine::StabilizationMode::Weighted,
        3 => crita_brush_engine::StabilizationMode::Stabilizer,
        _ => crita_brush_engine::StabilizationMode::None,
    };
    let f = |name: &str| param(name).and_then(|t| t.parse::<f32>().ok());
    if let Some(v) = f("smoothnessDistanceMin") {
        st.smoothness_distance_min = v;
    }
    if let Some(v) = f("smoothnessDistanceMax") {
        st.smoothness_distance_max = v;
    }
    if let Some(v) = f("tailAggressiveness") {
        st.tail_aggressiveness = v;
    }
    if let Some(v) = f("delayDistance") {
        st.delay_distance = v;
    }
    st
}
