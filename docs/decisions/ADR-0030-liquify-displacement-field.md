# ADR-0030: Liquify em campo de deslocamento inverso esparso (Fase 1, core CPU)

- Date: 2027-01-01 | Status: Accepted | Related: ADR-0018, ADR-0029

## Context

O Liquify (CSP) deforma localmente a imagem por arrasto ou expansão/rotação
contínua da deformação sobre uma área, sem pintar tinta nova. A Fase 1 entrega só
o núcleo CPU puro em `crita-brush-engine::liquify` (sem UI, sem `wgpu`/`egui`,
sem `unsafe` e sem dependências novas), reutilizando `SparseImage`
(`crate::sparse`, ADR-0029) e `CurveOption` (`crate::sensors`).

Inspecionamos o código local do Krita (`libs/image/kis_liquify_transform_worker.cpp`
e `plugins/paintops/deform/deform_brush.cpp`, checkout Krita ao lado do repo).
O Krita separa dois mecanismos distintos, e nenhum é o modelo CSP não-destrutivo
que queremos como referência de comportamento:

- **`deformbrush`** (`plugins/paintops/deform/deform_brush.cpp`): chama
  `m_deformAction->transform(&maskX, &maskY, distance, randomSource)` para
  **distorcer a máscara do pincel** a cada dab e pinta destrutivamente na camada.
  Não mantém uma representação reversível da imagem deformada; cada dab deposita
  cobertura nova sobre a cobertura anterior. Logo, não há reconstrução local da
  imagem intacta a partir de estado da ferramenta, e reaplicações geram depósito/blur
  cumulativos irreversíveis na pintura.
- **`KisLiquifyTransformWorker`** (`libs/image/kis_liquify_transform_worker.cpp`):
  é um transformador de imagem inteira por **malha de pontos** (`originalPoints`
  e `transformedPoints` em `QVector<QPointF>`, passo `pixelPrecision`), com
  containers espaciais para busca por raio (`maxDistCoeff * sigma`, `3σ`) e peso
  gaussiano `exp(-0.5 * (dist/sigma)^2)`. Porém aloca a malha densa inteira de
  `srcBounds` desde o construtor (`preparePoints`), usa `Eigen::Matrix2d` para
  momentos afins em `restoreShapePoints` e tem modos `wash`/`buildUp` com teto de
  distância e acoplamento entre pontos vizinhos complexos para mapear de volta a
  raster.

## Decision

1. **Campo de deslocamento inverso, não reamostragem iterativa de pixels.**
   Nunca portar a deformação sobre o mesmo buffer raster pintado (que acumula
   interpolations de bicubic/bilinear sobre resultado já borrado e impede
   reconstrução local). O `DisplacementField` guarda apenas deslocamentos; a
   leitura de cor acontece **sempre** a partir de um snapshot imutável
   `SparseImage::clone_cow()` da camada intacta. Por isso trazer o campo de
   volta a `[0, 0]` restaura os pixels originais **bit-exact**, sem blur
   cumulativo (teste `fifty_small_dabs_no_cumulative_blur_vs_single_source`).

2. **Armazenamento esparso subamostrado em tiles.**
   - Nós a cada `FIELD_CELL_SIZE = 4 px` dentro de tiles alinhados a
     `SPARSE_TILE_SIZE = 128 px` → `FIELD_TILE_NODES = 32` nós por eixo, ou seja
     `32×32` valores `[f32; 2]` = **8192 bytes (8 KiB) por tile alocado** de
     `field` (~0,5 byte por pixel coberto): **16× menor** que um campo de
     deslocamento `[f32; 2]` por pixel e 32× menor que um tile de imagem RGBA f32
     (16 bytes/px, 256 KiB). Campo identidade tem `0` tiles e `0` bytes, e num
     A4 o campo só aloca nos tiles realmente deformados.
   - `grid_w`/`grid_h` cobrem `[0..=width]`/`[0..=height]`; nós fora disso ou em
     tile ausente leem `[0.0, 0.0]`. `sample` faz interpolação bilinear lendo
     `node(gx, gy)` — na fronteira de tile (`lx == 31` → `gx+1` em `lx == 0` do
     tile seguinte) a leitura cruza o tile vizinho **sem costura**.
   - Snap-to-zero: deslocamentos com norma ao quadrado `< ZERO_EPS_SQ = 1e-6`
     (`< 0.001 px`) viram `[0.0, 0.0]` exato e `prune_tile` remove tiles cujos
     1024 nós são todos zero. `reset_rect` zera região local e `clear` limpa tudo.

3. **Convenção de sinal explícita (advecção reversa).**
   `field.sample(x, y) = (dx, dy)` significa que o pixel de saída `(x, y)` lê a
   imagem intacta em **`(x - dx, y - dy)`**: `dx > 0` move conteúdo para `+X` e
   `dy < 0` move conteúdo para `-Y` (para cima na tela). Em cada dab, para os
   modos de deslocamento compomos reversamente o campo antigo por trás do passo
   novo `v`: `prev = sample_snapshot(p - v)`, `next = prev + v`. Cada dab
   copia **somente** uma pequena janela local de nós para `Snapshot` (nunca o
   campo inteiro) e escreve num `Vec` separado, garantindo que a avaliação não
   depende da ordem de varredura dos nós (essencial para `Smooth` e para a
   leitura deslocada de `Push`).

4. **Controles espelhados do CSP e mapeamento `.kpp` futuro.**
   - `LiquifyMode`: `Push` (default), `Expand`, `Pinch`, `PushLeft`/`PushRight`
     (perpendicular ao arrasto `delta` em tela Y-para-baixo: esquerda = `(ty, -tx)`),
     `TwirlCw`/`TwirlCcw` (`(-ry, rx)` e `(ry, -rx)` escalados por `0.25·s·w` rad,
     clamped a `±0.5·radius` por componente para nunca dobrar num dab), além de
     `Reconstruct` (`old·(1 - s·w)` decaindo ao original — aproveita a ideia de
     `undoPoints` do Krita, que interpola `transformedPoints` de volta a
     `originalPoints`, mas sem ajuste afim com `Eigen`) e `Smooth` (média dos 4
     vizinhos do snapshot ponderada por `s·w`).
   - Limites por dab para `Expand`/`Pinch` (`step = 0.25·radius`, limitado a
     `0.5·radius`) e rotação angular (`0.25 rad` máx. × pesos) impedem dobramento
     instantâneo em `strength = 100`.
   - `LiquifyParams` espelha CSP: `size` (px, `>= 1.0`, default `80.0`), `Strength`
     (`0..=100`, default `70.0`) + `strength_option: CurveOption` (criado com
     `CurveOption::new("LiquifyStrength")`, `is_checked = false` por padrão —
     unchecked/identidade; ao ligar reutiliza `size_like_value` e os sensores de
     `sensors` sem duplicação), `Hardness` (`0..=100`, default `50.0`),
     `anti_aliasing` (`bool`, default `true`: `Bilinear` no `preview_filter()` e
     `Bicubic` Catmull-Rom no `commit_filter()`, `Nearest` quando `false`) e
     `only_refer_to_editing_area` (`bool`, default `false`; no `resample_rect` o
     caller passa `editing_bounds: Option<[i32; 4]>` e o lookup é limitado/clampado
     a essa caixa, sem vazar pixels externos).
   - Falloff: platô em `[0, h]` e `smoothstep` em `[h, 1]` (`h = hardness/100`
     limitado a `0.999` para `Hardness = 100` ter uma borda mínima suave sem
     divisão por zero), zero exato para `dist >= radius`.
   - **Divergência consciente do falloff Krita**: o `KisLiquifyTransformWorker`
     usa gaussiana `exp(-0.5·(d/σ)^2)` com corte prático em `3σ`, que nunca zera
     exatamente dentro do raio de busca e dificulta `prune_tile` determinístico;
     adotamos platô + `smoothstep` de suporte finito para espelhar o slider
     `Hardness` do CSP e manter fronteira exata de nós tocados. Dos workers do
     Krita aproveitamos a separação malha de controle ↔ imagem imutável e a
     interpolação de restauração (`undoPoints`), divergindo no formato esparso
     em tiles com pruning e na ausência de `Eigen`/quadtrees densos.
   - **Compatibilidade futura `.kpp` `deformbrush`**: `Move`→`Push`,
     `Grow`→`Expand`, `Shrink`→`Pinch`, `Swirl`→`TwirlCw`/`TwirlCcw`,
     `Amount`→`strength`, `Fade`→`hardness`, `UseBilinear`→`anti_aliasing`,
     `UseSelection`→`only_refer_to_editing_area`; um futuro `Lens` entra como
     mais um kernel `LiquifyMode` escrevendo no mesmo `DisplacementField`.

5. **Reamostragem e filtros.**
   - `resample_rect(src, field, dst, rect, filter, editing_bounds)` reamostra os
     tiles `128×128` de `dst` intersectando `rect` exclusivo e escreve com
     `write_tile_patch` (que já omite/remove tiles totalmente `TRANSPARENT` e
     chama `prune_tile`).
   - `Rgba` do crate é *straight alpha*; `Bilinear` e `Bicubic` (Catmull-Rom)
     interpolam em **alfa pré-multiplicado** e despremultiplicam com clamps
     finitos em `[0, 1]` (Bicubic descarta pesos negativos de alfa por overshoot
     devolvendo transparente), evitando halo negativo ou vazamento de RGB oculto
     de pixels transparentes. Em posição exatamente inteira de texel todos os
     filtros devolvem o texel original sem aritmética. `Nearest` retorna o texel
     exato (nunca cria cores intermediárias).
   - Fast path por tile: com `editing_bounds = None` e nenhum tile de nós do
     `field` capaz de afetar o tile de `dst` (checagem O(1) via `HashMap` nos
     tiles vizinhos de nós), copia os bytes do tile direto de `src` ou remove o
     tile de `dst` se ausente em `src` — **zero trabalho por pixel**.
   - Com feature `parallel`, os patches locais dos tiles são produzidos por
     `rayon::par_iter()` chamando exatamente a mesma função pura `compute_tile`
     do caminho serial, e aplicados em `dst` em ordem idêntica — paridade
     **bit-exact** entre serial e paralelo, sem `unsafe` e sem locks por pixel.

## Consequences

- Core (`crita-brush-engine`) permanece zero-dependência por padrão (só `rayon`
  opcional na feature `parallel` existente) e sem GUI/GPU. UI, engine e renderers
  ficam intactos nesta Fase 1.
- Fase posterior: adaptador `paintopid` / `ToolState` e integração de preview vs
  commit com `editing_bounds` do canvas, e eventual leitura `.kpp` `deformbrush`
  conforme o mapa acima (decisão separada, sem portar a máscara iterativa do
  `deform_brush.cpp`).
