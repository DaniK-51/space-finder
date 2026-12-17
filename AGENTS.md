# AGENTS.md

SpaceFinder: a Windows GUI file explorer for finding and visualizing the largest
files. Rust + egui, targeting Windows. Build and packaging live in CI;
product overview: `README.md`.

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

## Releases

Pushing a tag `vX.Y.Z` triggers the release workflow
(`.github/workflows/release.yml`): it builds the exe and the installer,
generates SHA256 checksums and publishes a GitHub Release with auto-generated
notes. Keep the versions in `Cargo.toml` and `.github/installer/setup.nsi`
equal to the tag.

## Third-party licenses

License texts of dependencies are part of the installer payload. After changing
dependencies, regenerate `licenses/ThirdParty-Licenses.txt` with
`scripts/gen_licenses.py` and commit the result.
