import { createRequire } from "node:module";
import test from "node:test";
import assert from "node:assert/strict";

const { parseSemver, compareSemver, chooseRelease } = createRequire(import.meta.url)("../ui/updates.js");
const prefix = "https://github.com/ChamberTechFPS/GameOptimizer/";
const page = (tag) => `${prefix}releases/tag/${tag}`;
const rel = (tag, extra = {}) => ({ tag_name: tag, html_url: page(tag), draft: false, prerelease: false, ...extra });

test("semver orders releases above prereleases and compares prerelease ids", () => {
  const cmp = (a, b) => compareSemver(parseSemver(a), parseSemver(b));
  assert.ok(cmp("1.0.0", "1.0.0-beta.2") > 0);
  assert.ok(cmp("1.0.0-beta.2", "1.0.0-beta.1") > 0);
  assert.ok(cmp("1.0.0-beta.10", "1.0.0-beta.2") > 0);
  assert.ok(cmp("1.0.0-beta.1", "1.0.0-alpha.9") > 0);
  assert.ok(cmp("1.0.0-alpha", "1.0.0-alpha.1") < 0);
  assert.ok(cmp("1.0.0-1", "1.0.0-alpha") < 0);
  assert.equal(cmp("v1.2.3", "1.2.3"), 0);
  assert.equal(parseSemver("1.0.0-01"), null);
  assert.equal(parseSemver("1.0"), null);
});

test("stable builds ignore prereleases and a beta build sees them", () => {
  const listed = [rel("v1.0.1-beta.1", { prerelease: true }), rel("v1.0.0")];
  assert.equal(chooseRelease(listed, "1.0.0", { includePrereleases: false, releasePagePrefix: prefix }).status, "current");
  const beta = chooseRelease(listed, "1.0.0-beta.1", { includePrereleases: false, releasePagePrefix: prefix });
  assert.deepEqual(beta, { status: "update", version: "1.0.1-beta.1", url: page("v1.0.1-beta.1") });
});

test("a stable release is newer than the beta it replaces", () => {
  const choice = chooseRelease([rel("v1.0.0-beta.9", { prerelease: true }), rel("v1.0.0")], "1.0.0-beta.2", {
    includePrereleases: false,
    releasePagePrefix: prefix,
  });
  assert.equal(choice.version, "1.0.0");
});

test("includePrereleases offers a beta to a stable version", () => {
  const choice = chooseRelease([rel("v1.0.1-beta.2", { prerelease: true })], "1.0.0", {
    includePrereleases: true,
    releasePagePrefix: prefix,
  });
  assert.equal(choice.version, "1.0.1-beta.2");
});

test("a prerelease tag is treated as a prerelease even if GitHub didn't flag it", () => {
  const choice = chooseRelease([rel("v1.0.1-beta.1")], "1.0.0", { includePrereleases: false, releasePagePrefix: prefix });
  assert.equal(choice.status, "current");
});

test("drafts and lookalike repos are not offered", () => {
  const evil = rel("v9.9.9", { html_url: "https://github.com/ChamberTechFPS/GameOptimizer-evil/releases/tag/v9.9.9" });
  const draft = rel("v2.0.0", { draft: true });
  const choice = chooseRelease([evil, draft, rel("v1.0.1")], "1.0.0", { includePrereleases: false, releasePagePrefix: prefix });
  assert.equal(choice.version, "1.0.1");
  const onlyEvil = chooseRelease([evil], "1.0.0", { includePrereleases: false, releasePagePrefix: prefix });
  assert.equal(onlyEvil.status, "error");
});

test("a single /releases/latest object still parses, and an empty list is current", () => {
  const one = chooseRelease(rel("v1.2.0"), "1.0.0", { includePrereleases: false, releasePagePrefix: prefix });
  assert.equal(one.version, "1.2.0");
  assert.equal(chooseRelease([], "1.0.0", { includePrereleases: false, releasePagePrefix: prefix }).status, "current");
});

const { startCheck, retryable } = createRequire(import.meta.url)("../ui/updates.js");

test("only network failures, timeouts and 5xx retry", () => {
  for (const error of [new TypeError("offline"), new DOMException("", "TimeoutError"), { status: 503 }]) {
    assert.equal(retryable(error), true);
  }
  for (const error of [new SyntaxError(), new Error("too large"), ...[400, 403, 404, 429].map(status => ({ status }))]) {
    assert.equal(retryable(error), false);
  }
});

function fixture() {
  const events = new EventTarget();
  const timers = new Map();
  const deadline = new AbortController();
  const clock = {
    timeout(ms) {
      assert.equal(ms, 30000);
      return deadline.signal;
    },
    clearTimeout: (id) => timers.delete(id),
    setTimeout(fn, ms) {
      const id = Symbol();
      timers.set(id, { fn, ms });
      return id;
    },
  };
  return {
    events, clock, timers, deadline,
    online: () => events.dispatchEvent(new Event("online")),
    fire(ms) {
      assert.equal(timers.size, 1);
      const [[id, timer]] = timers;
      assert.equal(timer.ms, ms);
      timers.delete(id);
      return timer.fn();
    },
  };
}

test("bounded retries restart on reconnect and stop after permanent errors", async () => {
  const f = fixture();
  let status = 502;
  await startCheck(async () => { throw { status }; }, assert.fail, () => {}, f.events, f.clock);
  for (const ms of [5000, 30000, 120000, 600000]) await f.fire(ms);
  assert.equal(f.timers.size, 0);
  f.online();
  f.online();
  await f.fire(2000);
  status = 429;
  await f.fire(5000);
  f.online();
  assert.equal(f.timers.size, 0);
});

test("a stalled body times out, remembering online without overlap", async () => {
  const f = fixture();
  let calls = 0;
  let result, failure;
  const pending = startCheck(async (signal) => {
    if (++calls > 1) return "ok";
    return new Promise((_, reject) => signal.addEventListener("abort", () => reject(signal.reason)));
  }, value => { result = value; }, error => { failure = error; }, f.events, f.clock);
  f.online();
  assert.equal(f.timers.size, 0);
  f.deadline.abort();
  await pending;
  assert.equal(failure.name, "TimeoutError");
  await f.fire(2000);
  assert.equal(result, "ok");
  f.online();
  assert.equal(f.timers.size, 0);
});

test("a slow successful read wins over a reconnect and never repeats installation", async () => {
  const f = fixture();
  let finish;
  let installs = 0;
  const pending = startCheck(() => new Promise(resolve => { finish = resolve; }), async () => {
    installs++;
    f.online();
    throw new Error("catalog rejected");
  }, assert.fail, f.events, f.clock);
  f.online();
  finish("catalog");
  await assert.rejects(pending, /catalog rejected/);
  assert.equal(installs, 1);
  assert.equal(f.timers.size, 0);
});
