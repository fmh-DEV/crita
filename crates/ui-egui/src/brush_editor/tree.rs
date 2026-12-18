//! craft-first tree for the brush-editor parameter list.
//!
//! One `craft::ui::list::List::tree(true)` renders every section (General,
//! Color, Texture, Masked Brush) with two sweepable toggle columns (eye = show
//! in Tool Settings, check = activation) and a fill name column — replacing the
//! old hand-drawn `egui::CollapsingHeader` + `tree_row`/`Painter` code.

use std::borrow::Cow;

use craft::behavior::{
    ColumnKey, ColumnWidth, DisplayOrder, IconId, ItemSource, Selection, SelectionChange,
};
use craft::ui::contract::{
    ActivateOn, Bind, CollectionEvent, ColumnSpec, HoverLead, SelectMode, ShowCollection as _,
    ToggleColumn,
};
use craft::ui::list::{List, ListRow, OpenSet, RowEvent, ToggleCell, ToggleState};
use craft::ui::runtime::env::Label;
use eframe::egui;

use super::{
    option_of, option_of_mut, BrushEditor, ColorItem, MaskedItem, OptionId, ToolSettingId,
};
use crate::i18n::t;

const EYE: ColumnKey = ColumnKey::new("eye");
const CHECK: ColumnKey = ColumnKey::new("check");
const NAME: ColumnKey = ColumnKey::new("name");

/// A selectable node in the brush-editor tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TreeNodeKey {
    General,
    /// The `Blending Mode` selector node (first child of General, Krita's
    /// position below Brush Tip). Select-only, no activation checkbox.
    BlendingMode,
    Option(OptionId),
    Color,
    ColorItem(ColorItem),
    Texture,
    TextureItem(TextureItem),
    Masked,
    MaskedItem(MaskedItem),
}

/// Children of the `Texture` group (Krita: `Pattern` carries the texture
/// enable + sampling options, `Strength` carries Strength % + the Pen Settings
/// curve panel).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextureItem {
    Pattern,
    Strength,
}

impl TextureItem {
    pub const ALL: [TextureItem; 2] = [TextureItem::Pattern, TextureItem::Strength];
    pub fn label(self) -> &'static str {
        match self {
            TextureItem::Pattern => "Pattern",
            TextureItem::Strength => "Strength",
        }
    }
}

impl TreeNodeKey {
    fn depth(self) -> usize {
        match self {
            TreeNodeKey::General
            | TreeNodeKey::Color
            | TreeNodeKey::Texture
            | TreeNodeKey::Masked => 0,
            TreeNodeKey::BlendingMode => 1,
            TreeNodeKey::TextureItem(_) => 1,
            _ => 1,
        }
    }

    fn is_group(self) -> bool {
        matches!(
            self,
            TreeNodeKey::General | TreeNodeKey::Color | TreeNodeKey::Texture | TreeNodeKey::Masked
        )
    }

    fn parent(self) -> Option<TreeNodeKey> {
        match self {
            TreeNodeKey::BlendingMode | TreeNodeKey::Option(_) => Some(TreeNodeKey::General),
            TreeNodeKey::ColorItem(_) => Some(TreeNodeKey::Color),
            TreeNodeKey::TextureItem(_) => Some(TreeNodeKey::Texture),
            TreeNodeKey::MaskedItem(_) => Some(TreeNodeKey::Masked),
            _ => None,
        }
    }

    fn label(self) -> String {
        match self {
            TreeNodeKey::General => t("General"),
            TreeNodeKey::BlendingMode => t("Blending Mode"),
            TreeNodeKey::Color => t("Color"),
            TreeNodeKey::Texture => t("Texture"),
            TreeNodeKey::TextureItem(item) => t(item.label()),
            TreeNodeKey::Masked => t("Masked Brush"),
            TreeNodeKey::Option(id) => t(id.label()),
            TreeNodeKey::ColorItem(item) => t(item.label()),
            TreeNodeKey::MaskedItem(item) => t(item.label()),
        }
    }
}

/// The flat, in-order node list (groups + children) — every node; visibility of
/// children is computed from the `OpenSet` at render time.
fn all_nodes() -> Vec<TreeNodeKey> {
    let mut nodes = Vec::new();
    nodes.push(TreeNodeKey::General);
    nodes.push(TreeNodeKey::BlendingMode);
    for id in OptionId::ALL {
        nodes.push(TreeNodeKey::Option(id));
    }
    nodes.push(TreeNodeKey::Color);
    for item in ColorItem::ALL {
        nodes.push(TreeNodeKey::ColorItem(item));
    }
    nodes.push(TreeNodeKey::Texture);
    for item in TextureItem::ALL {
        nodes.push(TreeNodeKey::TextureItem(item));
    }
    nodes.push(TreeNodeKey::Masked);
    for item in MaskedItem::ALL {
        nodes.push(TreeNodeKey::MaskedItem(item));
    }
    nodes
}

/// The visible slice of `nodes` given `open` (a group's children hide when the
/// group is closed).
fn shown(open: &OpenSet<TreeNodeKey>) -> Vec<TreeNodeKey> {
    let mut out = Vec::new();
    for k in all_nodes() {
        let visible = match k.parent() {
            Some(p) => open.is_open(&p),
            None => true,
        };
        if visible {
            out.push(k);
        }
    }
    out
}

/// ToolSettingId for a node, if it can be exposed in Tool Settings.
fn tool_setting(k: TreeNodeKey) -> Option<ToolSettingId> {
    match k {
        TreeNodeKey::Option(id) => Some(ToolSettingId::General(id)),
        TreeNodeKey::ColorItem(item) => Some(ToolSettingId::Color(item)),
        TreeNodeKey::Texture => Some(ToolSettingId::Texture),
        TreeNodeKey::TextureItem(TextureItem::Pattern) => Some(ToolSettingId::Texture),
        TreeNodeKey::TextureItem(TextureItem::Strength) => None,
        TreeNodeKey::Masked => Some(ToolSettingId::MaskedEnabled),
        TreeNodeKey::MaskedItem(item) => Some(ToolSettingId::Masked(item)),
        _ => None,
    }
}

/// The ItemSource view over the shown nodes.
struct TreeRows<'a> {
    shown: &'a [TreeNodeKey],
    open: &'a OpenSet<TreeNodeKey>,
    exposed: &'a super::ExposedSettings,
    editor: &'a BrushEditor,
}

impl DisplayOrder<TreeNodeKey> for TreeRows<'_> {
    fn len(&self) -> usize {
        self.shown.len()
    }
    fn key(&self, at: usize) -> TreeNodeKey {
        self.shown[at]
    }
    fn index_of(&self, key: &TreeNodeKey) -> Option<usize> {
        self.shown.iter().position(|n| n == key)
    }
    fn depth(&self, at: usize) -> usize {
        self.shown[at].depth()
    }
    fn has_children(&self, at: usize) -> bool {
        self.shown[at].is_group()
    }
    fn open(&self, at: usize) -> bool {
        self.open.is_open(&self.shown[at])
    }
    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        Some(Cow::Owned(self.shown[at].label()))
    }
}

impl ItemSource<TreeNodeKey> for TreeRows<'_> {
    fn toggled(&self, at: usize, column: &ColumnKey) -> bool {
        let k = self.shown[at];
        match () {
            _ if column == &EYE => tool_setting(k)
                .map(|id| self.exposed.is_exposed(id))
                .unwrap_or(false),
            _ if column == &CHECK => node_checked(self.editor, k).unwrap_or(false),
            _ => false,
        }
    }
}

/// The activation state for a node (None = the node has no checkbox).
fn node_checked(editor: &BrushEditor, k: TreeNodeKey) -> Option<bool> {
    match k {
        TreeNodeKey::Option(id) => {
            if id.is_checkable() {
                Some(option_of(&editor.opts, id).is_checked)
            } else {
                None
            }
        }
        TreeNodeKey::ColorItem(item) if item.is_checkable() => Some(item.is_enabled(&editor.opts)),
        TreeNodeKey::Texture => Some(editor.opts.texture.enabled),
        TreeNodeKey::TextureItem(TextureItem::Pattern) => Some(editor.opts.texture.enabled),
        TreeNodeKey::TextureItem(TextureItem::Strength) => {
            Some(editor.opts.texture_option.is_checked)
        }
        TreeNodeKey::Masked => Some(editor.opts.masked_brush.enabled),
        TreeNodeKey::MaskedItem(item) => {
            if super::tabs::masked_item_checkable(item) {
                Some(super::tabs::masked_item_checked(
                    &editor.opts.masked_brush,
                    item,
                ))
            } else {
                None // BrushTip: no checkbox
            }
        }
        _ => None,
    }
}

/// Renders the tree and applies its events to the editor state. Returns the node
/// the user activated (clicked), so the caller routes the right panel.
pub fn show(editor: &mut BrushEditor, ui: &mut egui::Ui) -> Option<TreeNodeKey> {
    let shown = shown(&editor.tree_open);
    let columns = vec![
        ColumnSpec::toggle(EYE, Label::Empty, ToggleColumn::sweepable()).icon(IconId::new("eye")),
        ColumnSpec::toggle(CHECK, Label::Empty, ToggleColumn::sweepable()),
        ColumnSpec::new(NAME, Label::Empty, ColumnWidth::fill(1.0)),
    ];
    // The selection mirrors the current right-panel target.
    let current = editor.selected_node();
    let mut selection = Selection::single(current);
    let out = List::<TreeNodeKey>::new("Brush")
        .header(false)
        .tree(true)
        .natural_height(true)
        .select(SelectMode::Single)
        .allow_empty(false)
        .activate(ActivateOn::Click)
        .hover_lead(HoverLead::Off)
        .columns(columns)
        .selection(Bind::bound(&mut selection))
        .show_items(
            ui,
            &TreeRows {
                shown: &shown,
                open: &editor.tree_open,
                exposed: &editor.exposed,
                editor,
            },
            &mut |key, icx| {
                let k = *key;
                let exp = tool_setting(k);
                let checked = node_checked(editor, k);
                let mut row = ListRow::new(k.label())
                    .depth(k.depth())
                    .cells(icx.cells())
                    .state(icx.row.clone());
                if k.is_group() {
                    row = row.group(editor.tree_open.is_open(&k));
                }
                if let Some(id) = exp {
                    let on = editor.exposed.is_exposed(id);
                    row = row.toggle(
                        ToggleCell::eye(EYE, on)
                            .always_visible()
                            .name(format!("Show {} in Tool Settings", k.label())),
                    );
                }
                if let Some(c) = checked {
                    row = row.toggle(ToggleCell::check(CHECK, ToggleState::of(c), k.label()));
                    if !c {
                        row = row.ink(craft::ui::list::RowInk::Dimmed);
                    }
                } else {
                    row = row.in_label_column();
                }
                row
            },
        );
    apply_events(editor, &out.events)
}

/// Applies the collection's events to the editor state. Returns the node whose
/// press selected an editable right-panel target this pass (so the caller can
/// route the panel), if any.
///
/// Press handling is deliberately press-time, not click-time: a pen's
/// `PressPhase::Down` fires `LeadMoved` on contact (before any micro-drag), and
/// `HoverLead::Off` guarantees hover never moves the lead. Reacting to
/// `LeadMoved`/`Selection`/`Activate` selects immediately on the first
/// press/contact — never the double click `ActivateOn::Click` alone might
/// suggest.
pub(super) fn apply_events(
    editor: &mut BrushEditor,
    events: &[CollectionEvent<TreeNodeKey, RowEvent>],
) -> Option<TreeNodeKey> {
    let mut activated: Option<TreeNodeKey> = None;
    for event in events {
        match event {
            CollectionEvent::Toggle(edit) => {
                if let Some(cell) = edit.landed() {
                    let k = cell.key;
                    if cell.column == EYE {
                        if let Some(id) = tool_setting(k) {
                            editor.exposed.set_exposed(id, cell.on);
                        }
                    } else if cell.column == CHECK {
                        apply_check(editor, k, cell.on);
                    }
                }
            }
            CollectionEvent::Open(change) => {
                editor.tree_open.set(&change.key, change.open);
            }
            CollectionEvent::LeadMoved { key, by } => {
                // A single left click or pen contact (PressPhase::Down) moves the
                // lead: select immediately if it is an editable node. Hover never
                // moves the lead (HoverLead::Off), so this is press-only.
                let _ = by;
                select_editable(editor, key, &mut activated);
            }
            CollectionEvent::Selection {
                change: SelectionChange::Set(keys),
                ..
            } => {
                if let Some(key) = keys.first() {
                    select_editable(editor, key, &mut activated);
                }
            }
            CollectionEvent::Activate(key) => {
                select_editable(editor, key, &mut activated);
            }
            _ => {}
        }
    }
    activated
}

/// Marks `key` as the active right-panel node when it has a panel of its own
/// (not a pure group header). Applies immediately (press-driven).
fn select_editable(
    editor: &mut BrushEditor,
    key: &TreeNodeKey,
    activated: &mut Option<TreeNodeKey>,
) {
    if key.is_group() {
        // Pure group headers (General, Color, Masked) have no right panel of
        // their own: opening/closing is handled by Open, and a press on the
        // header must not route the right panel.
        return;
    }
    editor.select_node(*key);
    *activated = Some(*key);
}

pub(super) fn apply_check(editor: &mut BrushEditor, k: TreeNodeKey, on: bool) {
    match k {
        TreeNodeKey::Option(id) => option_of_mut(&mut editor.opts, id).is_checked = on,
        TreeNodeKey::ColorItem(item) => item.set_enabled(&mut editor.opts, on),
        TreeNodeKey::Texture => editor.opts.texture.enabled = on,
        TreeNodeKey::TextureItem(TextureItem::Pattern) => editor.opts.texture.enabled = on,
        TreeNodeKey::TextureItem(TextureItem::Strength) => {
            editor.opts.texture_option.is_checked = on
        }
        TreeNodeKey::Masked => editor.opts.masked_brush.enabled = on,
        TreeNodeKey::MaskedItem(_) => {
            super::masked_set_checked(&mut editor.opts.masked_brush, k, on)
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush_editor::{BrushEditor, MaskedItem, OptionId};

    #[test]
    fn single_press_selects_editable_and_ignores_group_headers() {
        let mut ed = BrushEditor::default();
        let mut activated = None;
        // A press on an editable option selects it immediately.
        select_editable(
            &mut ed,
            &TreeNodeKey::Option(OptionId::Flow),
            &mut activated,
        );
        assert_eq!(ed.selected, OptionId::Flow);
        assert_eq!(activated, Some(TreeNodeKey::Option(OptionId::Flow)));
        // A press on a pure group header (General) does NOT change the panel.
        let mut act2 = None;
        select_editable(&mut ed, &TreeNodeKey::General, &mut act2);
        assert_eq!(ed.selected, OptionId::Flow, "cabeçalho não muda o painel");
        assert!(act2.is_none());
        // Texture is now a group header: a press does NOT change the panel.
        let mut act_t = None;
        select_editable(&mut ed, &TreeNodeKey::Texture, &mut act_t);
        assert!(act_t.is_none(), "Texture é cabeçalho de grupo");
        // Its Pattern child selects and routes the texture panel.
        select_editable(
            &mut ed,
            &TreeNodeKey::TextureItem(TextureItem::Pattern),
            &mut activated,
        );
        assert_eq!(
            ed.selected_node(),
            TreeNodeKey::TextureItem(TextureItem::Pattern)
        );
        // Masked sub-item selects.
        let mut act3 = None;
        select_editable(
            &mut ed,
            &TreeNodeKey::MaskedItem(MaskedItem::Opacity),
            &mut act3,
        );
        assert_eq!(ed.selected_masked, Some(MaskedItem::Opacity));
    }
}
