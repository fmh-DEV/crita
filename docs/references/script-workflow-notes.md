# Script ↔ thumbnail workflow — visual reference for Phase 4

Reference image: [`script-thumbnail-workflow.png`](script-thumbnail-workflow.png)
(composite of four photos of a printed comic script, *Daredevil #23*).

Status: **future UX reference only** — nothing here is implemented yet. This
note records what the photos show so the Phase 4 work (integrated
script writer ↔ artist flow, ADR-0022 and ADR-0025) starts from a concrete,
tested-by-hand layout instead of a guess.

## What the photos show

A printed script page with three parallel columns on the same sheet:

1. **The written script** — scene/panel descriptions ("PAGE FIVE", "PANEL TWO:
   …", "FINAL PANEL: …") and dialogue/SFX lines (`DAREDEVIL:`, `FOGGY:`,
   `SFX:`), each on its own line.
2. **Margin thumbnails** — small pencil sketches (roughly 2–4 cm) drawn
   **in the margin directly next to** the panel description or dialogue line
   they belong to. The artist does not open a final canvas: they sketch a tiny
   framing/layout idea in-place, while reading the text line it refers to.
3. **Numbered calls** — each dialogue/SFX line carries a small circled number
   (`1`, `2`, `3`, …) linking it to its counterpart in the thumbnails, so the
   reading order in the roughs is unambiguous without re-typing any text.

The sheets are held and flipped with a pen in hand: the whole loop runs on
paper, text and rough sketch side by side.

## Points to carry into Phase 4

### 1. Mini-canvases (*thumbnails*) bound to `Page`, `Panel` and `ScriptSpan`

- Each `Page`, `Panel` and `ScriptSpan` gets its own small drawing surface
  shown **in the script margin**, next to the text it describes.
- They are drawable with the pen **without opening the final high-resolution
  canvas**: low-cost preview strokes, no full-document render, no layer stack
  from the page document — a lightweight sketch surface typed to the node it
  annotates.
- They are part of the writer ↔ artist loop (ADR-0025 node model): a
  `ScriptSpan` / `Page` / `Panel` owns its thumbnail as an attached `Sketch`.

### 2. Stable numbering of dialogue/SFX (`ScriptSpan` ↔ `DialogueBalloon`)

- Every dialogue and SFX line has a **stable number** (the circled digits in
  the photos). The number is the join key between a `ScriptSpan` and its
  eventual `DialogueBalloon` (ADR-0025 edge `BINDS_TO`).
- The artist marks reading order in the roughs by **referencing the number**,
  never by re-typing the line's text: renames or edits in the script keep the
  number, so the thumbnails stay bound to the right line.
- Later, binding a balloon to a number links the real balloon back to the
  script line (and vice versa), preserving the writer ↔ artist round trip.

### 3. Promoting the page thumbnail to the final document

- The page-level thumbnail can be **promoted to the page document as a
  reference layer / panel guide**: the rough framing becomes a guide underlay
  for the final art, so the artist draws the finished page over the same
  composition they sketched in the margin.
- Promotion is a one-way copy at the artist's request (the thumbnail itself
  stays as the margin sketch), keeping the script-side rough and the
  document-side guide linked but distinct.

## Notes and guardrails

- The thumbnails live outside the paint hot path: they are sketches attached
  to the story graph (ADR-0025), not part of the final compositor until
  promoted.
- Numbering must be **stable across edits** — that is the whole point of the
  paper workflow above; never renumber silently.
- The layout follows the photos: text column + margin sketches + jump numbers
  on one surface, so the pen loop never requires switching context.
