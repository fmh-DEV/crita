# Nota de auditoria — fronteira Core ↔ UI e riscos dos forks

Data: 2026-12-12. Escopo: blindagem contra os forks externos; auditoria sem
mudança de código (ADR-0007, ADR-0018, ADR-0003).

## 1. Fronteira Core ↔ UI (dependências)

Auditados os `Cargo.toml` de `crates/*`:

- `brush-engine`, `engine`, `assets`, `render`: **nenhuma** dependência de
  `craft`, `egui`, `winit` ou `eframe`. ✅
- `input`: usa `objc2*` (AppKit) no macOS; **não** puxa `craft`/`egui`/`winit`.
  O `winit` só aparece como doc-comment ("beside winit") e no `Cargo.lock` via
  `eframe`/`egui-winit` da UI. ✅
- `ui-egui`: único crate com `craft`, `eframe`, `craft-i18n`. ✅

Conclusão: a regra Core ↔ UI está respeitada.

## 2. Lógica de domínio em `DockPanels`/`CanvasTool` (pontos a isolar)

`Bodies` (`impl DockPanels`) e `BrushTool` (`impl CanvasTool`) são finos e
delegam para métodos de `CritaApp` — bom. Mas alguns métodos de `CritaApp`
misturam decisão de UI com estado de domínio. Prioridade para isolar em
comandos do `crita-engine` (`ToolState`/`Journal`), sem fazer isso agora:

1. **`CritaApp::physical_brush_params` + `current_brush`** montam o brush físico
   a partir de `tools.brush` + `brush_color` + `brush_editor.opts` + `no_color`.
   É derivação de estado de ferramenta; deveria ser um método do `ToolState`
   (engine) consumido pela UI. Prioridade **alta** (duplica a regra de
   `no_color`/erase e de `physical_smoothing`).
2. **`crita_brush_engine::PaintingMode::Erase` / `no_color`**: o flag mora em
   `ColorPanelCtx` (UI) e é traduzido em `physical_brush_params`. O estado "sem
   cor" deveria ser propriedade do `ToolState`, não do painel de cor.
3. **Live preview** (`live_stroke`, `live_render_for_color`, `rerender_live_stroke`):
   é replay determinístico do último `StrokeCommand` — a mecânica cabe no
   `engine` (Journal), hoje está no `CritaApp`. Prioridade **média**.
4. **`brush_editor.opts` (draft) + coalescing por gesto** em `logic`/`ui`:
   já usa `SetBrush`/`Journal`, mas o *commit* por frame (`set_brush`) é
   disparado pela UI; poderia ser um tipo `BrushDraft` do engine. Prioridade
   **baixa**.
5. **`canvas_body` / `BrushTool`**: fazem pan/zoom/at/serverhit no widget —
   legítimo (view). Só o caminho de *tinta* (begin/continue/end_stroke) é
   domínio e já vai para o `engine`. OK.

## 3. `storytold/winit` e o backend de tablet (ADR-0003)

Verificado no `Cargo.lock`/código:

- O fork é `winit` 0.30.13 pinado (`git+…/storytold/winit?rev=f8b490f…`).
- Ele arrasta os crates necessários aos backends futuros: **`wayland-client`
  + `wayland-protocols`**, **`xkbcommon-dl`**, **`calloop`**, **`drm`** (Linux
  X11/Wayland) e **`windows-sys`** (Windows); **`raw-window-handle` 0.6.2** para
  obter o handle nativo da janela; **`objc2-app-kit 0.2.2`** (AppKit) no macOS.
- Ou seja: o fork expõe normalmente `raw-window-handle` e os eventos/backends
  de janela necessários para implementar o backend de tablet em Linux
  (X11/Wayland) e Windows sem trocar de `winit`.

Conclusão: o caminho para o tablet cross-platform (ADR-0003) está aberto; o que
o `crita-input` precisa é do handle nativo (`raw-window-handle`) por plataforma
para instalar o listener (XInput2/`libinput`/Windows Pointer, como hoje faz com
`NSEvent` no macOS). Nenhuma mudança de código de input foi feita.

## 4. Riscos residuais e mitigação

- **Característica**: forks git sem semver; upgrades são migrações
  deliberadas. Mitigado por: rev único pinado, `Cargo.lock` commitado,
  `rust-toolchain.toml` pinado e CI `--locked` (`.github/workflows/ci.yml`).
- **Regra de bump**: `craft-libs` + `egui`/`winit` forks + `craft-i18n.rev`
  sobem **juntos**, em PR isolado (ver `CONTRIBUTING.md`).

## 5. Acompanhamento (resolvido em 2026-12-12)

- **Estado de ferramenta no core:** `foreground`/`background`/`transparent_erase`,
  `physical_brush_params(dpi_scale)`, `physical_smoothing`, `build_paint_op` e o
  `LiveStroke`/replay foram movidos para `crita-engine`; o `CritaApp` apenas
  sincroniza a cor do painel, dispara o re-render (checkbox + mudança de cor) e
  marca `canvas_damage`. Itens 1–3 da seção 2, portanto, atendidos.
- **Warnings de clippy zerados** e o CI agora roda
  `cargo clippy --workspace --all-targets --locked -- -D warnings`.
