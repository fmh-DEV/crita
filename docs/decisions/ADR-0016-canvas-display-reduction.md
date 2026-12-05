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

### Fase 2 — adapter para o craft

- implementar `craft::ui::canvas::RasterSource` sobre o snapshot do `Image` do
  Crita: `size`, `revision`, `damage(since)`, `read(region, factor, out)`;
- `read` delega para `reduce_by_factor` (nunca reduz no widget) e converte
  straight → premultiplied sRGBA, que é o contrato do `RasterSource`;
- o `damage` usa as mesmas marcas do stroke (`DirtyRect`), passadas por
  `snap_to_cells`.

### Fase 3 — adotar o canvas do craft

- o painel CANVAS deixa de ser `egui::Ui` e passa a hospedar
  `craft::ui::canvas::Canvas`/`CanvasSpace` + `RasterDisplay`;
- o display escolhe o `factor` (power-of-two, como `texture_factor` do craft)
  e o detail plan; o nosso `RasterSource` só responde `read`;
- input do stroke passa pelo tool host do craft; `PenSample` continua vindo de
  `crates/input` (pressão/tilt) — é o spike caro (ADR-0007);
- aposentar o `TextureHandle`/`display` local.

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