//! Key-audit helpers: thread-local consumption tracking for `.kpp` params and
//! the unsupported/unmapped field classification. Extracted from `mod.rs`.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashSet};

use super::KppImportReport;

thread_local! {

    /// Keys of the `<param>`s consumed during the CURRENT `map_preset_xml` call.
    /// A thread-local (not a parameter) because the nested curve-option/blob
    /// helpers take `&[(String, String)]`; the audit must see what THEY read too.
    static CONSUMED_KEYS: RefCell<Option<HashSet<String>>> = const { RefCell::new(None) };
}

/// Marks `key` as consumed by the current import (no-op outside an import).
pub(super) fn mark_consumed(key: &str) {
    CONSUMED_KEYS.with(|c| {
        if let Some(set) = c.borrow_mut().as_mut() {
            set.insert(key.to_owned());
        }
    });
}

/// Marks `key` consumed only when it exists in `params` (so a defaulted or
/// legacy-absent key is not "claimed").
pub(super) fn mark_consumed_if_present(params: &[(String, String)], key: &str) {
    if params.iter().any(|(k, _)| k == key) {
        mark_consumed(key);
    }
}

/// Collects the current thread-local consumed keys into `report.unmapped_keys`
/// (vs. `report.recognized_keys`) and clears the tracker. Always runs, even if
/// the caller returns early.
pub(super) fn finish_key_audit(
    params: &[(String, String)],
    report: &mut KppImportReport,
    consumed: HashSet<String>,
) {
    let present: BTreeSet<&str> = params.iter().map(|(k, _)| k.as_str()).collect();
    let recognized: BTreeSet<&str> = report.recognized_keys.iter().map(String::as_str).collect();
    let mut unmapped: BTreeSet<String> = BTreeSet::new();
    for key in present {
        if !consumed.contains(key) && !recognized.contains(key) {
            unmapped.insert(key.to_owned());
        }
    }
    report.unmapped_keys = unmapped.into_iter().collect();
}

/// Parses a Krita sensor blob into `(SensorId, curve?, is_active)` entries.
///
/// Reads an XML attribute value (`name="…"` or `name='…'`) from a raw element
/// slice. Used by the textual fallback to recover `is_active` without a parser.
pub(super) fn push_unique(v: &mut Vec<String>, name: &str) {
    if !v.iter().any(|f| f == name) {
        v.push(name.to_owned());
    }
}

/// Collects preset fields that exist but have no pixel-engine equivalent, and
/// classifies every other present key as intentionally recognized so the
/// unmapped-key audit reports only genuine surprises.
pub(super) fn report_unsupported(
    params: &[(String, String)],
    doc: &roxmltree::Document<'_>,
    report: &mut KppImportReport,
    consumed: &HashSet<String>,
    is_pixel: bool,
) {
    // Prefix groups: real `.kpp` families that are intentionally NOT mapped here
    // (owned by another paint op, unported, or purely informational). A `None`
    // label = recognized and silent; `Some` = reported in `unsupported_fields`.
    // Keys that match NONE of these AND were not consumed end up in
    // `unmapped_keys`.
    //
    // NOTE: no single-letter prefixes here — `starts_with("h")` would swallow
    // any key/typo beginning with `h` (`version`/`scatter`/`hardness` typos must
    // still surface). The abbreviated fade flags (`h`/`s`/`v`) are matched
    // EXACTLY below instead.
    const KNOWN_GROUPS: &[(&str, Option<&str>)] = &[
        // ---- unported features (reported) ----
        ("ColorSource", Some("ColorSource")),
        ("SmudgeRadius", Some("SmudgeRadius")),
        ("SmudgeLength", Some("SmudgeLength")),
        ("Texture/Pattern/Mode", Some("Texture mode")),
        // NOTE: `Rate*`/`PressureRate` (Krita KisRateOption — airbrush/timing) and
        // `LightnessStrength*`/`PressureLightnessStrength` (LightnessMap option)
        // are NOT Color dynamics and are gated at runtime below: reported only
        // when their Pressure<Opt> switch is true, otherwise silently recognized.
        // ---- recognized / informational (silent) ----
        ("PaintOpSettings/", None), // airbrush: also mapped in the airbrush block
        ("AirbrushOption/", None),  // airbrush: mapped in the airbrush block
        // `Scattering/Amount` is an internal Krita property (0.51/1/4.9): it is
        // NOT the effective amount — `ScatterValue` (0..5) drives the engine and
        // the two differ independently in real presets (e.g. ScatterValue=5 &
        // Amount=1). Recognized so it is not flagged as unmapped.
        ("Scattering/Amount", None),
        // Asset resolution keys (which brush tips/textures the preset needs);
        // the importer resolves by name from the catalog, not from these.
        ("requiredBrushFile", None),
        ("requiredBrushFilesList", None),
        ("MaskingBrush/Preset/requiredBrushFile", None),
        ("MaskingBrush/Preset/requiredBrushFilesList", None),
        ("Texture/Strength/StrengthVersion", None),
        // Precision option sub-keys not used by the engine's placement model.
        ("KisPrecisionOption/DeltaValue", None),
        ("KisPrecisionOption/SizeToStartFrom", None),
        ("KisPresisionOption/DeltaValue", None),
        ("KisPresisionOption/SizeToStartFrom", None),
        // Runtime-only / informational state written by Krita.
        ("runtimeCanvasRotation", None),
        ("runtimeCanvasMirroredX", None),
        ("runtimeCanvasMirroredY", None),
        ("lodSizeThreshold", None),
        ("OpacityVersion", None),
        ("Krita/", None), // Krita/compositeop|erase|mirror*|opacity — runtime dupes
        // Sharpness sub-keys beyond the modeled threshold/softness.
        ("Sharpness/threshold", None),
        ("Sharpness/factor", None),
        ("Sharpness/alignoutline", None),
        ("Texture/Pattern/Name", None), // display name (PatternFileName used)
        ("Texture/Pattern/Pattern", None),
    ];
    // Exact-key recognized keys (safe: no prefix swallowing). The `h`/`s`/`v`
    // families (Hue/Saturation/Value of `KisHSVOption`) are mapped in the
    // color-dynamics block, not here. `PressureTexture/Strength/` is the Texture
    // Strength master switch, mapped in the texture block. No 1-letter prefixes,
    // so a `hardness_typo`/`scatter_typo`/`version_typo` still surfaces.
    const EXACT_RECOGNIZED: &[&str] = &[
        "ColorSource/Type",
        "paintop",
        "lodUserAllowed",
        "PressureTexture/Strength/",
    ];

    // Classify every present key. Already-consumed keys are ALWAYS recognized
    // (skip from unsupported), so a mapped key that shares a prefix with a
    // KNOWN_GROUP (e.g. `ColorSource/Type` vs `ColorSource`) never becomes a
    // false positive.
    // Krita `KisRateOption` (airbrush/timing) and `LightnessStrength` (LightnessMap)
    // are distinct options, NOT Color dynamics. Report them only when their
    // `Pressure<Opt>` switch is actually on; otherwise the presence of the keys is
    // just the (always-written) curve/sensor bundle and must be silent.
    let as_bool = |v: &str| v == "1" || v.eq_ignore_ascii_case("true");
    let switch_on = |name: &str| params.iter().any(|(k, v)| k == name && as_bool(v));
    let rate_on = switch_on("PressureRate");

    for (k, _) in params {
        if consumed.contains(k) {
            continue;
        }
        if EXACT_RECOGNIZED.contains(&k.as_str()) {
            if !report.recognized_keys.iter().any(|r| r == k) {
                report.recognized_keys.push(k.clone());
            }
            continue;
        }
        // ColorRate is exclusive to Color Smudge; the 30 paintbrush presets carry
        // it as inert leftovers. For the Pixel Engine silence it; keep it
        // reported for other (non-pixel) engines.
        if k.starts_with("ColorRate") {
            if !is_pixel {
                push_unique(&mut report.unsupported_fields, "ColorRate");
            }
            if !report.recognized_keys.iter().any(|r| r == k) {
                report.recognized_keys.push(k.clone());
            }
            continue;
        }
        // Gated families: Rate (airbrush) + LightnessStrength (LightnessMap).
        // On → reported with the CORRECT label; Off → silently recognized.
        let is_rate = k.starts_with("Rate") || k == "PressureRate";
        let gated_label: Option<&'static str> = if is_rate {
            Some(if rate_on { "Airbrush: Rate" } else { "" })
        } else {
            None
        };
        if let Some(label) = gated_label {
            if !label.is_empty() {
                push_unique(&mut report.unsupported_fields, label);
            }
            if !report.recognized_keys.iter().any(|r| r == k) {
                report.recognized_keys.push(k.clone());
            }
            continue;
        }

        let mut best: Option<(usize, Option<&'static str>)> = None;
        for (prefix, label) in KNOWN_GROUPS {
            if k.starts_with(prefix) {
                let len = prefix.len();
                if best.map(|(bl, _)| len > bl).unwrap_or(true) {
                    best = Some((len, *label));
                }
            }
        }
        if let Some((_, label)) = best {
            if let Some(label) = label {
                push_unique(&mut report.unsupported_fields, label);
            }
            if !report.recognized_keys.iter().any(|r| r == k) {
                report.recognized_keys.push(k.clone());
            }
        }
    }
    // Legacy element tags. `MaskedBrush` is mapped now (`MaskingBrush/*`), so a
    // bare legacy `<MaskedBrush/>` stub with no data under `MaskingBrush/` is
    // the only case worth flagging.
    if !params.iter().any(|(k, _)| k.starts_with("MaskingBrush/"))
        && doc
            .descendants()
            .any(|n| n.tag_name().name() == "MaskedBrush")
    {
        push_unique(&mut report.unsupported_fields, "MaskedBrush");
    }
    // `Mirror` and `Sharpness` are mapped now (curve-option loop + the Mirror
    // block), so only genuinely-unsupported legacy tags are flagged.
    for name in ["ColorSource", "Smudge"] {
        if doc.descendants().any(|n| n.tag_name().name() == name) {
            push_unique(&mut report.unsupported_fields, name);
        }
    }
}

/// Starts a fresh consumption tracker for the current import.
pub(super) fn reset_consumed_keys() {
    CONSUMED_KEYS.with(|c| *c.borrow_mut() = Some(HashSet::new()));
}

/// Takes (and clears) the keys consumed by the current import.
pub(super) fn take_consumed_keys() -> HashSet<String> {
    CONSUMED_KEYS
        .with(|c| c.borrow_mut().take())
        .unwrap_or_default()
}
