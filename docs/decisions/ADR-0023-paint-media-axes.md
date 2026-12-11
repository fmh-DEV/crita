# ADR-0023: Paint media — three axes (geometry / pigment / state) and where ribbon, gouache, oil and watercolor fit
- Date: 2026-12-11 | Status: Accepted (direction; no code added by this ADR)
- Related: ADR-0002, ADR-0005, ADR-0006, ADR-0008, ADR-0020, ADR-0022

## Context

Several new "media" are on the roadmap or requested: CSP-style **ribbon**
brushes, **gouache**, **oil** (flat and impasto), and **watercolor**. The risk
is treating each commercial media name as its own engine, which would fragment
the brush engine and duplicate pigment/geometry code. This ADR fixes the
vocabulary so each request lands in the right slot without relitigating the
architecture.

Two annotations framed the discussion:

- A video of the closed-source app **Moko** ("QBrush") showed (a) pigment
  blending (Mixbox) applied to every brush, (b) a stateful watercolor with
  drying/pooling, (c) impasto oil with lighting, (d) 5000 px brushes on a
  10k×6k canvas without lag, and (e) a **live brush-stroke preview** while
  editing. The "live preview" there is a *stroke-sample preview in the editor*
  (like Krita's), not a stateful simulation — it does not imply a stateful
  engine. GPU there buys stamping throughput (see ADR-0002), not new state.
- Moko has no public source (same caveat as ADR-0008's note); it is a UX
  reference, not an auditable model.

## Decision

### 1. Three orthogonal axes

Every "paint" is a combination of three independent decisions. A new engine is
only justified when **axis A (geometry)** or **axis C (persistent state)**
changes. Axis B (pigment) changes are expressed through `ColorMixMode` and
presets, never by adding an engine per paint name.

| Axis | Meaning | Where it lives |
|---|---|---|
| **A. Mark geometry** | how the stroke covers the canvas: *dab stamping* (mask) vs. *ribbon extrusion* (quad strip) | `AutoBrushMask` + `dab_grid_bounds` (pixel); a new quad-strip rasterizer (ribbon) |
| **B. Pigment / colour** | what the ink becomes where it paints: lerp / AlphaDarken, spectral K-M, PBM | `ColorMixMode` (ADR-0005), shared by every engine |
| **C. State** | stateless / per-stroke carry (loaded paint) / persistent simulation | stateless (pixel, ribbon) / `smudge_color` (colorsmudge) / wetness grid (watercolor) |

Rule of thumb: **new engine only when A changes (new geometry) or C gains
persistent state.** A change of *ink appearance* (B) is a `ColorMixMode`
plus a preset.

### 2. Where each medium fits

- **Ribbon brush** — an engine, because **A** changes: it does not stamp
  dabs; it extrudes a cross-section (a textured strip) along the path. It is
  **stateless per stroke** and fits the `PaintOp` seam. It is a CSP-family
  paint op (preset id `ribbon`), a sibling module
  `crates/brush-engine/src/paintops/ribbon.rs` + one `registry()` entry
  (ADR-0006). It reuses the crate's `CurveOption`/sensors and the stroke
  smoothing, not the dab mask. Implemented later (not by this ADR).

- **Gouache** — **not an engine; a preset** over pixel/ribbon: opaque build-up
  (`AlphaDarken`, high opacity) + pigment mixing inside the loaded paint
  (`ColorMixMode::Pbm`) + little canvas pickup (low `mix_per_dab` sampling /
  small `mix_sample_scale`). Almost everything already exists in
  `PixelBrushParams`.

- **Oil (flat)** — **not an engine by name**: it is the planned faithful
  **colorsmudge** (ADR-0002) driving `ColorMixMode` (K-M) for the drag/mix,
  with a directional `TexturePattern` (bristle streaks) plus `MaskedBrush` for
  the bristles. This is a preset + the colorsmudge port, not a new engine.

- **Oil (impasto / relief)** — the one case that needs something new: it has a
  per-pixel **height** channel that catches light. `Surface` is `Rgba`-only
  today, so this is a compositor concern (an extra channel + relighting), the
  same category as watercolor — **deferred**, ADR of its own when it starts.
  Do not improvise a height channel inside a paint op.

- **Watercolor** — unchanged from ADR-0008: a **stateful simulation
  subsystem** (wetness, pigment transport, drying, pooling/tide lines) on a
  persistent grid, deferred and separate from the stateless mixing. The
  artist-facing colour model reuses `color::spectral` (compressed 7-coefficient
  form) and its CPU oracle, per that ADR.

### 3. What is genuinely reused

- The `PaintOpFactory`/`registry()` seam (ADR-0006): any new mechanism enters
  as one module + one registry entry.
- `ColorMixMode` (`None`/`Spectral`/`Pbm`, ADR-0005): the shared pigment axis
  for ribbon, colorsmudge and any gouache/oil preset.
- `CurveOption`/`SensorData` and `StrokeSession` smoothing: free for any engine.
- The per-stroke carry pattern of `colorsmudge` (`smudge_color`): the model for
  oil's loaded paint.
- `MaskedBrush` + procedural `Texture`: the cheap path to bristle appearance,
  without a brush-tip image (`.gbr` stays pending per ADR-0002).

### 4. What to avoid

- **An engine per media name.** In Krita itself, oil and gouache are *presets*
  over Color Smudge/Pixel with a bristle tip + texture + smudge — not separate
  engines. Following that keeps ADR-0002's "one port per *paint op*".
- **Stuffing gouache/oil fields into `pixel.rs`.** Same rule as ribbon: a
  sibling module, never a branch in the dab hot loop.
- **Ad-hoc per-pixel channels** (height, granulation, wetness) without a
  compositor plan. That is an architecture decision (its own ADR), as ADR-0008
  did for watercolor — not something improvised inside a paint op.

### 5. Order

1. **Ribbon** — geometry engine (module `ribbon.rs`, own golden test).
2. **Faithful colorsmudge** (already on the ADR-0002 roadmap) + wiring
   `ColorMixMode` into the per-pixel composite — this unblocks **flat oil** and
   **gouache** as presets, with no new engine.
3. **Bristles** — directional `TexturePattern` + `MaskedBrush` (cheap, reuses
   what exists).
4. **Impasto/relief** — its own ADR for a height channel in the compositor,
   deferred like watercolor.

### 6. Live preview note

The "live preview" seen in Moko is stateless stroke-sample preview, and
Crita's own last-stroke re-render (landed in `app.rs`: the last finished stroke
is replayed with the current brush when a parameter changes) follows the same
principle. It is **not** an argument for GPU or for a stateful engine; it is
deterministic replay over the CPU engine.

## Consequences

- (+) Media requests map onto a fixed vocabulary: "is this A, B or C?" decides
  engine vs. preset before any code is written.
- (+) Prevents the brush engine from fragmenting into a module per paint name,
  and keeps the dab hot path clean.
- (+) Ribbon is unblocked to start as a sibling `PaintOp`; gouache/flat oil
  become presets once colorsmudge + `ColorMixMode` composition land.
- (−) Impasto and watercolor are explicitly deferred subsystems (extra
  channels / simulation grids), with their own ADRs and CPU oracles before
  production — real cost, not a shortcut.
- Reversible: this is direction, not a rigid contract; each item is its own
  measurable task.
