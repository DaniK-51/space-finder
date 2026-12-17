# AGENTS.md

SpaceFinder: a Windows GUI file explorer for finding and visualizing the largest
files. Rust + egui, cross-compiled to Windows from WSL. Build entry point:
`build-installer.sh`; product overview and manual build steps: `README.md`.

## Language

Everything written in this repository is English: commit messages, docs, code
comments, UI texts.

## Before committing

A commit is done when `cargo check` is silent and `cargo test` is green.

## Commits — Conventional Commits

Format: `type(scope): description`

- type: feat | fix | docs | style | refactor | perf | test | build | ci | chore | revert
- description: imperative mood, lowercase, no trailing period, max 72 characters
- scope: optional; a module name — scanner, index, jobs, ui, treemap
- breaking change: `!` after type/scope plus a `BREAKING CHANGE:` paragraph in the body
- body when the "why" is not obvious; one logical change per commit

Example: `feat(scanner): skip hidden Windows system folders`

## Architecture invariants

- The UI thread never does heavy work: scanning, index save/load and list
  recalculation run in background threads (`src/scanner.rs`, `src/jobs.rs`), so
  the window always stays responsive.
- Every size exists in two metrics, logical and on-disk (`model::FileEntry`,
  `model::DirAgg`); the UI switches the metric, data carries both.
- One index snapshot per root: a new scan replaces the previous snapshot
  (`src/index.rs`).

## Third-party licenses

License texts of dependencies are part of the installer payload. After changing
dependencies, regenerate `licenses/ThirdParty-Licenses.txt` with
`scripts/gen_licenses.py` and commit the result.
