---
name: arnis-contribute
description: Build, test, and contribute to the Arnis Rust/Tauri codebase. Use when changing generation code, fixing bugs, running CI-equivalent checks, adding assets, or preparing a pull request against louis-e/arnis.
---

# Contribute to Arnis

Arnis is an Apache-2.0 Rust project (Tauri GUI optional) at [github.com/louis-e/arnis](https://github.com/louis-e/arnis). Goals called out in the README: modularity, performance, documentation, usability, and cross-platform support (Windows, macOS, Linux).

## Layout (high level)

| Path | Role |
| --- | --- |
| `src/args.rs` | CLI flags (clap); source of truth for user-facing options |
| `src/main.rs` | Entry, GUI vs CLI dispatch, `--capabilities` |
| `src/element_processing/` | OSM element → blocks |
| `src/elevation/`, `src/ground*.rs`, `src/terrain_surface.rs` | Terrain |
| `src/world_editor/` | World writers |
| `src/bedrock_addon/`, `src/luanti_block_map.rs`, `src/hytale_block_map.rs` | Non-Java outputs |
| `assets/` | Icons, structures, trees, vehicles, facades, … |
| `tests/` | Integration / offline / golden tests |
| `Cargo.toml` | Package `arnis` version, `gui` feature (default) |

GUI feature wires Tauri. Headless generation uses `--no-default-features`.

## Build

```sh
# CLI only (matches README command-line build)
cargo run --release --no-default-features -- --bbox="…" --output-dir="…"

# GUI
cargo run --release

# Release binary checks used in CI
cargo build --all-targets --all-features --release
```

Nix: `flake.nix` / `nix run github:louis-e/arnis -- …`.

## Lint and test (repo CI)

From `.github/workflows/ci-build.yml`:

```sh
cargo fmt -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo build --all-targets --all-features --release
cargo test --all-targets --all-features
```

Run the subset that covers your change before claiming done. `tests/offline.rs` and similar spawn the `arnis` binary (`CARGO_BIN_EXE_arnis`); they need a successful build of the bin target.

When you change CLI flags:

1. Update `src/args.rs` (docs comments are what `--help` shows).
2. Confirm `--capabilities` still lists the long flag (`capabilities_json` in `src/args.rs`).
3. Add or adjust unit tests in the `#[cfg(test)]` modules in `args.rs` when behaviour is subtle (defaults, conflicts, One World rules).

## Editing guidance

- Keep modules separated (fetch → process → write) rather than collapsing pipelines.
- Prefer deterministic behaviour; avoid introducing non-reproducible randomness without a seeded path (`deterministic_rng` exists for a reason).
- Do not add download mirrors or alternate “official” sites in docs — README warns that only arnismc.com and this GitHub repo are official.
- Large binary assets belong under `assets/` with the same patterns as neighbouring files; check existing README/ATTRIBUTION notes in asset folders.
- Luanti block mapping in `src/luanti_block_map.rs` carries LGPL attribution — preserve headers when touching it.

## PR workflow

1. Fork and branch from `main`.
2. Make a focused change; include tests when logic is non-obvious.
3. Run the CI commands above locally when practical.
4. Open a PR against `louis-e/arnis` with a clear description of behaviour and how you verified it.

Wiki contribution topics and CLI docs: [GitHub Wiki](https://github.com/louis-e/arnis/wiki/). Code of conduct: `CODE_OF_CONDUCT.md`.

## Quick verification after a CLI change

```sh
cargo run --release --no-default-features -- --help
cargo run --release --no-default-features -- --capabilities
cargo test --all-features args::
```

For a tiny offline smoke (no network success expected without cache): see `tests/offline.rs` for the intended `--offline` failure mode rather than inventing new network-heavy fixtures.
