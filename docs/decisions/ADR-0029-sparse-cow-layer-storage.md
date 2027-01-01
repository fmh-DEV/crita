# ADR-0029: Phased migration to copy-on-write sparse layer storage

- Date: 2026-12-30 | Status: Accepted | Related: ADR-0024, ADR-0028

## Context

`Document.layers` currently stores every layer in a dense `crita_brush_engine::Image`
(`Vec<Rgba>` of RGBA f32, 16 bytes/px). On an A4 portrait document at 300 dpi
(2480×3508 = 8,701,040 px), one dense layer buffer occupies **132.75 MiB** even
when completely blank, and multi-layer documents multiply that RAM linearly
(5 layers = ~664 MiB before History patches or projections). OverlayMode
projection snapshots and per-layer undo snapshots either copy large buffers or
compute full-frame CPU projections.

Rewriting `crita_brush_engine::Image` and `Document.layers` in one step would touch
every hot slice-based dab kernel and compositor loop at once. Phase 1 therefore
delivers only a standalone, tested storage primitive plus this ADR.

## Decision

1. **`SparseImage` building block (`crates/engine/src/sparse_image.rs`)**
   - Tiles of `TILE_SIZE = 128` (128×128 `Rgba` = 256 KiB per allocated tile box,
     matching the tile grain used by StrategyLightness heightmap/color buffers
     and `TilePatch` undo tiles). Keys are tile coordinates `(u32, u32)` in
     `HashMap<(u32, u32), Arc<Box<[Rgba]>>>`; all-`TRANSPARENT` tiles are omitted.
   - Copy-on-write via `Arc<Box<[Rgba]>>`: `clone_cow()` clones only the map of
     `Arc` handles (O(tile_count) atomic refcount bumps, zero pixel memcpy);
     `set_pixel` and `write_region` call `Arc::make_mut`, so pixel copies happen
     per tile on the first write after a snapshot.
   - All-transparent tile pruning happens on batch `write_region` (one linear
     scan per touched tile) and on `from_dense`, never per `set_pixel` (which
     would be O(16,384) per pixel). `get`/`read_region` treat absent tiles as
     `Rgba::TRANSPARENT`; out-of-bounds reads return `TRANSPARENT` and writes are
     no-ops.

2. **Memory math (A4 300 dpi, measured Phase 1 bench)**
   - Dense layer: `2480 × 3508 × 16 B` = **132.75 MiB** regardless of content.
   - Empty `SparseImage`: **0 resident tiles / 0 B pixel data**.
   - 10% painted layer (56 resident tiles in the bench): **14.00 MiB** (~10.5%
     of dense) vs 132.75 MiB.
   - Full painted layer: **140.00 MiB** vs 132.75 MiB dense — slightly above dense
     (+5.5%) because fixed 128×128 boxes pad the right/bottom partial tiles
     (2480 = 19.375 tiles, 3508 = 27.39 tiles). Trades a small worst-case overhead
     for O(1) fixed tile indexing and predictable zero-pixel copy snapshots.
   - Measured median clone times (release, warm-up + median of 7):
     `clone_cow` **0.0000 / 0.0001 / 0.0009 ms** (empty / 10% / full) vs dense
     `Vec<Rgba>` clone **3.55 / 2.68 / 2.66 ms** (~3,000–30,000× faster snapshot).

3. **Migration boundary (Phase 2+, not in this commit)**
   - Dab kernels and `PaintOp` keep painting on contiguous, row-major `Image` /
     staged slices (`row_mut`, `stage_rect` / write-back), never `Arc<Box<[Rgba]>>`
     per-pixel writes inside inner loops.
   - A future storage adapter materializes `stage_rect` from `SparseImage` into a
     dab-local `Image` (or borrows unshared tiles via `Arc::get_mut` when safe),
     runs the unchanged paint op on that contiguous slice, and writes touched
     128×128 tiles back with one batch call (`write_region` + pruning).
   - Undo/History snapshots and `OverlayMode` projection snapshots become O(dirty
     tiles) `Arc` ref-count operations over `SparseImage` clones instead of
     full-frame `Vec` copies or 128-px tile `Vec` snapshots.
   - `crita-render` (`LayerView`) and `crita-render-wgpu` read layer tiles directly
     (row bands per resident tile, absent tiles skipped as transparent), and GPU
     dirty-tile upload intersects dirty rects with non-empty `SparseImage` keys so
     absent tiles never allocate GPU textures either.
   - Core crates remain GUI- and `wgpu`-free throughout.

## Consequences

- Phase 1 adds zero overhead or behavior change to existing `Document` painting
  (`Document` and `Image` are untouched).
- Subsequent layers can adopt `SparseImage` layer-by-layer behind tests without
  forcing the pixel engine's hot slice paths to change.
- `allocated_bytes()` counts fixed tile payload bytes only; callers budgeting RAM
  should allow small HashMap/`Arc` overhead (~5–10% worst-case partial-edge padding
  on full A4 layers as measured above).

## Implementation status (2026-12-31)

- `a893c9c`: `SparseImage` movido para `crates/brush-engine/src/sparse.rs` com IO por row slices.
- `b7bcf36`: `crita-render` (`LayerSource`/`LayerViewSrc`) e `crita-render-wgpu` (`LayerPixels::Sparse`, `write_sparse_gpu_tile` zero-alloc em tiles vazios).
- `3ab6c42`: `Document.layers` migrado para `SparseImage` (`.crita` v1 compatível, CoW em duplicação, patches esparsos em History).
- `4fc12b0`: guarda de `stroke_scratch` por `LayerId`, recorte de sub-tiles GPU contra `dirty_rects`, `remove_tile`.
- `b18040b` / `60dbc72` / `5d725a1`: `BandScratch`/`BandSurface` (14.53 MiB constante em A4 diagonal, zero `to_dense()` em `stroke.rs`), `SparseTileCapture`, `LiveStroke::rerender_with_op_sparse`, dedup `HashMap` em `oob_writes`, guarda negativa/CoW em `write_band`.
- `04d19f9` / `14ac4f8` / `4c82d4b`: `OverlayProjectionProvider` CoW preguiçoso + `OverlayDevice` paralelo (`ensure_rect` paralelo, `OverlayReadCursor`, `step3_blit_overlay` por tiles disjuntos): `OverlayMode` A4 caiu de `83.811 ms` para `3.630 ms` warm / `5.107 ms` cold (`--features parallel`, snapshot CoW `0.0052 ms`).
