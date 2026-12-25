import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";

// Load only the reader from the classic script, without booting the webview.
const source = readFileSync(new URL("../ui/app.js", import.meta.url), "utf8");
const reader = source.match(/async function readCatalogBytes\([\s\S]*?\n}/)[0];
const read = runInNewContext(`(${reader})`, { hostOf: () => "example.test", Array });
const limit = 4 * 1024 * 1024;

test("keeps binary bytes and ignores an exaggerated Content-Length", async () => {
  const r = new Response(Uint8Array.of(0, 255, 128), { headers: { "Content-Length": String(limit + 1) } });
  assert.deepEqual(await read(r), [0, 255, 128]);
  assert.equal(r.body.locked, false);
});

test("accepts exactly 4 MiB across chunks", async () => {
  const bytes = await read(new Response(new ReadableStream({
    start(c) {
      c.enqueue(new Uint8Array(limit - 1));
      c.enqueue(Uint8Array.of(42));
      c.close();
    },
  })));
  assert.equal(bytes.length, limit);
  assert.equal(bytes.at(-1), 42);
});

test("cancels on the first excess byte even if cancellation fails", async () => {
  let pulls = 0, cancelled = false;
  const r = new Response(new ReadableStream({
    pull(c) {
      if (++pulls > 2) throw new Error("read past limit");
      c.enqueue(new Uint8Array(pulls === 1 ? limit : 1));
    },
    cancel() {
      cancelled = true;
      throw new Error("cancel failed");
    },
  }, { highWaterMark: 0 }), { headers: { "Content-Length": "1" } });
  await assert.rejects(read(r), /example.test sent a catalog that is too large/);
  assert.equal(cancelled, true);
  assert.equal(r.body.locked, false);
});

test("rejects missing bodies and propagates stream failure after partial data", async () => {
  await assert.rejects(read(new Response(null)), /no catalog body/);
  const r = new Response(new ReadableStream({
    start(c) { c.enqueue(Uint8Array.of(1)); },
    pull(c) { c.error(new Error("truncated")); },
  }));
  await assert.rejects(read(r), /truncated/);
  assert.equal(r.body.locked, false);
});
