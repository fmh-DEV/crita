use super::*;

pub(super) fn find_attr_value<'a>(slice: &'a str, name: &str) -> Option<&'a str> {
    let mut idx = 0;
    while let Some(pos) = slice[idx..].find(name) {
        let abs = idx + pos;
        idx = abs + name.len();
        // Must be preceded by whitespace/`<` and followed by optional spaces + `=`
        // so `is_active` does not match e.g. `not_is_active`.
        let before_ok = abs == 0
            || slice[..abs]
                .chars()
                .last()
                .map(|c| c.is_whitespace() || c == '<')
                .unwrap_or(true);
        let after = slice[idx..].trim_start();
        if before_ok {
            if let Some(rest) = after.strip_prefix('=') {
                let rest = rest.trim_start();
                if let Some(b) = rest.strip_prefix('"') {
                    if let Some(end) = b.find('"') {
                        return Some(&b[..end]);
                    }
                } else if let Some(b) = rest.strip_prefix('\'') {
                    if let Some(end) = b.find('\'') {
                        return Some(&b[..end]);
                    }
                }
            }
        }
    }
    None
}

/// One parsed sensor entry from a Krita sensor blob: the id, its own curve, the
/// `is_active` flag, and the extra attributes the brush-engine `SensorData`
/// already models (DrawingAngle angleOffset/lockedAngleMode/fanCorners*, and
/// Fade/Distance/Time length/isPeriodic).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct SensorSpec {
    pub id: SensorId,
    pub curve: Option<CubicCurve>,
    pub active: bool,
    pub angle_offset: f64,
    pub locked_angle_mode: bool,
    pub fan_corners: bool,
    pub fan_corners_step: i32,
    pub length: Option<i32>,
    pub is_periodic: bool,
}

/// Parses the shared attributes (both <params>/<ChildSensor> and the textual
/// fallback operate on the same names). `get` returns an attribute value.
fn parse_extra<'a>(
    mut get: impl FnMut(&str) -> Option<&'a str>,
) -> (f64, bool, bool, i32, Option<i32>, bool) {
    let angle_offset = get("angleOffset")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .unwrap_or(0.0);
    let locked_angle_mode = get("lockedAngleMode")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let fan_corners = get("fanCornersEnabled")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let fan_corners_step = get("fanCornersStep")
        .and_then(|v| v.trim().parse::<i32>().ok())
        .unwrap_or(30);
    let length = get("length")
        .or_else(|| get("duration"))
        .and_then(|v| v.trim().parse::<i32>().ok());
    let is_periodic = get("is_periodic")
        .or_else(|| get("isPeriodic"))
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    (
        angle_offset,
        locked_angle_mode,
        fan_corners,
        fan_corners_step,
        length,
        is_periodic,
    )
}

/// Handles:
/// - `<params id="sensorslist">` with nested `<params id="…">` children (each
///   may carry `is_active` and a `<curve>`);
/// - a single `<params id="…">` with its `<curve>`;
/// - single/double quotes and whitespace inside the curves.
///
/// A textual fallback (regex-free scan for `id="…"`) is used only when the XML
/// fails to parse.
pub(super) fn sensors_from_blob(blob: &str) -> Vec<SensorSpec> {
    let mut out: Vec<SensorSpec> = Vec::new();
    let cleaned = strip_doctype(blob);
    if let Ok(doc) = roxmltree::Document::parse(cleaned.trim()) {
        // Real Krita 5 `sensorslist` blobs use `<ChildSensor id="…">` children;
        // single-sensor blobs use `<params id="…">`. Accept both tag names so
        // the tree path handles `SK2-06`-style presets (instead of always
        // falling into the textual fallback).
        let is_params =
            |n: &roxmltree::Node<'_, '_>| matches!(n.tag_name().name(), "params" | "ChildSensor");
        // A `<params>`/`<ChildSensor>` whose id is a real sensor.
        let mut collect = |n: roxmltree::Node<'_, '_>| {
            let Some(id_attr) = n.attribute("id") else {
                return;
            };
            let Some(sid) = map_sensor_id(id_attr) else {
                return;
            };
            let active = n
                .attribute("is_active")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(true);
            let curve = n
                .children()
                .find(|c| c.tag_name().name() == "curve")
                .and_then(|c| c.text())
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(CubicCurve::from_string);
            let (
                angle_offset,
                locked_angle_mode,
                fan_corners,
                fan_corners_step,
                length,
                is_periodic,
            ) = parse_extra(|k| n.attribute(k));
            out.push(SensorSpec {
                id: sid,
                curve,
                active,
                angle_offset,
                locked_angle_mode,
                fan_corners,
                fan_corners_step,
                length,
                is_periodic,
            });
        };
        // Any `<params>` node carrying a sensor id (covers both the single-blob
        // and the sensorslist-with-children shapes; the outer `sensorslist`
        // itself does not map to an id, so it is skipped).
        for n in doc.descendants().filter(is_params) {
            collect(n);
        }
        if !out.is_empty() {
            return out;
        }
    }
    // Textual fallback: scan every `id="…"` / `id='…'` and pair it with the
    // nearest following `<curve>…</curve>`.
    let mut rest = blob;
    while let Some(pos) = rest.find("id=") {
        let after = &rest[pos + 3..];
        let after = after.trim_start();
        let (quote, body) = if let Some(b) = after.strip_prefix('"') {
            ('"', b)
        } else if let Some(b) = after.strip_prefix('\'') {
            ('\'', b)
        } else {
            rest = &after[after.len().min(1)..];
            continue;
        };
        let Some(endq) = body.find(quote) else {
            break;
        };
        let id = &body[..endq];
        let consumed = &body[endq + 1..];
        // Restrict the `<curve>`/`is_active` search to THIS element: stop at the
        // first closing tag / self-closing `/>` / the next opening tag of either
        // shape (`<params>` or `<ChildSensor>`). Otherwise a sensor with no
        // `<curve>` (e.g. `<ChildSensor id="fuzzy"></ChildSensor>`) would steal
        // the curve of the following sibling.
        let scope = {
            let mut end = consumed.len();
            for delim in [
                "</params>",
                "</ChildSensor>",
                "/>",
                "<params",
                "<ChildSensor",
            ] {
                if let Some(p) = consumed.find(delim) {
                    end = end.min(p);
                }
            }
            &consumed[..end]
        };
        if let Some(sid) = map_sensor_id(id) {
            let curve = scope
                .find("<curve>")
                .and_then(|cs| {
                    let after_c = &scope[cs + 7..];
                    after_c.find("</curve>").map(|ce| after_c[..ce].trim())
                })
                .filter(|t| !t.is_empty())
                .map(CubicCurve::from_string);
            // Preserve `is_active` (the textual fallback used to always say
            // `true`, losing an inactive sibling's flag).
            let active = match find_attr_value(scope, "is_active") {
                Some(v) => !(v == "0" || v.eq_ignore_ascii_case("false")),
                None => true,
            };
            let (
                angle_offset,
                locked_angle_mode,
                fan_corners,
                fan_corners_step,
                length,
                is_periodic,
            ) = parse_extra(|k| find_attr_value(scope, k));
            out.push(SensorSpec {
                id: sid,
                curve,
                active,
                angle_offset,
                locked_angle_mode,
                fan_corners,
                fan_corners_step,
                length,
                is_periodic,
            });
        }
        rest = consumed;
    }
    out
}
