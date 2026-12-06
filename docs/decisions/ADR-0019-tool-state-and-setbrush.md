# ADR-0019: ToolState, tools.setBrush e journal (Engine First)
- Date: 2026-12-05 | Status: Accepted (working tree) | Related: ADR-0002, ADR-0006, ADR-0017, ADR-0018

## Context

O editor de pincel do Crita era dono do estado: `BrushOptions` vivia em
`ui-egui` e cada widget escrevia direto (`&mut`) nele. Consequências: nenhum
journal da edição, sem coalescing de arrasto, automação/MCP não alcançava o
brush, validação/clamp espalhados, e `paint.stroke` não registrava com que
brush o traço saiu.

O PhotoCraft nunca faz isso: o painel emite `tools.setBrush` (patch +
`coalesce`) e lê o estado da sessão. O estado do brush é do core.

## Decision

Novo crate `crita-engine` (na borda do `engine-core` do PhotoCraft):

- `ToolState { engine_id, brush: PixelBrushParams, smoothing: SmoothingOptions }`
  — o estado da ferramenta ativa. O preset do brush é o tipo do **engine**
  (`PixelBrushParams`), não um tipo de UI; `PixelBrushParams` ganhou
  `PartialEq` para permitir diff/journal.
- `ToolState::validate_brush` — um só lugar de clamp (size 1..1000,
  opacity 0..1, spacing 0.02..10, ratio/fade 0..1, auto-spacing 0.05..5).
- `ToolState::set_brush(journal, draft, coalesce)` — aplica o draft validado
  e registra `SetBrush { before, after, coalesce }`.
- `Journal` com entradas tipadas:
  - `Entry::SetBrush(BrushEdit)` — um arrasto de slider com o mesmo
    `coalesce` **funde** numa entrada (o `before` fica o do início do gesto);
  - `Entry::PaintStroke(StrokeCommand)` — o traço inteiro, replayável.
- `StrokeCommand.brush` agora é `PixelBrushParams` (não opaco): o comando do
  traço é auto-contido para replay, no formato do `Stroke` do PhotoCraft.

Na UI (`ui-egui`):

- o `BrushEditor` edita um **draft** (`PixelBrushParams`); `BrushOptions` e o
  seu `apply()` deixaram de existir como tipo próprio (o editor usa o preset
  do core e `option_of`/`option_of_mut` para a dinâmica);
- depois do dock, o app chama `tools.set_brush(&mut journal, draft, coalesce)`
  com `coalesce = Some("brush")` enquanto o ponteiro está pressionado (um
  arrasto = um comando) e sincroniza o draft de volta com `tools.brush`;
- no `press`, o traço usa `tools.brush` (o estado commitado), e
  `StrokeCommand.brush` é esse preset com a cor de foreground — o journal
  mostra “editei o brush, então pintei com ele”.

## Consequences

- A UI não é mais a fonte da verdade do brush; o core é.
- O journal é a sequência real (`SetBrush`…`PaintStroke`…), testável: o teste
  `ui_drag_then_stroke_leaves_two_entries` prova que 3 frames de arrasto viram
  **um** `tools.setBrush` e que o `paint.stroke` carrega o brush final.
- Validação fica num só lugar; um agente/MCP futuro só precisa emitir os
  mesmos comandos.
- Ainda falta: `CommandSet` genérico + undo/redo sobre o journal, transporte
  MCP, e migrar o resto dos controles `egui` para os widgets craft
  (ADR-0018 itens 2–3).

## Reference

- PhotoCraft `crates/engine-paint/src/cmd/brush_cmds.rs` (`paint.stroke`,
  `tools.setBrush`, `merge_brush`/`validate_brush`, coalesce por gesto).
- PhotoCraft `crates/paint/src/lib.rs` (`Stroke`/`StrokePoint`).
- ADR-0017 (StrokeCommand/StrokeSession), ADR-0018 (craft-first).
