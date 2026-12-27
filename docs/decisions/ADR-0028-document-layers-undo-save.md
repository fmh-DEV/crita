# ADR-0028: Document, Layers, Unified Undo/Redo and Save/Open

- Date: 2026-12-27 | Status: Accepted (direction and sequencing; implemented in vertical slices) | Related: ADR-0004, ADR-0007, ADR-0019, ADR-0024, ADR-0025, ADR-0026, ADR-0027

## Context

Crita today paints into a single flat `crita_brush_engine::Image` owned by
`CritaApp` (`app/state.rs`), at full physical A4 size (`2480×3508` f32 ≈ 139 MB
per buffer at 300 dpi, up to `4961×7016` ≈ 557 MB at 600 dpi). Several structural
problems follow from that, confirmed by code inspection:

1. **Two parallel histories:** `CritaApp` pops `undo_stack` (`UndoEntry::Tiles` or
   `UndoEntry::Full(Vec<Rgba>)`, capped at **8** entries) for `AppCommand::Undo`,
   while `crita_engine::Journal` independently appends `SetBrush` and
   `PaintStroke` (capped at 200, never read for undo, no redo). `clear_canvas`
   clones the whole pixel `Vec<Rgba>` via `snapshot()`. `Journal` cannot simply
   replay `PaintStroke` for undo: `StrokeCommand` (`stroke.rs`) only carries
   `PixelBrushParams` and `play_from_brush` hardcodes `PixelBrush` (even after
   live preview was fixed to build via `ToolState::build_paint_op`), and
   **ColorSmudge is non-commutative** — replaying a mid-stack stroke reads canvas
   ink that has since changed and produces different pixels.
2. **No document/layer model:** `CritaApp` owns one `Image`; `crita-render`
   (`composite`) is a 97-line reference compositor that blends over an opaque
   `Rgba::WHITE` background, with no per-layer blend mode, group, or alpha
   background support. Layer operations must not be bolted onto `CritaApp` ad hoc
   (AGENTS.md: document tree by IDs, `Journal` commands, typed in-memory graphs —
   ADR-0024/0025).
3. **No persistence and no app binary:** there is no Save/Open document format
   (only diagnostic dumps and `.kpp` preset import), and the shell runs only via
   `cargo run --example shell`, against ADR-0004 (`apps/` for binaries).
4. **UI honesty (done ahead of the refactor):** dead tool tiles (Eraser/Fill/Select)
   were removed from the visible toolbar until their canvas handlers exist, and
   `LiveStroke` was generalized so live preview no longer replays ColorSmudge
   strokes with `PixelBrush`.

ADR-0024 already chose tile `Arc` copy-on-write storage and `Journal` commands;
ADR-0025 fixed typed in-memory structures for the paint/layer hot path. This ADR
turns those principles into a concrete, testable design and an order of vertical
slices that avoids both orphan scaffolding modules and a big-bang rewrite.

## Decision

### 1. Where the model lives

`Document` and its command/undo types live in **`crita-engine`** (GUI-free; it
already owns `ToolState`, `Journal` and tile undo types). No new core crate is
created before its implementation exists (ADR-0004). Core crates never depend on
egui/craft (Golden rule 1). `crita-render` owns layer compositing and area
reduction over `Image`/`Surface` data.

### 2. Layer pixel storage: sparse 128×128 `Arc` CoW tiles (`TileStore`)

A layer's pixels are stored in a `TileStore` (in `crita-engine`), NOT a full
`Vec<Rgba>`:

- Tiles are 128×128 px (the existing `UNDO_TILE` size), addressed in a flat
  `Vec<Option<Arc<Tile>>>` grid of length `ceil(w/128) * ceil(h/128)` — O(1)
  indexing on the hot path (no `BTreeMap` lookup per pixel). Empty tiles are
  `None` (transparent `Rgba::TRANSPARENT`).
- `Tile` holds straight-alpha `Rgba` f32 pixels. `TileStore` implements
  `crita_brush_engine::Surface`: `get` reads through the `Arc`; `set_pixel`
  uses `Arc::make_mut` (copy-on-write per tile) so mutating a shared tile for
  undo never overwrites the snapshot's pixels. `PaintOp`s already work through
  `Surface::get`/`set_pixel`/`blend_pixel` (`brush-engine` never calls
  `Surface::row*` — verified), so `TileStore` plugs into `PixelBrush`,
  `ColorSmudgeBrush` and `StrokeSession` without changing `brush-engine`.
- Memory: a mostly blank A4 page uses only the tiles actually touched by ink;
  full-layer allocations of 139–557 MB per layer disappear.

### 3. One journal for undo AND redo — never replay paint for redo

A single bounded undo/redo stack in `crita-engine` (`History` / `Journal` with
undo and redo cursors, superseding both `CritaApp::undo_stack` and the write-only
`Journal` Vec) stores typed entries with two-way semantics:

- **Paint entries (`PaintEdit`):** `{ layer_id, before_tiles, after_tiles, bounds }`,
  where `before_tiles` and `after_tiles` map tile coordinates to
  `Option<Arc<Tile>>` handles. Because writes use CoW, capturing before/after is
  pointer copying — zero pixel copies per undo step. **Undo installs
  `before_tiles`; redo installs `after_tiles`.** Never re-run the stroke for
  undo/redo (correct for ColorSmudge and mid-stack undo alike). Depth cap is 100
  entries (memory is tile handles, not full frames).
- **Brush/tool entries (`SetBrush`):** `before`/`after` tool state snapshots,
  coalesced per slider gesture as today (`ToolState::set_brush` coalescing key),
  integrated into the SAME history stack so undo is linear across tool changes
  and strokes. Undoing brush-only edits does not touch pixels, but restores
  `ToolState` (and invalidates `LiveStroke` so it never re-renders against a
  brush state that does not match the top paint entry).
- **Layer/tree entries (added in S2):** reversible operations (`AddLayer`,
  `RemoveLayer` carrying the removed `Layer` value so redo re-inserts it with the
  same ID, `SetLayerVisibility`, `SetLayerOpacity`, `MoveLayer`). Redo re-applies
  the forward structural operation; nothing is regenerated.

**`LiveStroke` ↔ journal cursor rule (prevents double-push and stale baseline):**
live preview is active only while the history cursor sits at the very top of an
unconsumed `PaintEdit` belonging to the live stroke. Live re-render mutates the
canvas and **updates that top entry's `after_tiles` in place** (marking dirty
rects for display) — it never pushes a new history entry per slider tick.
Any undo, redo, new stroke, or non-live `SetBrush` commit clears `live_stroke`
first (preserving the current live `after_tiles` on the top entry, so undo
returns to the true pre-stroke state).

### 4. Compositing and display path

- `crita-render` gains `composite_layers(layers, out: &mut Image, region)`:
  starts from **`Rgba::TRANSPARENT`** (fixing the hardcoded white background of
  the current `composite` helper — white stays only in the display adapter's
  over-white step for the screen), composites bottom-to-top visible layers with
  per-layer `opacity` and blend mode (v1: `Normal`, `Multiply` using existing
  `brush-engine::blend` math; extend modes only with Krita formulas + golden
  tests per ADR-0020). Also `composite_layers_rect` for a dirty sub-rect so the
  per-frame cost stays proportional to damage, never full-canvas copies.
- `CritaApp` keeps a flat display buffer `display: Image` (f32) so the existing
  `CanvasSource` (`RasterSource` → `reduce_by_factor` → `RasterDisplay`)
  continues to work unchanged. Dirty rects are composited from visible layers
  into `display` for only those rects, and marked in `canvas_damage` (dirty-rect
  upload preserved, Golden rule 3).
- Eraser/fill/select return to the toolbar only when implemented behind
  `BrushTool`/`ToolHost` with real handlers and journal entries.

### 5. File format (`.crita`) — decoupled from `ToolState`

A `.crita` file stores **document pixels and layer metadata, not UI brush-preset
drafts**. Consequently, Save/Open does **not** require refactoring
`ToolState`/`ColorSmudgeParams` into a polymorphic preset enum first (revising
the earlier suggestion that tool-preset serialization had to precede Save). The
active foreground/background colours are saved; brush presets remain the
separate `.kpp`/`.cbrush` concern.

Format v1: a `.zip` archive (`zip` crate, `deflate` already in the workspace)
written atomically (write `path.tmp` then rename) containing:

- `manifest.json` (schema `format_version: 1`): `width`, `height`, `dpi`,
  `foreground`, `background`, and `layers: [{ id, name, visible, opacity,
  blend_mode, tiles_non_empty_count }]`, bottom-to-top order (array order IS the
  layer stack order; `active_layer` id included).
- Tile payloads only for non-empty tiles: `tiles/{layer_id}/{tx}_{ty}.bin` —
  raw little-endian `f32` RGBA (16 B/px), deflate-compressed by ZIP, with exact
  byte-length validation (`cols*rows*16`) on load so truncated/corrupt tiles
  error cleanly rather than panicking. Lossless in f32 (no 8-bit banding on
  smudge/coverage) and small for sparse pages.

Load validates `format_version`, dimensions and tile lengths, reconstructs
`Document` with fresh IDs (preserving saved IDs inside the document scope),
resets history to empty (clean session, no undo into another file's pixels), and
marks the whole document dirty once. Saving/loading lives in `crita-engine`
(`io` module, pure Rust, no GUI); file picker calls use the non-blocking
`craft::dialogs` pattern already in `app/file_import.rs`, dispatched via
`AppCommand::{SaveDocument, SaveDocumentAs, OpenDocument, NewDocument}`.

### 6. Application binary in `apps/crita`

Create `apps/crita` as a small binary-only workspace member
(`crita` package, `src/main.rs`, depending on `crita-ui-egui`) holding the
current `examples/shell.rs` body; add `"apps/*"` to root `[workspace] members`
and update CI/README run commands (`cargo run -p crita`). Keep the example as a
thin wrapper or remove it in favour of the binary and update README/CI
accordingly so there is one canonical way to launch the app.

## Vertical slices (each one shippable, tested and reviewable on its own)

Implement strictly in order; do not create types for a later slice before its
slice's consumer exists (no orphan scaffolding):

1. **S1 — `TileStore` + unified undo/redo journal (still one active pixel layer):**
   - Add `TileStore` (`Surface` impl, `Arc` CoW, `get`/`set_pixel`, tile
     `Arc` extraction/restore for patches) with unit tests including CoW
     isolation (mutating layer never mutates a saved `before` snapshot).
   - Migrate `LiveStroke` and tile patches to work over `Surface`/`TileStore`
     (`LiveStroke` stores before/after tile handles or patches for `TileStore`),
     keeping `LiveStroke` exactness tests green.
   - Replace `CritaApp`'s `undo_stack` and write-only `Journal` undo path with
     one `History` journal (undo + redo, cap 100) of `PaintEdit` (before/after
     tile handles) and `SetBrush` (coalesced). `clear_canvas` becomes a
     `PaintEdit` of dirty tiles (no `Vec<Rgba>` full clone).
   - Display buffer refreshed by dirty rect from `TileStore`; undo/redo mark
     only `bounds` dirty. Add `AppCommand::Redo` + Ctrl/Cmd+Z / Shift+Z.
   - Exit tests: undo/redo multiple Pixel and ColorSmudge strokes pixel-exactly
     (redo equals painting forward without replay, proven on a ColorSmudge
     stack where replay would diverge); undo of `SetBrush` interleaved with
     strokes; live preview re-render then undo restores exact pre-stroke pixels
     and does not double-push entries.
2. **S2 — `Document` layer stack + compositor + Layers panel + tree commands:**
   - `Document { width, height, dpi, layers: Vec<Layer>, active: LayerId }` with
     typed `LayerId(u64)` and `Layer { id, name, visible, opacity, blend_mode,
     tiles: TileStore }` in `crita-engine`. Painting targets `active` layer's
     `TileStore`; `LiveStroke` and `PaintEdit` carry `layer_id` so undoing a
     stroke on layer B never touches layer A.
   - `crita-render` dirty-rect compositor (`Normal` + `Multiply`, per-layer
     opacity/visibility, transparent base) tested against a serial reference;
     display dirty-rect compositing into `CritaApp`'s `display` buffer.
   - Minimal Layers dock panel (ADR-0007 registry + craft primitives where
     available): bottom-to-top list, select active, add, remove, visibility
     toggle, opacity slider — every mutation an invertible command in the
     unified `History` (layers and redo born together).
   - Exit tests: stroke/undo/redo on non-active layer leaves other layers
     untouched; add/remove layer undo/redo restores layer contents and active
     ID; compositor output pixel-exact for opacity/visibility/multiply cases.
3. **S3 — `.crita` Save/Open + document lifecycle commands:**
   - `crita-engine::io` writer/reader per §5 (atomic temp+rename save, strict
     validation on load, errors mapped to user-facing messages — never panic on
     corrupt files).
   - `AppCommand::{NewDocument, OpenDocument, SaveDocument, SaveDocumentAs}`
     wired via non-blocking `craft::dialogs` (pattern from `file_import.rs`);
     `document_dirty` flag + title-bar/status dirty indicator; clear undo/redo
     on open/new.
   - Round-trip golden tests: multi-layer document with f32 gradients/smudge
     pixels → save → load → tile values bit-exact, composite identical,
     visibility/opacity/names preserved; corrupt/truncated archive rejected
     with `Err` and zero mutation of the current document.
4. **S4 — `apps/crita` binary + release-mode smoke check:**
   - Create `apps/crita` per §6, update `Cargo.toml` members, README and CI
     (`cargo check -p crita` instead of only `--example shell`).
   - Headless smoke/integration test constructing `CritaApp` with a `Document`,
     running a paint → save → open round trip through `AppCommand`.
   - Add a document screenshot/manual run on macOS (`cargo run -p crita`) as
     release verification.

## Consequences

- Undo and redo share one linear history with `ToolState` edits and layer tree
  changes; redo is pixel-exact for ColorSmudge because it restores after-tile
  handles instead of replaying non-commutative dabs. Memory and undo depth stop
  scaling with full A4 pixel copies.
- Sparse tiles defer full-layer 139–557 MB allocations and integrate with
  `Surface` without touching Krita-ported pixel math (`brush-engine` untouched).
- Save/Open ships before `ToolState` polymorphic preset refactor because
  `.crita` persists document content, not tool drafts. `ToolState` factory
  refactor remains tied to the third engine's arrival as previously agreed.
- Transition discipline: each slice lands behind passing tests and review
  before the next begins; `LiveStroke` and `CanvasSource` remain intact across
  the slices to protect the validated paint and display pipelines.
