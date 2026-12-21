# Typica (`nervouna/typica`)

Codex runs the `orchestrate` skill from [nervouna/agent-workflows](https://github.com/nervouna/agent-workflows/tree/main/skills/orchestrate). Install just that skill in the main checkout at `.agents/skills/orchestrate/`. Run `python3 .agents/skills/orchestrate/scripts/orch.py` there for the `orch.py` commands below. Use Node 24 for CI and an authenticated GitHub CLI supporting `gh pr checks --json bucket,name,link`. If the system CLI lacks these fields, prepend the trusted project-local CLI directory from local notes to `PATH` in the main checkout.

## Roles and priorities

- Owner `nervouna` provides resources and uses the product. The orchestrator owns product, architecture, engineering and maintenance, writes issue specs, dispatches isolated implementers, independently reviews and verifies, then merges and releases.
- Standing grants cover milestones, issues, labels, comments, branch pushes, dispatch without spec preapproval, squash merges, tags and publishing releases. Keep working on unblocked items. Record required external resources or irreversible owner choices as multiple-choice items in pinned **Owner Actions** (#1).
- Prioritize real macOS trial feedback, then iOS, then Android, with Windows and Linux desktops last. Preserve shared core contracts and CI across every platform. Avoid speculative feature milestones.

## Repository rules

- Public repository. Keep secrets, tokens, `.dev.vars`, certificates, real account or zone IDs, host paths, local usernames and machine details out of tracked files, commits, issues and PRs. Store local notes outside Git in `~/.local/share/typica-notes/`. Only mention that notes were updated.
- Zero comments in source, tests, scripts and SQL. Limit documentation to this file, minimal `README.md`, `docs/ARCHITECTURE.md` and machine-validated `specs/`. Encode invariants in tests and CI. Run `node scripts/check-gates.mjs`.
- Use npm for `backend/` with Wrangler as a local dev dependency, Cargo for `core/` and Swift for `apple/`. Reference architecture section numbers in concise issues and briefs. Size each issue for one substantial vertical slice (~15–25 minutes), one implementer and one PR.

## Dispatch

1. Acquire `node scripts/tick-lock.mjs acquire` once per maintenance tick. Stop immediately on exit 2. Keep the returned UUID owner. All worktrees share the main checkout's 55-minute lock. `CODEX_THREAD_ID` is optional metadata. Pass `--pid` only for a process that lives through the tick.
2. Before every dispatch or rework, run `node scripts/tick-lock.mjs check --owner <owner>`. While exit 0, continue reviewing, merging and dispatching unblocked work. On exit 4 (35 minutes), finish wrap-up without further dispatch. Stop on lock errors. Always run `node scripts/tick-lock.mjs release --owner <owner>` before ending the tick.
3. At most **two open PRs**. Count work in flight against that cap and parallelize only strictly disjoint files. Use `orch.py worktree --parent .worktrees --issue <N>` and `orch.py brief`. Implementers work strictly inside `.worktrees/<N>-<slug>` from `origin/main`, push and open the PR. Never rebase or force-push.
4. Choose a model explicitly by difficulty at each dispatch. Give cross-model native Codex workers a self-contained brief with `fork_turns="none"`. Record the resolved model in the delivery record. Use equivalent available tiers if versions change. Never use nano or ultra-light models for delivery.
   - GPT-6 Luna medium for isolated documentation and straightforward tests.
   - GPT-6.2 Sol medium for standard coding and CI, high for bounded multi-file changes.
   - GPT-6.1 Terra for visual and UI validation when available.
   - Reserve GPT-6.3 Astra high or xhigh for cross-subsystem ambiguity, data loss or security risks, concurrency and complex TextKit work. Avoid default inheritance of Astra.

## Review and delivery

1. Sync changed bases with `orch.py sync`, rerun every acceptance command on the current head, inspect the diff and check `orch.py leftovers`. Require green CI and Codex review via `orch.py gates --pr <N> --sha <head> --wait 180`. Cap blocking waits at 180 seconds. Never bypass review.
2. Codex reviews automatically. Check `codex-review-state:v1`, existing requests and the reported round before triggering `@codex review` via `gates --request-review`. Fix actionable round-one findings and request round two after push. Never request a third round. Reply to and resolve findings with evidence.
3. After round two, hold P0/P1 defects or uncertain severity for targeted verification or convert to draft and record a choice in #1. For only P2–P4 nits or false positives, record each disposition with `orch.py review --deviations` and track deferred defects. Merge only after gates and acceptance pass.
4. Post `orch.py review --pr <N> --sha <head> --verdict accepted` with evidence. Run `orch.py merge --pr <N> --sha <head> --method squash --no-cleanup`, then `orch.py delivery-record`. Immediately remove the worktree and local branch with `orch.py cleanup --branch <N>-<slug>`, verify remote branch removal, run `git fetch origin --prune` and update the milestone tracking issue.
