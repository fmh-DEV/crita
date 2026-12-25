//! Curve-option / sensor mapping helpers for `.kpp` import (slot resolution,
//! sensor prefixes, curve decoding). Extracted from `mod.rs`.

use super::*;
use crita_brush_engine::{
    CubicCurve, CurveMode, CurveOption, PixelBrushParams, SensorData, SensorId,
};

/// Color-dynamics slots (Krita KisColorfulBrush / KisHSVOption tests in the
/// engine). Mapped like OptSlot but touching `p.color_dynamics` fields.
#[derive(Clone, Copy)]
pub(super) enum ColorDynSlot {
    Darken,
    Mix,
    Hsv,
    Sat,
    Val,
}

impl ColorDynSlot {
    pub(super) fn label(self) -> &'static str {
        match self {
            ColorDynSlot::Darken => "Darken",
            ColorDynSlot::Mix => "Mix",
            ColorDynSlot::Hsv => "Hue",
            ColorDynSlot::Sat => "Saturation",
            ColorDynSlot::Val => "Value",
        }
    }
}

pub(super) fn color_dyn_slot_mut(
    p: &mut PixelBrushParams,
    slot: ColorDynSlot,
) -> &mut crita_brush_engine::CurveOption {
    match slot {
        ColorDynSlot::Darken => &mut p.color_dynamics.darken,
        ColorDynSlot::Mix => &mut p.color_dynamics.mix,
        ColorDynSlot::Hsv => &mut p.color_dynamics.hsv,
        ColorDynSlot::Sat => &mut p.color_dynamics.sat,
        ColorDynSlot::Val => &mut p.color_dynamics.val,
    }
}

/// A slot in `PixelBrushParams` a curve option maps into.
#[derive(Clone, Copy)]
pub(super) enum OptSlot {
    Size,
    Opacity,
    Flow,
    Spacing,
    Ratio,
    Softness,
    Rotation,
    Scatter,
    Sharpness,
}

pub(super) fn slot_mut(p: &mut PixelBrushParams, slot: OptSlot) -> &mut CurveOption {
    match slot {
        OptSlot::Size => &mut p.size_option,
        OptSlot::Opacity => &mut p.opacity_option,
        OptSlot::Flow => &mut p.flow_option,
        OptSlot::Spacing => &mut p.spacing_option,
        OptSlot::Ratio => &mut p.ratio_option,
        OptSlot::Softness => &mut p.softness_option,
        OptSlot::Rotation => &mut p.rotation_option,
        OptSlot::Scatter => &mut p.scatter_option,
        OptSlot::Sharpness => &mut p.sharpness_option,
    }
}

/// Sensor param key prefixes → `SensorId`, for `<Sensor><Opt>` param names.
pub(super) const SENSOR_PREFIXES: &[(&str, SensorId)] = &[
    ("Pressure", SensorId::Pressure),
    ("PressureIn", SensorId::PressureIn),
    ("TangentialPressure", SensorId::TangentialPressure),
    ("DrawingAngle", SensorId::DrawingAngle),
    ("XTilt", SensorId::XTilt),
    ("YTilt", SensorId::YTilt),
    ("TiltDirection", SensorId::TiltDirection),
    ("TiltElevation", SensorId::TiltElevation),
    ("Rotation", SensorId::Rotation),
    ("FuzzyPerDab", SensorId::FuzzyPerDab),
    ("FuzzyPerStroke", SensorId::FuzzyPerStroke),
    ("Speed", SensorId::Speed),
    ("Fade", SensorId::Fade),
    ("Distance", SensorId::Distance),
    ("Time", SensorId::Time),
    ("Perspective", SensorId::Perspective),
];

/// Enforces the Krita Scatter range: `strength_max` must be at least 5.0 (the
/// 0..500 % slider), so `size_like_value` never truncates dynamics above 100 %
/// and the UI slider shows the full range.
pub(super) fn ensure_scatter_range(opt: &mut CurveOption) {
    opt.strength_max = opt.strength_max.max(5.0);
    if opt.strength > opt.strength_max {
        opt.strength = opt.strength_max;
    }
}

/// Reads an option's `<Opt>UseCurve` / `<Opt>CurveMode` / `<Opt>Strength` /
/// `<Curve><Opt>` / `<Sensor><Opt>` params into `p`. Returns true if any was set.
pub(super) fn map_curve_option_params(
    params: &[(String, String)],
    p: &mut PixelBrushParams,
    opt: &str,
    slot: OptSlot,
) -> bool {
    map_curve_option_params_into(slot_mut(p, slot), params, opt, "")
}

/// Maps one option's curve params into `target`, reading keys under `key_prefix`
/// (e.g. `"MaskingBrush/Preset/"` for the secondary tip; `""` for the primary).
/// Handles real Krita 5 key shapes: `<key_prefix><Opt>UseCurve`,
/// `<key_prefix><Opt>UseSameCurve`, `<key_prefix><Opt>curveMode`,
/// `<key_prefix><Opt>Value`, `<key_prefix><Opt>commonCurve`,
/// `<key_prefix><Sensor><Opt>` (per-sensor activity) and (when use_same_curve is
/// false) `<key_prefix><Sensor><Opt>UseCurve` + `<key_prefix><Sensor><Opt>Curve`
/// for the per-sensor curves. Returns true if anything was read.
pub(super) fn map_curve_option_params_into(
    target: &mut CurveOption,
    params: &[(String, String)],
    opt: &str,
    key_prefix: &str,
) -> bool {
    let lookup = |key: &str| -> Option<&str> {
        let full = format!("{key_prefix}{key}");
        let hit = params
            .iter()
            .rev()
            .find(|(k, _)| *k == full)
            .map(|(_, v)| v.as_str());
        if hit.is_some() {
            mark_consumed(&full);
        }
        hit
    };
    // Case-insensitive lookup for a key under the prefix, trying each candidate
    // suffix in order (real Krita 5 spelling first, then legacy variants).
    let lookup_ci = |suffixes: &[&str]| -> Option<&str> {
        for suffix in suffixes {
            let full = format!("{key_prefix}{suffix}");
            if let Some((k, v)) = params
                .iter()
                .rev()
                .find(|(k, _)| k.eq_ignore_ascii_case(&full))
            {
                mark_consumed(k);
                return Some(v.as_str());
            }
        }
        None
    };
    let param = |key: &str| lookup(key);
    let as_bool = |t: &str| t == "1" || t.eq_ignore_ascii_case("true");
    let mut any = false;
    let use_curve = param(&format!("{opt}UseCurve")).map(as_bool);
    let use_same = param(&format!("{opt}UseSameCurve")).map(as_bool);
    let curve_mode = param(&format!("{opt}curveMode"))
        .or_else(|| param(&format!("{opt}CurveMode")))
        .and_then(|t| t.trim().parse::<i32>().ok());
    // Real Krita 5 uses `<Opt>Value`; legacy used `<Opt>Strength`.
    // Opacity/Flow are "not checkable" and their `<Opt>Value` is a 0..=255 or
    // 0..=1 scalar (the base value), NOT a curve strength — normalize it so it
    // never lands in `strength` as e.g. 128.0 (double/base gotcha).
    let norm01 = |v: f64| {
        if v > 1.0 {
            (v / 255.0).clamp(0.0, 1.0)
        } else {
            v.clamp(0.0, 1.0)
        }
    };
    let raw_strength = param(&format!("{opt}Value"))
        .or_else(|| param(&format!("{opt}Strength")))
        .and_then(|t| t.parse::<f64>().ok());
    // Opacity/Flow are always a 0..1 multiplier (their `Value` may arrive as
    // 0..255 in some presets). The ColorDynamics options (Darken/Mix/h/s/v) and
    // the other curve options are already stored 0..1 by Krita 5: a scan of the
    // real `.kpp` set shows DarkenValue/MixValue always 1.0 and hValue/sValue/
    // vValue within 0.18..1.0 — never 0..100 or 0..255 — so they are passed
    // through unchanged. `color_dynamics_value_range_is_0_1` locks this.
    let strength = raw_strength.map(|v| {
        if opt == "Opacity" || opt == "Flow" {
            norm01(v)
        } else {
            v
        }
    });
    // The shared curve is `commonCurve` (Krita 5) or `Curve<Opt>` (legacy).
    // `<Opt>commonCurve` is accepted case-insensitively (`CommonCurve`).
    let common_curve = lookup_ci(&[&format!("{opt}commonCurve"), &format!("{opt}CommonCurve")])
        .or_else(|| param(&format!("Curve{opt}")));

    // ---- sensors from the `<Opt>Sensor` blob (Krita 5, authoritative) ------
    let sensor_blob = param(&format!("{opt}Sensor"));
    let blob_sensors: Vec<SensorSpec> = sensor_blob.map(sensors_from_blob).unwrap_or_default();
    // A real (non-identity) curve on an ACTIVE sensor is the one we promote as
    // the common curve; only when no active sensor carries one do we fall back
    // to an inactive sensor's curve (explained at the promotion site below).
    let active_curve = blob_sensors
        .iter()
        .find(|sp| sp.active && sp.curve.as_ref().is_some_and(|cv| !cv.is_identity()));
    let inactive_curve = blob_sensors
        .iter()
        .find(|sp| !sp.active && sp.curve.as_ref().is_some_and(|cv| !cv.is_identity()));
    let promoted_curve = active_curve.or(inactive_curve);
    let blob_has_valid = promoted_curve.is_some();

    // ---- legacy `<Sensor><Opt>` prefix flags ------------------------------
    // `Pressure<Opt>` is NOT a sensor flag: in Krita 5 it is the option's
    // master switch (`isChecked`), already handled by the caller. Treat it as a
    // legacy Pressure *fallback* only when no explicit sensor list exists.
    let mut prefix_sensors: Vec<SensorData> = Vec::new();
    let mut any_non_pressure_flag = false;
    for (prefix, sid) in SENSOR_PREFIXES {
        if *sid == SensorId::Pressure {
            continue;
        }
        if let Some(v) = param(&format!("{prefix}{opt}")) {
            if as_bool(v) {
                let mut sd = SensorData::new(*sid);
                sd.is_active = true;
                prefix_sensors.push(sd);
                any_non_pressure_flag = true;
                any = true;
            }
        }
    }
    let has_explicit_list = !blob_sensors.is_empty() || any_non_pressure_flag;

    // Build the final sensor list. When the preset names an explicit list, it
    // REPLACES `target.sensors` (whose defaults, e.g. Size's seeded Pressure,
    // would otherwise linger). Otherwise keep the existing defaults.
    let mut replaced = false;
    if !blob_sensors.is_empty() {
        let mut list: Vec<SensorData> = Vec::new();
        for sp in &blob_sensors {
            let mut sd = SensorData::new(sp.id);
            sd.is_active = sp.active;
            if let Some(cv) = &sp.curve {
                sd.curve = cv.clone();
            }
            // DrawingAngle extra attrs + Fade/Distance/Time length/isPeriodic
            // (already modelled by the brush-engine `SensorData`).
            sd.angle_offset = sp.angle_offset;
            sd.locked_angle_mode = sp.locked_angle_mode;
            sd.fan_corners = sp.fan_corners;
            sd.fan_corners_step = sp.fan_corners_step;
            if let Some(len) = sp.length {
                sd.length = len;
            }
            sd.is_periodic = sp.is_periodic;
            list.push(sd);
        }
        target.sensors = list;
        replaced = true;
        any = true;
    }
    // Legacy fallback: `Pressure<Opt>=true` only when there is no explicit
    // sensor list at all (no `<Opt>Sensor` blob, no `<Sensor><Opt>` flag).
    if !has_explicit_list {
        if let Some(true) = param(&format!("Pressure{opt}")).map(as_bool) {
            let mut sd = SensorData::new(SensorId::Pressure);
            sd.is_active = true;
            if let Some(existing) = target
                .sensors
                .iter_mut()
                .find(|e| e.id == SensorId::Pressure)
            {
                existing.is_active = true;
            } else {
                target.sensors.push(sd);
            }
            any = true;
        }
    }

    if any_non_pressure_flag {
        if !replaced {
            target.sensors = prefix_sensors;
        } else {
            for sd in prefix_sensors {
                if let Some(existing) = target.sensors.iter_mut().find(|e| e.id == sd.id) {
                    existing.is_active = true;
                } else {
                    target.sensors.push(sd);
                }
            }
        }
        any = true;
    }
    if let Some(u) = use_curve {
        target.use_curve = u;
        any = true;
    }
    if let Some(u) = use_same {
        target.use_same_curve = u;
        any = true;
    }
    if let Some(m) = curve_mode {
        target.curve_mode = CurveMode::from_int(m);
        any = true;
    }
    if let Some(s) = strength {
        target.strength = s;
        any = true;
    }
    if let Some(c) = common_curve {
        if !c.trim().is_empty() {
            target.common_curve = CubicCurve::from_string(c);
            any = true;
        }
    }
    // If no shared curve is set but the option shares one curve and a parsed
    // `…Sensor` carries a real `<curve>`, adopt it as the common curve so the
    // UI (`dynamics_tab`) and the engine (`sensors`) display/apply it.
    // Prefer an ACTIVE sensor's curve; fall back to an inactive one only when
    // NO active sensor has a non-identity curve.
    if common_curve.map(|c| c.trim().is_empty()).unwrap_or(true)
        && target.use_same_curve
        && blob_has_valid
    {
        if let Some(cv) = promoted_curve.and_then(|sp| sp.curve.as_ref()) {
            target.common_curve = cv.clone();
            any = true;
        }
    }

    // `use_same_curve = false` → each curve stays on its own `SensorData`
    // (already set from the blob); nothing to collapse.
    if !target.sensors.is_empty() {
        target.is_checked = true;
    }
    any
}

/// Maps a Krita sensor blob string (an id) to a `SensorId`. Supports the real
/// Krita ids plus legacy aliases and both double and single quotes.
pub(super) fn map_sensor_id(id: &str) -> Option<SensorId> {
    let id = id
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .to_ascii_lowercase();
    match id.as_str() {
        // fuzzy lives in *two* sensors; `sensor_id_from_blob` intentionally
        // resolves the plain "fuzzy" id to FuzzyPerDab (the per-dab random).
        "fuzzy" | "fuzzyperdab" | "fuzzydab" => Some(SensorId::FuzzyPerDab),
        "fuzzystroke" | "fuzzyperstroke" => Some(SensorId::FuzzyPerStroke),
        "ascension" | "tiltdirection" => Some(SensorId::TiltDirection),
        "declination" | "tiltelevation" => Some(SensorId::TiltElevation),
        "tangentialpressure" => Some(SensorId::TangentialPressure),
        "pressurein" => Some(SensorId::PressureIn),
        "drawingangle" => Some(SensorId::DrawingAngle),
        "xtilt" => Some(SensorId::XTilt),
        "ytilt" => Some(SensorId::YTilt),
        "pressure" => Some(SensorId::Pressure),
        "rotation" => Some(SensorId::Rotation),
        "distance" => Some(SensorId::Distance),
        "perspective" => Some(SensorId::Perspective),
        "speed" => Some(SensorId::Speed),
        "fade" => Some(SensorId::Fade),
        "time" => Some(SensorId::Time),
        _ => None,
    }
}

/// The primary `SensorId` named in a `<params id="pressure">…</params>` blob.
/// Kept as a small convenience wrapper over [`sensors_from_blob`] (only the
/// tests use it; the importer calls `sensors_from_blob` directly).
#[cfg(test)]
pub(super) fn sensor_id_from_blob(blob: &str) -> Option<SensorId> {
    sensors_from_blob(blob).into_iter().next().map(|s| s.id)
}

/// Applies a legacy `<Size>`/`<Opacity>`… curve-option element.
pub(super) fn apply_curve_option(node: roxmltree::Node<'_, '_>, opt: &mut CurveOption, id: &str) {
    opt.id = id.to_owned();
    let a = |k: &str| node.attribute(k);
    if let Some(v) = a("isChecked") {
        opt.is_checked = v == "true";
    }
    if let Some(v) = a("useCurve") {
        opt.use_curve = v == "true";
    }
    if let Some(v) = a("curveMode").and_then(|s| s.parse::<i32>().ok()) {
        opt.curve_mode = CurveMode::from_int(v);
    }
    if let Some(c) = a("curve") {
        opt.common_curve = CubicCurve::from_string(c);
    }
    if let Some(v) = a("strength").and_then(|s| s.parse::<f64>().ok()) {
        opt.strength = v;
    }
    for child in node.children().filter(|c| c.is_element()) {
        let tag = child.tag_name().name();
        if let Some(sid) = sensor_from_tag(tag) {
            let mut sd = SensorData::new(sid);
            sd.is_active = child
                .attribute("isActive")
                .map(|v| v == "true")
                .unwrap_or(false);
            if let Some(c) = child.attribute("curve") {
                sd.curve = CubicCurve::from_string(c);
            }
            opt.sensors.push(sd);
        }
    }
}

/// Maps an XML sensor tag (`<Pressure>`, `<DrawingAngle>`…) to a `SensorId`.
pub(super) fn sensor_from_tag(tag: &str) -> Option<SensorId> {
    let t = tag.to_ascii_lowercase();
    Some(match t.as_str() {
        "pressure" => SensorId::Pressure,
        "pressurein" => SensorId::PressureIn,
        "tangentialpressure" => SensorId::TangentialPressure,
        "drawingangle" => SensorId::DrawingAngle,
        "xtilt" => SensorId::XTilt,
        "ytilt" => SensorId::YTilt,
        "tiltdirection" => SensorId::TiltDirection,
        "tiltelevation" => SensorId::TiltElevation,
        "rotation" => SensorId::Rotation,
        "fuzzyperdab" => SensorId::FuzzyPerDab,
        "fuzzyperstroke" => SensorId::FuzzyPerStroke,
        "speed" => SensorId::Speed,
        "fade" => SensorId::Fade,
        "distance" => SensorId::Distance,
        "time" | "duration" => SensorId::Time,
        "perspective" => SensorId::Perspective,
        _ => return None,
    })
}
