# ADR-0015: Brush Tip fidelity (spacing, fade, spikes, dirty rect, Retina)
- Date: 2026-12-05 | Status: Accepted (working tree, uncommitted) | Related: ADR-0002, ADR-0010, ADR-0014

## Context

Depois do port do Pixel Brush, apareceram divergências visuais em relação ao
Krita, reportadas nesta ordem:

1. traço grande (size 78) serrilhado em Retina (pp = 2);
2. `Shape = Rectangle` + Auto spacing com degraus largos em curvas (Circle liso);
3. campo Spacing em percentual, enquanto o Krita usa decimal 0.02–10.00;
4. `Mask Type = Default` + Rectangle parecendo Gaussian;
5. curva do `Mask Type = Soft` inacessível no painel;
6. spikes 3 e 4 com forma diferente do Krita.

A investigação foi feita contra o código-fonte do Krita (clone local, fora
deste repo). As funções de referência estão listadas no fim. Este ADR fecha
os itens 1–6 e registra o que **continua em aberto**, para outro agente não
repetir o caminho.

## Findings / decisions

### 1. Retina: canvas em resolução física (working tree)

O buffer do canvas era 1024×640 lógico e o egui exibia com minificação;
qualquer AA de 1 px virava degrau largo na tela. Agora:

- `CritaApp` cria o `Image` em `logical × pixels_per_point` e escala
  `brush_size` por `pixels_per_point` (`physical_brush_size`);
- `CanvasView` recebe `pixels_per_point`, mapeia o ponteiro para pixels
  físicos e faz o fit-to-view em pontos lógicos;
- `sync_canvas_scale` reamostra o canvas (bilinear) e recria a textura quando
  o pp real chega depois do `CreationContext` ou o monitor muda; o undo é
  limpo se o tamanho mudou, para não restaurar um buffer de outra escala.

Isso resolve o "bloco" de um pincel grande, mas **não substitui** zoom/fit com
downsampling por área nem os estabilizadores — ver ADR-0014, ainda pendente.

### 2. Spacing: decimal 0.02–10.00 em todo lugar

Krita usa `spacing` como fração do diâmetro (0.02 = 2 %, 1.00 = 100 %,
10.00 = 1000 %). Ambos os sliders do app (`Tool Settings` e Brush Tip) agora
usam esse domínio; o default do port é `0.15`.

Consequência esperada: `spacing >= ~0.50` separa dabs nas curvas e `1.00`
deixa o traço "colar de contas" em curvas (reta ainda parece contínua). Não é
regressão: é a semântica do Krita. Com Auto spacing ligado o campo é ignorado.

### 3. Auto spacing

O engine calcula o passo **por eixo**, como `KisBrushBasedPaintOp::
effectiveSpacing` com `isotropicSpacing = false` (o default do Krita):
`passo_x = auto_spacing_coeff * sqrt(largura_doc)` e `passo_y =
auto_spacing_coeff * sqrt(altura_doc)`, com `altura_doc = largura_doc *
tip.ratio` (a altura intrínseca do tip). Para `spikes > 2` a métrica é
quadrada (`lieAboutDabShape`), então `passo_x == passo_y` (max axis). O
avanço entre dabs usa a elipse de semieixos `(passo_x, passo_y)` — num traço
vertical anda `passo_y`, num horizontal `passo_x` (`KisDistanceInformation::
getNextPointPositionAnisotropic`). Os valores são medidos em px de documento e
o engine, que trabalha em px físicos, multiplica por `device_scale`; o piso é
`0.5·device_scale` (MIN_DISTANCE_SPACING = 0.5 doc px).

Isso é o que corrige as frestas de um pincel `ratio` baixo (ex.: Rectangle
0.19): o eixo curto recebe um passo `√(altura)`, muito menor que o `√(largura)`
isotrópico, então dabs finos se sobrepõem o suficiente para não abrir fatias
claras num traço vertical. Com `spacing` manual (Auto desligado) o passo é o
mesmo por eixo: `largura_doc·spacing` e `altura_doc·spacing`.

**Reavaliado por dab** (Krita: `effectiveSpacing` é chamado em `paintAt`, com
o `KisPaintInformation` daquele ponto). O engine não congela mais o passo no
início do segmento: `StrokeState::line_to_aniso_dyn` recebe, a cada dab, o
`(passo_x, passo_y)` recalculado com a **pressão interpolada** do ponto
(`spacing_for` usa o diâmetro que `dynamics` já computa). Com `Size` ligado à
pressão num traço rápido, o espaçamento acompanha o diâmetro ao longo do
segmento, como no Krita. `line_to`/`line_to_aniso` (passo fixo) continuam
existindo para os paint ops que não precisam disso.

### 4. Fade default = 1.0 (borda dura)

`BrushTip::default()` usa `fade_h = fade_v = 1.0`, que é o default de um
brush tip novo na UI do Krita (Fade 100 %, só AA), e faz o Rectangle Default
voltar a ter borda reta em vez de "Gaussian".

O preset `paintbrush.kpp` do Krita usa `hfade/vfade = 0.5` para o tip
circular dele. Quando o carregamento de `.kpp` existir, esse valor deve vir
do preset — **não** deve voltar a ser o default global do engine. Fade 0.5
num retângulo arredonda os cantos e foi a causa do item 4.

### 5. Soft: a curva substitui o Fade; painel com scroll

No Krita, `Mask Type = Soft` mostra a `Softness curve` no lugar dos campos
Fade; `Default`/`Gaussian` mostram Fade. O port agora:

- mostra a curva imediatamente após `Ratio` quando `mask_type == Soft` e
  oculta o Fade (que não tem efeito nesse mask);
- envolve o Advanced Tool Settings em `ScrollArea::vertical`.

Antes a curva era desenhada no fim do painel, fora da área visível sem
scroll — era o "controlador faltando".

### 6. Spikes: fixRotation e o grid

Dois bugs separados:

1. **Sinal/ordem do fold.** `KisMaskGenerator::fixRotation` recebe:
   - `qAbs(y)` sempre;
   - `qAbs(x)` também para `Default + Rectangle`;
   - `x` com sinal para `Default + Circle`, `Soft` e `Gaussian`.
   O port dobrava com `x` e `y` com sinal para todos. No retângulo, metade do
   plano não era dobrada e o polígono saía assimétrico ("canto mordido").
   `fold_spikes` agora aplica `abs(y)` sempre, e o call site usa `abs(x)`
   para `Default + Rectangle`.
2. **Ratio no grid vs na máscara.** `KisBrush::lieAboutDabShape` só quadra o
   **grid** para `spikes > 2` (`maskWidth`, `maskHeight`,
   `characteristicSize`); a máscara em si usa o ratio real via
   `KisMaskGenerator::setScale`. O port forçava `ratio = 1` na geometria toda,
   então spikes 3/4 viravam quadrados cheios. Agora:
   - `mask::dab_grid_bounds(radius, geom, spikes)` devolve bounds/grade
     quadrados para `spikes > 2` (placement + scatter);
   - `with_tip` usa `shape_ratio` real para `xcoef/ycoef`, fade, gaussiana e
     supersampling;
   - `paintops::pixel::dynamics` não sobrescreve mais `geometry.ratio` (antes
     havia um `if spikes > 2 { geometry.ratio = 1.0 }` que só afetava a
     pintura, não a prévia — por isso canvas e preview divergiam). Placement e
     scatter usam `dab_grid_bounds`; a máscara usa o ratio real.

### 7. Dirty rect com suporte do tip rotacionado

O upload parcial usava padding = raio. Um retângulo rotacionado pinta até o
canto, `sqrt(r² + (r·ratio)²)` (até `r·√2` num quadrado), então os cantos
ficavam fora do upload: a borda externa das curvas aparecia cortada/quebrada
— exatamente com Rotation → Drawing Angle ligado.

- Novo `BrushTip::max_alpha_half_extent(radius, rotation_can_vary)`;
- `CritaApp::dirty_radius()` usa esse suporte quando o engine é
  `defaultbrush` e `rotation.is_checked`, senão o raio;
- teste `tip_retangular_rotacionado_cabe_no_dirty_rect`.

Limitação conhecida: **Scatter** desloca o centro do dab para fora do
segmento e ainda não entra no padding. Dirty rect exato deve vir do engine/
compositor, não de estimativa na UI.

### 8. Rotation → Drawing Angle é o que alisa retângulo

Com o retângulo sem rotação, os dabs são quadrados alinhados aos eixos; numa
curva o envelope tem patamares largos. O Krita é igual — a suavidade vem de
ligar **Rotation** com o sensor **Drawing angle** (o engine já suporta,
incluindo fan corners). Medições de probe (removido depois; sine sintética,
size 80/120, Auto spacing, fade 0.5):

- maior patamar horizontal na borda externa (senoide, edge de 0.5 de alpha,
  passo de amostragem 2 px): size 80, 58 → 13 px; size 120, 84 → 10 px;
- reta a 45° (size 80): a borda fica visivelmente mais reta, mas a métrica
  depende do estimador — com RMS da segunda diferença da borda: 0.86 → 0.44 px.
  Use a métrica do dump que estiver usando; o importante é a diferença de
  patamar, que é o que aparece a olho nu.

Fan corners não melhorou esse metrô em 80/120; fica como opção para cantos
vivos. A opção de **auto-rotacionar** o retângulo (liso sem configurar) foi
discutida e **adiada**; hoje a UI não liga Rotation sozinha.

## Verification

- `cargo test -p crita-brush-engine`: 78 testes (48 lib + 29 core + 1 golden).
- `cargo check --workspace`: OK.
- Shell: `cargo run -p crita-ui-egui --example shell`.
- Dumps: `CRITA_DUMP=1` grava `target/tmp/crita-canvas.ppm` e
  `target/tmp/crita-window.ppm`; F12 salva screenshot; "Save diagnostic dump" no
  Tool Settings.
- Testes de regressão relevantes:
  - `mask::tests::spikes_sao_rotacionalmente_simetricos`
  - `mask::tests::spikes_mantem_grid_quadrado_mas_mascara_respeita_o_ratio`
  - `tip_retangular_rotacionado_cabe_no_dirty_rect` (tests/core.rs)
  - `dab_pintado_respeita_o_ratio_com_spikes` (tests/core.rs) — canvas e
    preview concordam para `spikes > 2`.

## Open items (next agent)

1. **Soft/Gaussian + Shape = Rectangle ainda usam distância radial.**
   Krita tem `KisCurveRectangleMaskGenerator` (curva aplicada por eixo,
   `blend = curve[x]·(1−curve[invX])·curve[y]·(1−curve[invY])`) e
   `KisGaussRectangleMaskGenerator`. O port usa o mesmo cálculo circular para
   os dois shapes; é a próxima divergência visível (Soft Rectangle parece
   elipse, Gaussian Rectangle parece elipse).
2. **Antialias checkbox não desliga o AA.** `circle_value`/`rect_value`
   somam `+1` sempre; o Krita só faz isso se `antialiasEdges()`.
3. **Dirty rect**: incluir Scatter/dabs deslocados; hoje só o suporte do tip
   é coberto. Também só há padding especial para `defaultbrush`.
4. **Auto-rotacionar retângulo?** Decisão pendente (item 8). Até lá, a Receita
   para curvas lisas é Rotation + Drawing angle.
5. **Zoom/fit com downsampling por área** e estabilizadores continuam
   pendentes (ADR-0014). O canvas físico atual evita upscale blocky, mas não
   é zoom explícito.
6. **Preview do tip** usa só `tip.ratio` (como o Brush Tip do Krita); o Ratio
   dinâmico do paint op não aparece no preview (ADR-0014).
7. Sem testes de imagem (golden) para o preview do tip; a validação é manual.

## Manual checklist (shell)

1. Brush Tip → Rectangle + Default + Fade 100 %: spikes 2 = retângulo,
   3 = triângulo, 4 = quadrado/diamante, 5+ = polígonos, todos simétricos.
   Com Ratio < 1 a forma é achatada dentro de um grid quadrado (como Krita).
2. Rectangle + Auto spacing, size 80/120, desenhar um "S": sem Rotation os
   patamares largos aparecem (comportamento do Krita). Ligue Rotation +
   sensor `Drawing angle`: a borda fica lisa e sem cantos recortados.
3. Tool Settings e Brush Tip devem mostrar Spacing decimal 0.02–10.00
   (0.15 default). 1.00 = 100 % → dabs separados em curvas.
4. Mask Type Soft → a Softness curve aparece logo abaixo de Ratio; o painel
   Advanced rola até o preview.
5. F12 / `CRITA_DUMP=1`: conferir canvas e janela no mesmo zoom; o canvas
   físico deve ter 2048×1280 num pp = 2.

## Working tree map (2026-12-05, uncommitted)

- `crates/brush-engine/src/mask.rs` — defaults do tip, `fixRotation`,
  grid vs shape ratio, suporte do dirty rect.
- `crates/brush-engine/src/paintops/pixel.rs` — dinâmica do dab, spacing,
  `dab_grid_bounds` no placement/scatter (sem forçar ratio na máscara).
- `crates/brush-engine/tests/core.rs`, `tests/golden.rs` — regressões de
  suporte rotacionado, spacing, golden strokes.
- `crates/ui-egui/src/canvas.rs` — canvas físico, fit lógico, DirtyRect.
- `crates/ui-egui/src/app.rs` — `physical_brush_size`, `sync_canvas_scale`,
  `dirty_radius`, Spacing decimal no Tool Settings.
- `crates/ui-egui/src/brush_editor.rs` — Spacing decimal, Softness curve no
  lugar do Fade, ScrollArea.
- `crates/ui-egui/src/panels.rs` — layout CSP (tools | brushes/settings |
  canvas | advanced/color), sem relação com o brush engine.

## Krita reference (upstream paths)

- `libs/image/kis_base_mask_generator.cpp`: `fixRotation`, `height`,
  `effectiveSrcWidth/Height`, `cachedSpikesAngle`.
- `libs/image/kis_rect_mask_generator.cpp`: `valueAt` (`qAbs` antes do fold).
- `libs/image/kis_curve_rect_mask_generator.cpp`,
  `kis_curve_circle_mask_generator.cpp`, `kis_gauss_*_mask_generator.cpp`.
- `libs/brush/kis_auto_brush.cpp`: `lieAboutDabShape`, `generateMask...`
  (`setScale` com o shape real).
- `libs/brush/kis_brush.cpp`: `maskWidth/maskHeight`.
- `libs/image/brushengine/kis_paintop_utils.cpp`: `calcAutoSpacing`.
- `libs/image/brushengine/kis_distance_information.cpp`: stepping/spacing.
- `plugins/paintops/defaultpaintops/brush/kis_brushop.cpp`: dab geometry,
  `effectiveSpacing`.
- `plugins/paintops/libpaintop/KisRotationOption.cpp`: `(1 − value)·π`.
- `sensors/KisDynamicSensorDrawingAngle.cpp`: `0.5 + angle/2π`.
