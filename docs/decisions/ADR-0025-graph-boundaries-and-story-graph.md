# ADR-0025: Graph boundaries — in-memory structures vs. the Grafeo graph database (Phase 4 story graph)
- Date: 2026-12-12 | Status: Accepted (architectural direction & boundary for Phase 4; no code or dependencies added by this ADR)
- Related: ADR-0001, ADR-0004, ADR-0007, ADR-0018, ADR-0019, ADR-0022, ADR-0024

## Context

Crita's roadmap (ADR-0022, Phase 4) foresees an **integrated scripting** flow
tied directly to pages, panels and dialogue, with a **bidirectional
writer ↔ artist** collaboration (references, links, images, annotations and
feedback with sketches).

While studying alternatives to Krita's data store (often associated with SQL),
the idea came up to adopt **Grafeo** (`https://grafeo.dev/` — an embeddable
graph database in pure Rust, `v0.6.x`, Apache-2.0, GQL/Cypher/RDF and HNSW
vector search) to model *almost everything* as a graph: layers, undo/redo,
engine-internal state and the script/project.

**Factual clarification about Krita.** Krita does **not** use SQLite for the
layer tree, pixel tiles, the compositor, or the undo/redo stack. The SQLite in
Krita (`KisResourceLocator` / `resourcecache.sqlite`) indexes **only the
on-disk resource catalog** (brushes, tags, gradients, palettes, bundles) — the
same role Crita's current `crates/assets` plays. All painting, compositing and
history live in plain **in-memory structures**. So "Krita uses SQL" is a
misreading of what is only a resource index.

What is genuinely needed is a clear line between **graphs as in-memory data
structures** and an **embedded graph database**, so as not to introduce
latency, allocation or premature coupling into the drawing core.

## Decision — Rigid boundary: in-memory structures vs. graph database (Grafeo)

### 1. Where Grafeo (or any database) must **NOT** enter

1. **Real-time layer tree, compositor and the paint hot path.**
   The pen-to-pixel contract (< ~30 ms) and *zero allocation per dab*
   (ADR-0001, ADR-0022) require nanosecond access and compile-time static
   typing. Even in pure embedded Rust, a graph database entails a
   query parser/executor, MVCC, WAL and serialisation. **Correct solution:** an
   in-memory layer tree of typed Rust structs (`LayerNode`, IDs via
   `SlotMap`/`Vec`) with sparse tile storage shared through `Arc`.
2. **The undo/redo stack.**
   The deterministic command `Journal` in `crates/engine` (ADR-0019) plus
   copy-on-write tiles via `Arc` is lean, predictable and free of database
   transactional overhead.
3. **Engine layer dependencies** (Reference layers, Clone layers, Screentones
   tied to panels, non-destructive filters in cascade).
   The math model is an **in-memory DAG in pure Rust** to resolve the
   topological order of re-rendering and dirty-rect propagation — **no**
   queries, no persistence.
4. **Maturity and coupling risk.**
   Grafeo is still `0.6.x`. Coupling the painting engine's foundation to a
   young database imports API-breakage risk and compile weight for problems
   that a few dozen lines of Rust structs solve better.

### 2. Where Grafeo (and graphs) **shine** — outside the paint loop

1. **The Phase 4 editorial & collaborative brain (Script ↔ Art, Writer ↔ Artist).**
   A comic/manga project has rich many-to-many relations that are awkward in
   SQL tables but native in a property graph:
   - **Writer → Artist:** the writer writes scenes/beats/dialogue
     (`ScriptSpan`), tags entities (`@Character`, `#Location`, `#Prop`),
     attaches **references** (local images, URLs/links, moodboards) and notes
     tied directly to a `Page` / `Panel`. The artist sees it all in the context
     of the panel they are drawing.
   - **Artist → Writer:** the artist replies in the same graph by linking
     **feedback annotations and sketches** (thumbnails, redlines, alternative
     framing/layout) to specific script spans, panels or references, with
     status tracking (`open`, `needs_writer`, `needs_artist`, `resolved`).
   - **Conceptual node/edge model:**
     - **Nodes:** `Chapter`, `Scene`, `ScriptSpan`, `Page`, `Panel`,
       `DialogueBalloon`, `Entity` (Character/Location/Prop), `Reference`
       (Image/URL/Note), `SketchFeedback` (light image/layer path + status +
       author), `AssetRef` (palettes/presets tied to scenes/characters).
     - **Edges:** `CONTAINS`, `BINDS_TO`, `APPEARS_IN`, `REFERENCES`,
       `FEEDBACK_ON`, `ANNOTATES`, `USES_PALETTE`, `USES_PRESET`.
   - **Typical production queries:** *"On which pages/panels does Character A
     appear?"*, *"Which panels still have no dialogue balloons bound to the
     script?"*, *"Which references or feedback sketches await writer review in
     Chapter 3?"*, *"Which palette is associated with this night scene?"*.
   - **Extras aligned with Grafeo:** embedded vector search (HNSW) for
     semantic search over notes/references, and future exposure via MCP/agents
     for script continuity — always **outside the paint loop**.
   - **UX reference for the writer ↔ artist flow:** the
     [`docs/references/script-thumbnail-workflow.png`](../references/script-thumbnail-workflow.png)
     image and its notes in
     [`docs/references/script-workflow-notes.md`](../references/script-workflow-notes.md)
     (photo of a printed script with margin thumbnails bound to `Page`/`Panel`/
     `ScriptSpan` and stable numbering linking `ScriptSpan` ↔ `DialogueBalloon`).
2. **Optional evolution of the asset catalog (`crates/assets`).**
   If a flat in-memory index is not enough later, a graph naturally models
   resource dependencies (`Preset → uses → BrushTip + Texture + Gradient`,
   `Tag`, `Bundle`, `Style`) — a more expressive replacement for the role
   SQLite plays in Krita, without touching `brush-engine`.

### 3. Critical collaboration requirement: mergeable source of truth vs. rebuildable index

To avoid a sync trap between writer and artist:

- As writer and artist work on the same project (via Git, Syncthing or shared
  folders), **a single binary database file (WAL/proprietary storage) must NOT
  be the only source of truth**, because it cannot be three-way merged.
- **Mandatory pattern when Phase 4 is implemented:**
  1. **Portable/textual files on disk as the canonical source:** the script in
     structured text with stable IDs per scene/block; sidecars or light text
     logs (TOML/JSON) for links, annotations and status; plus the
     image/sketch files (`feedback/*.png` or a light document) in the project
     folder.
  2. **Grafeo as the embedded projection/index/query engine (rebuildable):**
     from those portable files, the database indexes and keeps the graph ready
     for instant traversal, UI backlinks and pending-item filters.
- **Dedicated crate isolation (future):** when Phase 4 starts, Grafeo enters
  isolated in its own crate (e.g. `crates/story-graph`), behind a
  repository/query trait, keeping `brush-engine`, `render`, `engine` and the
  future `layers` fully decoupled from it. Per ADR-0004, no such crate is
  scaffolded now.

### 4. Summary table

| Subsystem | Lives in | Structure | Grafeo? |
|---|---|---|---|
| Layers & tree | `crita-engine` / future layer crate | typed `LayerNode` tree (`SlotMap`/`Vec`) | **No** — nanosecond access, static typing, hot path |
| Compositor / render | `crita-render` | CPU oracle + dirty rects/tiles | **No** — must be allocation-light, oracle-testable |
| Do / Undo | `crita-engine` `Journal` | deterministic command log + `Arc` CoW tiles | **No** — lean, no transactional overhead |
| Layer dependencies (Reference/Clone/Screentone) | engine / layers | in-memory DAG in pure Rust | **No** — topo order + dirty propagation, no queries |
| Asset catalog | `crates/assets` (now) / maybe graph later | flat index today; graph-modelable | **Maybe** — optional, behind the assets API |
| Story / Script ↔ Art collaboration & feedback | future `crates/story-graph` | property graph (Grafeo) over portable files | **Yes** — many-to-many, backlinks, vector search, outside the paint loop |

## Consequences

- (+) Protects the hot path (< 30 ms) and keeps `brush-engine` and the future
  `layers` simple, fast and free of a young external dependency.
- (+) Positions Crita with a Writer ↔ Artist collaborative flow that is unique
  in the OSS comics ecosystem.
- (+) Avoids binary corruption/merge conflicts in Git/sync thanks to the
  split between the canonical textual source and the rebuildable Grafeo index.
- (−) Requires keeping the on-disk canonical files and the graph index in sync
  once Phase 4 is built.
- Reversible: since Grafeo stays behind an isolated crate/interface, it can be
  tested, swapped or removed without affecting the paint engine or the page
  documents.
