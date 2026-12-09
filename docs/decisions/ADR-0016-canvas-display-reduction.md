# ADR-0016: Canvas display reduction (Engine First)
- Date: 2026-12-05 | Status: Accepted (fase 1 no working tree) | Related: ADR-0002, ADR-0007, ADR-0014, ADR-0015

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
