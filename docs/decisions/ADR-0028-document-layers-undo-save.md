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

### 2. Layer pixel storage: sparse inline 128×128 tiles (`TileStore`) + write-tracked patches

A layer's pixels live in a `TileStore` (in `crita-engine`), NOT a full `Vec<Rgba>`:

- Tiles are 128×128 px `Arc<Tile>` handles in a flat `Vec<Option<Arc<Tile>>>` (O(1)
  indexing; empty tiles are `None` and allocate zero pixel memory; `Tile` holds
  cropped straight-alpha `Rgba` f32 pixels). `TileStore` implements `Surface`
  (`get`/`set_pixel`/`blend_pixel` with single-tile lookup), plugging directly
  into `PixelBrush`, `ColorSmudgeBrush` and `StrokeSession` without changing
  `brush-engine` pixel math.
- **Exact dirty-tile capture by real writes, not geometry estimates:** during a
  capture window (`TileStore::begin_capture` / `end_capture_patch`), the store
  itself tracks written grid slots in a `u64` bitset and clones each tile once
  (its pre-write value) on its **first write** in the window. This makes before
  and after coverage **provably exact for Scatter of any magnitude, brush-size
  growth and filter tail emission** — removing every `brush_size * 0.5` reach
  heuristic from undo and `LiveStroke`. `TilePatch` stores parallel `keys`,
  `before` and `after` arrays with identical key sets, wrapped in `Arc` inside
  history entries for cheap sharing. `LiveStroke` keeps a map of pristine
  `before` tiles for all grid slots ever reached by its re-renders (merging new
  pristine slots on expansion) and rebuilds `after` for that exact key set.
- Measured hot-path note (2026-12-27, `--release`, 200px brush, 202 samples):
  final `Arc<Tile>` handle store measured PixelBrush warm loop `Image` ≈ 154 ms
  vs `TileStore` ≈ 609 ms (~3 ms/sample of 200px brush) and ColorSmudge warm loop
  `Image` ≈ 295 ms vs `TileStore` ≈ 506 ms. Two separate causes measured:
  (1) Pixel Brush's `dab.rs` has a contiguous row-slice fast path
  (`row_mut`/`rows_mut`) that flat `Image` serves and sparse 2D tiles cannot
  (`row_mut` stays `None`, falling back to per-pixel `get`/`set_pixel`); (2)
  calling `Arc::make_mut` per pixel adds ~25% over inline `Tile` writes (the
  pixel `Vec` clone itself happens ONLY on a tile's first write per capture
  window because `before` holds the previous `Arc` — safe mutable access still
  goes through `make_mut`). Chosen tradeoff: accept the small per-pixel
  uniqueness-check cost in exchange for **zero pixel copies in every
  undo/redo/clear/LiveStroke baseline restore and history snapshot**.
  Follow-up benchmark-driven optimization (not guessed in S1): a dab-batched /
  contiguous-row surface adapter or cursor cache to recover slice speed on
  `TileStore` if large-brush Pixel strokes approach latency budget.

### 3. One journal for DOCUMENT undo AND redo — never replay paint for redo

A single bounded undo/redo stack in `crita-engine` (`History`) stores ONLY
**document mutations**: paint edits in S1 (`PaintEntry` holding an
`Arc<TilePatch>` plus cumulative display dirty `bounds`), and layer/tree edits
in S2. **Tool/brush slider changes (`SetBrush`) NEVER enter document `History`
or Ctrl/Cmd+Z** — in Krita, CSP, Procreate and Photoshop, undoing a stroke must
never first undo a brush-size or opacity slider drag. `ToolState::set_brush`
simply validates/clamps and stores the tool brush (`pub fn set_brush(&mut self,
draft: PixelBrushParams)`); brush coalescing for undo is unnecessary because
brush edits are not document-undoable. (Revised from the earlier draft after UX
review; supersedes ADR-0019's journal coupling for brush drafts.)

- **Paint entries:** `History::record_paint(patch)` returns `None` (no push)
  when the patch is empty, otherwise pushes and returns a monotonic `entry_id`.
  **Undo calls `patch.restore_before` on the `TileStore`; redo calls
  `patch.restore_after`.** Never replay a stroke for redo (correct for
  non-commutative ColorSmudge). Depth cap is **100** entries. `History::undo` /
  `redo` return `Option<Rect>` — the exact dirty display bounds to sync from
  `TileStore` into the display mirror and mark damaged.
- **Layer/tree entries (added in S2):** reversible operations (`AddLayer`,
  `RemoveLayer` carrying the removed `Layer` value with its ID, `SetLayerVisibility`,
  `SetLayerOpacity`, `MoveLayer`). Redo re-applies the forward structural
  operation; nothing is regenerated.

**`LiveStroke` ↔ `History` cursor rule:**
`LiveStroke` stores `history_id` of its `Paint` entry. Live re-render restores
its pristine baseline tiles onto the `TileStore`, replays through a fresh
write-capture window, merges any newly reached pristine keys into its `before`
map, and calls `History::update_paint(history_id, new_patch)` which replaces
the entry's patch **in place** (accumulating `bounds` for display sync) and
never pushes a new entry. `update_paint` returns `false` whenever the cursor is
below the top (`can_redo()`), and any undo, redo, `clear_canvas`, new stroke or
history clear sets `live_stroke = None` first.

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

Load is hardened against malformed/hostile archives (zip bombs, OOM, path
traversal) BEFORE allocating tile buffers:
- Read `manifest.json` with `reader.take(MAX_MANIFEST_BYTES + 1)` (cap 16 MiB)
  and reject if longer. Validate `format_version == 1`, `width` and `height` in
  `1..=32_768` with `width * height <= 64_000_000` (checked multiplication) and
  cap declared `layers.len()` (e.g. `<= 1_024`) before allocating anything.
- Derive grid `tw`/`th` from the validated document size and compute each
  layer's EXPECTED set of tile entry names from validated `(tx, ty)` in range
  (`0 <= tx < tw`, `0 <= ty < th`). Never read a ZIP entry by an untrusted raw
  filename string without whitelisting it against that expected set (reject
  unknown paths, `..`, absolute paths, and duplicate entries).
- For each expected tile payload `cols*rows*16` bytes (computed with checked
  arithmetic for that specific edge tile's `cols`, `rows`), decompress via
  `entry_reader.take(expected_bytes as u64 + 1)` into a buffer and require
  `len == expected_bytes` exactly — rejecting both truncated payloads and
  deflate bombs that expand beyond the declared tile size. Reject duplicate or
  unreferenced extra tile entries in the archive (or verify entry count equals
  manifest's expected non-empty total).

On success it reconstructs `Document` (preserving saved IDs inside the
document scope), resets `History` to empty (clean session, no undo into another
file's pixels), and marks the whole document dirty once. Saving/loading lives in `crita-engine`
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

1. **S1 — `TileStore` + unified document undo/redo journal (one active pixel layer):**
   - Add `TileStore` (inline `Tile` in a sparse 128-px grid, `Surface` impl) with
     bitset write-capture windows (`begin_capture`/`end_capture_patch`) and
     `TilePatch` before/after snapshots of identical tile key sets; unit tests
     verify exact dirty-tile coverage (including far Scatter writes), symmetric
     undo/redo restoration, and `clear_patch` round-trip.
   - Migrate `LiveStroke` over `TileStore` (`before_map` of pristine tiles +
     write-captured re-render merging new pristine keys), keeping exactness
     tests green (`rerender_with_op` via `ToolState::build_paint_op`).
   - Replace `CritaApp`'s `undo_stack` and write-only `Journal` with one `History`
     journal (undo + redo, cap 100) of `Paint` entries (`Arc<TilePatch>`). Keep
     `SetBrush` OUT of `History` (tool state only). `clear_canvas` becomes a
     `TilePatch` (no `Vec<Rgba>` full clone). Add `Redo` command, button and
     Ctrl/Cmd+Z, Ctrl/Cmd+Shift+Z / Ctrl+Y shortcuts.
   - Keep `CritaApp.canvas` as the flat `Image` display mirror synced from
     `TileStore` by dirty rect (`present_dirty` / `present_rect`); undo/redo
     mark only `bounds` dirty.
   - Exit tests: undo/redo Pixel and ColorSmudge strokes pixel-exactly without
     replay; brush slider edits never undo via Ctrl+Z; live preview re-render
     updates history in place and undo restores exact pre-stroke pixels.
   - Also extract `tool_settings_panel` (~790 lines) out of `state.rs` into
     `app/tool_settings.rs` so `state.rs` drops from ~1,874 to ~1,080 lines
     before S2 adds the Layers panel.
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
