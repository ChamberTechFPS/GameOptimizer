// Clicks through the UI in headless Edge or Chrome against the sample data in ui/mock.js.
// Fails on any uncaught error, console error or missing text. Never starts the app or its engine.
//   node tools/ui-check.mjs                    check (--shots <dir> also saves a PNG of each state)
//   node tools/ui-check.mjs --serve            preview the UI in your own browser
//   node tools/ui-check.mjs --browser <path>   use this browser instead of the installed one
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

const LIMIT_MS = 30_000; // per wait; a busy PC can be slow

// [state, page to load (null stays on the current one), click, text that must be visible]
// A click is [scope, button labels in order, text the scope must contain].
const STATES = [
  ["welcome", "", null, { "#welcome-title": "Terms of use" }],
  ["welcome-folders", null, ["#welcome", ["Accept"]], { "#welcome-title": "Where your games are" }],
  ["welcome-done", null, ["#welcome", ["Done"]], { "#catalog-text": "Up to date" }],
  ["main", "?accepted", null, { "#hero-num": "1 of 5", "#grid": "Rocket League", "#specs-list": "Motherboard", "#catalog-text": "Up to date" }],
  ["details", null, ["#grid .card", ["Details"], "Rocket League"], { "#drawer-title": "Rocket League", "#drawer": "Optimize 7 settings" }],
  ["apply", null, ["#drawer", ["Optimize 7 settings"]], { "#toast": "Optimized Rocket League. 7 settings changed.", "#drawer .badge": "Optimized", "#hero-num": "2 of 5" }],
  // Both clicks land together, because the armed button disarms itself after 3 s.
  ["revert", null, ["#drawer", ["Revert", "Confirm revert"]], { "#toast": "Reverted Rocket League.", "#drawer": "Optimize 7 settings", "#hero-num": "1 of 5" }],
  ["release-new", "?accepted&release=new", null, { "#update-chip": "v1.0.1 available" }],
  ["release-down", "?accepted&release=down", null, { "#update-chip": "Update check failed" }],
  ["catalog-bad", "?accepted&catalog=bad", null, { "#catalog-text": "Configs rejected" }],
  ["catalog-down", "?accepted&catalog=down", null, { "#catalog-text": "Configs offline" }],
  ["pc", "?accepted", ["[role=tablist]", ["PC Optimization"]], { "#pc-num": "2 of 4", "#tweaks": "Esports Pro" }],
  // The UI reopens on the last tab, so this one starts on PC Optimization.
  ["uac-no", "?accepted&uac=no", ["#tweaks .card", ["Apply"], "Esports Pro"], { "#toast": "You said no at the Windows permission prompt", "#pc-num": "2 of 4" }],
];

// These two run in the page. Each returns "" when done, or what is still missing.
function pageClick(url, [scope, labels, within = ""]) {
  if (location.href !== url || document.readyState !== "complete" || document.body.classList.contains("busy")) return "the page is not ready";
  for (const label of labels) {
    const box = [...document.querySelectorAll(scope)].find((n) => n.textContent.includes(within));
    const button = [...(box?.querySelectorAll("button") ?? [])].find((b) => b.textContent.trim() === label && !b.disabled && b.checkVisibility());
    if (!button) return `no "${label}" button in ${scope}`;
    button.click();
  }
  return "";
}
function pageShows(url, expected) {
  if (location.href !== url || document.readyState !== "complete" || document.body.classList.contains("busy")) return "the page is not ready";
  for (const [selector, text] of Object.entries(expected)) {
    const n = document.querySelector(selector);
    const shown = n?.checkVisibility() ? n.textContent.trim() : "";
    if (!shown.includes(text)) return `${selector} should show "${text}" but shows "${shown.slice(0, 80)}"`;
  }
  return "";
}

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".json": "application/json", ".md": "text/plain; charset=utf-8", ".png": "image/png", ".woff2": "font/woff2" };
const root = fileURLToPath(new URL("../ui", import.meta.url));

async function serve() {
  const server = createServer(async (req, res) => {
    try {
      const { pathname } = new URL(req.url, "http://localhost");
      if (pathname === "/favicon.ico") return res.writeHead(204).end(); // browsers ask; the app has none
      const file = path.resolve(root, `.${decodeURIComponent(pathname === "/" ? "/index.html" : pathname)}`);
      if (!file.startsWith(root + path.sep)) throw new Error("outside ui/");
      const body = await readFile(file);
      res.writeHead(200, { "Content-Type": TYPES[path.extname(file)] ?? "application/octet-stream", "Cache-Control": "no-store" }).end(body);
    } catch {
      res.writeHead(404).end();
    }
  });
  await new Promise((resolve, reject) => server.once("error", reject).listen(0, "127.0.0.1", resolve));
  return `http://127.0.0.1:${server.address().port}/`;
}

function findBrowser() {
  const { env, platform } = process;
  const paths = platform === "win32"
    ? ["Microsoft/Edge/Application/msedge.exe", "Google/Chrome/Application/chrome.exe"].flatMap((exe) =>
      [env["ProgramFiles(x86)"], env.ProgramFiles, env.LOCALAPPDATA].filter(Boolean).map((dir) => path.join(dir, exe)))
    : platform === "darwin"
      ? ["Microsoft Edge", "Google Chrome"].map((app) => `/Applications/${app}.app/Contents/MacOS/${app}`)
      : ["microsoft-edge", "google-chrome", "google-chrome-stable", "chromium", "chromium-browser"].flatMap((exe) =>
        (env.PATH ?? "").split(path.delimiter).filter(Boolean).map((dir) => path.join(dir, exe)));
  return paths.find((p) => existsSync(p));
}

// Starts the browser and returns `send` for DevTools commands. Runs on every way out: stop only
// the process tree started here, then delete its throwaway profile.
function launch(exe, onEvent, fail) {
  const windows = process.platform === "win32";
  const profile = mkdtempSync(path.join(tmpdir(), "ui-check-"));
  let browser;
  process.on("exit", () => {
    if (browser?.pid && browser.exitCode === null && browser.signalCode === null) {
      if (windows) spawnSync("taskkill", ["/pid", String(browser.pid), "/T", "/F"], { stdio: "ignore" });
      else try { process.kill(-browser.pid, "SIGKILL"); } catch { /* already gone */ }
    }
    // Windows holds the files for a moment after the kill. rmSync's own maxRetries backs off to 20+ s.
    for (let tries = 1; ; tries++) {
      try {
        return rmSync(profile, { recursive: true, force: true });
      } catch (e) {
        if (tries === 100) return console.error(`Couldn't delete ${profile}: ${e.message}`);
        Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 50); // sleep; exit handlers can't await
      }
    }
  });
  browser = spawn(exe, [
    "--headless=new", "--remote-debugging-pipe", `--user-data-dir=${profile}`, "--no-first-run", "--window-size=1100,720",
    "--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1", // nothing here may reach the network
    ...(process.getuid?.() === 0 ? ["--no-sandbox"] : []), // Chromium won't start as root without it
    "about:blank",
  ], { stdio: ["ignore", "ignore", "ignore", "pipe", "pipe"], detached: !windows });
  browser.once("error", (e) => fail(new Error(`Couldn't start ${exe}: ${e.message}`)));
  browser.once("exit", (code) => fail(new Error(`The browser closed early (exit ${code}).`)));

  // DevTools over a pipe: JSON messages separated by NUL.
  const [, , , input, output] = browser.stdio;
  input.on("error", fail);
  const pending = new Map();
  let id = 0;
  let buffer = "";
  output.setEncoding("utf8").on("data", (chunk) => {
    const messages = (buffer + chunk).split("\0");
    buffer = messages.pop();
    for (const m of messages.map((text) => JSON.parse(text))) {
      if (!m.id) onEvent(m);
      else if (m.error) pending.get(m.id).reject(new Error(m.error.message));
      else pending.get(m.id).resolve(m.result);
      pending.delete(m.id);
    }
  });
  return (method, params = {}, sessionId) => new Promise((resolve, reject) => {
    pending.set(++id, { resolve, reject });
    input.write(`${JSON.stringify({ id, method, params, sessionId })}\0`);
  });
}

// The page's own errors: uncaught exceptions, console.error, and files that failed to load.
function pageError({ method, params }) {
  if (method === "Runtime.exceptionThrown") return params.exceptionDetails.exception?.description ?? params.exceptionDetails.text;
  if (method === "Runtime.consoleAPICalled" && params.type === "error") return `console.error: ${params.args.map((a) => a.value ?? a.description).join(" ")}`;
  if (method === "Log.entryAdded" && params.entry.level === "error") return `${params.entry.text} ${params.entry.url ?? ""}`;
  return null;
}

async function check(exe, shots) {
  let fail;
  const failed = new Promise((_, reject) => { fail = reject; });
  failed.catch(() => {});
  const orFail = async (work, waitingFor) => {
    const timer = setTimeout(() => fail(new Error(`Timed out after ${LIMIT_MS / 1000} s: ${waitingFor()}`)), LIMIT_MS);
    try { return await Promise.race([failed, work]); } finally { clearTimeout(timer); }
  };

  const base = await serve();
  const send = launch(exe, (event) => {
    const error = pageError(event);
    if (error) fail(new Error(error));
  }, fail);
  const session = await orFail((async () => {
    const { targetId } = await send("Target.createTarget", { url: "about:blank" });
    const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true });
    await send("Runtime.enable", {}, sessionId);
    await send("Log.enable", {}, sessionId);
    return sessionId;
  })(), () => "the browser did not answer");

  let url;
  const until = (fn, arg) => {
    let missing = "the page did not answer";
    let stop = false;
    const poll = async () => {
      while (!stop) {
        const expression = `(${fn})(${JSON.stringify(url)}, ${JSON.stringify(arg)})`;
        const r = await send("Runtime.evaluate", { expression, returnByValue: true }, session).catch(() => null); // null: page still changing
        if (r?.exceptionDetails) throw new Error(pageError({ method: "Runtime.exceptionThrown", params: r }));
        if (r) missing = r.result.value;
        if (missing === "") return;
        await new Promise((resolve) => setTimeout(resolve, 20));
      }
    };
    return orFail(poll(), () => missing).finally(() => { stop = true; });
  };

  for (const [name, query, click, expected] of STATES) {
    try {
      if (query !== null) {
        url = base + query;
        await orFail(send("Page.navigate", { url }, session), () => "the page did not load");
      }
      if (click) await until(pageClick, click);
      await until(pageShows, expected);
      if (shots) {
        const { data } = await orFail(send("Page.captureScreenshot", {}, session), () => "no screenshot");
        writeFileSync(path.join(shots, `${name}.png`), Buffer.from(data, "base64"));
      }
    } catch (e) {
      throw new Error(`${name}: ${e.message}`);
    }
  }
}

const { values: args } = parseArgs({ options: { serve: { type: "boolean" }, shots: { type: "string" }, browser: { type: "string" } } });
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(signal, () => process.exit(130));

if (args.serve) {
  console.log(`UI preview with sample data: ${await serve()} (Ctrl+C stops it)`);
} else {
  const exe = args.browser ?? findBrowser();
  if (!exe || !existsSync(exe)) {
    console.error(`${exe ? `No browser at ${exe}.` : "No Edge or Chrome found."} Pass one with --browser <path>.`);
    process.exit(1);
  }
  if (args.shots) mkdirSync(args.shots, { recursive: true });
  const started = performance.now();
  try {
    await check(exe, args.shots);
    console.log(`UI check passed: ${STATES.length} states in ${((performance.now() - started) / 1000).toFixed(1)} s.`);
    process.exit(0);
  } catch (e) {
    console.error(`UI check failed: ${e.message}`);
    process.exit(1);
  }
}
