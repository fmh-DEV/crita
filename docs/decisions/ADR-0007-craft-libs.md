# ADR-0007: Adotar craft-libs (dock manager + formatos)
- Date: 2026-12-01 | Status: Accepted (substitui a decisão de "dock manager
  custom" do AGENTS.md/ADR-0003)

## Context
Ao implementar os primeiros docks do shell (`crates/workspace` +
`ui-egui` com `egui::Panel`), ficou claro que painéis fixos não são docks de
verdade (sem abas, grupos, flutuar, snap). Estudamos como o PhotoCraft
resolve: ele NÃO implementa dock manager — delega ao framework craft
(`storytold/craft-libs`, MIT/Apache-2.0 dual, compatível com GPL-3.0). O
PhotoCraft só tem o registry de painéis + um caminho único de mutação
(`apply(actions)`) sobre o `Workspace` do craft; o `DockArea` do craft é
view pura que retorna ações.

Levantamento do craft-libs (README + Cargo.toml do PhotoCraft):
- **Dock completo e testado**: abas, grupos, colunas, janelas flutuantes
  nativas, collapse-to-icons com flyout, persistência, permissões, gestos
  com Begin/Update/Commit. Meses de trabalho que não teríamos que fazer.
- **A suíte vai muito além da UI** — crates de formato/codecs diretamente
  úteis ao Crita: `craft-kra` (lê `.kra`/`.krz`: ZIP, maindoc.xml, tiles
  LZF), `craft-psd` (PSD/PSB + `.abr`, `.aco`, `.ase`, `.pat`, `.atn`,
  `.csh`, `.grd` — insumo direto do adaptador Photoshop do ADR-0006),
  `craft-xcf` (GIMP), `craft-cms` (ICC v2/v4 puro em Rust — candidato a
  substituir o plano lcms2 para CMYK), `craft-jpeg`, `craft-atomic`,
  `craft-dialogs`, `craft-menu`, `craft-keymap`.
- **Custos**: distribuição só via git (crates.io adiado); o release v0.1.0
  usa egui 0.36 enquanto a main já segue egui 0.37 (é o que o PhotoCraft
  pinna, rev `af4e818...`); sem semver na main — upgrades são migrações
  deliberadas; o `DockArea` vive sobre o sistema de contratos do craft
  (`Bind`, `Tracked`, command sources) — adoção puxa padrões do framework.

## Decision
1. **Adotar craft-libs como dependência de fundação**, pinnada num rev
   específico (modelo PhotoCraft: um único rev para todos os crates craft,
   `Cargo.lock` commitado, upgrade deliberado com leitura de release notes
   + testes). Toolchain ok: craft exige Rust 1.95+; temos 1.100.
2. **Dock manager: o do craft** (`craft-behavior::dock` como modelo +
   `DockArea` do craft-ui como widget), no lugar do dock manager custom.
   O `crates/workspace` deixa de ser o dono da mecânica de layout; o que
   fica nosso é o **registry de painéis do Crita e o vocabulário de
   comandos** (um caminho único de mutação, padrão `apply()` do
   PhotoCraft). Se o `crates/workspace` sobrevive como camada fina de
   comandos ou é absorvido é decidido no spike de adoção.
3. **Golden rule 1 preservada**: crates core de engine/documento NUNCA
   dependem de crates craft de UI. Crates craft de formato (craft-kra,
   craft-psd...) são puros (sem egui) e podem ser usados por crates core/
   adaptadores — verificar a ausência de deps GUI antes de adicionar cada
   um ao core.
4. **egui em lockstep com o craft**: ficamos no egui/eframe 0.37 (a main do
   craft já o usa); futuros upgrades de egui seguem o craft, não o
   calendário do egui.
5. **Formatos**: `craft-kra` e `craft-psd` viram os leitores planejados de
   interop Krita/Photoshop (o `.abr` do adaptador do ADR-0006 sai do
   craft-psd). O plano "CMYK via lcms2" é reavaliado contra `craft-cms`
   quando o export de print chegar (decisão adiada, não tomada aqui).

## Consequences
- O spike de adoção do dock reescreve a camada de painéis do `ui-egui`
  (registry + `apply()` + `DockArea`), substituindo os `egui::Panel`
  fixos atuais; esforço concentrado uma vez, em troca de anos de
  manutenção de dock manager.
- Tempo de build e superfície de dependências crescem; mitigado pelo pin
  único e pelo `Cargo.lock` commitado.
- Ficamos expostos ao ritmo da main do craft (sem semver): mitigado
  encapsulando tipos craft nas nossas fronteiras (registry/comandos) e
  atualizando o pin deliberadamente.
- AGENTS.md atualizado (decisão de docking substituída).
- O spike do dock é pré-requisito para o `apps/crita` (binário real) —
  painéis novos (layers, navigator, color) já nascem no modelo craft.

## Atualização de pins (2027-01-01, commit `01c7b6b`)
Alinhamento deliberado ao par verificado do PhotoCraft `v0.25.0` (ADR-0007 item 4:
egui em lockstep com o craft): `craft-libs` `a7a019e1`
(`a7a019e1a4b923a2cd3d75f367214e3d56f92c6f`), `egui` `3825167f`
(`3825167ffcd80f99c1c72993f084d7cd86c50ba9`), `craft-i18n.rev` `3cce58e1` e
`winit` inalterado em `60d49bec`.
