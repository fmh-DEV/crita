# ADR-0011: Window frame policy and the macOS menu bar
- Date: 2026-12-03 | Status: Accepted | Related: ADR-0003, ADR-0007

## Context

O shell usava `eframe::run_native` com `NativeOptions` padrão: o sistema
desenhava o frame e não havia menu nativo no macOS. O PhotoCraft (mesmo
stack craft/egui) já resolve isso com `craft-window::policy` (quem desenha o
frame) e `craft-menu` (`mac::install`), e o `embed::logic` do runtime já
roteia o fechamento por `craft-quit`.

## Decision

1. **Uma decisão de frame por execução** (`window::decide`), antes de abrir a
   janela: `craft-window::policy::decide_for(Prefix("CRITA"), Backend, pref)`.
   A mesma `Decision` alimenta o `ViewportBuilder`
   (`policy::apply`) e o `InstallSpec::frame`, para o runtime e o SO
   concordarem sobre quem desenha a barra.
2. **Preferência por plataforma, hoje**: macOS = `Integrated` (`Frame::Inset`,
   `fullsize_content_view`, traffic lights sobre o conteúdo); Windows/Linux =
   `System`, porque o Crita ainda não desenha caption buttons. O override
   `CRITA_TITLEBAR=app|system` continua valendo nos dois casos (é lido pela
   policy).
3. **Inset do macOS no top bar**: a barra "Crita + window" reserva
   `MacInset::leading` (78 px) para os traffic lights e arrasta a janela
   (`ViewportCommand::StartDrag` quando o painel recebe o drag). Sem isso o
   título ficaria sob as luzes e não haveria como mover a janela.
4. **Menu nativo no macOS** (`craft-menu`): instalado no `CreationContext`
   (antes do winit pôr o menu default), a partir de um `MenuBar` mínimo; o
   `mac_layout` sintetiza o app menu (Hide/Quit), Window (Minimize/Zoom) e
   Help. `NativeMenu::poll`/`take_clicks` rodam a cada frame: Quit vai por
   `craft-quit` (fecha a janela raiz e o `embed::logic` decide o fechamento),
   Minimize pelo runtime. Itens customizados entram quando houver sistema de
   comandos.
5. **Core intocado**: nada de janela/menu fora de `ui-egui`.

## Consequences

- (+) Fecha o ciclo nativo no macOS (menu + traffic lights + quit seguro) e
  deixa o mesmo caminho pronto para Windows/Linux quando houver barra própria.
- (+) O frame é decidido uma vez; viewport e runtime não divergem.
- (−) No macOS a barra do app é a do shell (topo do dock), sem o título
  nativo; arrastar depende do `StartDrag` da barra.
- Pendências: caption buttons para Windows/Linux (para virar `Integrated` por
  padrão), abas destacáveis/multi-janela (`WindowList`), menu i18n e itens de
  menu reais (File/Edit).

## Referências

- `craft-window::policy` (`decide_for`, `apply`, `Frame`), PhotoCraft
  `window_policy` e `native_options`.
- `craft-menu` (`mac_layout`, `mac::install`) e `craft-quit`.
- Runtime: `embed::install/before_input/logic/before_ui`.
