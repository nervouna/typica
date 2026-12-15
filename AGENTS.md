# Typica (`nervouna/typica`)

This repository is developed with the `orchestrate` skill (`scripts/orch.py`).

## Ownership & Standing Grants

- **Owner (`nervouna`)**: Resource Provider & User only.
- **Orchestrator**: Full authority over all product, architecture, engineering, and maintenance decisions.
- **Public Repository**: `nervouna/typica` (public for macOS GitHub Actions runners). Never commit secrets, tokens, `.dev.vars`, certificates, real account/zone IDs, or local machine info (absolute host paths, local usernames, host-specific paths).
- **Local Notes**: Store machine-specific paths, environment baselines, or host notes outside git under `~/.local/share/typica-notes/`. In GitHub issues/PRs, only state that local notes were updated—never paste host paths or local machine details.
- **Standing Grants**: Create/manage milestones, issues, labels, and comments; push branches; dispatch implementers without pre-approving specs; merge PRs (`squash`); tag and publish releases.

## Core Rules (Enforced by CI & Scripts)

1. **Zero code comments**: Source, test, script, and SQL files must contain zero comments. Enforced by `node scripts/check-gates.mjs` and `.github/workflows/ci.yml`.
2. **Zero local machine info**: Never include host absolute paths or local machine details in tracked files, commits, issues, or PRs. Enforced by `node scripts/check-gates.mjs`.
3. **Minimal documentation**: Only keep `AGENTS.md`, minimal `README.md`, `docs/ARCHITECTURE.md`, and machine-validated specs in `specs/`. Encode every invariant as runnable code, linters, contract tests, or CI gates rather than prose.
4. **Concise, substantial specs**: Keep Issue specs and briefs minimal; reference section numbers in `docs/ARCHITECTURE.md` instead of repeating architecture prose. Size each issue as a substantial, self-contained vertical slice (~15-25 min implementation, not 5-minute micro-PRs) so hourly ticks make meaningful progress.
5. **Worktrees**: Place all git worktrees under `.worktrees/` (`orch.py worktree --parent .worktrees --issue <N>`). Implementers work strictly inside `.worktrees/<N>-<slug>`.
6. **Concurrency & tick budget**:
   - Hard cap: **at most 2 concurrent open PRs** (parallelize only strictly disjoint files; never dispatch new issues while 2 PRs are open).
   - Cap blocking gate waits at `--wait 180`.
   - Acquire the atomic lock at tick start (`node scripts/tick-lock.mjs acquire`, which records `ANTIGRAVITY_CONVERSATION_ID`, auto-generates a UUID `owner`, 35m soft dispatch budget, and 55m hard TTL, and automatically reclaims orphaned locks whose owning conversation is `RUN_STATE_IDLE` or gone). If exit code `2`, stop immediately.
   - Run `node scripts/tick-lock.mjs check --owner <owner>` before every new dispatch or rework cycle; while exit code is `0` (within the 35m budget), continue reviewing/merging newly opened PRs and dispatching next unblocked slices up to the 2-PR cap. When exit code is `4` (soft budget exceeded), dispatch nothing new, finish wrap-up, and release.
   - Always release (`node scripts/tick-lock.mjs release --owner <owner>`) before ending a tick.
7. **Codex review gate (mandatory, max 2 rounds)**:
   - Never skip Codex review (`orch.py gates --pr <N>` without `--no-codex`).
   - Codex auto-runs on PR open: check existing comments for `codex-review-state:v1` before commenting `@codex review` so round 1 is not double-triggered.
   - Round 1 findings: fix actionable defects and request Round 2 via `@codex review` after push.
   - After Round 2 (never request Round 3):
     - **0 findings** + CI green + acceptance pass -> merge.
     - **P0/P1 real bug or security defect** -> do not merge; run a final targeted fix verified by orchestrator, or convert PR to Draft and log a multiple-choice item in **Owner Actions**.
     - **Only P2-P4 nits / false positives** + CI green + acceptance pass -> record explicit disposition for each item in `orch.py review --deviations` (open follow-up issues if worthwhile) and merge.
8. **Post-merge cleanup**: Immediately after `orch.py merge --method squash` and `orch.py delivery-record`, remove the worktree and local/remote branch (`orch.py cleanup` + `git fetch origin --prune`) and update the milestone tracking issue.
9. **Non-blocking autonomy**: Never block waiting on the owner; proceed with best engineering judgment and record any strictly required external resources or irreversible choices as multiple-choice options in the pinned **Owner Actions** issue (`#1`).

## Architecture & Commands

- Blueprint: `docs/ARCHITECTURE.md`
- Gate check (local & CI): `node scripts/check-gates.mjs`
- Tick lock & budget check: `node scripts/tick-lock.mjs acquire|check|release|status`
- Package managers: `npm` for `backend/` (keep `wrangler` as local devDependency), `cargo` for `core/`, `swift` for `apple/`.

## Model Tiering

- **Fast (default)**: Well-specified single-subsystem issues, tests, CI.
- **Strong**: Cross-subsystem architecture, tricky concurrency/crypto/TextKit 2.
- Never use ultra-light/nano tiers for PR delivery.
