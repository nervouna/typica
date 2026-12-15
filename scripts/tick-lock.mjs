import fs from "node:fs";
import path from "node:path";

const ROOT = process.cwd();
const WORKTREES_DIR = path.join(ROOT, ".worktrees");
const LOCK_PATH = path.join(WORKTREES_DIR, ".tick.lock");
const DEFAULT_TTL_SECONDS = 3300;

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

function isStale(lock, ttlSeconds) {
  if (!lock || lock.corrupt) {
    return true;
  }
  const ageSeconds = (Date.now() - Date.parse(lock.acquiredAt)) / 1000;
  if (!Number.isFinite(ageSeconds) || ageSeconds > ttlSeconds) {
    return true;
  }
  if (lock.holderPid && !isPidAlive(lock.holderPid)) {
    return true;
  }
  return false;
}

function parseArg(flag, fallback) {
  const idx = process.argv.indexOf(flag);
  if (idx === -1 || idx + 1 >= process.argv.length) {
    return fallback;
  }
  return process.argv[idx + 1];
}

function acquire() {
  const ttlSeconds = Number(parseArg("--ttl", String(DEFAULT_TTL_SECONDS)));
  const owner = parseArg("--owner", `tick:${Date.now()}`);
  const holderPid = Number(parseArg("--pid", "0"));
  fs.mkdirSync(WORKTREES_DIR, { recursive: true });

  for (let attempt = 0; attempt < 2; attempt += 1) {
    try {
      const fd = fs.openSync(LOCK_PATH, "wx");
      const payload = {
        owner,
        holderPid,
        acquiredAt: new Date().toISOString(),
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
      if (isStale(existing, ttlSeconds)) {
        try {
          fs.unlinkSync(LOCK_PATH);
        } catch {
        }
        continue;
      }
      console.log(JSON.stringify({ acquired: false, lockPath: LOCK_PATH, existing }));
      process.exit(2);
    }
  }
  console.log(JSON.stringify({ acquired: false, lockPath: LOCK_PATH, reason: "contention" }));
  process.exit(2);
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

function status() {
  const ttlSeconds = Number(parseArg("--ttl", String(DEFAULT_TTL_SECONDS)));
  const existing = readLock();
  if (!existing) {
    console.log(JSON.stringify({ locked: false, lockPath: LOCK_PATH }));
    return;
  }
  console.log(JSON.stringify({ locked: !isStale(existing, ttlSeconds), stale: isStale(existing, ttlSeconds), lockPath: LOCK_PATH, existing }));
}

const cmd = process.argv[2];
if (cmd === "acquire") {
  acquire();
} else if (cmd === "release") {
  release();
} else if (cmd === "status") {
  status();
} else {
  console.error("usage: node scripts/tick-lock.mjs <acquire|release|status> [--owner ID] [--pid PID] [--ttl SEC]");
  process.exit(1);
}
