import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const source = readFileSync(new URL("../ui/app.js", import.meta.url), "utf8");

// Hold boot at getVersion and exercise the real action handlers without a webview.
function app(invoke) {
  const nodes = new Map();
  const element = () => ({
    addEventListener() {}, setAttribute() {}, querySelector: element,
    classList: { toggle() {}, add() {}, remove() {} },
  });
  const document = {
    ...element(), body: element(), documentElement: element(), querySelectorAll: () => [],
    getElementById(id) {
      if (!nodes.has(id)) nodes.set(id, element());
      return nodes.get(id);
    },
  };
  const window = { __TAURI__: { core: { invoke }, app: { getVersion: () => new Promise(() => {}) } } };
  return vm.runInNewContext(source + `
    const messages = [];
    toast = (text) => messages.push(text);
    refreshProfiles = rerender = () => {};
    ({ scanTweaks, applyProfile, resetTweaks, rescan: $("rescan-btn").onclick,
       messages, profiles: () => profiles, busy: () => busy })
  `, { document, window });
}

test("Rescan refreshes profiles even if games fail and ignores late startup replies", async () => {
  const reads = [];
  const ui = app((cmd) => {
    if (cmd === "scan") throw Error("games failed");
    return new Promise((resolve, reject) => reads.push({ resolve, reject }));
  });
  const first = ui.scanTweaks();
  const second = ui.scanTweaks();
  const manual = ui.rescan();
  assert.equal(ui.busy(), true);
  reads[2].resolve({ profiles: ["fresh"] });
  await manual;
  reads[0].resolve({ profiles: [] });
  reads[1].reject(Error("stale"));
  await Promise.all([first, second]);
  assert.equal(ui.profiles()[0], "fresh");
  assert.equal(ui.messages.length, 1);
  assert.match(ui.messages[0], /Scan failed/);
  assert.equal(ui.busy(), false);
});

test("apply and declined reset reread only profiles", async () => {
  const calls = [];
  const ui = app(async (cmd) => {
    calls.push(cmd);
    if (cmd === "tweaks_reset") throw Error("declined");
    return { changed: 0, profiles: [] };
  });
  await ui.applyProfile({ id: "test", name: "Test", tweaks: [] });
  await ui.resetTweaks("all");
  assert.deepEqual(calls, ["tweaks_apply", "tweaks_scan", "tweaks_reset", "tweaks_scan"]);
  assert.match(ui.messages.at(-1), /declined/);
  assert.equal(ui.busy(), false);
});
