import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { parseArgs, promisify } from "node:util";

const DEFAULT_TTL_SECONDS = 3300;
const DEFAULT_BUDGET_SECONDS = 2100;

async function mainCheckout() {
  const { stdout } = await promisify(execFile)("git", ["worktree", "list", "--porcelain", "-z"], { encoding: "utf8" });
  const first = stdout.split("\0", 1)[0];
  if (!first.startsWith("worktree ")) throw new Error("missing_main_checkout");
  return first.slice("worktree ".length);
}

function isPidAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    return err.code !== "ESRCH";
  }
}

function readLock(lockPath) {
  try {
    const data = fs.readFileSync(lockPath, "utf8");
    try {
      const lock = JSON.parse(data);
      if (typeof lock?.owner === "string" && lock.owner && Number.isFinite(Date.parse(lock.acquiredAt))) {
        return lock;
      }
    } catch {
    }
    return { corrupt: true, acquiredAt: fs.statSync(lockPath).mtime.toISOString() };
  } catch (err) {
    if (err.code === "ENOENT") return null;
    throw err;
  }
}

function computeTiming(lock) {
  const ttlSeconds = Number.isFinite(lock.ttlSeconds) ? lock.ttlSeconds : DEFAULT_TTL_SECONDS;
  const softBudgetSeconds = Number.isFinite(lock.softBudgetSeconds) ? lock.softBudgetSeconds : DEFAULT_BUDGET_SECONDS;
  const elapsed = Math.max(0, (Date.now() - Date.parse(lock.acquiredAt)) / 1000);
  let staleReason = null;
  if (elapsed >= ttlSeconds) {
    staleReason = lock.corrupt ? "corrupt_lock" : "ttl_expired";
  } else if (Number.isInteger(lock.holderPid) && lock.holderPid > 0 && !isPidAlive(lock.holderPid)) {
    staleReason = "pid_dead";
  }
  return {
    stale: staleReason !== null,
    staleReason,
    elapsedSeconds: Math.floor(elapsed),
    softBudgetSeconds,
    ttlSeconds,
    remainingBudgetSeconds: Math.max(0, Math.floor(softBudgetSeconds - elapsed)),
    remainingTtlSeconds: Math.max(0, Math.floor(ttlSeconds - elapsed)),
    canDispatch: !lock.corrupt && !staleReason && elapsed < softBudgetSeconds,
  };
}

function reply(code, result) {
  process.exitCode = code;
  console.log(JSON.stringify(result));
}

function acquire(lockPath, existing, timing, args) {
  if (existing && !timing.stale) {
    return reply(2, { acquired: false, lockPath, existing, ...timing });
  }
  const ttlSeconds = Number(args.ttl ?? DEFAULT_TTL_SECONDS);
  const softBudgetSeconds = Number(args.budget ?? DEFAULT_BUDGET_SECONDS);
  const holderPid = Number(args.pid ?? 0);
  if (![ttlSeconds, softBudgetSeconds].every((n) => Number.isFinite(n) && n >= 0) ||
      !Number.isSafeInteger(holderPid) || holderPid < 0 || holderPid > 2147483647) {
    return reply(1, { acquired: false, reason: "invalid_lock_options" });
  }
  const payload = {
    owner: args.owner || `tick-${randomUUID()}`,
    holderPid,
    threadId: process.env.CODEX_THREAD_ID || null,
    acquiredAt: new Date().toISOString(),
    softBudgetSeconds,
    ttlSeconds,
  };
  const temp = `${lockPath}.${randomUUID()}`;
  try {
    fs.writeFileSync(temp, JSON.stringify(payload, null, 2) + "\n", { flag: "wx", mode: 0o600 });
    if (existing) fs.renameSync(temp, lockPath);
    else fs.linkSync(temp, lockPath);
  } catch (err) {
    if (err.code === "EEXIST") return reply(2, { acquired: false, lockPath, reason: "contention" });
    throw err;
  } finally {
    fs.rmSync(temp, { force: true });
  }
  reply(0, { acquired: true, lockPath, ...payload });
}

function run(cmd, lockPath, args) {
  const existing = readLock(lockPath);
  const timing = existing && computeTiming(existing);
  if (cmd === "acquire") return acquire(lockPath, existing, timing, args);
  if (cmd === "status") {
    if (!existing) return reply(0, { locked: false, canDispatch: true, lockPath });
    return reply(0, { locked: !timing.stale, lockPath, existing, ...timing });
  }
  if (!existing) {
    if (cmd === "release") return reply(0, { released: true, existed: false });
    return reply(1, { ok: false, canDispatch: false, reason: "missing_lock" });
  }
  if (!args.owner || args.owner !== existing.owner) {
    const failure = cmd === "release" ? { released: false } : { ok: false, canDispatch: false };
    return reply(3, { ...failure, reason: "owner_mismatch", existing });
  }
  if (cmd === "release") {
    fs.unlinkSync(lockPath);
    return reply(0, { released: true, existed: true, removed: existing });
  }
  if (timing.stale) {
    return reply(1, { ok: false, reason: timing.staleReason, existing, ...timing });
  }
  reply(timing.canDispatch ? 0 : 4, { ok: true, owner: existing.owner, ...timing });
}

async function main() {
  const cmd = process.argv[2];
  if (!["acquire", "check", "release", "status"].includes(cmd)) {
    throw new Error("usage: node scripts/tick-lock.mjs <acquire|check|release|status> [--owner ID] [--pid PID] [--budget SEC] [--ttl SEC]");
  }
  const { values } = parseArgs({
    args: process.argv.slice(3),
    options: { owner: { type: "string" }, pid: { type: "string" }, ttl: { type: "string" }, budget: { type: "string" } },
  });
  const dir = path.join(await mainCheckout(), ".worktrees");
  fs.mkdirSync(dir, { recursive: true });
  const guard = new DatabaseSync(path.join(dir, ".tick-guard.sqlite"));
  try {
    guard.exec("PRAGMA busy_timeout = 5000; BEGIN IMMEDIATE");
    run(cmd, path.join(dir, ".tick.lock"), values);
  } finally {
    guard.close();
  }
}

try {
  await main();
} catch (err) {
  reply(1, { ok: false, reason: err.message });
}
