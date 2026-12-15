import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

const ROOT = process.cwd();
const WORKTREES_DIR = path.join(ROOT, ".worktrees");
const LOCK_PATH = path.join(WORKTREES_DIR, ".tick.lock");
const DEFAULT_TTL_SECONDS = 3300;
const DEFAULT_BUDGET_SECONDS = 2100;
const CONVERSATION_PROBE_TIMEOUT_MS = 2000;

function isPidAlive(pid) {
  if (!Number.isInteger(pid) || pid <= 0) {
    return false;
  }
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

function readLock() {
  if (!fs.existsSync(LOCK_PATH)) {
    return null;
  }
  try {
    return JSON.parse(fs.readFileSync(LOCK_PATH, "utf8"));
  } catch {
    return { corrupt: true };
  }
}

async function probeConversationAlive(conversationId) {
  if (!conversationId) {
    return { checked: false, alive: true, reason: null };
  }
  if (process.env.ANTIGRAVITY_CONVERSATION_ID && conversationId === process.env.ANTIGRAVITY_CONVERSATION_ID) {
    return { checked: true, alive: true, reason: "self_conversation" };
  }
  const address = process.env.ANTIGRAVITY_LS_ADDRESS;
  const csrf = process.env.ANTIGRAVITY_CSRF_TOKEN;
  if (!address || !csrf) {
    return { checked: false, alive: true, reason: null };
  }
  try {
    const response = await fetch(`http://${address}/product.v1.ConversationService/GetConversation`, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "Connect-Protocol-Version": "1",
        "x-antigravity-csrf-token": csrf,
      },
      body: JSON.stringify({ conversationId }),
      signal: AbortSignal.timeout(CONVERSATION_PROBE_TIMEOUT_MS),
    });
    if (response.status === 404) {
      return { checked: true, alive: false, reason: "conversation_not_found" };
    }
    if (!response.ok) {
      return { checked: false, alive: true, reason: null };
    }
    const data = await response.json();
    const runState = data?.state?.runState;
    if (runState === "RUN_STATE_IDLE") {
      return { checked: true, alive: false, reason: "conversation_idle" };
    }
    return { checked: true, alive: true, reason: runState ?? "running" };
  } catch {
    return { checked: false, alive: true, reason: null };
  }
}

async function computeTiming(lock, fallbackTtl, fallbackBudget) {
  const ttlSeconds = Number.isFinite(lock?.ttlSeconds) ? lock.ttlSeconds : fallbackTtl;
  const softBudgetSeconds = Number.isFinite(lock?.softBudgetSeconds) ? lock.softBudgetSeconds : fallbackBudget;
  const elapsedSeconds = (Date.now() - Date.parse(lock?.acquiredAt ?? "")) / 1000;
  const validElapsed = Number.isFinite(elapsedSeconds) && elapsedSeconds >= 0;

  let staleReason = null;
  if (!lock || lock.corrupt) {
    staleReason = "corrupt_lock";
  } else if (!validElapsed || elapsedSeconds > ttlSeconds) {
    staleReason = "ttl_expired";
  } else if (lock.holderPid && !isPidAlive(lock.holderPid)) {
    staleReason = "pid_dead";
  } else if (lock.conversationId) {
    const probe = await probeConversationAlive(lock.conversationId);
    if (probe.checked && !probe.alive) {
      staleReason = probe.reason;
    }
  }

  const stale = staleReason !== null;
  const roundedElapsed = validElapsed ? Math.floor(elapsedSeconds) : null;
  const remainingBudgetSeconds = validElapsed ? Math.max(0, Math.floor(softBudgetSeconds - elapsedSeconds)) : 0;
  const remainingTtlSeconds = validElapsed ? Math.max(0, Math.floor(ttlSeconds - elapsedSeconds)) : 0;
  const canDispatch = !stale && validElapsed && elapsedSeconds < softBudgetSeconds;
  return {
    stale,
    staleReason,
    elapsedSeconds: roundedElapsed,
    softBudgetSeconds,
    ttlSeconds,
    remainingBudgetSeconds,
    remainingTtlSeconds,
    canDispatch,
  };
}

function parseArg(flag, fallback) {
  const idx = process.argv.indexOf(flag);
  if (idx === -1 || idx + 1 >= process.argv.length) {
    return fallback;
  }
  return process.argv[idx + 1];
}

async function acquire() {
  const ttlSeconds = Number(parseArg("--ttl", String(DEFAULT_TTL_SECONDS)));
  const softBudgetSeconds = Number(parseArg("--budget", String(DEFAULT_BUDGET_SECONDS)));
  const owner = parseArg("--owner", `tick-${crypto.randomUUID()}`);
  const holderPid = Number(parseArg("--pid", "0"));
  const conversationId = parseArg("--conversation-id", process.env.ANTIGRAVITY_CONVERSATION_ID ?? "");
  fs.mkdirSync(WORKTREES_DIR, { recursive: true });

  for (let attempt = 0; attempt < 2; attempt += 1) {
    try {
      const fd = fs.openSync(LOCK_PATH, "wx");
      const payload = {
        owner,
        holderPid,
        conversationId: conversationId || null,
        acquiredAt: new Date().toISOString(),
        softBudgetSeconds,
        ttlSeconds,
      };
      fs.writeFileSync(fd, JSON.stringify(payload, null, 2) + "\n", "utf8");
      fs.closeSync(fd);
      console.log(JSON.stringify({ acquired: true, lockPath: LOCK_PATH, ...payload }));
      return;
    } catch (err) {
      if (err && err.code !== "EEXIST") {
        throw err;
      }
      const existing = readLock();
      const timing = await computeTiming(existing, ttlSeconds, softBudgetSeconds);
      if (timing.stale) {
        try {
          fs.unlinkSync(LOCK_PATH);
        } catch {
        }
        continue;
      }
      console.log(JSON.stringify({ acquired: false, lockPath: LOCK_PATH, existing, ...timing }));
      process.exit(2);
    }
  }
  console.log(JSON.stringify({ acquired: false, lockPath: LOCK_PATH, reason: "contention" }));
  process.exit(2);
}

async function check() {
  const owner = parseArg("--owner", "");
  const existing = readLock();
  if (!existing) {
    console.log(JSON.stringify({ ok: false, canDispatch: false, reason: "missing_lock" }));
    process.exit(1);
  }
  if (owner && existing.owner && existing.owner !== owner) {
    console.log(JSON.stringify({ ok: false, canDispatch: false, reason: "owner_mismatch", existing }));
    process.exit(3);
  }
  const timing = await computeTiming(existing, DEFAULT_TTL_SECONDS, DEFAULT_BUDGET_SECONDS);
  if (timing.stale) {
    console.log(JSON.stringify({ ok: false, reason: timing.staleReason ?? "stale_lock", existing, ...timing }));
    process.exit(1);
  }
  console.log(JSON.stringify({ ok: true, owner: existing.owner, ...timing }));
  if (!timing.canDispatch) {
    process.exit(4);
  }
}

function release() {
  const owner = parseArg("--owner", "");
  const existing = readLock();
  if (!existing) {
    console.log(JSON.stringify({ released: true, existed: false }));
    return;
  }
  if (owner && existing.owner && existing.owner !== owner) {
    console.log(JSON.stringify({ released: false, reason: "owner_mismatch", existing }));
    process.exit(3);
  }
  fs.unlinkSync(LOCK_PATH);
  console.log(JSON.stringify({ released: true, existed: true, removed: existing }));
}

async function status() {
  const existing = readLock();
  if (!existing) {
    console.log(JSON.stringify({ locked: false, canDispatch: true, lockPath: LOCK_PATH }));
    return;
  }
  const timing = await computeTiming(existing, DEFAULT_TTL_SECONDS, DEFAULT_BUDGET_SECONDS);
  console.log(JSON.stringify({ locked: !timing.stale, lockPath: LOCK_PATH, existing, ...timing }));
}

async function main() {
  const cmd = process.argv[2];
  if (cmd === "acquire") {
    await acquire();
  } else if (cmd === "check") {
    await check();
  } else if (cmd === "release") {
    release();
  } else if (cmd === "status") {
    await status();
  } else {
    console.error("usage: node scripts/tick-lock.mjs <acquire|check|release|status> [--owner ID] [--pid PID] [--conversation-id ID] [--budget SEC] [--ttl SEC]");
    process.exit(1);
  }
}

main();
