# ADR-0017: Stroke stabilization no core, POR BRUSH (estilo CSP)
- Date: 2026-12-05 (rev. 2026-12-31) | Status: Accepted | Related: ADR-0002, ADR-0003, ADR-0015

## Context

O Krita não coloca suavização no paint op: o `KisToolFreehandHelper`
(`libs/ui/tool/kis_tool_freehand_helper.cpp`) filtra os eventos do tool e só
então entrega `KisPaintInformation` ao `KisPaintOp`. As opções ficam em
`KisSmoothingOptions` (`libs/ui/tool/kis_smoothing_options.h`), com defaults no
`KisConfig` (`libs/ui/kis_config.cc`).

O Crita hoje liga os eventos direto no `PaintOp::line_to` (app.rs →
`PixelBrush`). Para manter **Engine First**, o filtro é core: o paint op não
sabe que existe smoothing, e a UI não calcula posições suavizadas.

## Decision

Novo módulo `crates/brush-engine/src/smoothing.rs` *(renomeado no código atual para
`crates/brush-engine/src/stabilization.rs`: `StabilizationMode`, `Stabilization`,
`StrokeSample`, `StabilizationFilter`)*:

- `SmoothingMode` — `None`, `Basic`, `Weighted`, `Stabilizer`, `Pixel`
  (nomes do enum do Krita: NO_SMOOTHING, SIMPLE_SMOOTHING,
  WEIGHTED_SMOOTHING, STABILIZER, PIXEL_PERFECT);
- `SmoothingOptions` — port dos campos de `KisSmoothingOptions`, com os
  defaults do `KisConfig`: distância min/max 50 px, tail 0.15,
  `smoothPressure=false`, `scalableDistance=true`, `delayDistance=50`,
  `useDelayDistance=true`, `finishStabilizedCurve=true`,
  `stabilizeSensors=true`. `Default` fica em `None` para não mudar o traço
  atual; `krita_defaults(mode)` dá os valores do Krita para um modo;
- `StrokeSample` — `PenSample` + `speed` (0..1, `drawingSpeed` normalizada,
  calculada na normalização de input, ADR-0002) + `time_ms` (tangentes);
- `SmoothingFilter` — incremental e determinístico (`push`/`finish`/`reset`);
- orquestração em `brush-engine::stroke` (fora de `paintops`, que só contém
  engines): `paint_smoothed` / `finish_smoothed` e `StrokeSession` (um por
  traço). A ordem é sempre filtro → `PaintOp::line_to`; nenhum ponto cru chega
  ao paint op.

O futuro comando `paint.stroke` deve carregar `SmoothingOptions` (modo +
parâmetros) e criar um `StrokeSession` por traço. **Ainda não existe uma
camada de comandos no Crita**; `StrokeSession` é a porta de entrada core que
esse comando vai usar, e a UI ainda não tem os controles de tool options.

## Port fidelity

- **Basic (SIMPLE_SMOOTHING)**: port de `paintBezierSegment`/
  `paintBezierCurve` — tangentes `(pos - older) / max(1, dt)`, interseção das
  linhas de controle, `coeff = 0.8` corrigido por similaridade de velocidade,
  um segmento atrás (o primeiro ponto pinta direto; o segundo só semeia a
  tangente; o terceiro pinta o primeiro Bézier). `finish` fecha o último
  segmento, como `finishStroke`.
- **Weighted (WEIGHTED_SMOOTHING)**: port da média gaussiana do helper —
  `sigma = effectiveSmoothnessDistance / 3`, distância acumulada para trás,
  corte `baseRate/rate > 100`, `tailAggressiveness = 40·tail` sobre o
  gradiente de pressão, `smoothPressure` opcional; depois o mesmo Basic.
- **Stabilizer**: `sampleSize = round(effectiveSmoothnessDistance)`, mínimo 3;
  fila preenchida com o primeiro ponto; média uniforme de `input + queue[1..]`
  com pesos `k=(i-1)/i`; `delayDistance` segura o pincel e reseta a fila para o
  último ponto pintado; `finishStabilizedCurve` puxa até a ponta no `finish`.
- **Pixel (PIXEL_PERFECT)**: `floor(pos) + 0.5`; pixel a ≤1 do último pintado
  fica "tentativo" e só é liberado quando o traço se afasta; `finish` libera o
  tentativo pendente.
- **None**: passa direto.

## Differences / limits (explicit)

1. **Sem `QTimer`**: o Krita amostra o estabilizador por tempo
   (`stabilizerSampleSize`, 15 ms) e tem delayed paint. Aqui o estabilizador é
   síncrono por amostra de entrada; o delayed paint não foi portado. É o
   próximo passo se o feeling precisar bater exatamente.
2. **Bézier pré-amostrado a ~1 px**: o Krita entrega a curva à stroke strategy
   e o paint op anda sobre ela com o spacing. Aqui a curva vira pontos de 1 px
   e o paint op aplica o spacing normalmente; o resultado é equivalente em
   distância, mas o número de `line_to` é maior.
3. **`drawingSpeed` não é medida aqui**: `StrokeSample::speed` vem de fora.
   Até a normalização de input calcular a velocidade, o host passa 0 (usa a
   distância máxima). Idem `time_ms` (0 → tangentes caem para diferença de
   posição por 1 ms).
4. **Zoom**: `Stabilization::zoom` replica `effectiveZoom` para distância e
   delay; o app ainda não liga zoom.
5. O desenho do "string" (Pulled String) e airbrush ficam fora.

## Ligação no app (2026-12-05)

- `brush-engine::stroke::StrokeCommand` é o `paint.stroke` como **dado**
  (`smoothing` + `points` + `brush`), com `play()` determinístico; teste
  `command_replay_matches_a_live_session` prova que replay e sessão ao vivo
  dão os mesmos pixels.
- `StrokeSession::point_with`/`finish_with` reportam cada ponto após o paint
  op, para o app marcar o dirty rect exato do que foi carimbado.
- O `BrushTool` (craft `CanvasTool`) cria um `StrokeSession` por traço com
  `SmoothingOptions` do Tool Settings; `drawingSpeed` vem da distância/tempo
  entre amostras, `time_ms` do `pointer.time` do `ToolContext`.
- O app mantém `stroke_points` durante o traço e fecha em `stroke_journal`
  como `StrokeCommand` (ring de 100): é o registro de journal/MCP, no formato
  do `Stroke` do PhotoCraft.
- `BrushTool::paint` desenha o contorno do pincel (círculo diâmetro × zoom)
  via `Draw::stroke` do craft, no overlay do canvas.

## Verification

- `cargo test -p crita-brush-engine`: 61 lib + 29 core + 1 golden.
  Testes novos do filtro: passthrough, Bézier termina no ponto anterior,
  curva em esquina, Weighted reduz jitter, estabilizador atrasa e alcança no
  finish, delay segura, pixel perfect trava/descarrega tentativo, controles
  Bézier retos, rotação pelo caminho curto.
- `paint_smoothed`/`finish_smoothed` têm teste de integração com um
  `PaintOp` gravador (filtro antes do op).
- `cargo check --workspace`: OK.

## Reference

- `libs/ui/tool/kis_tool_freehand_helper.cpp/.h` (paint, paintBezierSegment,
  effectiveSmoothnessDistance, stabilizerStart/PollAndPaint/End,
  getStabilizedPaintInfo)
- `libs/ui/tool/kis_smoothing_options.h/.cpp`
- `libs/ui/kis_config.cc` (defaults)
- `libs/ui/tool/kis_stabilized_events_sampler.*` (sampling por tempo — não
  portado)
- PhotoCraft `crates/paint/src/dynamics.rs` (modelo de Smoother incremental)

## Revision 2026-12-07: por brush, como o CSP

O Krita guarda a suavização numa **opção global de ferramenta**
(`KisSmoothingOptions` no tool, não no preset). O Crita diverge de propósito:
como no **CLIP STUDIO PAINT**, a estabilização é **propriedade do brush** e
vive no preset, então cada brush carrega a sua (e, no futuro, o `.cbrush`
serializa junto).

- Tipos renomeados para refletir o conceito: `smoothing::{SmoothingMode,
  SmoothingOptions, SmoothingFilter}` → `stabilization::{StabilizationMode,
  Stabilization, StabilizationFilter}` (módulo `crates/brush-engine/src/
  stabilization.rs`). O algoritmo é o mesmo (port do `KisToolFreehandHelper`).
- Campo `PixelBrushParams.stabilization: Stabilization` (por brush). O paint
  op não a consome; quem a aplica é o `StrokeSession` antes de cada
  `line_to`. Cada futuro `*Params` de outra engine embute o mesmo campo.
- `ToolState` deixa de ter `smoothing` separado; `validate_brush` clampa os
  campos de estabilização. `StrokeCommand` usa `brush.stabilization` (o
  comando já carrega o brush), então não há mais campo de smoothing solto.
- **Default** de um brush novo (`Stabilization::csp_default()`): **ligado**,
  `Basic` com distância suave 50 px (escolha do Crita; no Krita o default é
  `None` e global). `Stabilization::off()` para presets sem estabilização.
- UI: os controles saem do Tool Settings (global) e entram no **Brush Editor**
  (seção "Stabilization"), editando o draft e commitando via `SetBrush`.

## Revision 2026-12-07 (2): UI por modo (Basic/Weighted/Stabilizer/Pixel)

A UI de estabilização agora espelha os controles por modo do Krita, cada um
numa sub-função (`stabilization_basic_ui`, `..._weighted_ui`, `..._stabilizer_ui`,
`..._pixel_ui`) em vez de um if/else único. O modelo (`Stabilization`) ganhou
campos por modo, com defaults sensatos.

Conectado ao pipeline de stroke hoje:
- **Weighted**: `smoothnessDistanceMin/Max` (com link), `tailAggressiveness`
  (Stroke Ending), `smoothPressure`, `useScalableDistance`. Idem anterior.
- **Stabilizer**: `sampleCountMin/Max` novos — o `effective_distance` passou a
  devolver o nº de amostras (em vez de px) quando `stabilizer_use_samples`
  (default on), então a fila do estabilizador mede pontos como no Krita;
  `useDelayDistance`/`delayDistance`, `finishStabilizedCurve`,
  `stabilizeSensors` continuam ligados.
- **Basic/Pixel**: `snapToAssistants` é só configuração (não há sistema de
  assistentes no engine ainda); o Bézier/Pixel funcionam sem ele.

Config pronta (campo existe no preset, sem efeito completo no motor por ora):
`snap_to_assistants` (precisa do sistema de assistentes); `keep_aspect_ratio`
e `keep_stabilizer_aspect` são vínculos de UI (o `validate_brush` mantém o par
consistente). `#[serde(default)]` entra quando a serialização de preset
existir — o crate brush-engine hoje tem zero dependências por design.
