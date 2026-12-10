# Attribution

Crita is licensed under **GPL-3.0-or-later** (see [`LICENSE`](LICENSE)). The
third-party material below is used at build time or through the pinned
`craft` crates; it is not relicensed by Crita.

## UI translations (craft-i18n)

| Path | Title | Author | Source | License |
|---|---|---|---|---|
| Embedded at build time from [storytold/craft-i18n](https://github.com/storytold/craft-i18n) `locales/<code>/common.tsv` and `locales/<code>/crita.tsv` (revision in [`craft-i18n.rev`](craft-i18n.rev)); Crita's own catalogs live in `crates/ui-egui/i18n/<locale>/crita.tsv` | UI translations (all offered languages) | craft-i18n and Crita contributors; per-language credits and provenance in [craft-i18n's ATTRIBUTION.md](https://github.com/storytold/craft-i18n/blob/main/ATTRIBUTION.md) | <https://github.com/storytold/craft-i18n> | MIT OR Apache-2.0 (craft-i18n), per that project's notice |

- The **lookup/fallback/plurals** library and the **build helper** come from
  [storytold/craft-libs](https://github.com/storytold/craft-libs) at the rev
  pinned in the workspace `Cargo.toml` (`craft-i18n`, `craft-i18n-build`),
  consistent with the single-rev rule in ADR-0007.
- The **catalogs** are an **optional build input**: `crates/ui-egui/build.rs`
  embeds them from a `CRAFT_I18N_DIR` checkout of `storytold/craft-i18n` (at
  the commit in `craft-i18n.rev`), merged with the local
  `crates/ui-egui/i18n/` catalogs. With `CRAFT_I18N_DIR` unset the interface is
  English only; with `CRAFT_I18N_REQUIRED=1` (CI/releases) a missing checkout
  is a build error. No catalog file from `storytold/craft-i18n` is committed
  here.

## Optional build input: craft-fonts (no font files in this repo)

Builds made with `CRAFT_FONTS_DIR` embed UI fonts (per-script, e.g. CJK) from
[storytold/craft-fonts](https://github.com/storytold/craft-fonts) at a pinned
commit through the craft crates; **no font file from it is committed here**.
Per-file authors, sources and licences:
[craft-fonts `ATTRIBUTION.md`](https://github.com/storytold/craft-fonts/blob/main/ATTRIBUTION.md).

Without `CRAFT_FONTS_DIR`, the UI falls back to the system's installed fonts
(and egui's default fonts), so a build still works, just without the bundled
script coverage.
