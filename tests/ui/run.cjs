#!/usr/bin/env node
/* Run tests/ui/ui_check.js once, offline and headless, and fail on anything.

   node tests/ui/run.cjs [--out <folder>]

   - The page is this project's ui/index.html; screenshots and results.json go
     to --out (default: reports/ in the project).
   - Nothing leaves the machine: every request other than the project's own
     files, data: and blob: URLs is aborted. The page talks to the stub IPC in
     ui_check.js only; no player, library or audio is involved.
   - Exit 0 only when every check reports "ok", the number of checks is the
     expected one and the pages logged no error. 1 otherwise, 2 when the run
     itself broke.

   Playwright: set PLAYWRIGHT_MODULE to a playwright-core (or playwright)
   folder, or have one where Node finds it (local, or the global
   @playwright/cli install). Chromium: set PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH,
   else Playwright's own browser is used. */
"use strict";
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { pathToFileURL } = require("node:url");

// The explicit number of checks in ui_check.js: a run that stops early, or a
// check that silently went missing, is a failure too. Update it with them.
const EXPECTED_CHECKS = 119;

const project = path.resolve(__dirname, "..", "..");
const outArg = process.argv.indexOf("--out");
const out = path.resolve(outArg > 0 && process.argv[outArg + 1] ? process.argv[outArg + 1] : path.join(project, "reports"));

function playwright() {
  const tries = [];
  if (process.env.PLAYWRIGHT_MODULE) tries.push(process.env.PLAYWRIGHT_MODULE);
  tries.push("playwright-core", "playwright");
  const globals = [];
  if (process.env.APPDATA) globals.push(path.join(process.env.APPDATA, "npm", "node_modules"));
  globals.push("/usr/lib/node_modules", "/usr/local/lib/node_modules");
  for (const g of globals) {
    tries.push(path.join(g, "@playwright", "cli", "node_modules", "playwright-core"));
    tries.push(path.join(g, "playwright-core"), path.join(g, "playwright"));
  }
  for (const t of tries) {
    try {
      const m = require(t);
      if (m && m.chromium) return m;
    } catch (e) {
      /* try the next one */
    }
  }
  throw new Error("Playwright not found; set PLAYWRIGHT_MODULE to a playwright-core folder");
}

async function main() {
  const { chromium } = playwright();
  fs.mkdirSync(out, { recursive: true });
  const ui = path.join(project, "ui");
  const uiPrefix = pathToFileURL(ui).href + "/";
  const url = pathToFileURL(path.join(ui, "index.html")).href;
  const checkFile = path.join(__dirname, "ui_check.js");
  const source = fs.readFileSync(checkFile, "utf8").trim();
  globalThis.SMP_UI_CHECK = { url, reports: out.replace(/\\/g, "/").replace(/\/?$/, "/") };
  const run = vm.runInThisContext("(" + source + "\n)", { filename: checkFile });

  const launch = {
    headless: true,
    args: ["--disable-gpu", "--disable-background-networking", "--disable-extensions", "--no-first-run",
      "--disable-dev-shm-usage", "--disable-component-update", "--no-default-browser-check",
      "--disable-breakpad", "--disable-crash-reporter"],
  };
  if (process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH) launch.executablePath = process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH;
  const browser = await chromium.launch(launch);
  const blocked = [];
  try {
    const context = await browser.newContext({ acceptDownloads: false, permissions: [], serviceWorkers: "block" });
    await context.route("**/*", (route) => {
      const href = route.request().url();
      if (href.startsWith(uiPrefix) || href.startsWith("data:") || href.startsWith("blob:")) return route.continue();
      blocked.push(href.slice(0, 120));
      return route.abort();
    });
    const page = await context.newPage();
    page.setDefaultTimeout(9000);
    const raw = await run(page);
    const data = typeof raw === "string" ? JSON.parse(raw) : raw;
    fs.writeFileSync(path.join(out, "results.json"), JSON.stringify(Object.assign({ blocked }, data), null, 2));
    const cases = Object.entries(data.results).filter(([, v]) => v === "ok" || v === "FAIL");
    const failures = cases.filter(([, v]) => v === "FAIL").map(([k]) => k);
    const errors = data.consoleErrors || [];
    console.log(JSON.stringify({ checks: cases.length, expected: EXPECTED_CHECKS, failures, pageErrors: errors.length }));
    for (const f of failures) console.log("FAIL " + f + (data.results[f + " detail"] ? ": " + data.results[f + " detail"] : ""));
    for (const e of errors) console.log("page error: " + String(e).slice(0, 300));
    if (failures.length || errors.length || cases.length !== EXPECTED_CHECKS) process.exitCode = 1;
  } finally {
    await browser.close();
  }
}

main().catch((e) => {
  console.error(String((e && e.stack) || e).slice(0, 1600));
  process.exitCode = 2;
});
