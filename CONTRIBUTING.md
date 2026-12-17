# Contributing

Project conventions — language, commit policy, quality gate, architecture
invariants — live in [AGENTS.md](AGENTS.md). Read it before your first change.

## Quick start

1. Fork the repository and branch from `main`.
2. Make your change; keep `cargo check` silent, `cargo test` green and
   `cargo clippy --all-targets` clean.
3. Open a pull request using the template.

CI builds and packages the project on every push and pull request; build
artifacts are attached to the workflow run.
