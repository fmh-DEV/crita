# ADR-0012: Interface localisation (runtime language switch)
- Date: 2026-12-03 | Status: Accepted (base + shell migration) | Related: ADR-0007

## Context

O shell tinha strings hardcoded. O PhotoCraft (mesmo stack craft/egui) já
tem i18n completo sobre `craft-i18n` e troca de idioma **em runtime** (sem
reiniciar): `thread_local CURRENT`, `t()` por frame, `sync_context` que
reinstala fontes e o `Host` reconstruído com `.lang()` para os widgets do
craft. Reaproveitamos esse padrão em vez de inventar.

## Decision

1. **Catálogos embutidos no build** (`craft-i18n-build`): `build.rs` chama
   `Catalogs::new("crita").app_dir("i18n")` — lê `CRAFT_I18N_DIR` (checkout
   compartilhado) e/ou `i18n/<locale>/crita.tsv` no repo. Sem catálogo, build
   inglês; nada quebra (fallback = texto-fonte).
2. **Módulo `crates/ui-egui/src/i18n.rs`**: `I18N` estático, `LANGUAGES`
   (en, pt-br, es), `t()`, `set_current`, `current`, `sync_context`,
   `build_host`, `languages()`, `code()`, `lang_from_pref`.
3. **Troca em runtime**: a cada frame o app resolve `language` (preferência
   `auto` = locale do sistema) e chama `set_current` + `sync_context` (fonte +
   repaint). Se o idioma mudou, reconstrói o `Host` do craft
   (`build_host`) — os widgets do craft (Color panel, dock) re-traduzem pelo
   cache de `Words` por `generation`. **Sem reiniciar.**
4. **Seletor**: submenu "Language" no top bar, com as línguas oferecidas pelo
   próprio nome (Português (Brasil), English…). A escolha grava o código em
   `language`.
5. **Escopo desta rodada**: base + migração dos labels do shell (top bar,
   tool settings, Advanced Tool Settings/Brush Tip) e catálogo pt-BR. O core
   (`brush-engine`) segue sem i18n; só a UI traduz.
6. **Fontes**: `sync_context` reinstala `UiFonts` (I18nScripts) na troca, para
   scripts Han/árabe quando esses idiomas entrarem.

## Consequences

- (+) Troca de idioma imediata, sem reiniciar; inglês é sempre o fallback e o
  texto-fonte nunca fica "sumido".
- (+) Novas línguas = 1 linha em `LANGUAGES` + `i18n/<code>/crita.tsv`;
  traduções também podem vir de `CRAFT_I18N_DIR` (storytold/craft-i18n).
- (−) Cobertura inicial parcial: labels do brush editor/tool settings
  migrados; textos de status/preview e mensagens internas ainda em inglês
  (entram conforme mexermos). RTL (árabe/hebraico) ainda não foi exercitado.
- Pendência: catálogo oficial em craft-i18n (`locales/*/crita.tsv`) e menu
  nativo i18n (o `mac_layout` já aceita `LayoutOptions::label`).

## Referências

- PhotoCraft `crates/ui-egui/src/i18n.rs` e `app/framework.rs`
  (`set_current`/`sync_context`/`build_host`).
- `craft-i18n`, `craft-i18n-build`, `craft_host::Host::with_lang`.
