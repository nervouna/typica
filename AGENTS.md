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

## Mac handoff

### 恢复工作区

在新 Mac 上准备 Xcode、Swift 6、Rust/Cargo、Python、Node 24 和已认证的 `git`、`gh`。在主 checkout 安装固定版本 `c434342d1acd9c33dead1c36b1072d1459d9c2c8` 的 [orchestrate skill](https://github.com/nervouna/agent-workflows/tree/c434342d1acd9c33dead1c36b1072d1459d9c2c8/skills/orchestrate)，位置为 `.agents/skills/orchestrate/`，然后重启 Codex。不要复制机器专属工具、私有笔记或锁文件。先检查工作区和 GitHub 登录，再安装依赖、构建 FFI、测试和构建。

```sh
git status -sb
gh auth status
gh pr list --repo nervouna/typica
npm ci --prefix backend
sh apple/scripts/build-rust-ffi.sh
swift test --package-path apple
swift build --package-path apple -c release --product TypicaApp
node scripts/check-gates.mjs
```

### 复现 Preview 1 安装失败

用浏览器从 [Preview 1 发布页](https://github.com/nervouna/typica/releases/tag/macos-0.1.0-preview.1) 下载 `typica-apple-macos-arm64.tar.gz`，解压得到 `Typica.app`，复现“应用已损坏”提示。对应提交 `769a3cb`，目标 macOS 14+ arm64，公开包 SHA-256 为 `63bc5e39d04bca88b420165378646915b6b7fd1382773539eea0cd228452801b`。GitHub `macos-15` 构建的自动测试通过（199 项 Swift 测试，含 9 项收集测试）。链接器只对二进制做 ad-hoc 签名。应用包缺少 `Contents/_CodeSignature/CodeResources`，完整的 `.app` 没有签名和公证。先在归档文件旁核对哈希，再在解压的应用旁诊断。

```sh
shasum -a 256 typica-apple-macos-arm64.tar.gz
codesign --verify --deep --strict --verbose=2 Typica.app
syspolicy_check distribution Typica.app
```

结果是旧包的诊断，不代表唯一原因。不要绕过系统保护或声称修复。更多背景见 [Apple 安装测试说明](https://developer.apple.com/forums/thread/130560)。

### 签名、公证与试用

未来发布时在 Mac 上用本地 Developer ID Application 身份及 Keychain 私钥签最终 `.app`，启用 hardened runtime 和时间戳。用 `notarytool` 的 Keychain profile 提交并确认 accepted，然后 staple、validate、重打包复查。在全新系统或独立测试账户里用浏览器重新下载并实际启动后才报告成功。凭据不得进入 Git、聊天或 CI。本次交接未签名、公证或发布新版。

维护由单台机器排期，因为本地锁按 checkout 共享。按置顶 [Owner Actions](https://github.com/nervouna/typica/issues/1) 中的真实用户场景试用，先用 `File → Collect…` 分别保存一个网页链接、一张图片和一个小文档，为条目选择普通文件夹、添加标签，再断网重启检查。[#386](https://github.com/nervouna/typica/issues/386) 取消可能留下缓存，[#388](https://github.com/nervouna/typica/issues/388) 的离线 AI 策略指示偶有间歇问题。其他场景按 #1 排序。优先真实 macOS 反馈，其次 iOS、Android，Windows 与 Linux 桌面最后。
