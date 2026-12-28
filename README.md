# Crita

A drawing and painting application for comics and manga, written in Rust.

The name says it: **Krita with a C, for comics.** Crita combines the
powerful, open brush engine philosophy of [Krita](https://krita.org) with
the comic-focused production workflow of
[Clip Studio Paint](https://www.clipstudio.net) — panel layouts,
screentones, and page management — built from the ground up as free and
open source software.

## Status

Crita is in an early but working phase: the brush engine, canvas pipeline and
the CSP-style UI shell all build and run today. The architecture is decided
through ADRs ([Architecture Decision Records](docs/decisions/)); the technical
roadmap (engine specialization, canvas pipeline, engine/UI separation) lives
in [ADR-0022](docs/decisions/ADR-0022-roadmap.md), and the craft-first layering
rule in [ADR-0018](docs/decisions/ADR-0018-craft-first-architecture.md).

Current workspace crates:

| Crate | Responsibility |
|---|---|
| `brush-engine` | CPU brush engine (Krita-style masks, dabs, dynamics, pigment mixing) — no GUI deps |
| `render` | CPU compositor (oracle for the future GPU compositor) |
| `engine` | Document/command layer: `ToolState`, `Journal`, `StrokeCommand` |
| `assets` | Brush-asset catalog: disk scan, metadata index, lazy prepared-tip cache |
| `input` | Pen-tablet input (pressure/tilt/rotation/eraser), macOS AppKit today |
| `ui-egui` | The application shell (craft + egui/eframe) |
| `apps/crita` | The canonical `crita` desktop binary (`cargo run -p crita`) |

## Running the app

```bash
cargo run -p crita --locked
```

`CRAFT_I18N_DIR` is optional: point it at a `storytold/craft-i18n` checkout to
embed the interface catalogs; without it the app runs in English.

## Building & testing

The toolchain is pinned in [`rust-toolchain.toml`](rust-toolchain.toml) and all
dependencies (including the external forks — see [CONTRIBUTING.md](CONTRIBUTING.md))
are locked. Prefer `--locked`:

```bash
cargo test --workspace --locked
cargo check -p crita-ui-egui --examples --locked
cargo clippy --workspace --all-targets --locked
cargo fmt --all --check
```

## Design principles

- **Core/GUI separation** — the brush engine, document model, renderer and
  assets never depend on GUI crates; the GUI depends on the core, never the
  reverse.
- **Latency is a hard requirement** — pen-to-pixel must stay under ~30 ms on
  high-refresh displays.
- **Free software first** — ported Krita code keeps its copyright headers and
  provenance; everything stays GPL.

## Contributing

Contributions are welcome — code, bug reports, feature ideas, or docs. See
[CONTRIBUTING.md](CONTRIBUTING.md) for build/test instructions and the
important rule about bumping the external forks in lockstep.

## License

Crita is free software, licensed under the
[GNU General Public License v3.0 or later](LICENSE).
