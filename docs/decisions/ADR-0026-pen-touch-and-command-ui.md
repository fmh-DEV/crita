# ADR-0026: Pen/Touch-first & command-driven UI
- Date: 2026-12-14 | Status: Accepted (mandatory UI rules for `crates/ui-egui`; the `AppCommand` dispatcher starts now, the touch/tablet UI does not)
- Related: ADR-0003, ADR-0007, ADR-0010, ADR-0018, ADR-0019

## Context

Crita targets a tablet/stylus artist first (ADR-0003: egui/eframe on desktop
and, later, Android/iPad), and a CSP Studio Mode-style dense UI. Two things
are already decided and must not be re-decided panel by panel later:

- **Pen input is the primary device.** A pen has no hover-with-intent and no
  reliable double click: the tip touches the glass with a 1–2 px tremor, and
  a press must be consumed at contact time. Mouse-only conventions (hover to
  preview/select, double click to open, right-click-only menus, modifier-only
  shortcuts) break under a stylus and are unusable on touch.
- **Touch mode (future)** brings slanted/thumb HUDs, user-customizable
  floating bars, vertical thumb sliders over the canvas and multi-touch
  zoom/rotate. All of that must reuse the *same* actions as the dock panels
  instead of re-implementing them per surface.

If the UI is written as one-off widgets with action logic baked into each
button, each of these futures forces a rewrite of every panel. This ADR fixes
the base so those features are added on top, not underneath.

## Decision — five mandatory rules for every UI in `crates/ui-egui`

1. **Pen/Touch-first (press-time, no mandatory hover or double click).**
   List/tree selection and every selectable item react on the primary
   contact/press: `PressPhase::Down` / `CollectionEvent::LeadMoved` with
   `HoverLead::Off` and `ActivateOn::Click` (craft `List`, ADR-0018). Never
   require a double click, a prior hover, a right-click-only path, or a
   modifier key without an on-screen/touchable alternative.
2. **Tokens, density and draggable values (`craft-first`, ADR-0018).**
   Use `craft::ui` components and spacing tokens; avoid tiny hardcoded sizes
   that only fit a mouse. Layout must survive a global density change
   (`Size::Compact` / `Size::Comfortable` / future *Touch*) without breaking.
   Prefer continuous/scrubbable controls (sliders, `craft::ui::text::Number`)
   over small `+`/`-` buttons.
3. **Commands decoupled from widgets.** Every user action (Undo, Clear,
   switching tool, toggling a panel, primary parameter edits) goes through a
   single command catalog/dispatcher (`AppCommand` + `CritaApp::dispatch` in
   `crates/ui-egui/src/app/commands.rs`), never through application logic
   trapped inside one button or one bar. Future floating bars, shortcuts and
   thumb HUDs only fire the same commands.
4. **Single-state mirroring.** Frequently used paint parameters (Size,
   Opacity, Flow, Stabilization, …) live in `ToolState` + `ExposedSettings`
   (ADR-0019), ready to be mirrored both in Tool Settings and in future
   on-canvas edge controls — one source of truth, many views.
5. **Frame-responsive icon bars.** Icon toolbars (the docked `tools_panel`
   now, floating bars later) adapt **both** button/icon size **and** the
   layout arrangement to the panel's live `available_size()`: a single
   vertical column when narrow, a horizontal strip when wide and short, and a
   multi-column grid when resized wider. Icons scale vectorially/proportionally
   to the frame (`craft` SVG, theme-aware) within ergonomic pen/touch bounds —
   a minimum comfortable hit target around `>= 32`–`36` px and a reasonable
   cap so a very wide panel wraps into a grid instead of inflating one giant
   icon. Never fixed mouse-only 1-letter labels; the accessible name stays via
   `i18n::t`.

The first implementation of rules 1 and 5 is the tool bar:
`crates/ui-egui/src/widgets/tool_palette.rs` (`ToolPalette` + `layout`), which
drives `CritaApp::tools_panel` — craft SVG icons (`IconSpec::svg` +
`paint_icon`), craft tokens for the tile surface/ink/focus, and press-time
selection that only emits `AppCommand::SelectTool`.

These rules stay inside the GUI crate: `crita-brush-engine` and
`crita-engine` keep zero `egui`/`craft` dependency (golden rule 1), and no new
crate is created (golden rule 6 / ADR-0004).

## Deferred (do not build now)

An editor of N free-floating bars, vertical thumb sliders over the canvas,
QuickLine/QuickShape and a drawable Reference Bar come later on top of this
base, without rewriting the Brush Editor. This ADR adds the rules and the
command base only.

## Consequences

- (+) Pen/touch interaction and customizable surfaces become additive work.
- (+) One dispatcher for every surface (dock, floating bar, shortcut, HUD)
  keeps behavior identical and testable in one place.
- (−) New UI code must route actions through `AppCommand`; a widget-local
  shortcut is a review defect, not a style choice.
