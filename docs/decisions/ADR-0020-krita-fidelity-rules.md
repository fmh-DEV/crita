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

F3 — variantes `*Rect` do Soft/Gaussian implementadas (`soft_rect_value` e
`GaussRect` em `mask.rs`): perfil separável por eixo (`Rectangle`) para que o
retângulo não vire elipse; `Circle` mantém o caminho radial. O port fiel do
`KisGaussRectangleMaskGenerator` corrigiu o `halfWidth/Height = w/2 − 2.5·fade`
(antes `2.5·(1/xfade)` inflava o desconto em √2 e antecipava o decaimento). O
`curveData` do retângulo Soft é a curva **descendente** (o próprio `softness_curve`
do Crita, já com `transformCurveForSoftness` aplicado) e `alpha = cd(sx)·(1−cd(1−sx))·
cd(ty)·(1−cd(1−ty))`. Uma versão anterior invertia/mirrorava a curva (`1−cd`),
o que achatava o perfil em 1 e deixava **cantos duros e recorte abrupto** nas
pontas; o `rect_fade_2d` também somava para 1 (opaco) em vez de decair a 0 na
borda — ambos corrigidos. Ainda em aberto: cache de dab e paralelismo.

### device_scale: AA/supersampling em pixels de documento

O buffer do canvas é físico (`logical × pixels_per_point`), mas o AA do Krita
(`+1 px` em `valueAt`), a banda do `KisAntialiasingFadeMaker1D` e o limiar de
`shouldSupersample` (`< 10 px`, `< 1 px`) são em **pixels de documento**.

- `PixelBrushParams.device_scale` (default `1.0`) leva o `pixels_per_point` do
  canvas até o mask; `app.rs::current_brush` preenche com `pixels_per_point`.
- `DabGeometry.device_scale` é consumido em `mask.rs`:
  - `circle_value`/`rect_value`: `+ aa` no lugar do `+1.0`;
  - `Fade1D::square_norm/radius`: a banda de 1 px de documento vira `aa`;
  - `supersample_factor`: limiares `10·aa` e `1·aa`;
  - piso de spacing: `0.5·aa` (em px físicos).
- O preview do Brush Editor é lógico: `device_scale = 1.0`.

Com isso o dab grande no canvas tem a mesma largura de AA (em documento) que o
preview; o preview ainda parece mais macio por ser exibido **ampliado** pelo
`pixels_per_point` com `LINEAR` — isso é o thumbnail, não o engine.

#### Como conferir no dump

1. `CRITA_DUMP=1 cargo run -p crita-ui-egui --example shell`; faça um traço
   **reto horizontal** com o pincel grande a 100% de pressão.
2. `F12` grava `target/tmp/crita-canvas.ppm` (buffer físico 2048×1280) e
   `target/tmp/crita-window.ppm` (janela).
3. No `crita-canvas.ppm`, pegue uma coluna cruzando a borda superior do traço
   e imprima ~8 níveis de cinza em volta dela:
   - antes: rampa curta (~2 px físicos no dab de teste);
   - depois (Retina, `device_scale = 2`): a rampa **dobra** (~4 px físicos),
     com valores intermediários monotônicos (ex.: `255, 210, 130, 70, 0`).
4. Confirme que o ponto de 50% e a largura do traço (medida no 50%) não
   mudaram além de ~0,5 px de documento.
5. No `crita-window.ppm`, a borda deve perder os saltos de 1 px isolados. O
   preview continua mais macio de propósito (é um thumbnail ampliado).

### Documento de exibição = buffer físico (correção do adapter)

Diagnóstico posterior: mesmo com `device_scale` correto, o
`CanvasSource::read` boxava `factor × pixels_per_point` e o `RasterDisplay`
tratava o documento como lógico (`size/scale`), exibindo com `Nearest`
(`factor == 1`). A rampa de 2 px físicos colapsava para ~1 texel lógico
(0.50 → 0.25) antes de chegar à tela.

Correção (só UI, `canvas.rs`/`app.rs`):

- `CanvasSource::size()` = `image.width/height` (buffer físico, 2048×1280);
- `CanvasSource::read(region, factor)` usa a região/fator **já em pixels
  físicos** e chama `reduce_by_factor` sem `× scale`;
- `CanvasDamage` passou a marcar em pixels físicos (sem divisão por pp);
- o documento do `Canvas` é o buffer físico; o fit inicial usa
  `CanvasView::points_per_unit(1.0, ppp)` e o ponteiro usa `to_doc` direto;
- o raio do cursor do pincel usa `physical_brush_size`.

Resultado: com zoom < 1 o craft reduz por área no **factor** dele e mostra a
rampa; a 100% a rampa de 2 px físicos aparece como 2 device px. O teste
`source_reads_physical_pixels_without_boxing` garante que `read(factor=1)`
devolve `1.0, 0.98, 0.50, 0.0` sem virar `0.25`.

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
- **Composição** (atualizado 2026-12-07): o Pixel op compõe cada dab com a
  `KoCompositeOpAlphaDarken` **Creamy** (união em direção a `averageOpacity`,
  `flow` como taxa), como o Krita. O wash/clamp anterior (cobertura máxima,
  `StrokeCoverage`) deixava a borda mais fina/dura que o Krita e foi revertido.
  A suavidade do bordo passa a vir do **Flow** (ver ADR-0002). Testes:
  `traco_com_spacing_denso_nao_passa_da_opacidade` e `flow_baixo_abre_a_rampa_do_bordo`.
- **Minificação na exibição**: `CanvasSource::read` liga
  `crita-render::reduce_by_factor`, mas quem escolhe o `factor` é o
  `craft::ui::canvas::RasterDisplay`; ele só reduz quando o documento excede
  o limite de textura da GPU (`texture_factor(bounds.size(), side)`) e usa
  `TextureOptions::LINEAR` sem mipmap. Em zoom < 100% o fator fica 1. Corrigir
  exige mudar o craft (fator derivado da escala da view); substituir o canvas
  do craft por um widget próprio viola o ADR-0018. Limite registrado, não
  “corrigido” no app.

### Pré-filtro de minificação no adapter (2026-12-06)

Implementado **no adapter** (`ui-egui/src/canvas.rs` + `app.rs`), sem tocar no
craft e sem mudar o documento físico (100 % e enquadramento continuam exatos):

- o documento do craft segue sendo o **buffer físico** (2048×1280 no Retina);
- `app.rs::update_prefilter()` deriva um `prefilter` (janela em px físicos) do
  zoom de dispositivo `p = view.zoom × ppp`: `1` a 100 %+; quando `p < 1`, um
  device pixel cobre `1/p` px físicos, então a janela é `round(1/p)` (cap 16);
- `CanvasSource::read(region, factor)` faz `prefilter_region`: copia a
  vizinhança real da imagem (+margem), aplica um **box blur separável em
  espaço pré-multiplicado** (edge-clamped) e recorta a região pedida — a
  margem evita costura nas atualizações por damage;
- o blur usa soma prefixada, custo **O(1) por texel** (independente da janela).

Resultado: no fit (< 100 %) a rampa de AA de ~2 px físicos **não colapsa** num
único degrau, porque o sample bilinear agora lê uma média de área local em vez
de um texel único. O teste `prefilter_low_passes_the_aa_ramp_in_place` prova que
`prefilter>1` gera valores intermediários numa borda que, sem ele, é um degrau.

Limite: é um pré-filtro **em espaço físico** (não um mip exato por nível), então
o raio efetivo do blur é aproximado; a solução definitiva continua sendo o
compositor/mip em device pixels do ADR-0016 (fase 4). Este passo é o interim
fiel dentro da arquitetura atual (craft `RasterSource`), substituindo a nota
“limite registrado, não corrigido” acima.
