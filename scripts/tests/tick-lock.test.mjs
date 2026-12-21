import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

const execute = promisify(execFile);
const script = fileURLToPath(new URL("../tick-lock.mjs", import.meta.url));

async function checkout(t) {
  const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "typica-tick-")));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const env = { ...process.env, CODEX_THREAD_ID: "fixture" };
  for (const key of Object.keys(env)) {
    if (key.startsWith("GIT_")) delete env[key];
  }
  const git = (...args) => execute("git", args, { cwd: root, env, timeout: 15000 });
  await git("init", "-q");
  const lock = path.join(root, ".worktrees", ".tick.lock");
  fs.mkdirSync(path.dirname(lock));
  const linked = path.join(root, ".worktrees", "linked");
  async function addWorktree() {
    await git("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgSign=false", "commit", "--allow-empty", "-qm", "fixture");
    await git("worktree", "add", "-q", "--detach", linked);
  }
  function run(cwd, ...args) {
    return new Promise((resolve, reject) => {
      execFile(process.execPath, [script, ...args], { cwd, env, timeout: 15000 }, (error, stdout, stderr) => {
        try {
          assert.ok(!error || Number.isInteger(error.code), String(error));
          assert.ok(stdout, stderr);
          resolve({ code: error?.code ?? 0, ...JSON.parse(stdout) });
        } catch (err) {
          reject(err);
        }
      });
    });
  }
  return { root, lock, linked, addWorktree, run };
}

function writeLegacy(lock, ageSeconds) {
  const payload = {
    owner: "legacy",
    holderPid: 0,
    conversationId: "previous-client",
    acquiredAt: new Date(Date.now() - ageSeconds * 1000).toISOString(),
    softBudgetSeconds: 2100,
    ttlSeconds: 3300,
  };
  fs.writeFileSync(lock, JSON.stringify(payload));
}

test("a live lock requires its exact owner and the thread ID is metadata only", async (t) => {
  const { root, run } = await checkout(t);
  const tick = await run(root, "acquire");
  assert.equal(tick.code, 0);
  assert.match(tick.owner, /^tick-[a-f0-9-]{36}$/);
  assert.equal(tick.threadId, "fixture");
  assert.equal(tick.softBudgetSeconds, 2100);
  assert.equal(tick.ttlSeconds, 3300);
  for (const command of ["check", "release"]) {
    for (const args of [[], ["--owner", "other"]]) {
      const result = await run(root, command, ...args);
      assert.equal(result.code, 3);
      assert.equal(result.reason, "owner_mismatch");
    }
  }
  assert.equal((await run(root, "acquire")).code, 2);
  assert.equal((await run(root, "check", "--owner", tick.owner)).canDispatch, true);
  assert.equal((await run(root, "release", "--owner", tick.owner)).released, true);
  assert.equal((await run(root, "status")).locked, false);
  assert.equal((await run(root, "check", "--owner", tick.owner)).code, 1);
});

test("a live legacy lock survives migration, then soft expiry blocks only dispatch", async (t) => {
  const { root, lock, run } = await checkout(t);
  writeLegacy(lock, 10);
  assert.equal((await run(root, "acquire")).code, 2);
  assert.equal((await run(root, "check", "--owner", "legacy")).code, 0);
  writeLegacy(lock, 2200);
  const result = await run(root, "check", "--owner", "legacy");
  assert.equal(result.code, 4);
  assert.equal(result.canDispatch, false);
  assert.equal((await run(root, "acquire")).code, 2);
  assert.equal((await run(root, "release", "--owner", "legacy")).released, true);
  assert.equal(fs.existsSync(lock), false);
});

test("a partial legacy write blocks acquisition until it completes or ages out", async (t) => {
  const { root, lock, run } = await checkout(t);
  fs.writeFileSync(lock, '{"owner":');
  assert.equal((await run(root, "acquire")).code, 2);
  assert.equal(fs.readFileSync(lock, "utf8"), '{"owner":');
  const past = new Date(Date.now() - 3600000);
  fs.utimesSync(lock, past, past);
  assert.equal((await run(root, "acquire")).acquired, true);
});

test("simultaneous ticks in linked worktrees elect one winner on first use and stale takeover", async (t) => {
  const { root, linked, lock, run, addWorktree } = await checkout(t);
  await addWorktree();
  for (const scenario of ["fresh", "stale", "stale-with-release"]) {
    if (scenario !== "fresh") writeLegacy(lock, 3400);
    const contenders = Array.from({ length: 8 }, (_, i) => run(i % 2 ? linked : root, "acquire"));
    const [attempts, release] = await Promise.all([
      Promise.all(contenders),
      scenario === "stale-with-release" ? run(root, "release", "--owner", "legacy") : null,
    ]);
    if (release) assert.ok(release.code === 0 || release.code === 3);
    assert.equal(attempts.filter((r) => r.code === 2).length, 7);
    const winner = attempts.find((r) => r.code === 0);
    assert.equal(winner.lockPath, lock);
    assert.equal((await run(linked, "release", "--owner", "legacy")).code, 3);
    assert.equal((await run(root, "status")).existing.owner, winner.owner);
    assert.equal((await run(linked, "check", "--owner", winner.owner)).code, 0);
    assert.equal((await run(root, "release", "--owner", winner.owner)).released, true);
  }
});

test("explicit PID support preserves live holders and recovers stopped holders", async (t) => {
  const { root, run } = await checkout(t);
  const live = await run(root, "acquire", "--pid", String(process.pid));
  assert.equal((await run(root, "acquire")).code, 2);
  assert.equal((await run(root, "release", "--owner", live.owner)).released, true);
  const { stdout } = await execute(process.execPath, ["-p", "process.pid"], { timeout: 15000 });
  const previous = await run(root, "acquire", "--pid", stdout.trim());
  assert.equal((await run(root, "check", "--owner", previous.owner)).reason, "pid_dead");
  const next = await run(root, "acquire");
  assert.equal(next.acquired, true);
  assert.equal((await run(root, "release", "--owner", previous.owner)).code, 3);
  assert.equal((await run(root, "status")).existing.owner, next.owner);
});
