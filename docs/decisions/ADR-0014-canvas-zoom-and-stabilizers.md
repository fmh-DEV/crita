# ADR-0014: Canvas zoom/downsampling and Krita stabilizers (next steps)
- Date: 2026-12-04 | Status: Superseded by ADR-0016 and ADR-0017 (implemented; rev. 2026-12-31) | Related: ADR-0013, ADR-0003, ADR-0016, ADR-0017

## Context

Traços com pincel grande (size ≥ 60) num canvas de 1024 parecem "serrilhados".
A investigação com dumps do próprio app (`CRITA_DUMP=1` grava
`target/tmp/crita-canvas.ppm` e `target/tmp/crita-window.ppm` a cada traço; há também o
botão "Save diagnostic dump" no Tool Settings) mostrou:

- Canvas: a borda tem AA de ~6 px (`255→251→218→142→83→46→28→20`) e o
  contorno medido em 60 linhas seguidas anda 250→252, segunda diferença 0/1.
- Framebuffer da janela (2880×1800): a mesma rampa de 6 px. Não é upload
  parcial nem filtro nearest.
- O que aparece é o **raster em ~1:1**: 96 px num canvas de 1024 exibido a
  ~0,88×. No teste do Krita, 390 px num canvas de 3500 aparecem a ~0,2×; o
  downscale 5× esconde o degrau de 1 px. É comparação de zoom, não de engine.
- Tip **elipse (Shape Circle + Ratio < 1)** e **tip retangular com Rotation**
  (chisel) amplificam o efeito: o envelope de stamps discretos tem facetas
  maiores que um círculo.
- A pressão/tilt eram constantes por segmento e saltavam na amostra seguinte:
  com Size por pressão isso vira degraus de largura. Já corrigido: o dab
  interpola pressão/tilt ao longo do segmento (`KisPaintInformation::mix`),
  via `StrokeMetrics::last_sample` + `register_dab_angled`.

O stabilizer de app (quadrática por pontos médios) foi **removido a pedido**
para isolar o problema; ele não era a causa. A implementação está no
histórico (`f57f54a`) e o ADR-0013 registra a pausa.

## Decision (propostas, ainda não implementadas)

1. **Zoom/fit com downsampling suave no canvas** (a correção principal para
   o look do Krita). Opções:
   - manter uma textura de exibição na resolução física do painel e
     atualizá-la por dirty-rect com box filter; ou
   - mipmaps (o backend wgpu atual não gera mip para upload parcial); ou
   - canvas maior por padrão (ex.: 2048) enquanto não houver zoom.
   O zoom deve ser explícito (fit / 100% / +/-) e o fit usar filtro de área,
   não bilinear em 1:1.
2. **Estabilizadores do Krita** (depois do zoom): Basic (distância),
   Weighted (média ponderada dos últimos N pontos), Pull (puxa para o
   cursor) e Dodge (atraso), como opção por ferramenta. O sampling por
   `PointerMoved` do frame e o upload coalescido continuam. Com mouse, o
   caminho é uma polilinha na taxa de eventos; o estabilizador é o que
   remove os cantos. Não colocar no core: é política de UI (ADR-0013).
3. **Interpolação de pressão/tilt** (feita): manter; é fidelidade ao Krita e
   evita degraus de largura em brushes grandes com Size/pressão.
4. **Comparações de serrilhado** devem ser feitas no mesmo zoom e com o mesmo
   tipo de tip; dumps de canvas e janela antes de concluir.

## Consequences

- (+) Fecha a confusão "engine × display": o canvas já tem AA; o que falta é
  zoom/downsampling e estabilização do caminho.
- (−) Zoom/fit com filtro de área é trabalho de render (textura de exibição +
  dirty rect), não um slider.
- Pendências: implementar zoom/fit; portar os estabilizadores; revisar o
  preview do tip para incluir o Ratio do paint op (hoje usa só `tip.ratio`,
  como o Brush Tip do Krita); o menu nativo ainda não tem i18n.

## Update 2026-12-05

O buffer do canvas agora é criado em resolução física (`logical ×
pixels_per_point`) com o pincel escalado por pp e reamostragem quando o fator
muda (`canvas.rs`, `app.rs::sync_canvas_scale`). Isso elimina o upscale
blocky, mas **não** substitui o item 1: ainda faltam zoom explícito e
downsampling por área no fit. As correções de brush tip (spacing decimal,
fade default, spikes, dirty rect do retângulo rotacionado) estão em
ADR-0015; os estabilizadores seguem pausados.

- Update 2026-12-05 (2): a redução para exibição minificada foi decidida
  **Engine First** em ADR-0016; a fase 1 (`crita-render::reduce_by_factor` +
  `snap_to_cells`) está implementada. O canvas view continua com
  `TextureHandle` linear até a adoção de `CanvasSpace`/`RasterDisplay` do craft.
