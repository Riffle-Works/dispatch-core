// Dispatch's browser runner. It ships inside the core (never in a
// worktree) and runs one checked plan against one preview. The agent
// supplies data only: the plan's steps, already checked by the core.
//
//   node browser_runner.mjs <plan.json>
//
// Nothing but the preview is reachable, three ways over: requests to any
// other origin are aborted (`context.route`), WebSockets to any other host
// are closed (`routeWebSocket`), and Chromium itself sends every connection
// but the preview's through a proxy that does not exist, so whatever the
// route misses (and WebRTC) goes nowhere. A step that leaves the preview
// fails. It prints one JSON line last:
// {"done":true} or {"failed":{"step":N,"error":"..."}} (step 0: the
// browser never started).

import { createRequire } from "node:module";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const plan = JSON.parse(readFileSync(process.argv[2], "utf8"));
const say = (o) => process.stdout.write(JSON.stringify(o) + "\n");
const firstLine = (e) => String((e && e.message) || e).split("\n")[0].slice(0, 500);

let chromium;
try {
  const require = createRequire(join(plan.playwrightFrom, "package.json"));
  ({ chromium } = require("playwright"));
} catch (e) {
  say({ failed: { step: 0, error: `no Playwright in ${plan.playwrightFrom}: ${firstLine(e)}` } });
  process.exit(2);
}

const start = new URL(plan.start);
const origin = start.origin;
// host:port, with the port spelled out, for Chromium's bypass list.
const hostPort = `${start.hostname}:${start.port || "80"}`;
const onPreview = (url) => {
  try {
    return new URL(url).origin === origin;
  } catch {
    return false;
  }
};

async function act(page, s) {
  if ("goto" in s) {
    if (!onPreview(s.goto)) throw new Error(`${s.goto} is not on the preview`);
    await page.goto(s.goto);
  } else if ("click" in s) {
    await page.locator(s.click).first().click();
  } else if ("fill" in s) {
    await page.locator(s.fill).first().fill(s.text);
  } else if ("press" in s) {
    await page.keyboard.press(s.press);
  } else if ("waitFor" in s) {
    await page.locator(s.waitFor).first().waitFor();
  } else if ("expectText" in s) {
    const el = page.locator(s.expectText).first();
    const until = Date.now() + plan.timeoutMs;
    let seen = "";
    for (;;) {
      seen = await el.innerText({ timeout: Math.max(1, until - Date.now()) });
      if (seen.includes(s.text)) break;
      if (Date.now() > until) {
        throw new Error(`expected "${s.text}", found "${seen.slice(0, 200)}"`);
      }
      await page.waitForTimeout(200);
    }
  } else if ("shot" in s) {
    await page.screenshot({ path: join(plan.shots, s.shot), fullPage: true });
  } else {
    throw new Error("not a step");
  }
}

const sameSocket = (url) => {
  try {
    const u = new URL(url);
    return u.protocol === "ws:" && u.host === start.host;
  } catch {
    return false;
  }
};

let browser;
try {
  browser = await chromium.launch({
    args: [
      "--proxy-server=http://127.0.0.1:1",
      `--proxy-bypass-list=<-loopback>;${hostPort}`,
      "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
    ],
  });
} catch (e) {
  say({ failed: { step: 0, error: firstLine(e) } });
  process.exit(2);
}
let code = 0;
try {
  const context = await browser.newContext({ serviceWorkers: "block", acceptDownloads: false });
  await context.route("**/*", (route) =>
    onPreview(route.request().url()) ? route.continue() : route.abort("blockedbyclient"),
  );
  if (typeof context.routeWebSocket === "function") {
    await context.routeWebSocket(/.*/, (ws) => (sameSocket(ws.url()) ? ws.connectToServer() : ws.close()));
  }
  const page = await context.newPage();
  page.setDefaultTimeout(plan.timeoutMs);
  page.setDefaultNavigationTimeout(plan.timeoutMs);
  try {
    await page.goto(plan.start);
  } catch (e) {
    say({ failed: { step: 0, error: `the preview did not load: ${firstLine(e)}` } });
    code = 1;
  }
  for (const [i, s] of code ? [] : plan.steps.entries()) {
    try {
      await act(page, s);
      if (!onPreview(page.url())) throw new Error(`the page left the preview for ${page.url()}`);
    } catch (e) {
      say({ failed: { step: i + 1, error: firstLine(e) } });
      code = 1;
      break;
    }
  }
} finally {
  await browser.close();
}
if (code === 0) say({ done: true });
process.exit(code);
