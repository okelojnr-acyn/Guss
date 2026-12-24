# Changelog

All notable changes to this project are documented in this file. Format
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added

- Item names follow Friday's products. Linked to Friday, a sale or stock
  entry whose item isn't exactly one product ("soda" when the shop has
  Soda 500 ml and Soda 300 ml) asks which one before saving: the closest
  products as buttons (at most six), "New product: soda", or Cancel; a
  typo offers the near spelling. An exact name takes Friday's spelling
  unasked. The sync no longer invents a duplicate product for a vague name.
- Shared Guss (`GUSS_FRIDAY__SHARED=true` with Friday's `fgs_shared_` key):
  one bot for every Friday Cloud business that turned Guss on. Friday says
  which business a Telegram user is in; each business keeps its own SQLite
  file under `GUSS_FRIDAY__SHARED_DIR` (default `/app/data/orgs`), model
  budget and sync. Strangers are told to press Link my Telegram in Friday,
  and when Friday can't be reached nobody is let in.
- `PostgresStore`, implementing the same `Store` trait as `SqliteStore`,
  behind the `postgres` Cargo feature. Storage backend is now selected at
  runtime from `GUSS_STORE__URL`'s scheme (`sqlite:` vs
  `postgres://`/`postgresql://`) via a new `AnyStore` dispatcher.
- End-to-end CI verification of local Whisper speech-to-text against a
  real synthesized speech sample, closing out the "hasn't been verified
  end-to-end" caveat in the Status section.
- `.github/workflows/ci.yml`: fmt/clippy/test on every push and PR, plus
  dedicated jobs exercising the Postgres and local-Whisper feature-gated
  paths.
- Repository governance: `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`,
  `SECURITY.md`, issue/PR templates, `AGENTS.md`/`CLAUDE.md`.
- Mermaid diagrams in `docs/ARCHITECTURE.md` (crate dependency graph,
  inbound-message sequence, storage dialect dispatch, voice pipeline).

### Changed

- Applied `cargo fmt` across the workspace and added a format check to
  CI (previously unformatted; no behavior change).

## [0.1.0] - development history prior to this changelog

- Scaffolded the Guss workspace: domain model, SQLite store, config
  loading.
- Added the LLM structured-output provider and NLU extraction pipeline.
- Added the insights aggregation engine and bilingual (en/id) report
  rendering.
- Wired the CLI channel end-to-end with confirmation-before-commit and
  undo.
- Wired voice (STT/TTS) into the CLI channel, feature-gated for local
  Whisper.
- Added the Telegram channel with webhook-redelivery dedup and bounded
  concurrency.
- Added the WhatsApp Cloud API channel with webhook signature
  verification.
- Added the scheduler for proactive EOD/weekly/monthly report pushes.
- Added the `guss init` wizard, Docker/Compose setup, and full bilingual
  documentation.
