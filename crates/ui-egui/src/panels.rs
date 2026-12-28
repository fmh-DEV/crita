//! Panel registry and the default dock layout (ADR-0007).
//!
//! Layout mechanics (tree, gestures, floating, persistence) belong to
//! craft's dock. This module only names Crita's panels, builds the CSP
//! Studio Mode starting arrangement and applies actions — the single
//! mutation path for the workspace (PhotoCraft's pattern).

use std::sync::Arc;

use craft::behavior::dock::{
    Action, Column, DockEdge, Group, Layout, Node, Permissions, SplitSize, Workspace,
};
use craft::behavior::Axis;
use craft::ui::contract::PlainData;
use craft::ui::docking::{PanelSpec, PanelSpecs};

/// Stable panel ids: dock keys and (later) saved layouts' names.
pub const TOOLS: &str = "tools";
pub const TOOL_GROUP: &str = "tool-group";
pub const TOOL_SETTINGS: &str = "tool-settings";
pub const BRUSH_EDITOR: &str = "advanced-tool-settings";
pub const COLOR: &str = "color";
pub const LAYERS: &str = "layers";
pub const ASSET_MANAGER: &str = "asset-manager";
pub const CANVAS: &str = "canvas";

/// Every panel the dock may hold, with its menu label.
pub const ALL: [(&str, &str); 8] = [
    (TOOLS, "tools"),
    (TOOL_GROUP, "tool group"),
    (TOOL_SETTINGS, "tool settings"),
    (BRUSH_EDITOR, "advanced tool settings"),
    (COLOR, "color"),
    (LAYERS, "layers"),
    (ASSET_MANAGER, "asset manager"),
    (CANVAS, "canvas"),
];

/// Panel specs for the dock: labels and permissions. The canvas is
/// protected — it can't be closed or moved out of the centre.
#[derive(Clone, Debug, Default, PartialEq, PlainData)]
pub struct Specs;

impl PanelSpecs<String> for Specs {
    fn spec(&self, panel: &String) -> PanelSpec {
        let label = ALL
            .iter()
            .find(|(id, _)| id == panel)
            .map(|(_, l)| l.to_string())
            .unwrap_or_else(|| panel.clone());
        let spec = PanelSpec::new(label);
        if panel == CANVAS {
            spec.canvas()
        } else {
            spec
        }
    }

    fn permissions(&self, panel: &String) -> Permissions {
        if panel == CANVAS {
            Permissions::PROTECTED
        } else {
            Permissions::ALL
        }
    }
}

/// CSP Studio Mode starting layout: tools + tool group on the left, tool
/// settings on the right, canvas in the centre.
pub fn csp_default() -> Arc<Workspace<String>> {
    // CSP-like: tools | brushes + tool settings | canvas | advanced + color.
    // Tool settings sits under the brush group (as the reference layout) and
    // is wide enough for its sliders; advanced tool settings keeps its tab on
    // the right, beside the color panel.
    let tools = Column::new(vec![Group::new(vec![TOOLS.to_string()], 0)]).with_width(56.0);
    let left = Column::new(vec![
        Group::new(vec![TOOL_GROUP.to_string()], 0),
        Group::new(vec![TOOL_SETTINGS.to_string()], 0),
    ])
    .with_width(340.0);
    let color = Column::new(vec![Group::new(vec![COLOR.to_string()], 0)]).with_width(280.0);
    let advanced = Column::new(vec![
        Group::new(vec![BRUSH_EDITOR.to_string(), LAYERS.to_string()], 0),
        Group::new(vec![ASSET_MANAGER.to_string()], 0),
    ])
    .with_width(400.0);
    let centre = Node::split(
        Axis::X,
        SplitSize::Ratio(0.78),
        Node::tabs(vec![CANVAS.to_string()], 0),
        Node::dock(DockEdge::End, vec![color, advanced]),
    );
    let root = Node::split(
        Axis::X,
        SplitSize::FixedFirst(396.0),
        Node::dock(DockEdge::Start, vec![tools, left]),
        centre,
    );
    Arc::new(Workspace::new(Layout::new(Some(root), vec![])))
}

/// Applies `actions` to `dock`, all or none — the one path every workspace
/// change takes (menu rows, dock gestures). Refusals come back as text.
pub fn apply(
    dock: &mut Arc<Workspace<String>>,
    actions: Vec<Action<String>>,
) -> Result<(), String> {
    if actions.is_empty() {
        return Ok(());
    }
    let mut next = Workspace::clone(dock);
    next.apply_all(actions, false, |p: &String| Specs.permissions(p))
        .map_err(|e| e.to_string())?;
    *dock = Arc::new(next);
    Ok(())
}
