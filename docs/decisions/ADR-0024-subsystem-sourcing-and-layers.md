# ADR-0024: Subsystem sourcing (PhotoCraft / Krita / Crita-native) and the layer-system blueprint
- Date: 2026-12-12 | Status: Accepted (architectural direction; no code added by this ADR)
- Related: ADR-0007, ADR-0018, ADR-0019, ADR-0020, ADR-0022, ADR-0023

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

- **layer ergonomics** for comic production. In particular *Clip to Layer
  Below* (chosen deliberately over Krita's group *Inherit Alpha*, matched to
  CSP's mental model);
- **Panel / Frame folders** (page/layout structure);
- **parametric Screentone layers** (LPI / angle / dot evaluated at
  display/export, not baked into a raster);
- **Reference Layer** (a guide for fill/colorize, excluded from export);
- **monochrome / 1-bit layers** for crisp line art;
- **page and script management**.

The test is CSP's workflow, not Krita's or PhotoCraft's.

### 2. Layer-system blueprint (direction for when it is implemented)

- **Structure & commands (`crita-engine` / a future document crate):** a node
  tree identified by `LayerId` (raster, group, frame/panel, screentone,
  reference). Mutated **only** through `Journal` commands — `AddLayer`,
  `RemoveLayer`, `ReorderLayer`, `SetLayerOpacity`, `SetBlendMode`,
  `SetLayerClip`, `ToggleReference`, `NewPanel`, … — so undo/redo, scripting
  and MCP all read the same deterministic log (ADR-0019).
- **Memory & undo for comic pages (A4/B4, 300–600 DPI):** sparse **tile**
  storage (e.g. 64×64 or 256×256) shared with `Arc` copy-on-write, instead of
  copying whole flat buffers per layer into history. A tile is cloned only when
  written; an undo snapshot is a set of `Arc` handles, not gigabytes.
- **Compositor (`crita-render`):** CPU oracle with the Krita blend-mode math
  (§1.B) and incremental updates by dirty rects / dirty tiles. GPU acceleration
  (ADR-0022) is a later, pixel-identical optimization measured against this
  oracle.

### 3. Quick decision table

| Subsystem | Source | Why |
|---|---|---|
| Tablet input | **PhotoCraft pattern** (`crates/input`) | cross-platform plumbing |
| Undo / commands / dock | **PhotoCraft / `craft-libs`** | deterministic Journal, craft UI |
| Codecs `.kra` / `.psd` / `.abr` | **PhotoCraft codecs** | file plumbing adapters |
| Blend modes / masks | **Krita** (golden) | painter-visible pixel math |
| Fill / Close Gap / Colorize | **Krita** (golden) | painter-visible algorithm |
| Panels / Screentone / Pages / Clip-to-below | **Crita-native** (CSP) | comic workflow neither source has |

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
  layer tree and undo; tiles + `Arc` keep A4@600 comic pages tractable.
- (−) The comic-specific layers (Panels, Screentone, Reference, Clip-to-below,
  1-bit) must be **designed from scratch** — real design cost, not a port. Each
  is its own task with its own spec.
- (−) Fidelity work (blend modes, fill) still needs the Krita oracle + golden
  tests before it is trusted.
- Reversible: this is direction, not a rigid contract; each subsystem is its
  own measurable task.
