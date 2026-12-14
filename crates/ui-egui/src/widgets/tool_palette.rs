//! `ToolPalette` (ADR-0026): a frame-responsive bar of tool tiles with `craft`
//! SVG icons that selects on the primary press/contact.
//!
//! - [`layout`] is the pure geometry: from the panel's live `available_size()`
//!   it picks the tile side and how the tiles flow (a vertical column, a
//!   horizontal row or a grid), always within ergonomic pen/touch bounds.
//! - [`ToolPalette::show`] shows one [`ToolTile`] per tool, painted with the
//!   `craft` theme tokens and the `craft` SVG icon catalog (`paint_icon`), with
//!   its own press sensing so the report is press-time (`PressPhase::Down`)
//!   instead of a release-time click. The palette returns the pressed tool; the
//!   caller dispatches `AppCommand::SelectTool` (ADR-0026 rule 3).
//!
//! The tile senses with plain `egui::interact` on purpose: craft's `Component`
//! activation only fires on release, and craft components take no synthetic
//! input in a bare `egui_kittest` harness (no craft runtime). Every craft token
//! and icon still comes from craft, as `EyeToggle` takes its icons from craft.

use craft::behavior::IconId;
use craft::ui::primitives::{paint_icon, IconSpec};
use craft::ui::runtime::env::Env;
use eframe::egui::{self, Rect, Sense, Vec2};

/// Minimum comfortable hit target for a pen or a finger: never a mouse-only
/// sliver, even at the smallest density.
pub(crate) const MIN_TILE: f32 = 32.0;
/// Cap of a tile's side: past it a wider panel wraps into a grid instead of
/// inflating one giant icon.
pub(crate) const MAX_TILE: f32 = 56.0;
/// Gap between tiles (on top of the `craft` spacing tokens).
const GAP: f32 = 4.0;
/// How much of the tile the icon takes: it scales with the tile, never fixed.
const GLYPH_RATIO: f32 = 0.6;

/// How the tiles flow in a panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arrangement {
    /// One column (a narrow, tall rail).
    Column,
    /// One row (a wide and short bar, or a set that fits in one line).
    Row,
    /// A grid of `columns` per row.
    Grid,
}

/// The resolved geometry of a palette in a panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PaletteLayout {
    /// Side of each square tile.
    pub tile: f32,
    /// Tiles per row.
    pub columns: usize,
    /// How the tiles flow.
    pub arrangement: Arrangement,
    /// Total size the palette uses.
    pub size: Vec2,
}

impl PaletteLayout {
    /// Where tile `index` sits, from the palette's top-left `origin`.
    pub fn rect(&self, origin: egui::Pos2, index: usize) -> Rect {
        let columns = self.columns.max(1);
        let step = self.tile + GAP;
        let col = index % columns;
        let row = index / columns;
        Rect::from_min_size(
            origin + Vec2::new(col as f32 * step, row as f32 * step),
            Vec2::splat(self.tile),
        )
    }
}

/// Lays `count` tiles out in a panel of `available`.
///
/// The tile side starts from the panel's narrow axis (a rail's width, a bar's
/// height), clamped to [`MIN_TILE`]..=[`MAX_TILE`], so it is never a
/// mouse-only sliver nor a giant icon; a wide, short panel never grows a tile
/// past its height. A panel that fits one tile across stays a column (or a row
/// when it is wide); a wider one wraps into a grid.
pub(crate) fn layout(available: Vec2, count: usize) -> PaletteLayout {
    let count = count.max(1);
    let available = Vec2::new(available.x.max(0.0), available.y.max(0.0));
    let horizontal = available.x > available.y;
    let narrow = available.x.min(available.y);
    let mut tile = (narrow - GAP).clamp(MIN_TILE, MAX_TILE);
    // A wide, short panel never grows a tile past its height.
    if horizontal && available.y > 0.0 {
        tile = tile.min((available.y - GAP).max(MIN_TILE));
    }
    let step = tile + GAP;
    let wide = available.x.max(MIN_TILE);
    let fit = (((wide + GAP) / step).floor() as usize).max(1);
    // A tall panel stays a single column until it is wider than two tiles; a
    // wide panel takes as many tiles per row as its width holds.
    let columns = if horizontal || wide >= step * 2.0 {
        fit.min(count)
    } else {
        1
    };
    let rows = count.div_ceil(columns);
    let arrangement = if columns == 1 {
        if horizontal {
            Arrangement::Row
        } else {
            Arrangement::Column
        }
    } else if rows == 1 {
        Arrangement::Row
    } else {
        Arrangement::Grid
    };
    let size = Vec2::new(
        columns as f32 * tile + (columns - 1) as f32 * GAP,
        rows as f32 * tile + (rows - 1) as f32 * GAP,
    );
    PaletteLayout {
        tile,
        columns,
        arrangement,
        size,
    }
}

/// Shows one tile at `rect`: paints the craft surface of its state and the
/// craft SVG icon, and reports the primary press on contact.
fn show_tile(
    ui: &mut egui::Ui,
    tile: &ToolTile,
    rect: Rect,
    response: egui::Response,
) -> TileChosen {
    let env = Env::of(ui);
    let tokens = env.tokens.as_ref();
    let colors = &tokens.color;
    let corner =
        egui::CornerRadius::same(tokens.shape.radius.control.round().clamp(0.0, 255.0) as u8);
    // The tile surface: the selected accent, the pressed/hovered state, or the
    // panel resting fill — all from the craft theme tokens.
    let fill = if tile.selected {
        craft_rgba(colors.accent.soft)
    } else if response.is_pointer_button_down_on() {
        craft_rgba(colors.state.pressed)
    } else if response.hovered() {
        craft_rgba(colors.state.hover)
    } else {
        craft_rgba(colors.surface.panel)
    };
    let painter = ui.painter();
    painter.rect_filled(rect, corner, fill);
    if response.has_focus() {
        painter.rect_stroke(
            rect.shrink(1.0),
            corner,
            egui::Stroke::new(tokens.stroke.focus, ui.visuals().selection.stroke.color),
            egui::StrokeKind::Inside,
        );
    }
    // The icon scales proportionally with the tile, drawn from the craft SVG
    // catalog in the panel ink.
    let glyph = Rect::from_center_size(rect.center(), Vec2::splat(rect.width() * GLYPH_RATIO));
    paint_icon(
        painter,
        tokens,
        env.view().direction(),
        glyph,
        &IconSpec::svg(tile.icon.clone()),
    );
    TileChosen {
        // Press-time (ADR-0026 rule 1): the primary contact chooses at once, so
        // a pen tremor of 1-2 px before the lift never cancels it.
        pressed: response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()),
        // Keyboard/AccessKit activation still works (`Response::clicked` covers
        // AccessKit's `Click` action).
        activated: response.clicked(),
    }
}

/// A colour token to egui, unmultiplied.
fn craft_rgba(c: craft::theme::Rgba) -> egui::Color32 {
    let [r, g, b, a] = c.0;
    egui::Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// What a tile reported this pass.
struct TileChosen {
    pressed: bool,
    activated: bool,
}

impl TileChosen {
    fn chosen(&self) -> bool {
        self.pressed || self.activated
    }
}

/// One tool tile's static data.
struct ToolTile {
    icon: IconId,
    label: String,
    selected: bool,
}

/// A frame-responsive palette of tool tiles.
pub(crate) struct ToolPalette<'a> {
    items: &'a [(IconId, crate::app::Tool)],
    current: crate::app::Tool,
    /// The geometry of the last `show` (or the initial estimate).
    layout: PaletteLayout,
}

impl<'a> ToolPalette<'a> {
    /// A palette of `(icon, tool)` `items`, with `current` active.
    pub fn new(items: &'a [(IconId, crate::app::Tool)], current: crate::app::Tool) -> Self {
        ToolPalette {
            items,
            current,
            layout: layout(Vec2::splat(MIN_TILE), items.len()),
        }
    }

    /// Shows the palette; returns the tool chosen this pass, if any.
    pub fn show(&mut self, ui: &mut egui::Ui) -> Option<crate::app::Tool> {
        self.layout = layout(ui.available_size(), self.items.len());
        let (area, _) = ui.allocate_exact_size(self.layout.size, Sense::hover());
        let mut chosen = None;
        for (index, (icon, tool)) in self.items.iter().enumerate() {
            let rect = self.layout.rect(area.min, index);
            let tile = ToolTile {
                icon: icon.clone(),
                label: crate::i18n::t(tool.label()),
                selected: *tool == self.current,
            };
            let response = ui
                .interact(
                    rect,
                    ui.scope_id().with(("crita-tool", tool.name())),
                    Sense::click(),
                )
                .on_hover_text(&tile.label);
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::accesskit::Role::RadioButton,
                    ui.is_enabled(),
                    tile.selected,
                    &tile.label,
                )
            });
            let out = show_tile(ui, &tile, rect, response);
            // Only report a choice that changes the tool: a re-press or a click
            // on the active tile is a no-op for the dispatcher.
            if out.chosen() && !tile.selected && chosen.is_none() {
                chosen = Some(*tool);
            }
        }
        chosen
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: usize = 5;

    #[test]
    fn narrow_rail_is_a_single_column_with_bounded_tiles() {
        let l = layout(Vec2::new(56.0, 900.0), N);
        assert_eq!(l.arrangement, Arrangement::Column);
        assert_eq!(l.columns, 1);
        assert!(l.tile >= MIN_TILE && l.tile <= MAX_TILE, "tile {}", l.tile);
        let last = l.rect(egui::Pos2::ZERO, N - 1);
        assert!(last.max.x <= 56.0 + 0.01, "largura {}", last.max.x);
    }

    #[test]
    fn very_narrow_panel_never_goes_below_the_minimum_target() {
        let l = layout(Vec2::new(24.0, 400.0), N);
        assert!(l.tile >= MIN_TILE, "tile {} < mínimo", l.tile);
    }

    #[test]
    fn wider_panel_wraps_into_a_grid_capped_by_max_tile() {
        let l = layout(Vec2::new(160.0, 600.0), N);
        assert!(l.tile <= MAX_TILE, "tile {} > máximo", l.tile);
        assert!(l.columns >= 2, "grade em 160 px: {} colunas", l.columns);
        assert_eq!(l.arrangement, Arrangement::Grid);
        let last = l.rect(egui::Pos2::ZERO, N - 1);
        assert!(last.max.x <= 160.0 + 0.01, "largura {}", last.max.x);
    }

    #[test]
    fn wide_short_bar_is_a_single_row_inside_its_height() {
        let l = layout(Vec2::new(320.0, 56.0), N);
        assert_eq!(l.arrangement, Arrangement::Row);
        assert_eq!(l.columns, N, "todos na mesma linha");
        assert!(l.tile >= MIN_TILE && l.tile <= MAX_TILE, "tile {}", l.tile);
        let last = l.rect(egui::Pos2::ZERO, N - 1);
        assert!(last.max.x <= 320.0 + 0.01, "largura {}", last.max.x);
        assert!(l.size.y <= 56.0 + 0.01, "altura {}", l.size.y);
    }
}
