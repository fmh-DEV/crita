//! Embedded `<resources>` fallback inside a `.kpp` (`KisPaintOpPreset`
//! `embedded_resources`): when the user imports a standalone `.kpp` without the
//! resource pack installed in the `Catalog`, Krita still stores its brush tip
//! and texture inside the preset XML as base64 CDATA. Decode them lazily only
//! when the external catalog lookup misses.

use std::path::Path;

use crita_brush_engine::{BrushApplication, GrayTile, SampledTip};

use crate::prepared::{prepare_texture_bytes, prepare_tip_bytes, PreparedTexture};
use crate::AssetId;

use super::resolve::base64_decode;

fn strip_ws(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Decodes a resource CDATA payload, tolerating Krita's occasional
/// base64-of-base64 wrapping by validating with `accept` on each attempt.
fn decode_resource<T>(b64: &str, accept: impl Fn(&[u8]) -> Option<T>) -> Option<T> {
    let clean = strip_ws(b64);
    let first = base64_decode(&clean)?;
    if let Some(v) = accept(&first) {
        return Some(v);
    }
    if first
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'+' || *b == b'/' || *b == b'=')
    {
        let inner = base64_decode(std::str::from_utf8(&first).ok()?.trim())?;
        return accept(&inner);
    }
    None
}

fn find_resource<'input>(
    doc: &'input roxmltree::Document<'input>,
    md5_hex: Option<&str>,
    filename: &str,
) -> Option<roxmltree::Node<'input, 'input>> {
    let valid_md5 = md5_hex
        .map(str::trim)
        .filter(|m| m.len() == 32 && m.chars().all(|c| c.is_ascii_hexdigit()));
    let candidates = || {
        doc.descendants().filter(|n| {
            n.tag_name().name() == "resource"
                && n.parent().map(|p| p.tag_name().name()) == Some("resources")
        })
    };
    if let Some(m) = valid_md5 {
        if let Some(node) = candidates().find(|n| {
            n.attribute("md5sum")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case(m))
        }) {
            return Some(node);
        }
    }
    if !filename.is_empty() {
        if let Some(node) = candidates().find(|n| n.attribute("filename") == Some(filename)) {
            return Some(node);
        }
        if let Some(node) = candidates().find(|n| {
            n.attribute("filename")
                .is_some_and(|v| v.eq_ignore_ascii_case(filename))
        }) {
            return Some(node);
        }
    }
    None
}

/// Decodes an embedded brush tip resource into a `SampledTip` for `application`.
pub(super) fn embedded_tip(
    doc: &roxmltree::Document<'_>,
    filename: &str,
    brush_md5: Option<&str>,
    application: BrushApplication,
) -> Option<(SampledTip, String)> {
    let node = find_resource(doc, brush_md5, filename)?;
    let b64 = node.text()?;
    let fname = node.attribute("filename").unwrap_or(filename).to_owned();
    let path = Path::new(&fname);
    decode_resource(b64, |bytes| {
        prepare_tip_bytes(AssetId::from_bytes(bytes), fname.clone(), path, bytes)
            .ok()
            .map(|p| p.to_sampled_tip(application))
    })
    .map(|tip| {
        let label = format!("{fname} (embedded)");
        (tip, label)
    })
}

/// Decodes an embedded texture/pattern resource into its `GrayTile` bitmap.
pub(super) fn embedded_texture(
    doc: &roxmltree::Document<'_>,
    filename: &str,
    md5_hex: Option<&str>,
) -> Option<(GrayTile, String)> {
    let node = find_resource(doc, md5_hex, filename)?;
    let b64 = node.text()?;
    let fname = node.attribute("filename").unwrap_or(filename).to_owned();
    let path = Path::new(&fname);
    decode_resource(b64, |bytes| {
        prepare_texture_bytes(AssetId::from_bytes(bytes), fname.clone(), path, bytes)
            .ok()
            .map(|PreparedTexture { bitmap, .. }| bitmap)
    })
    .map(|bitmap| {
        let label = format!("{fname} (embedded)");
        (bitmap, label)
    })
}
