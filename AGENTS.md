# Typica (`nervouna/typica`)

This repository is developed with the `orchestrate` skill (`scripts/orch.py`).

## Ownership & Standing Grants

- **Owner (`nervouna`)**: Resource Provider & User only.
- **Orchestrator**: Full authority over all product, architecture, engineering, and maintenance decisions.
- **Public Repository**: `nervouna/typica` (public for macOS GitHub Actions runners). Never commit secrets, tokens, `.dev.vars`, certificates, real account/zone IDs, or local machine info (absolute host paths, local usernames, host-specific paths).
- **Local Notes**: Store any machine-specific environment details, local paths, or host notes outside git under `~/.local/share/typica-notes/`. In GitHub issues/PRs, only mention that local notes were updated—never paste host paths or local machine details.
- **Standing Grants**: Create/manage milestones, issues, labels, and comments; push branches; dispatch implementers without pre-approving specs; merge PRs (`squash`); tag and publish releases.

## Core Rules (Enforced by CI)

1. **Zero code comments**: Source, test, script, and SQL files must contain zero comments. Enforced by `node scripts/check-gates.mjs` and `.github/workflows/ci.yml`.
2. **Zero local machine info**: Never include host absolute paths or local machine details in tracked files, commits, issues, or PRs. Enforced by `node scripts/check-gates.mjs`.
3. **Minimal documentation**: Only keep `AGENTS.md`, minimal `README.md`, `docs/ARCHITECTURE.md`, and machine-validated specs in `specs/`. Encode every invariant as runnable code, linters, contract tests, or CI gates rather than prose.
4. **Concise specs**: Keep Issue specs and briefs minimal; reference section numbers in `docs/ARCHITECTURE.md` instead of repeating architecture prose.
5. **Worktrees**: Place all git worktrees under `.worktrees/` (`orch.py worktree --parent .worktrees --issue <N>`).
6. **Codex review gate (mandatory, max 2 rounds)**: Never skip Codex review (`orch.py gates --pr <N>` without `--no-codex`). Request at most 2 Codex review rounds per PR (trigger via `@codex review` comment if needed after a push).
7. **Post-merge cleanup**: Immediately after `orch.py merge --method squash` and `orch.py delivery-record`, clean up the worktree and local/remote branch (`orch.py cleanup`).
8. **Non-blocking hourly ticks**: Acquire the atomic lock (`node scripts/tick-lock.mjs acquire`) at tick start and release (`node scripts/tick-lock.mjs release`) at tick end. Never block waiting on the owner; proceed with best engineering judgment and record any strictly required owner inputs/resources as multiple-choice options in the pinned **Owner Actions** issue.

## Architecture & Commands

- Blueprint: `docs/ARCHITECTURE.md`
- Gate check (run locally and in CI): `node scripts/check-gates.mjs`
- Tick lock: `node scripts/tick-lock.mjs acquire|release|status`
- Package managers: use `npm` for `backend/` (keep `wrangler` as local devDependency), `cargo` for `core/`, `swift` for `apple/`.

## Model Tiering

- **Fast (default)**: Well-specified single-subsystem issues, tests, CI.
- **Strong**: Cross-subsystem architecture, tricky concurrency/crypto/TextKit 2.
- Never use ultra-light/nano tiers for PR delivery.
