# ADR-0024: Subsystem sourcing (PhotoCraft / Krita / Crita-native) and the layer-system blueprint
- Date: 2026-12-12 · Rev. 2026-12-16 (layer-types, clipping model, UI ergonomics, non-goals) | Status: Accepted (architectural direction; no code added by this ADR)
- Related: ADR-0007, ADR-0018, ADR-0019, ADR-0020, ADR-0022, ADR-0023, ADR-0026 (pen/touch-first UI, decoupled commands)

## Context

[ADR-0020](ADR-0020-krita-fidelity-rules.md) fixed the split for the brush
engine: **PhotoCraft = architecture/engineering, Krita = render/math fidelity.**
As Crita moves to larger subsystems — the layer system, fill/selection,
cross-platform input, and the comic/manga tools — the *opposite* two risks
appear:

- **Translating Krita's C++/Qt literally** (`KisImage`, `KisNode`,
  `KisPaintDevice`, `KisTileDataStore`, the `projections`/signal graph of Qt)
  produces excessive complexity, fights Rust's ownership model, and does not
  fit the deterministic command `Journal` ([ADR-0019](ADR-0019-tool-state-and-setbrush.md)).
  The Krita hierarchy is a *means* to its pixel results, not the architecture
  Crita needs.
- **Copying PhotoCraft's ready-made models without a filter** imports
  **photo-editor** assumptions (photographic adjustment layers, smart objects,
  no lineart/manga tooling) and can inherit display shortcuts that are wrong
  for painting/comics.

ADR-0020 says *what to take* from each source for the brush engine; this ADR
generalizes that to **every** subsystem and fixes the direction for the future
layer system.

## Decision

### 1. Three-way sourcing rule

**A. From PhotoCraft / `craft-libs` — Rust infrastructure and engineering.**

Take the *plumbing* and the proven Rust patterns:

- document tree addressed by IDs; deterministic commands in the `Journal`;
  undo/redo as command replay (ADR-0019);
- tile storage with `Arc` copy-on-write, dirty rects and caching budgets;
- the UI dock (`craft-libs`, ADR-0007/ADR-0018) and the core/UI layering
  (no GUI types in core crates);
- native per-OS input (the `photocraft-tablet` pattern, mirrored in
  `crates/input`, ADR-0003);
- file codecs (`craft-kra`, `craft-psd`) as adapters.

**Do not** inherit: photo-editor-specific flows, nor its rendering
math/display shortcuts (ADR-0020 §3).

**B. From Krita — pixel math and visual fidelity.**

Take the *algorithms* that determine what the artist sees on the pixel:

- blend-mode formulas (`Normal`, `Multiply`, `Screen`, `Overlay`, `Color`,
  `PassThrough`, …), linearisation and compositing in `crita-render`;
- masks, selection algorithms, flood fill with gap closing, and the
  colorize-mask algorithm.

These are ported to **idiomatic Rust** over the CPU oracle (`crita-render`)
and validated with **golden tests** — never by translating Krita's C++/Qt
hierarchy line for line.

**C. Crita-native — comic/manga domain (inspired by Clip Studio Paint).**

Design from scratch what neither PhotoCraft nor Krita covers with the right
workflow for comics:

- **layer types and their priority:**
  - **v1 core:** `Paper` (a separate background/paper layer, hideable so exports
    stay transparent without soiling raster layers), `Raster`, `Group/Folder`,
    `Mask` (a raster mask attached to a layer), and `Reference` (a guide for
    fill/colorize, excluded from export).
  - **Comic stage (next, on the same tree):** `Frame/Panel` folders, parametric
    `Screentone` layers (LPI / angle / dot evaluated at display/export, not baked
    into a raster), and `1-bit / Monochrome` layers for crisp line art.
  - **Light comic effects (future):** prefer `Layer Color` (quick tinting for
    roughs) and `Border Effect` (automatic outline, CSP-style) over a heavy
    stack of Layer Styles.
- **single clipping/locking semantics (an ergonomic decision):** Crita adopts
  **only `Clip to Layer Below` + `Alpha Lock (α)`**. It deliberately **has no
  `Inherit Alpha`** (Krita's per-group model) alongside `Clip to Layer Below`
  (CSP's model): both on the same row are redundant, ambiguous in compositing
  order, and visually noisy for pen/touch use (ADR-0026). Clipping to a
  `Group/Folder` already covers clipping over multiple layers below.
  - **Row feedback:** a layer with `Clip to Layer Below` shows indentation plus a
    vertical bar / link indicator to its base layer (CSP pattern).
- **Layer-panel ergonomics (`craft-libs` + ADR-0026):**
  - **lean top bar:** a `Blend Mode` selector, a single **`Opacity`** slider
    (see the `Fill` non-goal below), and clear status/lock controls (`Clip`,
    `Reference`, `Lock Alpha`, `Lock Pixels`, `Lock Position`, `Lock All`), with
    `Alpha Lock` kept in sync with the row toggle.
  - **lean, pen/touch-first tree row (ADR-0026):** visibility (eye), thumbnail,
    name + a discreet type badge (`Ref`, `Tone`, `1-bit`, `Frame`), and at most
    **two direct toggles on the row** (**`α` Alpha Lock** and **`Clip`**), with
    comfortable targets for stylus/touch and selection on primary contact (no
    hover or mandatory double-click).
  - **panel decoupling in `craft::dock`:** **`Undo History`** is not an embedded
    tab inside the Layers widget; it is a separate dockable panel reading the
    same `Journal` (ADR-0019).

The test is CSP's workflow, not Krita's or PhotoCraft's.

### 2. Layer-system blueprint (direction for when it is implemented)

- **Structure & commands (`crita-engine` / a future document crate):** a node
  tree identified by `LayerId` (paper, raster, group, mask, reference,
  frame/panel, screentone). Mutated **only** through `Journal` commands —
  `AddLayer`, `RemoveLayer`, `ReorderLayer`, `SetLayerOpacity`, `SetBlendMode`,
  `SetLayerClip`, `ToggleReference`, `NewPanel`, … — so undo/redo, scripting
  and MCP all read the same deterministic log (ADR-0019). `Undo History` is a
  dockable panel over this same `Journal`, not a Layers sub-widget.
- **Memory & undo for comic pages (A4/B4, 300–600 DPI):** sparse **tile**
  storage (e.g. 64×64 or 256×256) shared with `Arc` copy-on-write, instead of
  copying whole flat buffers per layer into history. A tile is cloned only when
  written; an undo snapshot is a set of `Arc` handles, not gigabytes.
- **Compositor (`crita-render`):** CPU oracle with the Krita blend-mode math
  (§1.B) and incremental updates by dirty rects / dirty tiles. GPU acceleration
  (ADR-0022) is a later, pixel-identical optimization measured against this
  oracle.

### 2.1 Explicit non-goals & deferrals (what not to copy)

These are deliberate omissions, not gaps — recorded so they are not
reintroduced by accident:

- **No `Inherit Alpha` beside `Clip to Layer Below`** — a single CSP-style
  clipping model (see §1.C).
- **No separate `Fill` slider beside `Opacity` in v1.** Without `Border Effect`
  / Layer Styles or blend modes that treat *fill opacity* differently, `Fill`
  and `Opacity` are mathematically identical; `Fill` is introduced only if/when
  layer effects make the distinction real for the artist.
- **No `Channels` / `Paths` tabs welded to the Layers panel, and no full
  Photoshop-style Layer Styles (`fx`) in the initial core.** This keeps `§1.A`
  (no photo-editor flow) and keeps `crita-render` lean.
- **Deferred to post-v1 (large-document quality of life):** filtering the layer
  tree by `Kind`, `Compositions` (Krita-style visibility snapshots), and basic
  photographic adjustment layers (`Hue/Sat`, `Gradient Map`) — to be evaluated
  after the CoW-tile + `dirty rects` base is solid.

### 3. Quick decision table

| Subsystem | Source | Why |
|---|---|---|
| Tablet input | **PhotoCraft pattern** (`crates/input`) | cross-platform plumbing |
| Undo / commands / dock | **PhotoCraft / `craft-libs`** | deterministic Journal, craft UI |
| Undo History panel | **PhotoCraft / `craft-libs`** (dockable over `Journal`) | decoupled panel, one command log |
| Codecs `.kra` / `.psd` / `.abr` | **PhotoCraft codecs** | file plumbing adapters |
| Blend modes / masks | **Krita** (golden) | painter-visible pixel math |
| Fill / Close Gap / Colorize | **Krita** (golden) | painter-visible algorithm |
| Panels / Screentone / Pages / Clip-to-below / Paper / Reference | **Crita-native** (CSP) | comic workflow neither source has |
| Clipping / opacity model | **Crita-native** (single `Clip` + `Opacity`) | no `Inherit Alpha`, no v1 `Fill` |

### 4. Two-question rule of thumb

1. **“Does the artist see or feel this on the pixel?”** → the **Krita** math
   (with a golden test) or **Crita-native** comic/CSP design — **never** a
   PhotoCraft shortcut.
2. **“Is this plumbing of systems in Rust?”** → the **PhotoCraft / `craft-libs`**
   pattern — **never** a literal C++/Qt translation of Krita.

## Consequences

- (+) A single, testable rule decides where each new subsystem comes from, so
  Krita's C++ hierarchy and PhotoCraft's photo assumptions do not leak in by
  accident.
- (+) Keeps the command `Journal` (ADR-0019) as the one source of truth for the
  layer tree and undo; tiles + `Arc` keep A4@600 comic pages tractable. `Undo
  History` rides the same `Journal` as a dockable panel, not a Layers sub-tab.
- (+) One clipping/opacity model — `Clip to Layer Below` + `Alpha Lock`, a single
  `Opacity`, no `Inherit Alpha`, no v1 `Fill` — cuts compositing-order ambiguity
  and keeps the panel lean for pen/touch (ADR-0026). A separate `Paper` layer
  keeps transparent exports clean without touching raster layers.
- (−) The comic-specific layers (Panels, Screentone, Reference, Clip-to-below,
   Paper, 1-bit) must be **designed from scratch** — real design cost, not a
  port. Each is its own task with its own spec.
- (−) Fidelity work (blend modes, fill) still needs the Krita oracle + golden
  tests before it is trusted.
- Reversible: this is direction, not a rigid contract; each subsystem is its
  own measurable task. The non-goals in §2.1 can be revisited if a concrete
  artist need appears (e.g. `Fill` once layer effects exist).
