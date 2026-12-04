# ADR-0010: Advanced Tool Settings (protótipo de UI)
- Date: 2026-12-02 | Status: Accepted (protótipo) | Related: ADR-0002, ADR-0006

## Context

O Pixel Engine já tem curva/sensores, Size/Opacity/Flow, geometria do dab e
Spacing/Scatter/Sharpness. Mas a única forma de testar dinâmica era um slider
"sim pressure" e checkboxes soltos na tool settings. O editor de brush do
Krita (segunda referência) mostra o que falta: "Enable Pen Settings", lista de
sensores, curva editável e preview.

## Decision

1. **Painel `Advanced Tool Settings`** (ex-"brush editor") como aba ao lado
   de Tool Settings (dock do craft), seguindo o fluxo do CSP e a **ordem do
   Krita** (Opacity, Flow, Size, Ratio, Spacing, Mirror, Softness, Rotation,
   Sharpness, Scatter): cada opção tem um
   **olho** que a expõe (ou não) na janela Tool Settings, na ordem fixa da
   lista. Tool Settings mostra só o que está marcado;
   com o layout do Krita:
   - lista de opções já implementadas (Size, Ratio, Spacing, Mirror,
     Softness, Rotation, Sharpness, Scatter, Opacity, Flow), com checkbox de
     habilitado;
   - seção **Brush Tip** na ordem do Krita (Mask Type, Shape, Anti-alias,
     Ratio, Fade H/V com link, Angle, Spikes, Randomness, Density, Spacing +
     Auto, curva de softness), aberta por padrão, com o **preview da máscara**
     acima dos campos. O preview usa o `Picture` do craft (checkerboard +
     textura por `Revision`) em vez de um widget próprio: gera
     `AutoBrushMask` no raio fixo com ratio/angle do tip, como o
     `KisAutoBrush::image()` que o Krita encaixa no tab Auto. Diameter fica no
     Tool Settings (Size); Precision é opção do paint op (subpixel), não do
     tip. hardness e spacing saíram da tool settings;
     o painel ficou com 400 px para o preview e os campos não cortarem;
   - lista de opções **não portadas** (Color, Texture, Masked Brush)
     desabilitadas, para a lacuna ficar visível;
   - lado direito: strength, "Enable Pen Settings", lista de sensores
     (cada linha selecionável edita a curva daquele sensor, mesmo com o
     checkbox de ativação vazio), "Share curve across all settings", curve
     mode (multiply/add/max/min/difference), o editor de curva cúbica e as
   opções do sensor selecionado (DrawingAngle: Lock angle, Fan corners, angle
   offset e passo; Fade/Distance/Time: Repeat e Length);
   - preview de pressão 10%→100% pintado com o `PixelBrush` real.
2. **Fonte única de verdade**: `BrushOptions` (os `CurveOption` do
   `PixelBrushParams`) vive no app e é aplicado a cada traço; tool settings,
   brush editor e stroke leem o mesmo estado. Nada de reconstruir opções por
   traço a partir de flags soltas.
3. **Curva editável** é o `CubicCurve` do core: arrastar pontos, duplo clique
   adiciona, clique direito remove interior; extremos com x fixo. Nada de
   reimplementar a spline na UI.
4. **Sensores sem fonte** (TangentialPressure, Speed, Time, Perspective)
   aparecem desabilitados com tooltip — o core os ignora com segurança até o
   input/timestamp chegar (ADR-0002, nota PenSample).
5. **Preview** usa a engine real (mesmo caso de uso do golden test), então a
   curva tem efeito visível sem tablet. Ele só re-renderiza quando os params
   mudam (cache por `Debug`), para não pesar no frame.

## Consequences

- (+) Dinâmica testável hoje, inclusive mouse (pressão simulada); a UI não
  inventa parâmetros que o core não consome.
- (+) O mesmo `BrushOptions` servirá para presets `.kpp`/`.cbrush` (ADR-0006):
  é a estrutura que será serializada.
- (−) É protótipo: sem undo/redo de edição de brush, sem presets salvos nem
  múltiplas brushes; a lista de opções ainda não cobre Color/Texture/Masked
  Brush/Brush Tip.
- Próximo passo: fechar o Pixel Engine (Airbrush/Rate, Color dynamics,
  Texture, Masked Brush) e então ligar o editor ao formato de preset.

## Referências

- Krita Brush Editor (General/Pen Settings/Curves) — referência visual.
- Core: `brush-engine/src/sensors.rs` (CurveOption/SensorData/CubicCurve),
  `paintops/pixel.rs` (PixelBrushParams).
- Layout de painéis/dock: ADR-0007.
