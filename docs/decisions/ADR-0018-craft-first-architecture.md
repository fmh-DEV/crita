# ADR-0018: Arquitetura craft-first (reusar craft, importar o Krita)
- Date: 2026-12-05 | Status: Accepted (critério de aceite para todo commit) | Related: ADR-0002, ADR-0006, ADR-0007, ADR-0010, ADR-0013, ADR-0016, ADR-0017

## Context

A regra do produto: o Crita deve ter a **mesma arquitetura dos produtos
craft** (PhotoCraft e irmãos), **reusando o que o craft já resolveu** e
importando do Krita só o que é do domínio de pintura. O caminho errado é
reimplementar no Crita uma peça que existe no craft, ou colocar lógica de
domínio em `egui` cru.

Este ADR fixa esse critério e a fronteira entre as camadas, para a revisão de
qualquer commit.

## Camadas (mesma divisão do PhotoCraft)

| Camada | Craft | PhotoCraft | Crita |
|---|---|---|---|
| Núcleo de pintura | — | `paint` (dinâmica, path walking, dabs), `compose` | `brush-engine`, `render` |
| Comandos/journal | — | `engine-core`/`engine` (`paint.stroke`, `tools.setBrush`) | **falta** (porta: `StrokeSession`) |
| Fronteira app↔craft | `craft::ui::canvas::{RasterDisplay, RasterSource}`, `DockPanels` | `crates/ui-egui` implementa os traits | `crates/ui-egui` |
| Componentes de UI | `craft::ui::{form, controls, choice, pickers, display, layout_components, graph}` | usa esses | **hoje usa `egui` cru** (dívida) |
| Canvas | `craft::ui::canvas::Canvas`/`CanvasSpace` | `RasterDisplay` + `gpu_canvas` | `CanvasView` próprio (dívida) |

Regra: **core não conhece craft/egui** (já vale: `brush-engine`, `render`);
**UI não inventa widget nem canvas** quando o craft tem o componente.

## O que já está na linha

- Motor de pincel é port do Krita e independente de UI (`ADR-0002`, `0006`).
- Suavização é core (`ADR-0017`): `brush-engine::smoothing` + `StrokeSession`,
  fora do widget e fora do paint op — equivale ao runner de `paint` do
  PhotoCraft sobre o `Smoother` de `dynamics.rs`.
- Redução de exibição é composição (`ADR-0016`): `crita-render`, oráculo do
  compositor wgpu; não é box filter no widget.
- Dock/janela/menu/color vêm do craft (`ADR-0007`); canvas e editor usam a
  `DockArea` do craft.
- **Assets de pincel/textura (Brush Tips/Textures reais):** `crates/assets`
  (catálogo de disco + cache preguiçoso de bitmaps preparados, sem GUI) alimenta
  a UI, que produz `SampledTip`/`GrayTile` e os entrega à engine via
  `crita-engine` (`ToolState::set_predefined_tip` / `set_texture_bitmap`). A
  **engine (`crita-brush-engine`) NÃO depende de `assets`**: recebe apenas o
  `GrayTile` imutável (`Arc`), sem disco e sem alocação por dab. `assets`
  depende de `brush-engine` (puro) e é consumido só por `ui-egui`. Formatos de
  disco (`.gbr`/`.gih`/`.pat`/`.png`) são lidos pelo `assets`; a UI só mostra
  thumbnails (`Vec<u8>` RGBA, sem `egui` dentro do crate de assets).

## Dívida declarada (o que ainda não é craft-first)

1. ~~`CanvasView` próprio~~ — feito: o painel CANVAS usa
   `craft::ui::canvas::Canvas` + `CanvasSpace` + `RasterDisplay` e um
   `RasterSource` (`CanvasSource`) sobre o `Image`, com a redução em
   `crita-render` (ADR-0016, fases 2/3), e o input entra pelo **ToolHost** do
   craft (`CanvasTool` = `BrushTool`), com o picture mostrado depois do tool
   no mesmo pass. O que falta é ligar o `StrokeSmoother` do core e os tool
   options a esse `CanvasTool`.
2. **Widgets `egui` crus** no Brush Editor / Tool Settings
   (`egui::Slider`, `ComboBox`, `DragValue`, `Checkbox`, `ScrollArea`):
   devem migrar para `craft::ui::form::{Field, SliderField}`,
   `craft::ui::pickers::Select`, `craft::ui::choice::Checkbox` e os widgets de
   brush do craft-draw (`craft::draw::ui::brush_settings::{BrushSizeField,
   TipAngle, TipEllipse, DynamicControl, DynamicControlRow}`), como o
   PhotoCraft faz em `panels/brush_sections.rs`. **Parcial**: o grupo do
   smoothing no Tool Settings já usa `Select`, `SliderField` e `Checkbox` do
   craft. Em `ec73a98`, os 22 `ComboBox` e 4 `DragValue` restantes migraram para
   `craft::ui::pickers::Select` (`widgets/select.rs`) e `craft::ui::text::NumberField`
   (`widgets/value.rs::number_i32`); restam `egui::ScrollArea` e `ui.checkbox`
   avulsos (ex.: `layers.rs`, `asset_manager.rs`).
3. ~~Comandos~~ — feito (base): `crita-engine` tem `ToolState` (engine +
   brush preset + smoothing), `Journal` e o comando `SetBrush` com
   `validate_brush` + coalescing por gesto; `paint.stroke` é
   `StrokeCommand` e captura o brush do `ToolState`. A UI agora edita um
   **draft** e commita `tools.setBrush`; não escreve o brush direto. Falta a
   camada `CommandSet` genérica/undo-redo e o MCP (o journal é um `Vec` de
   entradas tipadas, sem transporte).
4. **Curva de sensores em `egui` cru** (`curve_editor` em `brush_editor.rs`):
   o craft tem `craft::ui::graph` e o craft-draw tem os widgets de dinâmica.
5. **Feature `draw` do craft não habilitada** em
   `crates/ui-egui/Cargo.toml` (`features = ["ui", "window", "menu",
   "color-ui", "cms"]`): os widgets de brush do craft-draw exigem `draw`.

## Regra de revisão (checklist)

Antes de aprovar/commitar:

- A lógica é de pintura/composição? Vai para `brush-engine`/`render`, sem
  craft/egui.
- É UI? Usa o componente do craft correspondente; não criar widget novo sem
  antes procurar em `craft::ui::*` e `craft::draw::ui::*`.
- É canvas? O alvo é `Canvas`/`RasterDisplay` do craft; nada de segundo
  sistema de textura.
- É mutação do documento/pincel? Deve ser um comando (journal/MCP), não escrita
  direta no estado da UI.
- Importou código do Krita? Fundamento e proveniência no ADR da peça
  (ADR-0002/0006/0015/0017), com os paths de referência.
- Nova dependência? Só craft/egui fixados pelo ADR-0007, ou justificativa.

## Consequências

- Os commits atuais (brush tip, redução, smoothing) estão **core-first** e na
  linha craft; a dívida de UI/canvas é dívida declarada, não uma escolha de
  arquitetura nova.
- A próxima fase de UI deve ser migração para os componentes craft (itens 1–5),
  não mais widgets `egui` no editor de pincel.
