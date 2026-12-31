# AGENTS.md — Crita

Comics/manga drawing & painting app (Krita-style brush engine + Clip Studio
Paint-style production workflow). Rust, GPL-3.0-or-later. Name: Crita
(Krita with a C for comics).

## Golden rules

1. Core crates (brush engine, document, commands, script, workspace) MUST NOT
   depend on GUI/toolkit crates (egui, slint, winit, wgpu). GUI depends on
   core, never the reverse. Enforced by crate structure, not discipline.
2. Brush engine runs on CPU by nature (sequential read-modify-write per dab).
   GPU (wgpu) is for the compositor only. Two compositors are planned:
   CPU reference (oracle) + wgpu, tested against each other.
3. Latency is a hard requirement: pen-to-pixel must stay under ~30 ms on
   120-160 Hz displays. Every render/input change is evaluated against this.
   Dirty-rect upload is mandatory; no full-frame copies per frame.
4. Never run `cargo` with project, CARGO_HOME or RUSTUP_HOME on different
   volumes (external SSD is exFAT: no symlinks, no cross-volume hardlinks).
5. Code ported from Krita keeps KDE/Krita copyright headers and provenance
   comments. Everything stays GPL-3.0-or-later.
6. One task per request. Small diffs, reviewed by the human before applying.

## Status: Pixel Engine and ColorSmudge (v0.1) parity validation

Seven active crates: `brush-engine` (zero-dependency painting core), `assets`
(Krita resource/catalog/import), `engine`, `input`, `render` (CPU compositor oracle),
`render-wgpu` (Phase 1 tiled wgpu display compositor; zero GUI deps, depends on
`render`/`brush-engine`, never vice versa) and `ui-egui`.
The Pixel Engine (paintopid `paintbrush` / `KisBrushOp` / `defaultbrush`) and
ColorSmudge (all four Krita strategies: Mask, MaskLegacy, LightnessMap with
PaintThickness, and Stamp ColorImage/GradientMap) plus `MergedPaint` OverlayMode
(on Mask/MaskLegacy/Stamp; ignored on LightnessMap as in Krita) and `.ggr`
gradient parsing are ported against Krita 6.0.2.1 and driven by golden tests and
the `krita_parity` side-by-side bridge (tools/krita_plugin); scope and live MAE
numbers are tracked in ADR-0027 (in ColorSmudge, texture `Lightness`/`Gradient`
execute Krita's flag-less `Subtract` coercion, not Pixel-style colour recolour).
Remaining ColorSmudge residuals (exact `KisRandomSource` draws on `.gih`
`sel1:random` ranks and small dab-placement/`Subtract`-on-Stamp residuals) are
documented in ADR-0027. Other paint engines (mypaint, sketch, spray, …) are out of
the current scope. Open questions live in docs/decisions/ (ADRs).

## Environment (dev machine)

- macOS (Apple Silicon), bash 5, Ghostty.
- Repo and toolchain on external SSD /Volumes/PortableSSD (exFAT):
  repo: /Volumes/PortableSSD/code/crita
  CARGO_HOME=/Volumes/PortableSSD/rust/cargo
  RUSTUP_HOME=/Volumes/PortableSSD/rust/rustup
- Global gitignore already excludes ._* and .DS_Store (macOS metadata on
  exFAT). Never commit those.

## Decided (do not relitigate without new data)

- License: GPL-3.0-or-later (imports/port from Krita).
- Compositor: wgpu (confirmed), with CPU oracle for testing.
- GUI: egui (eframe + wgpu) — Slint rejected (no stylus pressure support,
  verified in 1.19.1). Qt rejected. Mobile (Android/iPad) is an architecture
  target on the SAME egui/eframe shell (dense CSP Studio Mode-style UI):
  tablet-compatible design constraints apply from now (no hover-only /
  right-click-only interactions, generous touch targets); bring-up is
  Android-first (MotionEvent via crates/input) after the desktop compositor,
  iPad later. Flutter rejected as a separate toolkit. See ADR-0003.
- Docking: craft-libs (`storytold/craft-libs`, MIT/Apache-2.0, rev pinado) —
  `craft-behavior::dock` como modelo + `DockArea` do craft-ui como widget,
  no lugar do dock manager custom (ver ADR-0007). Fica nosso: registry de
  painéis do Crita + vocabulário de comandos (caminho único de mutação,
  padrão `apply()` do PhotoCraft). Golden rule 1 preservada: core nunca
  depende de craft de UI; crates craft de formato (craft-kra, craft-psd)
  podem entrar no core/adaptadores. egui segue em lockstep com o craft.
- Brush presets: native format (.cbrush) + direct reading of Krita .kpp
  (no import step).
- Brush engines: one faithful port per Krita paint op, never merged;
  identified by the same paintopid as .kpp (see ADR-0002). Pixel engine
  ported (core); colorsmudge covers all four Krita strategies (Mask, MaskLegacy,
  LightnessMap + PaintThickness, Stamp ColorImage/GradientMap), `MergedPaint`
  OverlayMode and the `Subtract` texture coercion — see ADR-0027.
- Pluggable engines: static factory registry (no dynamic plugins — Rust has
  no stable ABI). Engines from other ecosystems (PhotoCraft/Photoshop .abr,
  eventual CSP) enter as adapter crates reading their native preset format.
  PaintOp consumes PenSample. See ADR-0006.
- Colors: RGB pipeline now; CMYK via lcms2 planned for print export.
- i18n: UI strings are English lookups through craft-i18n (`crates/ui-egui/src/i18n.rs`),
  catalogs from `i18n/<locale>/crita.tsv` and/or `CRAFT_I18N_DIR` (a
  storytold/craft-i18n checkout pinned in `craft-i18n.rev`; embedded by
  `build.rs`, English without it, required with `CRAFT_I18N_REQUIRED=1`). The
  language switches at runtime (set_current per frame + craft Host rebuild),
  never on restart. Core has no i18n. See ADR-0012 and `ATTRIBUTION.md`.
- Canvas zoom/stabilizers: the canvas AA is fine; large brushes look stepped at
  ~1:1 zoom because the wgpu egui backend ignores mipmaps. Next: fit/zoom with
  area downsampling in the compositor (ADR-0016), then the Krita stabilizers,
  which live in the core (ADR-0017). See ADR-0014.
- Stroke input: read every PointerMoved of the frame, coalesce the dirty rect
  per frame. Smoothing is core (ADR-0017), not the app: the old app-level
  stabilizer is paused/removed (ADR-0013). The engine receives filtered
  PenSample and applies spacing.
- Window frame: one decision at startup (`craft-window::policy`), applied to
  both the viewport and `InstallSpec::frame`. macOS uses the inset frame with
  the traffic lights over the app's top bar; other platforms keep the system
  frame until the app draws caption buttons. `CRITA_TITLEBAR` overrides.
  Native macOS menu comes from `craft-menu` (`mac::install`), polled each
  frame; quit goes through craft-quit. See ADR-0011.
- Stroke composition is max-coverage per stroke, like wash/clamp: the Pixel op
  keeps `StrokeCoverage` (max mask per pixel, base alpha at first touch) and
  applies opacity/flow once, `a = base + (opacity − base)·coverage`. Per-dab
  alpha-darken saturates the AA/fade ramp and turns rectangle curves into
  stairs. Effective spacing floor is 0.5 px (Krita), not 1 px.
- Brush Editor: prototype UI over the implemented Pixel Engine options
  (curves/sensors, live pressure preview). Reuse `BrushOptions` as the preset
  state; do not invent parameters the core does not consume. See ADR-0010.
- Reference split (ADR-0020): **PhotoCraft = architecture only** (layering,
  commands/journal, testability, batching/parallel-with-threshold patterns);
  **Krita = rendering math** (dab `center = hotSpot − 0.5 + subPixel`, `floor`
  placement, supersample at `x + sx/n`, AA gated by `antialiasEdges`).
  Never copy a PhotoCraft render/display shortcut; never improve on a Krita
  formula without a golden test. Optimizations must be pixel-identical to the
  serial oracle.
- Subsystem sourcing (ADR-0024): extend the ADR-0020 split to every subsystem
  with a 3-way rule — **PhotoCraft/`craft-libs` = Rust plumbing** (document
  tree by IDs, `Journal` commands/undo, tile `Arc` CoW, dock, native input,
  codecs), **Krita = pixel math/compositing** (blend modes, masks, fill/close-
  gap/colorize; ported to idiomatic Rust over the `crita-render` oracle with
  golden tests), **Crita-native = CSP-style comic/manga layer semantics &
  workflow** (Clip-to-below, Panel/Frame folders, parametric Screentone,
  Reference layer, 1-bit layers, pages/script). Never port Krita's
  `KisNode`/`KisImage` C++/Qt hierarchy verbatim, and never copy PhotoCraft's
  photo-editor flows or render shortcuts. Rule of thumb: "the artist sees it
  on the pixel?" → Krita/Crita-native; "Rust systems plumbing?" → PhotoCraft.
- Document/Layers/Undo/Save (ADR-0028): layer storage is sparse CoW 128-px
  `SparseImage` (ADR-0029 Phase 2); paint runs on a stroke-local 128-row-aligned
  `BandScratch`/`BandSurface` staging band (`stroke_band` keyed by `LayerId`,
  keeps `row_mut` slice fast path without full-canvas `to_dense()`) flushed back
  over dirty rows per segment; undo/redo stores 128-px `TilePatch` before/after
  snapshots applied to `SparseImage`
  with `max_scatter_reach_px` capture bound, in one `History` journal (undo +
  redo) for DOCUMENT edits only (never `SetBrush` sliders, never replay
  ColorSmudge for redo), bounded by 100 entries AND 512 MiB of patch bytes
  (`.cargo/config.toml` sets `incremental = false` so rustc incremental cache
  never balloons on the SSD). `.crita` v1 is a zip of JSON manifest + lossless f32
  tiles (document pixels/metadata only, not tool drafts; hardened anti-OOM
  reads). Vertical slices: S1 (TilePatch + unified document History) → S2
  (Layers + dirty-rect compositor + panel) → S3 (Save/Open) → S4 (`apps/crita`
  binary). S2 landed: `Document` bottom-to-top `layers` + `LayerTreeEdit` in
  `History` (entries carry `layer_id`); painting targets active layer `Image`
  and `CritaApp.canvas` is the display mirror recomposited over dirty rects via
  `crita-render::composite_layers_rect` (`Normal`/`Multiply`, transparent base).
  Layers panel uses `AppCommand`. S3 landed: `.crita` v1 (zip manifest + lossless f32 128-px
  tiles, atomic tmp+rename, hardened whitelist/exact-length reads) in
  `crita-engine::io`; `AppCommand::{NewDocument,OpenDocument,SaveDocument,
  SaveDocumentAs}` + File menu via non-blocking `craft::dialogs`. S4 landed: canonical binary `apps/crita` (`cargo run -p crita`); `crita_ui_egui::run()` is the shared shell entry (`shell` example is a thin wrapper). Layers UX landed: `MoveLayer` (coalesced per layer, net-zero cursor-safe), `DuplicateLayer` (move-slot pixel ownership, zero clone on redo), `SetLayerBlendMode` (all 23 `BrushCompositeOp` modes via Krita `blend_pixel_with_op` with explicit destination-out for `Erase` + `.crita` v1 `krita_id()` tokens; ComboBox grouped by `BlendCategory::ALL`), `SetLayerName` (committed on Enter/focus loss, never per keystroke), thumbnails (48 px over checker, budget 2/frame) and touch action bar (`AppCommand` only). Eraser is on the toolbar (`Tool::Eraser`, destination-out via `composite_op = Erase` / `PaintingMode::Erase` on a cloned `ToolState` so `transparent_erase` is untouched, `TilePatch` undo; on ColorSmudge the scratch clone pins `smudge_rate = 1.0` and `curves.smudge_rate.is_checked = false` so Legacy `final_opacity = sr*op` never weakens erasing). Fill/Select stay off the toolbar until implemented on canvas. Layer thumbnails use per-layer `LayersUiState.thumb_revs` (bumped only on that layer's pixel edits/paint/undo), `DocIoState` groups `.crita` I/O/dirty state on `CritaApp`, and Add/DuplicateLayer enforce `DEFAULT_MAX_DOCUMENT_BYTES` (4 GiB). Layer lock (`Layer.locked`/`LayerMeta.locked`, `SetLayerLocked`, optional `locked` field with `#[serde(default)]` in `.crita` v1) blocks painting, Clear and Merge Down; `MergeDown` blends source in place into target via sparse `TilePatch::merge_sparse_layers_patch` (only tiles with `sa > 0` backed up, all-zero tiles stored as `None`, non-zero RGB on alpha 0 preserved) and restores via `restore_before_sparse`/`restore_after_sparse` (no target full-Vec clones on undo/redo; source `Layer` moves via slot like `RemoveLayer`, `HistoryDirty.layer_id = Some(target_id)`), also on `Cmd/Ctrl+E` (plus `Cmd/Ctrl+J` duplicate, `Cmd/Ctrl+[`/`]` move layer down/up, skipped while a TextEdit has focus). `crita-render::composite_layers_rect` runs serial for small rects (and when `crita-render/parallel` is off; `ui-egui/parallel` enables it) and parallel row bands on the shared global rayon pool above 262,144 px (bit-identical per pixel; measured locally A4 300 dpi 4-layer full pass ~696 ms -> ~111 ms).
- Graph boundaries (ADR-0025): **in-memory, typed Rust structures** (layer tree,
  compositor, `Journal` undo, layer-dependency DAG) for the paint engine and
  layers; an **embedded graph DB (Grafeo)** only outside the paint loop, for the
  Phase 4 writer ↔ artist story graph (`crates/story-graph`, future, behind a
  repository trait) and possibly the asset catalog — over portable canonical
  text files, never a binary DB as the sole source of truth. Krita's SQLite is
  only its on-disk resource index, not layers/undo/compositor.
- Brush Tip fidelity: spacing is decimal 0.02–10.00 (fraction of diameter) in
  every control; `fade_h/v` default 1.0 (a new Krita tip) — the 0.5 in
  `paintbrush.kpp` belongs to the loaded preset, not the engine default; Soft
  swaps Fade for its softness curve; `fixRotation` takes `abs(y)` (and
  `abs(x)` for the default rectangle), and `lieAboutDabShape` squares only the
  dab grid for `spikes > 2`, never the mask ratio. Canvas buffers are physical
  (`logical × pixels_per_point`) and the dirty rect pads by the tip's rotated
  support. AA and supersampling are measured in **document px**: the canvas
  passes `PixelBrushParams.device_scale = pixels_per_point`; the logical
  preview keeps 1.0 (`mask.rs` applies `+aa`, `10·aa`, `aa`). Rectangle curves are smooth with Rotation → Drawing angle; see
  ADR-0015 for the remaining Soft/Gaussian rectangle masks and the AA checkbox.
- Tool state is core: `crita-engine::ToolState` owns the brush preset and
  smoothing; the editor edits a draft and the app commits `tools.setBrush`
  (validated, applied directly — tool state, NOT in document Ctrl+Z, Krita/CSP
  UX per ADR-0028). Document undo/redo is the single `History` journal of
  paint `TilePatch` before/after snapshots over `Image` (scatter-bounded
  capture, redo never replays
  ColorSmudge). UI never writes `PixelBrushParams` directly. See ADR-0019.
- Stroke smoothing is core, not UI: `brush-engine::smoothing` ports Krita's
  `KisToolFreehandHelper` (None/Basic/Weighted/Stabilizer/Pixel) and
  `brush-engine::stroke::StrokeSession` runs filter → `PaintOp::line_to`.
  `paint.stroke` must carry `SmoothingOptions`; raw samples never reach a paint
  op. Timed stabilizer sampling/delayed paint are not ported yet. See ADR-0017.
- Canvas display: a redução por área pertence ao compositor CPU de referência
  (`crita-render::reduce_by_factor`, premultiplied, células relativas à região;
  `snap_to_cells` para damage), nunca ao widget. O painel CANVAS já é
  `craft::ui::canvas::Canvas`/`CanvasSpace` + `RasterDisplay` + `RasterSource`
  (`crita-ui-egui/src/canvas.rs`), e o input entra pelo `ToolHost`/`CanvasTool`
  do craft (picture depois do tool, no mesmo pass). Falta ligar o
  `StrokeSmoother`/tool options a esse tool. Ver ADR-0016.
- Color selector: dedicated COLOR dock panel **composed from craft-color-ui**
  primitives (`SwatchPair` wells, `ColorWheel`, `ChannelRow` sliders with
  gradient tracks for RGB/HSB/CMYK/Lab, `SwatchPalette`; CMYK through craft-cms
  profiles). Do not hand-roll color widgets the craft already has. See ADR-0009.
- Watercolor engine: deferred; separate stateful simulation subsystem (wetness,
  pigment transport, drying), not part of the brush engine's stateless mixing.
  Reference: msurguy/watercolor-playground (MIT). See ADR-0008.
- Paint media taxonomy (ADR-0023): a new ENGINE only when the *mark geometry*
  changes (dab stamp vs. ribbon extrusion) or the engine gains *persistent
  state*; a change of *pigment/colour* is `ColorMixMode` (ADR-0005) + a preset,
  never an engine per media name. So: **ribbon** = geometry engine (sibling
  `paintops/ribbon.rs`, stateless, CSP-family); **gouache** and **flat oil** =
  presets (colorsmudge + `ColorMixMode::Pbm` + directional `Texture`/
  `MaskedBrush`, no new engine); **impasto/relief** = per-pixel height channel,
  a compositor subsystem deferred like watercolor; **watercolor** = ADR-0008.
  Do not add a paint op per commercial paint name (Krita itself does not).
- Repo layout: apps/ for binaries, crates/ for libraries; one crate per
  concern, created with its first implementation (no upfront scaffolding).
  See ADR-0004.
- Input abstraction: all pen input normalizes to a platform-neutral
  PenSample { pos, pressure, tilt, rotation, tip_type } in the core.
  Position comes from the windowing layer; a native input crate
  (crates/input, modeled on PhotoCraft's photocraft-tablet, Apache-2.0)
  supplies pressure/tilt/rotation/eraser beside winit. Tilt normalized
  -1..1 (GIMP convention). See ADR-0003.

## Architecture rules

- UI (`crates/ui-egui`) is **Pen/Touch-first & command-driven** (ADR-0026):
  select on press/contact (`HoverLead::Off` + `ActivateOn::Click`, never a
  mandatory hover/double click/right-click-only), craft `ui` tokens that
  scale with density, frame-responsive icon bars (column/row/grid + proportional
  SVG icons within `~32–56 px` targets, e.g. `widgets/tool_palette.rs`), and
  every user action through `AppCommand` / `CritaApp::dispatch` — never
  application logic inside one widget.

## Conventions

- Rust edition 2021, rustfmt default, clippy clean.
- Comments and docs in English (OSS project).
- ADRs in docs/decisions/ADR-NNNN-title.md (short: context, decision,
  consequences).
- Commit style: conventional commits (feat:, fix:, docs:, chore:).