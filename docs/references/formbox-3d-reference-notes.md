# FormBox 3D reference panel — future UX reference

Reference: FormBox — <https://artdevbox.com/#/tool/formbox>.

Status: **future UX/feature reference only** — nothing here is implemented yet.
This note records what the tool offers and how it maps onto Crita, to be
revisited **after** the core is stable (layers and the `wgpu` pipeline). It is
a design target, not a commitment or a spec.

## What FormBox shows, and what to carry into Crita

### 1. A light, dockable 3D reference panel beside the canvas

- A **lightweight reference panel** docked next to the canvas via `craft::dock`
  (ADR-0007/ADR-0018), not a full 3D application.
- Its job is to help **painting and studying light/shape**: a reference the
  artist looks at while drawing, without importing the complexity of dedicated
  3D software (rigging, animation, full material authoring, etc.).
- It follows the `craft` panel idioms: open/close/move like any dock panel,
  matching the rest of the UI.

### 2. A quick library of forms and models

- **Primary shapes**: sphere, cube, cylinder, cone, planes — the basic forms
  for studying light, value and form.
- **Busts / the Asaro head**: standard head studies for portrait and comic
  character work.
- **Imported models** through `AssetKind::Model3D` (`crates/assets/src/kind.rs`:
  `.obj` / `.gltf` / `.glb`) — the asset catalog already classifies these under
  the `3D/Models` virtual folder; the panel would just consume them.

### 3. Direct camera and real-time lighting controls

- **Camera**: orbit / pan / zoom / FOV, driven directly (no menu diving).
- **Lighting in real time**: primary light direction, intensity, a
  fill/ambient light, and a **values / grayscale mode** to check the tonal
  read — the same "does this read at a glance?" test the artist applies to a
  painting.

### 4. Stylus / touch-first interaction

- Interaction is designed for **pen and touch** (ADR-0026): dragging directly in
  the viewport (orbit/pan) **without depending on complex mouse + keyboard
  shortcuts**; large, comfortable targets; selection on primary contact.
- Future option: a **snapshot / reference projection or guide** so a pose or
  light study can be captured into the document for study or as an underlay,
  rather than requiring the 3D panel to stay open.

## Architectural limits when it is implemented

- Rendering lives in its **own panel/module on top of `wgpu`**, isolated from
  the rest of Crita. It must **not** pollute `crita-brush-engine`,
  `crita-engine`, or the painting **hot path** (the pen-to-pixel latency
  budget). The paint pipeline never waits on the 3D panel.
- It consumes model assets through `crita-assets` (`AssetKind::Model3D`,
  `.obj`/`.gltf`/`.glb`); it does not introduce a second asset system.
- It is a reference surface, not a document layer: nothing from it enters the
  layer tree or export until (if ever) an explicit snapshot/guide promotion
  lands, mirroring how thumbnail promotion works elsewhere.
- Deferral is deliberate: this is post-stabilization work (layers + `wgpu`
  pipeline solid first), so the core does not grow a 3D renderer prematurely.

## Notes and guardrails

- Keep it a **reference aid**, not a 3D editor — copy the *useful* part
  (fast form/light study beside the canvas), not the whole feature set.
- Stylus-first controls (ADR-0026) are a requirement, not a nicety: no feature
  should need a hidden mouse+keyboard chord.
- Stay out of the paint hot path entirely; the 3D viewport is its own
  `wgpu`-backed panel.
