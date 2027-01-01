# ADR-0016: Canvas display reduction (Engine First)
- Date: 2026-12-05 | Status: Accepted (rev. 2026-12-31 — implementado em crita-render e crita-render-wgpu) | Related: ADR-0002, ADR-0007, ADR-0014, ADR-0015

> Nota de revisão (2026-12-31): `reduce_by_factor` vive em `crates/render/` (oráculo CPU) e o
> compositor/display em GPU vive em `crates/render-wgpu/` (tiles `Rgba16Float` esparsos).

## Context

Com fit-to-view < 1 o canvas é minificado na janela (no dump: 2048×1280 no
buffer para ~688×430 físicos, ~0,337×). O `TextureOptions` do egui não resolve:
o backend wgpu ignora `mipmap_mode` (só o egui_glow o implementa). O bilinear
comprime a rampa de AA de ~4 px do buffer em ~1 px com saltos de dezenas de
níveis — o serrilhado que aparece na tela, apesar do buffer estar correto.

O craft já tem a peça de exibição: `craft::ui::canvas::RasterDisplay` +
`RasterSource::read(region, factor, out)`, com textura reduzida por fator,
cache por `Revision`/damage, sharp a partir de 100 % e filtrado abaixo, detalhe
por zoom e checkerboard. O PhotoCraft usa exatamente isso
(`crates/ui-egui/src/canvas/raster_source.rs` → `render_reduced_by`).
Porém `RasterDisplay` exige `Cx` + `CanvasSpace` (`canvas_space(&cx.env)`); o
painel CANVAS do Crita hoje é `egui::Ui` puro via `DockPanels`. Não é drop-in.

## Decision

1. **A redução é composição, não widget.** Ela mora no core, em
   `crita-render`, e é o oráculo que o compositor wgpu terá de reproduzir.
   O widget/view nunca reduz pixels.
2. **O canvas de exibição alvo é o do craft** (`CanvasSpace` +
   `RasterDisplay` + um `RasterSource` do Crita), mantendo a golden rule 1:
   tipos craft ficam na borda da UI; o core não depende de egui/craft.
3. **Não implementar o display sampler dentro de `CanvasView` como solução.**
   Ele pode existir como experimento descartável para medir a rampa, mas não
   vira um segundo sistema de textura/cache/zoom.

### Fase 1 — concluída (working tree)

`crates/render/src/reduced.rs`:

- `PixelRect` half-open, com sinal (região pode passar da borda do documento);
- `reduce_by_factor(image, region, factor) -> Image`:
  - média de **área** em espaço premultiplied (evita halo/escurecimento em
    bordas AA/transparentes);
  - saída straight-alpha RGBA; o display compõe sobre branco/checkerboard;
  - células contam a partir da origem da região (não de múltiplos de `factor`
    no documento), clipadas à região; a última célula divide pelo número de
    pixels realmente dentro dela — igual a `render_reduced_by` do Krita;
  - pixels fora da imagem contam como transparentes (margem);
  - `factor = 1` é cópia; `factor` 0 é tratado como 1;
- `snap_to_cells(rect, origin, factor)`: expande um damage rect para células
  inteiras, para um update parcial dar exatamente o mesmo texel que a redução
  completa;
- 9 testes: cópia, média premultiplied, transparência sem escurecer, célula de
  borda, margem, damage snapped == recorte da redução completa, snap/clamp.

Ainda **não** há mudança de UI, nem do diff de Antialias do Claude em
`brush-engine/src/mask.rs`.

### Fases 2 e 3 — concluídas (working tree)

- `crates/ui-egui/src/canvas.rs`: `CanvasDamage` (revisão + log de damage em
  pixels lógicos, podado pelo que o display já leu) e `CanvasSource`, que
  implementa `craft::ui::canvas::RasterSource`. `read` delega para
  `crita-render::reduce_by_factor` (`factor × pixels_per_point` do buffer
  físico) e entrega `ColorImage` já composto sobre branco.
- o painel CANVAS agora é `craft::ui::canvas::Canvas` (view/zoom/pan/rulers do
  craft) com `RasterDisplay::new(...)` dentro do body; o `CanvasView` próprio
  e o `TextureHandle`/`upload`/`upload_all` foram removidos.
- o documento é medido em **pontos lógicos** (`CANVAS_W/H`); o buffer é físico
  (`× pixels_per_point`) e o `CanvasSource` faz a ponte. O ponteiro é mapeado
  por `CanvasView::to_doc × ppp` e o stroke do frame é pintado antes do
  display, então o dab aparece no mesmo frame (sem um frame de atraso).
- Space/middle-pan do craft não pintam; um pan no meio do traço fecha o
  stroke.

O **ToolHost** do craft também está ligado: dentro do body, depois dos
controles e antes do picture, `tool_pass(&body.env)` + `ToolHost::run` chamam
o `BrushTool` (`CanvasTool`) com o `ToolContext` deste pass. O `press`
inicia o traço, `drag`/`release` continuam/fecham e `cancel` fecha; a posição
vem de `ToolContext.space.view.to_doc(pointer.pos)` (sem “view do pass
anterior”). O `RasterDisplay` é mostrado depois, no mesmo pass. Pressão/tilt
continuam vindo do feed em `crates/input`; o `StrokeSmoother` do core ainda
não está ligado ao `BrushTool` (próximo passo, junto dos tool options).

### Fase 4 — compositor wgpu

- o compositor wgpu (ADR-0002) implementa o mesmo contrato de redução;
- o `RasterDisplay` pode usar `AppPaint`, como o `gpu_canvas` do PhotoCraft
  (texturas mipmapped/trilinear em device pixels); a paridade é testada contra
  o oráculo CPU (`reduce_by_factor`).

## Consequences

- O sintoma visual de serrilhado **não** é corrigido por um patch local agora;
  ele fica até a fase 2/3. Em troca, não nasce um segundo sistema de textura
  no widget e o caminho fica igual ao do PhotoCraft.
- O `CanvasView` atual continua com `TextureHandle` linear até a fase 3.
- Custo da fase 3 é o spike de `CanvasSpace`/tool host; a fase 1 já elimina a
  parte de pixel math desse risco.
- O averaging acontece no espaço codificado atual (sRGB). Quando o color
  management chegar, a média deve ser em linear; os golden tests de redução
  precisarão ser atualizados de forma deliberada.

## Verification

- `cargo test -p crita-render`: 9 testes.
- `cargo check --workspace`: OK.
- Referências: `craft-ui-canvas` (`raster/mod.rs`, `raster_source.rs`),
  `photocraft-compose::render_reduced_by`, ADR-0014/0015.
## Update 2026-12-09: DetailPlan por zoom (o "mip/detalhe" do craft)

Verificação no código do craft: o `RasterDisplay` **já ativa o `DetailPlan`
automaticamente** em `RasterDisplay::new` — `DetailPlan::in_view(view, bounds,
side, pixels_per_point)` roda por passagem, com `base = texture_factor(bounds,
side)` (redução por potência de 2 quando o documento excede o lado da textura)
e, ao ampliar, um recorte **1 texel/px** na região visível (o análogo do
`TrilinearFilterMode`/`HighQualityFiltering` do Krita). O `CanvasSource::read`
já responde por `(region, factor)` nos dois níveis.

Não há "duplo ppp": o crita cria a view com `CanvasView::points_per_unit(1.0,
ppp)` (=1/ppp) e o craft multiplica por `pixels_per_point` para obter
`device_zoom`, que volta a 1.0 a 100% (exato em 1x/1.5x/2x). O `DetailPlan` só
existe quando a base é reduzida (documento > lado da textura); num documento de
2048×1280 com side 8192 a base já é factor 1 e não precisa de detalhe.

Testes (`crates/ui-egui/src/canvas.rs`, `detail_tests`/`detail_ppp_tests`):
`DetailPlan` gerado ao ampliar documento reduzido (factor 1, região no
documento); `read(factor=1)` idêntico base/detalhe; `read(factor=4)` reduz e
preserva o gradiente; a codificação de ppp mantém `device_zoom` exato.

Limite: a textura do craft é RGBA8 (`egui::ColorImage`); RGBA16F (como o
`GL_RGBA16F` do Krita) exigiria trocar o canvas do craft (ADR-0018), então o
banding de rampa lenta é mitigado pelo dither determinístico no motor.

---

## Phase 1 tiled `wgpu` layer compositor (`crita-render-wgpu`) — landed

- **Crate boundaries (golden rules 1 & 2 preserved)**: new crate `crita-render-wgpu`
  depends ONLY on `crita-brush-engine`, `crita-render`, and `wgpu 30.0.2` (the exact
  same single `wgpu` package as `egui-wgpu` — verified in `Cargo.lock` and
  `cargo tree`; zero duplicate `wgpu`). `pollster` is a dev-dependency only (matching
  the version already in `Cargo.lock`). `crita-brush-engine` and `crita-render` stay
  100% CPU-only with zero `wgpu`/GUI dependencies; `crita-render` remains the oracle.
- **Tiled lazy layer textures**: `TILE_SIZE = 512`. Each non-empty layer lazily owns
  a `Texture2DArray` of `512x512` slices in `Rgba16Float` (8 bytes/texel — half the
  VRAM of `Rgba32Float`; shader uses `textureLoad` only so no float-filtering feature
  is required). Untouched array slices stay zero-initialized; fully transparent
  layers allocate zero GPU textures. `mark_layer_dirty` + `upload_dirty_tiles`
  uploads only dirty 512x512 tiles (single 240px dab on A4 uploads 1 tile / 2 MiB).
  Removing a layer drops its GPU cache via `retain` on current layer ids.
- **Zero-upload metadata changes**: opacity, visibility, blend mode, and z-order
  only update uniform buffers (`prepare_frame`) — `tiles_uploaded == 0`. One pass
  supports up to `MAX_GPU_LAYERS = 12` visible layers (12 `texture_2d_array` bindings
  under the default 16 sampled-texture-per-stage limit); documents with more active
  layers fall back cleanly to the CPU `CanvasSource` path for that frame.
- **WGSL math and sRGB handling**: exact port of `blend_pixel_with_op` for all 23
  `LayerBlend` modes (all 23 `BrushCompositeOp` variants; `op_code` keeps legacy
  `0..=5` and maps `Erase` to `6` with explicit destination-out in WGSL, `7..=22`
  for the rest) from transparent + paper fill (`v*a + (1-a)` over paper or the
  8x8 checkerboard when `paper = None`). Premultiplied box taps
  (`tap_n` 1/2/4) approximate `reduce_by_factor` when minified (ADR-0016/0020).
  Non-`sRGB` targets (`Rgba8Unorm`/`Bgra8Unorm`) receive gamma values directly
  (matching `egui_wgpu`'s `fs_main_gamma_framebuffer`); `*Srgb` targets receive
  `linear_from_gamma` values so the hardware OETF writes the exact sRGB result
  (matching `fs_main_linear_framebuffer`) — no double-gamma.
- **UI wiring and CPU fallback**: `CritaApp` enables GPU only when
  `cc.wgpu_render_state` is `Some` and `CRITA_CPU_COMPOSITOR=1` is unset. Display
  uses craft `RasterDisplay::painted` (`AppPaint`) wrapping an
  `egui_wgpu::Callback` (`CallbackTrait`), so pasteboard/checkerboard/border,
  brush cursor and all UI overlays keep drawing above the picture with craft's
  `CanvasView` pan/zoom/rotation/flip/aspect transform. `layers.rs`
  `recompose_display_rect`/`recompose_display_full` chokepoints skip CPU
  `self.canvas` recomposition while GPU is active, mark GPU dirty/upload work, and
  set `cpu_stale` flags. CPU `self.canvas` is synced lazily (`sync_cpu_canvas_mirror`)
  only for readers (`pick_at` eyedropper, diagnostic dumps); `OverlayMode`
  `overlay_projection_snapshot_for` computes a fresh CPU `composite_layers_rect`
  when `cpu_stale`. Headless `egui_kittest` (`wgpu_render_state == None`) uses the
  untouched CPU `CanvasSource` path. `CRITA_CPU_COMPOSITOR=1` forces CPU display
  (plus `set_runtime_enabled` toggle for tests).

### Measured GPU parity vs CPU oracle (Apple M2 Pro, Metal, `wgpu 30.0.2`)

- `Rgba16Float` tiles vs f32 `crita-render` composite + `over_white` (`Rgba32Float`
  readback): **max channel error `0.000294`** (budget `<= 2e-3`), also `0.000294`
  after a partial 140x40 incremental dirty upload crossing the 512 tile boundary,
  and **`0.000211`** after metadata-only opacity/blend/visibility/z-order changes
  with **`0` tiles uploaded**.
- 8-bit output vs CPU `over_white` (all within **1 LSB**, both vs CPU `as u8`
  truncation and round-to-nearest):
  - `Rgba8Unorm` and `Bgra8Unorm`: max **1 LSB**, **97.66%** byte-identical to round.
  - `Rgba8UnormSrgb` and `Bgra8UnormSrgb`: max **1 LSB**, **96.57%** byte-identical
    to round. (The 1-LSB tail is f16 tile storage crossing half-byte boundaries —
    visually identical, no gamma mismatch.)

### Measured GPU A4 bench (`2480x3508` x 5 layers, offscreen `Rgba8Unorm` full A4 pass, `device.poll` wait)

- Full initial upload (5 layers, 175 tiles, 331.9 MiB): **~301 ms** upload-only,
  **~332 ms** upload + first pass. (One-time CPU f16 packing + `write_texture`
  staging per layer; moving f16 conversion to GPU is a future optimization.)
- Single 240px dab: **1 tile (2 MiB)** uploaded in **~1.75 ms**; full A4 composite
  pass alone **~4.25 ms**; dirty upload + full pass **~6.12 ms**.
- **Layer opacity/blend toggle: `3.94 ms` GPU with 0 tile uploads**, vs
  `63.8 ms` CPU `a4_pipeline_bench` parallel full-A4 composite (and `347.9 ms`
  non-parallel CPU `crita-render` measured in the same bench run) — **~16x faster**
  than the 63.8 ms parallel CPU toggle.

Phase 1 limits: max 12 active visible layers per GPU pass (CPU fallback above),
f16 CPU packing on initial/large tile uploads, tap box filter at minified zoom
(parity asserted at 1:1 footprint), and display-path GPU integration exercised via
the `render-wgpu` offscreen tests rather than `egui_kittest` (which intentionally
runs on the CPU fallback).
