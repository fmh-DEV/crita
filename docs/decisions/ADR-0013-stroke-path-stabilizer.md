# ADR-0013: Stroke path sampling (stabilizer moved to core)
- Date: 2026-12-03 | Updated: 2026-12-05 | Status: Accepted (superseded on smoothing by ADR-0017) | Related: ADR-0003, ADR-0010, ADR-0017

## Context

Traços rápidos saíam com cantos visíveis ("quebrados"). O motor não era a
causa: um teste numérico do `PixelBrush` (círculo com 30–240 amostras, auto
spacing on/off) dá ~1.3 px de desvio nos dois modos. O app emitia **um
`StrokeMoved` por frame** (`response.dragged()` + `interact_pointer_pos()`),
e o `StrokeState` liga amostras por retas — os cantos eram os frames.

## Decision

1. **Amostrar todos os moves do frame**, não só o atual: `CanvasView::show`
   lê `ui.input().events` e emite um `StrokeMoved` por `PointerMoved` (taxa
   do SO, maior que o frame rate), com dedup e sem descartar moves fora do
   rect (o engine recorta).
2. **Upload coalescido**: vários moves por frame acumulam um único
   `DirtyRect` (união) e fazem **um** `set_partial` por frame.
3. **Stabilizer pausado**: a Bézier quadrática por pontos médios (C1, sem
   overshoot, meio segmento de atraso) foi removida do app a pedido, para
   isolar um serrilhado em traços com tip retangular; o caminho agora liga os
   pontos amostrados direto no `line_to`. A implementação fica no histórico
   (`f57f54a`) para ser revista quando os estabilizadores do Krita forem
   portados. O sampling por `PointerMoved` e o upload coalescido continuam.
4. **Camada de app**: nada disso entra no `brush-engine` (que continua
   recebendo `PenSample`); o core ganha apenas o que for físico (pressão,
   tilt), não política de suavização de UI.

5. **Pressão no fim/início do traço**: o feed de caneta pode piscar (lift,
   proximidade perdida) e cair no fallback de mouse, que estampava um dab de
   tamanho cheio. Duas correções: (a) uma leitura de tablet é sempre a caneta,
   mesmo com pressão 0 — o fallback de "pressão simulada" é só para mouse
   (feed `None`); (b) no meio do traço, se o feed cai para `None`, reusa a
   pressão/tilt do último `PenSample` do traço em vez de resetar para 100%;
   (c) um move de caneta com **pressão 0** (sem contato — o lift costuma
   chegar como move final) é **ignorado**, senão pinta um fio de 1 px além do
   traço; (d) o flush final usa a **última pressão real** do traço, não uma
   nova amostragem (que pode ler 0).

6. **Ângulo interpolado no segmento**: o Drawing angle era constante por
   segmento e saltava nas junções — com tip retangular + Rotation isso vira
   serrilhado no bordo. O ângulo agora interpola ao longo do segmento (como
   `KisPaintInformation::mix`), com override por dab (`register_dab_angled`).
   O engine circular continua liso; o tip chisel ainda facetado em curvas é
   esperado e é o que o Fan corners suaviza.

## Consequences

- (+) Curvas lisas em mouse e tablet sem mudar a engine nem o spacing;
  o estabilizer pode ser desligado (0) para fidelidade crua.
- (+) Menos uploads por frame com traços rápidos (menos pressão na GPU).
- (+) O traço não ganha mais "borrões" de dab cheio quando a caneta levanta ou
  o feed falha um frame.
- (−) Com estabilizer > 0 há atraso de meio segmento (imperceptível a 60 Hz,
  visível em movimentos muito lentos); é o trade-off de qualquer stabilizer.
- Pendência: modo "pressionar e segurar" (delay) e predição para reduzir o
  lag, além de um preset por ferramenta. Diagnóstico: F12 salva
  `target/tmp/crita-canvas.ppm` e `target/tmp/crita-window.ppm` para comparar a
  imagem do canvas com os pixels mostrados.

## Referências

- Krita/CSP: stabilizer por suavização de caminho, opção por ferramenta.
- `crates/ui-egui/src/canvas.rs` (eventos) e `app.rs` (`canvas_body`).

## Update 2026-12-05

Os itens 3 e 4 ("stabilizer pausado; nada no brush-engine") foram
**substituídos pelo ADR-0017**: o filtro de caminho (Krita None/Basic/
Weighted/Stabilizer/Pixel) agora mora no core (`brush-engine::smoothing` +
`brush-engine::stroke::StrokeSession`), antes do paint op. O que continua
valendo deste ADR: amostrar todos os `PointerMoved` do frame, coalescer o
dirty rect por frame por upload, a interpolação de ângulo por segmento no dab
e o tratamento de pressão 0/lift.
