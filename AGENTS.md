# Atlas — Agent & Contributor Guide

Atlas is a **GPL-3.0-only** Rust desktop application (`egui`/`eframe` + `wgpu`) and CLI for browsing, exporting, converting, and editing Call of Duty fastfiles and maps.

## Source of Truth Docs

- **LLM & Agent master index:** [llms.txt](llms.txt) and [docs/LLMS.md](docs/LLMS.md) (read first to jump directly to any doc, wiki page, screenshot, CLI command, or module without full-repo discovery).
- **Roadmap & phase order:** [ROADMAP.md](ROADMAP.md) (single source of truth; do not create parallel roadmaps).
- **User manual & Wiki:** [docs/USER_MANUAL.md](docs/USER_MANUAL.md) and [docs/wiki/Home.md](docs/wiki/Home.md).
- **License & external references:** [.agents/rules/editor-references.md](.agents/rules/editor-references.md) and [ATTRIBUTION.md](ATTRIBUTION.md).
- **Technical records:** [docs/codol-asset-parity.md](docs/codol-asset-parity.md), [docs/map-editing-v0.6.md](docs/map-editing-v0.6.md).

## Build & Verify

```bash
cargo check --tests
cargo test --lib
cargo clippy --all-targets
cargo build --release
```

- **Gated integration tests** require locally owned installs via env vars (`CODOL_TEST_319`, `CODOL_TEST_GAME`, `CODOL_TEST_QA`, `CODOL_TEST_MW2`, `CODOL_TEST_MWR`, `CODOL_TEST_IW7`, `CODOL_TEST_HQ`), e.g. `cargo test --test mapwrite` with `CODOL_TEST_319` set.
- **CoDOL 3.19 `.ifs` helper:** `cd tools/ifs_helper && cargo build --release --target i686-pc-windows-msvc`.
- **Orphaned GUI test processes** can hang startup on Windows (`Get-Process atlas | Stop-Process -Force`).

## Guardrails

- **No game assets or retail data** in git; keep local captures, screenshots, and reference UI studies inside `.local/` (untracked).
- **GPL-3.0-only compliance:** verify per-file licenses before porting external code; attribute all reused designs/code in `ATTRIBUTION.md`. Never copy code from unlicensed repos (`iw3xo-radiant`, `sh1xo-radiant`, `harmony`).
- **Evidence discipline:** label claims *verified* (tested on real files or a running game) vs *assumed*; keep `README.md`, `--help`, and `ROADMAP.md` aligned with shipped behavior.
