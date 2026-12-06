# ADR-0020: PhotoCraft = arquitetura; Krita = fidelidade de render
- Date: 2026-12-05 | Status: Accepted (regra de revisão) | Related: ADR-0002, ADR-0006, ADR-0007, ADR-0016, ADR-0017, ADR-0018, ADR-0019

## Context

O Crita tem duas referências com papéis diferentes:

- o **PhotoCraft** é a referência de **arquitetura e engenharia**: separação
  core/UI, craft-libs, comandos determinísticos, journal, testes sem UI,
  módulos como `dynamics.rs`;
- o **Krita** é a referência de **renderização e matemática**: convenções de
  dab, AA, supersampling, máscaras e comportamento dos paint ops.

Sem uma regra explícita, há dois riscos: copiar do PhotoCraft um atalho de
renderização (ex.: minificação de textura sem mipmap/área) só porque a
arquitetura é boa; ou “melhorar” a matemática do Krita com uma aproximação
que quebra fidelidade. Este ADR fixa a fronteira.

## Decision

### 1. Do PhotoCraft: arquitetura e boas práticas

Adotar **somente**:

- layering core (sem UI) / craftlib / UI (`ADR-0007`, `ADR-0018`);
- comandos como dados determinísticos e replayáveis (`SetBrush`,
  `PaintStroke`; `ADR-0019`);
- journal/coalescing por gesto e testes de core sem UI;
- forma dos módulos (path filter antes do paint op, `StrokeSession`;
  `ADR-0017`);
- **padrões de performance** que não carregam semântica de render: batching
  por linhas/tiles, paralelismo com threshold e resultado idêntico ao serial,
  cache com budget/weak keys.

Não adotar do PhotoCraft:

- a lógica de renderização (como ele rasteriza/composita um tip ou uma
  textura);
- atalhos de exibição sem redução por área/mipmap (minificação com bilinear);
- qualquer limitação de render que o Krita já resolveu.

### 2. Do Krita: fidelidade de render e correção matemática

Toda fórmula de máscara/dab/AA vem do Krita, com proveniência no código e
teste dourado:

- `centerX = hotSpot.x − 0.5 + subPixelX` e `centerY` idem
  (`kis_auto_brush.cpp`); a origem inteira do dab é `floor(cursor − hotSpot)`
  (`KisPaintOp::splitCoordinate`), **floor, não round**;
- o aplicador escalar amostra `x + sx·invss − centerX`
  (`kis_brush_mask_scalar_applicator.h`): o offset de supersampling é
  `sx/n`, **não** `(sx+0.5)/n`; o `−0.5` já vive no `center`;
- `antialiasEdges` liga o `+1.0` do `valueAt` do Default circle/rect e o
  `KisAntialiasingFadeMaker` do Soft/Gaussian; desligado, a borda é binária
  (o fade do tip continua valendo);
- `shouldSupersample() = antialiasEdges && (srcW < 10 || srcH < 10)`, e
  `shouldSupersample6x6()` quando `srcW < 1 || srcH < 1` (só é consultado
  dentro de `shouldSupersample`);
- limites conhecidos do motor de pixel (ex.: `lieAboutDabShape` para
  `spikes > 2`, ratio real na máscara e grade quadrada; `fixRotation` com
  `qAbs`) são preservados com teste (`ADR-0015`).

### 3. Não herdar bugs/limitações do PhotoCraft

- Exibição minificada: **não** usar textura em resolução plena com bilinear.
  A redução por área mora no compositor (`crita-render::reduce_by_factor`,
  `ADR-0016`) e o view é `craft::ui::canvas` (`CanvasSpace` +
  `RasterDisplay` + `RasterSource`).
- Se o PhotoCraft tem uma limitação que o Krita resolveu, a solução do Krita
  é portada para o **core**, adaptada à arquitetura Engine First — não se
  copia o caminho do PhotoCraft.
- Uma otimização só entra se for **semântica-neutra**: mesmos pixels que o
  caminho serial/oracle (teste comparando os dois).

## Próximo passo: F1 (meio pixel) e F2 (checkbox de AA)

### F1 — onde entra

Dois pontos acoplados, ambos no **core** (`brush-engine`); nenhum na UI ou
craftlib:

1. `crates/brush-engine/src/paintops/pixel.rs` (`dab_with`, ~406–421):
   - hoje: `left = floor(x − hx + 0.5)`, `subpixel = left + 0.5 − (x − hx)`;
   - alvo: `pt = (x − hx, y − hy)`; `left = floor(pt.x)`;
     `subpixel = pt.x − left` (fração positiva); o centro do device é
     `hotSpot − 0.5 + subpixel`.
2. `crates/brush-engine/src/mask.rs` (`with_tip`, ~499–507):
   - hoje: `dx = mx + (sx+0.5)·inv − 0.5 − hx + subpixel`;
   - alvo: `dx = mx + sx·inv − centerX`, com
     `centerX = hotSpot − 0.5 + subpixel` (idem y), sem o `+0.5` no offset
     de subamostra.
   - o `<const AA: bool>`/escolha da função de valor fica **fora** do loop.

Referências: `kis_auto_brush.cpp:323`, `kis_paintop.cc:83`
(`splitCoordinate` = floor + fração), `kis_brush_mask_scalar_applicator.h:51`.

### F2 — onde entra

- `crates/brush-engine/src/mask.rs`:
  - Default circle/rect: o `+1.0` condicionado a `tip.antialias` já está no
    working tree (commit `b32f9fe`); falta **teste dourado** de perfil de
    alfa com AA on/off;
  - **Soft/Gaussian**: ainda ignoram `tip.antialias` (a curva gaussiana/soft
    não usa o `+1`; o Krita usa `KisAntialiasingFadeMaker1D/2D` com
    `enableAntialiasing`). Portar o FadeMaker para o core, com o mesmo gate.
  - `shouldSupersample`: o gate atual (`AA && (src<10)`) já bate com o Krita;
    o 6×6 só dentro dele.
- `crates/ui-egui/src/brush_editor.rs`: só o checkbox do estado
  (`tip.antialias` → draft → `SetBrush` → `ToolState`). Nenhuma matemática.
- `paintops/pixel.rs`: só passa `params.tip`; não decide AA.

Checkbox parecer inerte em brush Soft/Gaussian é justamente a parte que falta
(FadeMaker); em Default ele já deve mudar a borda em 1 px.

### Impacto de desempenho

- `floor` vs `round`: mesmo custo (uma instrução), e é **por dab**, não por
  pixel. Sem impacto mensurável.
- `sx·inv` no lugar de `(sx+0.5)·inv−0.5`: uma soma a menos; neutro/levemente
  mais barato.
- O branch de AA dentro de `circle_value`/`rect_value` ocorre por amostra.
  O valor é **uniforme por dab**; o preditor acerta, mas o certo é
  especializar uma vez por dab (`const ANTIALIAS: bool`, duas funções ou
  template como o Krita faz com aplicadores escalar/vetor). Custo por pixel
  vira zero.
- Supersampling (3×3/6×6) só para dabs pequenos; dabs grandes = 1 amostra.
  Não muda com F1/F2.
- O ganho grande de performance não está em F1/F2: é **cache de dab**
  (Krita `KisDabCache`, com níveis de precisão para ângulo/subpixel/tamanho)
  e batching por linhas. Fazer depois de F1/F2, com teste oracle.

### Técnicas de performance do PhotoCraft que podemos adotar (sem copiar render)

- **Paralelismo com threshold** (`render.rs`: `parallel(pixels)`,
  `par_chunks_exact_mut` sobre linhas/tiles), com teste garantindo pixels
  idênticos serial vs paralelo. Aplicável a: geração de máscara de dab grande,
  `crita-render::reduce_by_factor`. Não copia a lógica de render.
- **Batching por linhas** com `chunks_exact(_mut)`: facilita autovectorização
  e evita bounds checks; é a mesma ideia do aplicador escalar do Krita.
- **Cache com budget/weak keys** (`mip_cache.rs`): o *padrão* de cache
  (budget de bytes, LRU, weak ref à identidade do tip) é reutilizável; a
  **semântica** deve ser a do Krita (`KisDabCache`), não a do PhotoCraft.
- **SIMD**: o PhotoCraft não usa SIMD explícito (usa rayon/rows). O Krita usa
  xsimd em `KisAntialiasingFadeMaker` e no aplicador vetorial
  (`kis_brush_mask_processor_factories.cpp`). Em Rust: primeiro deixar o
  compilador autovectorizar com chunks; só depois avaliar `std::simd`
  (nightly) ou uma crate `wide`-like, sempre com o caminho escalar como
  oracle.

## Status da implementação (2026-12-05, working tree)

F1 e F2 feitos no core:

- **F1** — `paintops/pixel.rs` usa `floor(cursor − hotSpot)` + fração como
  `subPixel` (`splitCoordinate`); `mask.rs` amostra
  `x + sx·invss − centerX` com `centerX = hotSpot − 0.5 + subPixel`. Também
  alinhei o tamanho do grid à função `roundRect`/`toAlignedRect` do Krita
  (`dab_mask_size`): `ceil(2·extent)` com snap de integral, em vez do grid
  ímpar `2·ceil+1` (que inflava 1 px em diâmetros íntegros e deslocava o dab).
  Isso corrige o deslocamento de meio pixel e o “encaixe” em traços diagonais.
- **F2** — `KisAntialiasingFadeMaker1D` portado (`Fade1D` em `mask.rs`) e
  aplicado a `MaskType::Soft` e `Gaussian`, gated por `tip.antialias`. Default
  circle/rect já tinham o `+1 px` condicionado (commit `b32f9fe`). O checkbox
  agora tem efeito nos três mask types; no Soft a curva já é o fade (o
  FadeMaker reproduz o mesmo), no Gaussian ele altera a borda de 1 px.
- **Desempenho** — sem branch novo no loop por pixel de dab grande: o gate de
  AA vem de `tip.antialias` (uniforme por dab) e o supersampling continua só
  para dabs pequenos. Especializar `ANTIALIAS` por dab (const/duas funções)
  fica como otimização neutra futura; medir antes.
- **Golden** — `tests/golden/stroke.ppm` regenerado **de propósito** (F1 muda
  a posição do dab). Testes novos: centroide em `cursor−0.5`, crescimento do
  grid por fração, perfil AA on/off em Soft e Gaussian, e simetria do dab
  inteiro.

Ainda em aberto (registrar em ADR futuro): as variantes `*Rect` do
Soft/Gaussian (curva/gauss por eixo), cache de dab e paralelismo.

## Regra de revisão

1. É arquitetura/processo? Vem do PhotoCraft.
2. É pixel/render/máscara? Vem do Krita, com path no comentário e teste.
3. É otimização? Tem que dar os mesmos pixels do caminho oracle; se muda
   pixels, não é otimização.
4. É exibição minificada? Redução por área no compositor, nunca textura
   plena com bilinear.
5. UI não contém fórmula de dab/AA; só estado (`BrushTip.antialias`,
   parâmetros) e comandos.

## Consequences

- F1/F2 são mudanças de core, pequenas e testáveis; UI/craft não mudam.
- Nenhuma regressão de performance esperada; o branch de AA pode até sumir.
- O próximo passo de performance (dab cache, paralelismo, SIMD) fica
  explicitamente subordinado ao oracle e à fidelidade do Krita.

## Auditoria de serrilhado (2026-12-06)

- **Rasterização do dab**: `paintops/pixel.rs::dab_with` já usa
  `left = floor(x − hotSpot)` e passa a fração como `subPixel`; a máscara
  amostra o centro do pixel (`mx + sx/n − (hotSpot − 0.5 + subPixel)`).
  Teste novo: `dab_subpixel_move_a_borda_continuamente`.
- **Rampa de AA**: o Krita usa +1 px no `valueAt` e `KisAntialiasingFadeMaker`
  de 1 px no Soft/Gauss — não um SDF de 1.5–2 px. Aumentar a rampa seria uma
  “melhoria” fora da regra deste ADR e foi revertida antes (teste dourado da
  fórmula). O serrilhado real vinha da composição: ver abaixo.
- **Composição**: `alpha_darken` por dab saturava a máscara em 1.0 (um fade
  de 50% virava borda dura). O Pixel op agora acumula cobertura máxima por
  traço (`StrokeCoverage`) e aplica a opacidade uma vez; teste novo:
  `traco_com_spacing_denso_preserva_a_rampa_de_antialiasing`.
- **Minificação na exibição**: `CanvasSource::read` liga
  `crita-render::reduce_by_factor`, mas quem escolhe o `factor` é o
  `craft::ui::canvas::RasterDisplay`; ele só reduz quando o documento excede
  o limite de textura da GPU (`texture_factor(bounds.size(), side)`) e usa
  `TextureOptions::LINEAR` sem mipmap. Em zoom < 100% o fator fica 1. Corrigir
  exige mudar o craft (fator derivado da escala da view); substituir o canvas
  do craft por um widget próprio viola o ADR-0018. Limite registrado, não
  “corrigido” no app.
