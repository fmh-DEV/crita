# Contributing to Crita

Thanks for helping! This file is deliberately short: it covers the build, the
tests, and the one rule that is easy to get wrong — bumping the external forks.

## 1. External forks (`[patch.crates-io]`) — why they exist

Crita builds on [`storytold/craft-libs`](https://github.com/storytold/craft-libs)
(the dock manager, form widgets, codecs — see
[ADR-0007](docs/decisions/ADR-0007-craft-libs.md)). craft-libs is built against
Storytold's **forks** of `egui` and `winit`, so the `[patch.crates-io]` block in
the root `Cargo.toml` points egui/eframe/winit (and craft's PDF/vector deps) at
those forks. **Do not remove it**: without it, craft's egui types and ours would
come from different sources and the workspace would not type-check.

`CRAFT_I18N_DIR` is **optional**: point it at a `storytold/craft-i18n` checkout
(the revision in [`craft-i18n.rev`](craft-i18n.rev)) to embed the UI catalogs;
with it unset the app builds and runs in English.

## 2. Build and test

The toolchain is pinned in [`rust-toolchain.toml`](rust-toolchain.toml) (Rust
1.95+ is required by craft-libs). All git-fork revisions and crates are locked
in `Cargo.lock`, which is committed — always use `--locked` so you build exactly
what CI builds:

```bash
cargo run -p crita-ui-egui --example shell        # run the app

cargo fmt --all --check
cargo test  --workspace --locked
cargo check -p crita-ui-egui --examples --locked
cargo clippy --workspace --all-targets --locked
```

CI runs the same commands on macOS and Linux (see
[`.github/workflows/ci.yml`](.github/workflows/ci.yml)). macOS is required
because `crita-input` has macOS-only AppKit code.

## 3. Bumping the forks — lockstep, isolated PR

`craft-libs`, the `storytold/egui` fork, the `storytold/winit` fork and the
`craft-i18n.rev` pin move **together**. They are only compatible at matching
revisions, so:

1. Update **all** of them in **one** PR — every `craft*` line and the
   `[patch.crates-io]` egui/winit revisions in `Cargo.toml`, plus
   `craft-i18n.rev`, and commit the regenerated `Cargo.lock`.
2. **Never mix a fork bump with a feature or fix.** The bump is its own
   isolated PR so it can be bisected and reverted on its own.
3. Read the upstream release notes / diff for each bump.
4. Run the full test suite **and** a manual smoke test of
   `cargo run -p crita-ui-egui --example shell` (draw, open docks, change the
   brush) before opening the PR.

## 4. Layering rules

- **Core crates stay GUI-free**: `brush-engine`, `render`, `engine`, `assets`
  and `input` must never depend on `craft` (UI) or `egui`. The UI depends on the
  core, never the reverse.
- Don't reimplement in `egui` what the craft components already provide
  ([ADR-0018](docs/decisions/ADR-0018-craft-first-architecture.md)).
