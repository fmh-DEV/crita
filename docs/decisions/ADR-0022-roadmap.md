# ADR-0022: Roadmap técnico — especialização de engines, pipeline de canvas e separação engine/UI

- Date: 2026-12-10 | Status: Accepted (direção/prioridades; nenhum código alterado por este ADR) | Related: ADR-0001, ADR-0002, ADR-0005, ADR-0006, ADR-0008, ADR-0010, ADR-0016, ADR-0018, ADR-0019, ADR-0020, ADR-0021

## Contexto

O `crita` cresceu em torno de um **Pixel Brush** com paridade ao Krita
(normal/AlphaDarken), um editor de pincel (`craftlib`/`egui`) e uma camada de
exibição sobre o canvas do `craft`. À medida que modos mais físicos
(Color Smudge, velatura/aquarela) entram no radar, é preciso fixar **direção
arquitetural e prioridades** para não forçar um único modelo de mistura para
todos os pincéis, nem acoplar engine a UI/GPU.

Este ADR registra o roadmap técnico acordado. Ele **não** implementa nada por si
só: cada fase/item é executado em tarefas próprias, um recurso por vez, guiado
por medição.

## Decisão (princípios)

- **Especialização por engine / modo de pintura:** cada pincel/simulação usa o
  modelo matemático e o custo adequados ao propósito (normal/AlphaDarken hoje;
  Kubelka–Munk denso para Color Smudge; Beer–Lambert/espectral para velatura),
  em vez de uma solução única.
- **Separação estrita Engine ↔ UI:** toda lógica de pintura, temporização,
  sensores, curvas, composição e *dirty rects* vive na `crita_brush_engine`; a
  UI (`craftlib`/`egui`) cuida de controles, *layout*, interação e repasse de
  entradas/tempo.
- **Performance e previsibilidade:** `f32` no caminho de pintura, **zero
  alocação por *dab*** no *hot path*, preservação de *fast paths* (`!airbrush_enabled`,
  etc.) e atualização incremental por *dirty rect*.
- **Otimização guiada por medição:** nada de refactor especulativo antes de
  validar o comportamento base e medir o gargalo real.

## Roadmap

### Fase 1 — Estabilização do Pixel Brush e UI atual (foco imediato)

1. **Airbrush e Rate (`1.00`–`1000.00` Hz):** disparo contínuo por tempo
   decorrido (`dt`) quando o Airbrush está ativo, inclusive com o ponteiro
   parado (`dx == 0, dy == 0`), coexistindo com o deslocamento do traço e o
   acúmulo de `Spacing` (`0.10` + `Auto` como padrão). `Rate` no intervalo
   `1.00`–`1000.00` (*dabs*/s), com modulação por sensores/curvas e proteção
   contra `dt = 0`, valores não-finitos e *bursts* excessivos.
   - *Status:* implementado na engine (temporização, taxa efetiva, trigger por
     tempo, clamp de `dt` + *shedding*, bbox para *dirty rect*) e conectado na
     UI (slider `1.00`–`1000.00`, repasse de `dt` por frame). Ver ADR-0020 para
     as regras de fidelidade.
2. **Correção do editor de curvas na UI (`craftlib`):** eliminar recorte/
   transbordo horizontal em colunas estreitas (ex.: `Curves calculation mode`,
   área do gráfico e legenda inferior) e resolver conflitos entre a rolagem do
   contêiner e a captura de ponteiro ao clicar, arrastar, adicionar e remover
   pontos da curva.
3. **Critério pragmático para *dab stepping*:** manter o filtro de pressão
   (`alpha = 0.25` fixo) e aceitar o limite físico do *stamping* discreto em
   cenários extremos (pincel largo, `Opacity = 100%`, borda dura, variação
   dinâmica forte). O *stroke-buffer* em `f32` é melhoria arquitetural
   **posterior**, não bloqueio imediato do Pixel Brush.
4. **Live preview do último traço (feito):** o último traço concluído fica
   *editável* — mudar qualquer parâmetro do brush o re-renderiza no lugar no
   canvas (restaura o baseline pré-traço e replayed com o brush atual via
   `StrokeCommand::play_from_brush`), e um novo traço assume o papel e congela o
   anterior. Motor stateless, replay determinístico (pixel-idêntico a repintar
   com os novos parâmetros); o baseline compartilha o snapshot do undo por `Rc`
   (sem cópia extra do buffer). Implementado em `crates/ui-egui/src/app.rs`.
   Ver ADR-0023 item 6 (não é argumento para GPU nem para engine stateful).

### Fase 2 — Pipeline de canvas, alta precisão e aceleração GPU

- Avaliar/evoluir o pipeline de exibição/composição para maior precisão
  (`Rgba16Float`/`f16`/`f32`, *upload* parcial por *dirty rect*) para reduzir
  *banding* e acelerar grandes áreas (`3868×2016`). Ressalvas e números de
  memória/banda estão no **ADR-0021** (que recomenda hoje manter 8 bits +
  dither).
- Avaliar rasterização/composição ou *compute shaders* em `wgpu` **apenas**
  onde o *benchmark* mostrar ganho real, sem *readbacks* excessivos GPU↔CPU.
- **Referências de ecossistema** (consulta, sem acoplar uma engine de jogos
  inteira): Bevy (arquitetura/`wgpu`) — https://bevy.org/ ; `lapiz-rs/lapiz`
  (*pixel engine* em GPU: *tiles*, *shaders*, espaços de cor) —
  https://github.com/lapiz-rs/lapiz .

### Fase 3 — Engines especializadas: Color Smudge e velatura/aquarela espectral

1. **Color Smudge (mistura densa / pastosa / arraste):** amostragem do canvas,
   mescla com a carga do pincel e redeposição com comportamento de pigmento
   opaco/espesso e espalhamento (Kubelka–Munk). Matemática nativa em Rust
   (`f32`), **zero alocação por *dab***, pré-cálculo/cache de pigmentos e
   LUTs/*compute shaders* avaliados por *benchmark* em pincéis largos. Sem
   *overhead* de runtime intermediário no *hot path*.
2. **Velatura / aquarela (absorção transparente / *glazing*):** explorar espaço
   espectral comprimido/latente e armazenamento em texturas `Rgba16Float`
   (soma de absorbância via Beer–Lambert para camadas translúcidas sobre fundo
   claro, com reconstrução para sRGB no *shader* de exibição). Conversão de
   cores de entrada/paleta **fora** do *hot path* por *dab*; validar o
   *trade-off* transparência (Beer–Lambert) vs. opacidade/espalhamento
   (Kubelka–Munk).
- **Referências** (consulta futura): `spectral.js` (K–M em *shader*) —
  https://github.com/rvanwijnen/spectral.js ; `watercolor-playground` (espaço
  latente espectral, Beer–Lambert, `RGBA16F`, reconstrução em *shader*) —
  https://github.com/matthias-research/watercolor-playground *(conferir URL/fork
  exato)* ; Baxter et al., *IMPaSTo* (NPAR 2004, pintura interativa com
  Kubelka–Munk) — https://dl.acm.org/doi/10.5555/1053431.1053445 .

## Fora do escopo deste ADR (Fase 4)

A **Fase 4** (roteiro integrado / colaboração escritor ↔ desenhista) fica fora
deste roadmap técnico. A fronteira entre **estruturas de grafo/árvore em
memória** (engine/layers, *hot path*) e um **banco de grafos embutido** (Grafeo)
para o futuro `crates/story-graph` e catálogo é decidida no
[ADR-0025](ADR-0025-graph-boundaries-and-story-graph.md): nada de banco no
núcleo de pintura; grafo apenas fora do *loop* de desenho, sobre arquivos
canônicos textuais e um índice reconstruível.

## Consequências

- **Positivas:** direção e prioridades explícitas; evita um modelo único de
  mistura; mantém o *hot path* previsível e a fronteira engine/UI estrita;
  cada item vira uma tarefa medível e reversível.
- **Negativas/riscos:** Fases 2–3 são custosas (GPU, espectral) e dependem de
  *benchmark*; o editor de curvas (Fase 1.2) toca `craftlib` e precisa respeitar
  o ADR-0018 (não reinventar o canvas do craft).
- **Reversível:** sim — o ADR é direção, não contrato rígido; itens são
  avaliados/adiam com medição.