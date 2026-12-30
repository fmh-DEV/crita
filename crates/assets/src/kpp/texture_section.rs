//! Texture/Pattern section of `map_preset_xml`.
//! Extracted mechanically (switch-wins order, same `report.mapped_fields`).

use super::*;

pub(super) fn map_texture(
    px: &PresetParams<'_, '_>,
    p: &mut PixelBrushParams,
    catalog: &mut Catalog,
    report: &mut KppImportReport,
    supports_color_recolor: bool,
) {
    // ---- texture (real Texture/Pattern/* params) -------------------------
    let tex_enabled = px
        .bool("Texture/Pattern/Enabled")
        .or_else(|| {
            px.doc
                .descendants()
                .find(|n| n.tag_name().name() == "Texture")
                .and_then(|t| t.attribute("isEnabled"))
                .map(|v| v == "true")
        })
        .unwrap_or(false);
    p.texture.enabled = tex_enabled;
    if tex_enabled {
        // `PatternMD5` (base64) / `PatternMD5Sum` (hex) identify the real pattern
        // by CONTENT even when `PatternFileName`/`Name` are empty (SK2/SK3 store
        // only the hash). Resolve by name first, then by MD5.
        let md5_b64 = px.get("Texture/Pattern/PatternMD5").map(str::to_owned);
        let md5_hex = px.get("Texture/Pattern/PatternMD5Sum").map(str::to_owned);
        let name = px
            .get("Texture/Pattern/PatternFileName")
            .map(str::to_owned)
            .or_else(|| {
                px.doc
                    .descendants()
                    .find(|n| n.tag_name().name() == "Texture")
                    .and_then(|t| t.attribute("textureName"))
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        p.texture.strength = px
            .f32("Texture/Pattern/Strength")
            .or_else(|| px.f32_of("strength"))
            .unwrap_or(1.0)
            .clamp(0.0, 1.0);
        // Krita 5+: `Texture/Strength/Value`; legacy `<Texture><strength>`.
        // The scalar slider is the BASE strength; `texture_option.strength` is
        // pinned to 1.0 so the curve (below) does not multiply it a second time
        // (`texture_strength = texture.strength * dynamic`).
        if let Some(v) = px.f32("Texture/Strength/Value") {
            p.texture.strength = PresetParams::norm01(v);
        }
        // Texture Strength curve option (Krita 5 `Texture/Strength/*`): sensors,
        // curve, useSameCurve, curveMode. The preset's `Texture/Strength/Value`
        // (above) is the base; the option's own `strength` stays 1.0.
        // The Texture Strength option's master switch in real Krita 5 presets is
        // the oddly-spelled `PressureTexture/Strength/` (338/396 bundles). Save
        // it as the master
        // switch and re-impose it AFTER `map_curve_option_params_into`, which
        // sets `is_checked = true` whenever any sensor is present — so an OFF
        // switch (with a residual sensor) must win (same pattern as OptSlot and
        // the Masked Brush Flow).
        let tex_strength_on = px.bool("PressureTexture/Strength/");
        if map_curve_option_params_into(&mut p.texture_option, px.params, "Strength/", "Texture/") {
            p.texture_option.strength = 1.0;
            p.texture_option.strength_min = 0.0;
            p.texture_option.strength_max = 1.0;
            report
                .mapped_fields
                .push("texture strength dynamics".to_owned());
        }
        if let Some(on) = tex_strength_on {
            p.texture_option.is_checked = on;
            if !on {
                p.texture_option.sensors.clear();
            }
            report.mapped_fields.push(format!(
                "texture strength switch {}",
                if on { "on" } else { "off" }
            ));
        }
        // Scale is a multiplier of the texture's native size (1.00 = 1 texel per
        // canvas px). Krita 5 stores `Texture/Pattern/Scale`, the legacy tag
        // keeps the old name.
        p.texture.scale = px
            .f32("Texture/Pattern/Scale")
            .or_else(|| px.f32_of("scale"))
            .unwrap_or(1.0)
            .clamp(0.01, 10.0);
        // Texturing mode (int index or enum name), and the sample adjustments.
        // Krita 5 numbers these exactly as `KisTextureOptionData::TexturingMode`;
        // modes the engine does not model are REPORTED, not silently folded into
        // a wrong mode (the old code misread 2/3 as Darken/Lighten).
        if let Some(v) = px.get("Texture/Pattern/TexturingMode") {
            let mode = TexturingMode::from_str_or_index(v);
            p.texture.mode = mode;
            // Report modes the target engine does not model faithfully:
            // `mode.is_supported()` covers the alpha effect (`apply_texture`).
            // `Lightness`/`Gradient` are modeled by both targets, each the way
            // its own Krita paint op handles them: Pixel Brush recolours RGB
            // (`pixel/dab.rs`, flags `SupportsLightnessMode|SupportsGradientMode`),
            // while ColorSmudge runs flag-less `KisTextureOption` which coerces
            // both to `SUBTRACT` alpha masking (`kis_texture_option.cpp:70-76`;
            // applied in ColorSmudge `cs_texture_mode` -> Subtract `apply_texture`).
            // Both targets pass `supports_color_recolor = true` here (Pixel natively,
            // ColorSmudge via its exact Krita Subtract coercion); any other caller
            // still reports `is_color_recolor_only` modes as unsupported.
            let recolor_ok = supports_color_recolor || !mode.is_color_recolor_only();
            if mode.is_supported() && recolor_ok {
                report.mapped_fields.push("texture mode".to_owned());
            } else {
                report
                    .unsupported_fields
                    .push(format!("Texture/Pattern/TexturingMode ({})", mode.label()));
            }
        }
        // Krita writes `UseSoftTexturing`; accept the older `SoftTexturing` too.
        if let Some(v) = px
            .bool("Texture/Pattern/UseSoftTexturing")
            .or_else(|| px.bool("Texture/Pattern/SoftTexturing"))
        {
            p.texture.soft_texturing = v;
        }
        if let Some(v) = px.f32("Texture/Pattern/Brightness") {
            p.texture.brightness = v.clamp(-1.0, 1.0);
        }
        if let Some(v) = px.f32("Texture/Pattern/Contrast") {
            p.texture.contrast = v.clamp(0.0, 2.0);
        }
        if let Some(v) = px.f32("Texture/Pattern/NeutralPoint") {
            p.texture.neutral_point = PresetParams::norm01(v);
        }
        if let Some(v) = px.get("Texture/Pattern/CutoffPolicy") {
            p.texture.cutoff_policy = CutoffPolicy::from_str_or_index(v);
        }
        if let Some(v) = px
            .get("Texture/Pattern/CutoffLeft")
            .and_then(|t| t.parse::<f32>().ok())
        {
            p.texture.cutoff_left = v.clamp(0.0, 255.0) as u8;
        }
        if let Some(v) = px
            .get("Texture/Pattern/CutoffRight")
            .and_then(|t| t.parse::<f32>().ok())
        {
            p.texture.cutoff_right = v.clamp(0.0, 255.0) as u8;
        }
        // Offsets: two DISTINCT fields in Krita. `Texture/Pattern/OffsetX/Y` is
        // the slider value (fixed offset); `Texture/Pattern/MaximumOffsetX/Y` is
        // the per-stroke random spread used only when `isRandomOffsetX/Y` is on.
        // Keep them separate (the old code overwrote the slider with the max).
        p.texture.offset = (
            px.f32("Texture/Pattern/OffsetX").unwrap_or(0.0),
            px.f32("Texture/Pattern/OffsetY").unwrap_or(0.0),
        );
        p.texture.max_offset = (
            px.f32("Texture/Pattern/MaximumOffsetX").unwrap_or(0.0),
            px.f32("Texture/Pattern/MaximumOffsetY").unwrap_or(0.0),
        );
        p.texture.random_offset_x = px.bool("Texture/Pattern/isRandomOffsetX").unwrap_or(false);
        p.texture.random_offset_y = px.bool("Texture/Pattern/isRandomOffsetY").unwrap_or(false);
        if let Some(v) = px.bool("Texture/Pattern/Invert") {
            p.texture.invert = v;
        }
        // Krita writes `AutoInvertOnErase`; accept `AutoInvertForEraser` too.
        if let Some(v) = px
            .bool("Texture/Pattern/AutoInvertOnErase")
            .or_else(|| px.bool("Texture/Pattern/AutoInvertForEraser"))
        {
            p.texture.auto_invert_for_eraser = v;
        }
        let mut resolved = false;
        if !name.is_empty() {
            if let Some(bitmap) = resolve_texture(catalog, &name) {
                p.texture.bitmap = Some(bitmap);
                report.mapped_fields.push(format!("texture: {name}"));
                resolved = true;
            }
        }
        if !resolved {
            if let Some((bitmap, label)) =
                resolve_texture_by_md5(catalog, md5_b64.as_deref(), md5_hex.as_deref())
            {
                p.texture.bitmap = Some(bitmap);
                report
                    .mapped_fields
                    .push(format!("texture by md5: {label}"));
                resolved = true;
            }
        }
        if !resolved {
            // Standalone .kpp imported without the resource pack installed:
            // fall back to the preset's own embedded pattern bytes.
            if let Some((bitmap, label)) =
                super::embedded::embedded_texture(px.doc, &name, md5_hex.as_deref())
            {
                p.texture.bitmap = Some(bitmap);
                report
                    .mapped_fields
                    .push(format!("texture embedded: {label}"));
                resolved = true;
            }
        }
        if !resolved {
            // Honest: never silently paint with the Checker placeholder — disable
            // texturing and warn so the missing reference is visible in the UI.
            let what = match (&md5_b64, &md5_hex, &name) {
                (Some(m), _, _) if !m.is_empty() => format!("md5 {m}"),
                (_, Some(h), _) if !h.is_empty() => format!("md5sum {h}"),
                (_, _, n) if !n.is_empty() => format!("'{n}'"),
                _ => "empty reference".to_owned(),
            };
            // Do not substitute the visual Checker placeholder (looks like
            // canvas transparency). Disable texturing and keep the warning loud.
            p.texture.enabled = false;
            report
                .warnings
                .push(format!("texture not found ({what}); texture disabled"));
        }
    }
}
