import { readFileSync } from "node:fs";
import vm from "node:vm";
import test, { mock } from "node:test";
import assert from "node:assert/strict";

// The real poll code out of ui/app.js, run against a stand-in window and clock.
const source = readFileSync(new URL("../ui/app.js", import.meta.url), "utf8");
const start = source.indexOf("let runningEpoch = 0;");
const end = source.indexOf("function showBlocked(");
assert.ok(start > 0 && end > start, "the poll code moved in ui/app.js");

function open(t, { focused }) {
  mock.timers.enable({ apis: ["setInterval"] });
  t.after(() => mock.timers.reset());
  const page = new EventTarget();
  const app = { focused, checks: 0, reply: { running: [] }, rerenders: 0 };
  app.window = new EventTarget();
  app.document = Object.assign(page, { hidden: false, hasFocus: () => app.focused, documentElement: new EventTarget() });
  const context = vm.createContext({
    window: app.window,
    document: app.document,
    setInterval,
    busy: false,
    view: { games: [{ slug: "cs2" }] },
    rerender: () => app.rerenders++,
    invoke: async (command) => {
      assert.equal(command, "running");
      app.checks++;
      return app.reply;
    },
  });
  vm.runInContext(`${source.slice(start, end)}\nwatchRunning();`, context);
  app.context = context;
  app.wait = async (seconds) => {
    for (let s = 0; s < seconds; s++) {
      mock.timers.tick(1000);
      await new Promise(setImmediate);
    }
  };
  app.count = async (task) => {
    const before = app.checks;
    await task();
    await new Promise(setImmediate);
    return app.checks - before;
  };
  return app;
}

test("a focused window checks every three seconds", async (t) => {
  const app = open(t, { focused: true });
  assert.equal(await app.count(() => app.wait(60)), 20);
});

test("a window without focus checks once a minute", async (t) => {
  const app = open(t, { focused: false });
  assert.equal(await app.count(() => app.wait(59)), 0);
  assert.equal(await app.count(() => app.wait(1)), 1);
  assert.equal(await app.count(() => app.wait(3600)), 60);
});

test("focus, pointing at the window and becoming visible each check at once", async (t) => {
  const app = open(t, { focused: false });
  await app.wait(30);
  assert.equal(await app.count(() => app.document.documentElement.dispatchEvent(new Event("pointerenter"))), 1);
  assert.equal(await app.count(() => app.document.dispatchEvent(new Event("visibilitychange"))), 1);
  app.focused = true;
  assert.equal(await app.count(() => app.window.dispatchEvent(new Event("focus"))), 1);
  assert.equal(await app.count(() => app.wait(6)), 2, "the three second pace is back");
});

test("a game that opens or closes while the window has no focus still reaches the badge", async (t) => {
  const app = open(t, { focused: false });
  const [game] = app.context.view.games;
  app.reply = { running: [{ slug: "cs2", message: "Close it" }] };
  await app.wait(60);
  assert.deepEqual([game.running, game.applyBlock, app.rerenders], [true, "Close it", 1]);
  app.reply = { running: [] };
  await app.wait(60);
  assert.deepEqual([game.running, game.applyBlock, app.rerenders], [false, null, 2]);
});

test("the check that apply waits for runs without focus and while busy", async (t) => {
  const app = open(t, { focused: false });
  app.context.busy = true;
  assert.equal(await app.count(() => vm.runInContext("refreshRunning({ force: true })", app.context)), 1);
});
