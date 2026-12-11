# ADR-0002: Brush engines — um port fiel por paint op do Krita
- Date: 2026-11-26 | Status: Accepted
- Rev. 2026-11-30: acrescentada a nota "Campos futuros do PenSample" (lacuna
  apontada na revisão do crates/input: sem timestamp não há velocity). Nenhuma
  decisão alterada.

## Context
A primeira versão do brush engine misturava Pixel Brush e Color Smudge numa
`PixelBrush` híbrida. Isso quebra a compatibilidade com .kpp (ADR-0001, item 8):
presets do Krita carregam um `paintopid` (`defaultbrush`, `colorsmudge`,
`mypaintbrush`...) e cada paint op tem pipeline e parâmetros próprios — uma
engine híbrida não reproduz fielmente nenhum dos dois. Além disso, o editor de
brush do Krita mostra que só o Pixel Engine tem ~20 opções, e cada uma é uma
"curve option" (KisPaintOpOption/KisCurveOption): valor base modulado por
sensores (pressão, tilt, velocidade...) via curva editável.

## Decision
1. Uma engine por paint op do Krita, nunca misturadas. Cada uma é identificada
   pelo MESMO `paintopid` do .kpp e registrada em `paintops/mod.rs`
   (`PaintOpId`). `from_krita_id` devolve `None` para paint ops ainda não
   portadas — preset de engine ausente falha explicitamente, nunca carrega
   como engine errada.
2. Ordem de ports (um por vez, cada um com golden test próprio):
   pixel (portado, núcleo) → colorsmudge (stub WIP; falta modos
   dulling/smearing, SmudgeLength/ColorRate, smudge radius) → mypaint →
   sketch → spray...
   Nota (ADR-0023): engines externas de **geometria** (ex.: ribbon, do CSP)
   entram pela mesma regra — engine própria porque muda a *geometria da marca*;
   já **gouache/óleo chato** são presets sobre pixel/colorsmudge + `ColorMixMode`,
   e **impasto/aquarela** são subsistemas stateful/de canal extra deferidos
   (ADR-0008), não paint ops.
3. Roadmap de parâmetros do Pixel Engine, em etapas:
   a. `PenSample` + motor de curvas de sensor (o backbone; até o input real
      chegar — pendente do spike de GUI, ADR-0001 — as curvas avaliam com
      pressure constante 1.0)
   b. Size/Opacity/Flow com curva (trio que todo preset usa)
   c. Geometria do dab: Ratio, Softness (fade H/V), Rotation/Angle, Mirror
   d. Scatter, Sharpness, Airbrush/Rate
   e. Color dynamics (Source/Darken/Mix/HSV), Texture, Masked Brush
4. Parâmetros do painel "Brush Tip" do Krita pertencem ao KisBrush/KisAutoBrush,
   não ao paint op: evoluem o `AutoBrushMask` em separado (Mask Type
   Default/Soft/Gaussian/predefinida, Shape círculo/polígono com spikes,
   randomness, density, anti-alias).
5. Nomes de campos dos params espelham os nomes dos campos do .kpp, para o
   mapeamento preset→engine ser direto e auditável.
6. Os ports rodam na CPU (como no Krita), nunca na GPU. Ver a evidência abaixo.

### Progresso do Pixel Engine (2026-12-02)

Feito: 3a (motor de curvas/sensores + backbone de input), 3b (Size/Opacity/
Flow com curva), 3c (Ratio/Softness/Rotation/Mirror), e parte de 3d —
Spacing dinâmico, Scatter e Sharpness. Lightness Strength fica de fora (o
auto brush ignora `lightnessStrength`).

Sensores: Fade/Distance já usam `length` e `is_periodic` (Repeat); DrawingAngle
ganhou `lockedAngleMode` (ângulo travado no início do traço), `fanCorners`
(dabs de quina com ângulo interpolado, `fanCornersStep`) e `angleOffset`.

Feito também no Brush Tip (item 4): Mask Type Default/Soft/Gaussian (com
curva de softness editável), Shape Circle/Rectangle, spikes, randomness,
density, fade H/V, ratio e angle base (angle soma a opção Rotation, onde
entram os sensores/curvas), spacing base (com **Auto** = coeff·√diâmetro, `calcAutoSpacing`), anti-alias,
supersampling 3×3/6×6 de dabs pequenos e
**posicionamento subpixel** do dab (Krita: subPixelX/Y — sem ele o dab
encaixa no pixel inteiro e traços diagonais serrilham). Falta brush tip
**predefinida** (imagem/.gbr/.gih) e **Precision** (precisão subpixel do
paint op, `KisPrecisionOption` — não é supersampling), que dependem do
formato de preset/resources (ADR-0006).

Etapas 3d/3e concluídas (2026-12-08) com o fast path preservado — tudo
desligado por padrão, sem custo quando inativo:
- **Airbrush**: emissão de dabs por tempo (`PixelBrush::airbrush_tick`).
- **Color**: Source (cor do canvas por traço), Darken, Mix e HSV por dab com
  clamp seguro (sem NaN/inf); a cor por dab só é recomputada quando
  `ColorDynamics::is_active()`.
- **Texture**: padrão procedural (Checker/Dots/Noise) tiling no bbox do dab,
  modulando a cobertura por `strength` (dinâmico via `texture_option`); 0 =
  caminho rápido. Padrão-imagem (.gbr/.gih) fica para o preset/resources.
- **Masked Brush**: segunda ponta (tip/size/angle/opacity/flow próprios) cuja
  máscara multiplica a primária dentro do bbox do dab; desligada = idêntica
  ao Pixel Brush normal.

Falta ainda: brush tip **predefinida** (.gbr/.gih) e **Precision**
(`KisPrecisionOption`), que dependem do formato de preset/resources (ADR-0006).

Prioridade: **terminar o Pixel Engine** antes das melhorias de cor. O color
panel (ADR-0009) está num estado utilizável; HSL/HCY/RYB/YUV/XYZ/LCH e os
mixers Kelvin/Pole/Linear ficam adiados até o Pixel Engine fechar.

### Campos futuros do PenSample (nota, não decisão)

O motor de curvas (item 3a) vai consumir os eixos sintéticos velocity/direction
(ADR-0003, item 4: computados na camada de normalização de input). Lacunas
conhecidas, a adicionar SOMENTE quando esse trabalho começar (nada de campos
sem consumidor):

- **timestamp**: nem `PenSample` (brush-engine) nem `TabletSample`
  (crates/input) têm timestamp hoje — sem ele não há como computar velocity.
  Entra junto com o motor de curvas.
- **device id**: o Krita trata a borracha como outro device, com preset por
  caneta; o `eraser: bool` atual não distingue múltiplas canetas. Entra quando
  presets-por-device forem suportados.
- Já registrados no ADR-0003 (referências, Unity Input System) como futuros:
  flag explícita de `in_range`/proximidade (hoje implícita via
  `Option<TabletSample>` + pressure 0) e botões de barril.
- Fora de escopo até aparecer uso real: tangential pressure/wheel (airbrush),
  radius.

## Por que CPU e não GPU (evidência, 2026-11-26)

- Todo o ecossistema open source é CPU: Krita (todas as paint ops, multithread
  + SIMD/Vc; OpenGL só no canvas display), GIMP/GEGL e MyPaint. GPU brush no
  Krita é feature request aberta desde 2024, adiada pelos devs (a prioridade da
  comunidade ficou em Transform Masks e Liquify), nunca implementada.
- O único contra-exemplo open source é o Capy Canvas (engine brush 100% GPU em
  wgpu, sem fallback CPU). Análise do clone em fa0fe07 (v1.1.0): brushes
  molhados caem atrás da caneta até nos tablets de referência deles
  (1.0–2.6 updates/s no low tier; 7.7–33 updates/s para wet/blenders no top
  tier), e o port macOS segue "unqualified", com engasgos de 33–44 ms num
  M2 Pro — gargalos de compilação de shader, scheduling e apresentação, não do
  modelo CPU vs. GPU. A GPU move o limite (estado úmido residente), não o
  elimina.
- Custo e fidelidade: engine GPU exigiria redesign de cada paintop como
  shaders (o Capy tem ~170 WGSL) e produziria pixels diferentes do Krita,
  quebrando golden tests e a promessa .kpp deste ADR.
- Decisão mantida: ports CPU fiéis. A abstração de acesso a pixels
  (tiles/dirty-rect) deve permitir, no futuro, um colorsmudge GPU nativo
  (.cbrush) como engine NOVA — com o port CPU servindo de oracle —, nunca como
  substituta do port.
- Mistura espectral (ADR-0005) NÃO exige engine GPU: MyPaint 2.0 (2020) entrega
  spectral pigment blending 100% CPU em produção, e a MR K-M abandonada do
  Krita também era CPU/XSIMD. O caminho é LUT 3D por traço + bandas reduzidas +
  multithread; offload para compute shader é otimização posterior opcional.

## Update 2026-12-05

A fronteira com o PhotoCraft foi fixada em **ADR-0020**: arquitetura/processo
do PhotoCraft, render/matemática do Krita, sem herdar atalhos de renderização
dele. F1 (meio pixel) e F2 (AA) são mudanças de core em
`paintops/pixel.rs` + `mask.rs`.

## Update 2026-12-07: composição do traço (AlphaDarken Creamy por dab)

> Substitui o "Update 2026-12-06: wash/clamp" (cobertura máxima por traço,
> `StrokeCoverage`), revertido.

O Pixel op compõe **cada dab direto no layer** com a `KoCompositeOpAlphaDarken`
variante **Creamy** (o modo Normal do Krita): a cor é `lerp(dst, src,
mask·opacity)` e o ALFA é a **união** dos dabs em direção a `averageOpacity`
(média móvel do traço, `KoCompositeOp::ParameterInfo::updateOpacityAndAverage`,
exponent 0.1), com `flow` como taxa de aproximação (`calculateAlpha`). Fonte:
`KoCompositeOpAlphaDarken.h` + `KoAlphaDarkenParamsWrapperCreamy`.

Por que o wash/clamp estava errado: ele prendia o alfa de borda no máximo de
um único dab, ficando **mais fino/claro e duro** que o Krita; a medição
mostrou `max|muitos−1| = 0`. O Creamy une (`0.5 → 0.75` em dois dabs de
borda 0.5) e converge para a opacidade — a suavidade do bordo passa a ser
controlada pelo **Flow** (flow=1 satura; flow baixo dá rampa), como no Krita.
Bônus: sem o buffer do traço inteiro (`StrokeCoverage`), o custo é O(área do
dab)/dab e a memória cai. O piso do spacing efetivo continua 0.5 px
(`KisDistanceInformation::MIN_DISTANCE_SPACING`).

## Consequences
- Compatibilidade com .kpp preservada por engine; o trade-off aceito é cobrir
  menos features no início (fidelidade > amplitude).
- A infra de curvas/sensores é o caminho crítico: sem ela, parâmetros fixos
  não reproduzem preset real nenhum (size→pressure é o caso dominante).
- Curvas dependem de PenSample; input de pressão real continua bloqueado na
  decisão de GUI (Slint não expõe pressão — ver spike do ADR-0001).
- O stub colorsmudge NÃO é referência de compatibilidade até o port fiel.
