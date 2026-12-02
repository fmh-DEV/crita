# ADR-0009: Color panel (craft-color-ui, Pigment.O-inspired UX)
- Date: 2026-12-02 | Status: Accepted (MVP, congelado até o Pixel Engine fechar)

## Context

Até aqui a cor de trabalho era escolhida por 5 swatches fixos + o diálogo
genérico do egui (`color_edit_button_srgba`). Isso não permite testar cores
de verdade e ignora como artistas tradicionais pensam: em **percentuais de
tinta (CMYK)**, não em RGB.

Referência de UX: **Pigment.O** (https://github.com/EyeOdin/Pigment.O,
GPL-3.0, plugin Python para Krita) — docker de picker/sampler com anel de
matiz + triângulo, harmônicos, mixers, sliders em muitos espaços (incl. CMYK),
cores fixadas, histórico e máscaras.

**Correção importante**: antes de escrever um widget próprio, verificamos o
**craft-libs** (já é dependência de fundação, ADR-0007). Ele tem o crate
**`craft-color-ui`** com um seletor de cor completo, e o `craft` o reexporta
como `craft::color_ui` (feature `color-ui`). Portanto **não** implementamos um
picker caseiro — adotamos o do craft. (O widget provisório foi descartado.)

O que o `craft-color-ui` entrega (`ui` module):
- `ColorWheel` (anel de matiz + triângulo ou quadrado), `ColorDisc`,
  `ColorArea`, `ColorStrip`, `ColorRamp`, `HexField`/`HexPair`.
- **`ColorPanel`** (painel tipo Photoshop): poços foreground/background, nove
  views (`ColorPanelMode`: HueCube, BrightnessCube, **ColorWheel**,
  Grayscale/RGB/HSB/**CMYK**/Lab/Web sliders), rampa de espectro, recent
  colors, menu (copiar hex/HTML, inverter, complemento, novo swatch).
- Diálogo de picker (`ColorPickerDialog`), popover, droppers/eyedropper,
  color samplers, screen color picker, `SwatchPalette`, `ColorHud`.
- **CMYK real via perfil** (`CmykModel` sobre `craft_cms::convert::CmykConverter`
  — perfil coated embutido ou o do documento), em percentuais de tinta.
- Harmônicos (`HarmonyWheel`/`HarmonyPanel`), `LutPicker`, gradientes.
- O modelo de cor e conversões vivem em `craft-theme`; transform e perfis em
  `craft-cms` (sem egui).

Isso cobre, de fábrica, quase tudo que o Pigment.O oferece e que planejávamos
construir à mão — inclusive **CMYK com perfil**, não só a conversão de tela.

## Decision

1. **Adotar `craft-color-ui`** (via `craft` feature `color-ui`). Golden rule 1
   preservada: a UI depende do craft; o **core não**.
2. **Painel `color` próprio no dock** (CSP layout: coluna direita, acima de
   tool settings), **composto** de primitivas do craft, na ordem do Picker do
   Pigment.O:
   - `SwatchPair` com wells foreground/background (troca e default);
   - `ColorWheel` persistente (anel + triângulo SV) — o HSB é mantido entre
     frames para o matiz sobreviver a um arrasto por cinza;
   - `ChannelRow`s do modelo escolhido (RGB/HSB/CMYK/Lab) com **track em
     gradiente** e campo numérico; CMYK pelo `CmykModel` via `craft-cms`
     (perfil coated embutido por enquanto);
   - `SwatchPalette` com paleta fixa e linha "recent".
   Nada de `ColorPanel` monolítico: o cubo/ramp embutido dele não é o layout
   do Pigment.O. O empilhamento wheel + sliders + swatches é composição nossa
   sobre widgets do craft, sem reimplementar desenho de cor.
3. **Modelos extras e mixers depois**: HSL/HCY/RYB/YUV/XYZ/XYY/ARD/LRGB/LCH
   serão `ColorModel`s na crate do app (trait público do craft), e os mixers
   Kelvin/Pole/Linear serão matemática pura no core + panel. Nenhum dos dois
   exige fork do craft.
3. **Estado**: a cor de trabalho é `craft_theme::Srgba` (sRGB encodado 0..1 +
   alpha). As edições vêm em `ColorPanelOutput.edits` e são aplicadas ao
   `Srgba`; o brush consome `.r/.g/.b` em `Rgba`.
4. **Eyedropper é ferramenta (tool), não botão do color picker**: entra na
   toolbar como `Tool::Eyedropper` ("I"). Clicar/arrastar no canvas amostra a
   cor visível sob o cursor (composta sobre branco, como a exibição) e escreve
   na cor de trabalho. O picker escolhe/edita; o eyedropper lê da tela — não
   misturar as duas responsabilidades. Color picker de tela (captura do SO) e
   color samplers do craft ficam para quando houver captura/medição.
5. **Paleta e histórico**: `SwatchPalette` do craft sob o painel (paleta
   fixa de 16 tons + linha "recent"), com o histórico alimentado ao iniciar
   cada traço. O craft mostra uma view por vez (wheel OU sliders), diferente
   do empilhamento simultâneo do Pigment.O; é o modelo do craft e evita
   duplicar widgets. **Escopo agora vs. depois**: MVP = painel com Color
   Wheel + views de sliders (RGB/HSB/CMYK) + hex + palette/recent. Depois:
   abrir o
   `ColorPickerDialog` completo no clique do poço, color samplers, harmônicos,
   swatch libraries e perfil CMYK do documento. Não reimplementar nada disso.
6. **Descartado**: nosso `color_selector.rs` e `color/spaces.rs` caseiros
   (eram corretos, mas duplicavam o craft). A conversão RGB/HSV/HSL/CMYK e o
   hex passam a ser do `craft-theme`/`craft-color-ui`.

## Consequences

- (+) Muito menos código nosso; comportamento testado e com acessibilidade do
  craft (AccessKit, i18n, temas); CMYK **com perfil** já disponível.
- (+) Consistência com o resto do shell craft (ADR-0007).
- (−) A API do craft é baseada em `Bind`/`Contract` e edit events — a
  integração é menos "direta" que um widget egui crua; o painel precisa
  traduzir `edits` → `Srgba`.
- (−) CMYK depende de perfis (`craft-cms`); sem perfil do documento usamos o
  coated embutido — rotular isso quando o export de impressão entrar.
- Próximo passo: ligar o `ColorPickerDialog` no clique do poço e habilitar
  color samplers/harmônicos conforme a necessidade do fluxo de arte.

## Referências

- craft-libs `color-ui`: `crates/color-ui` (reexport `craft::color_ui`).
- `craft-theme` (modelo de cor e conversões), `craft-cms` (perfis CMYK).
- Pigment.O: https://github.com/EyeOdin/Pigment.O (GPL-3.0) — inspiração de UX.
- Mistura de pigmento: ADR-0005 (`color::spectral`, K-M).
