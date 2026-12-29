// Long-lived driver for an isolated quickthorn-desktop window. JSON lines in, JSON lines out.
import { createRequire } from "node:module"; import { spawn } from "node:child_process"; import { createInterface } from "node:readline"; import { readFileSync, writeFileSync } from "node:fs";
const require = createRequire(new URL("../../apps/quickthorn-desktop/frontend/package.json", import.meta.url)); const { chromium } = require("playwright-core");
const roots = JSON.parse(process.env.QUICKTHORN_SPEED_ROOTS);   // only here may a test move or delete anything
const port = 9377, sleep = ms => new Promise(r => setTimeout(r, ms));
let child, browser, page, cdp;
const say = o => process.stdout.write(JSON.stringify(o) + "\n");
const disp = c => page.evaluate(c => window.__TAURI_INTERNALS__.invoke("dispatch_command", { command: c }), c);
const pathOf = side => page.evaluate(s => { const c = [...document.querySelectorAll(`[data-testid^="pane-${s}-breadcrumb-"]`)]; return c.at(-1)?.getAttribute("data-target") ?? null; }, side);
const foot = side => page.evaluate(s => document.querySelector(`[data-testid="pane-${s}-footer"]`)?.innerText ?? "", side);
const focus = side => page.evaluate(s => document.querySelector(`[data-testid="pane-${s}-rows"]`)?.focus(), side);
async function until(f, label, ms = 20000) { const t = Date.now(); for (;;) { const v = await f(); if (v) return v; if (Date.now() - t > ms) throw new Error("timeout: " + label); await sleep(25); } }
const ops = {
  async start({ dir }) {
    const t = Date.now();
    child = spawn(process.env.QUICKTHORN_SPEED_BIN + "/quickthorn-desktop.exe", [dir], { env: { ...process.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}` }, stdio: "ignore" });
    while (!browser) { try { browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`); } catch { await sleep(50); } if (Date.now() - t > 40000) throw new Error("no window"); }
    page = await until(() => browser.contexts().flatMap(c => c.pages())[0], "page");
    await page.waitForSelector('[data-testid="pane-left-rows"] .row', { timeout: 30000 });
    const first = await page.evaluate(() => performance.timeOrigin);
    return { ready_ms: Date.now() - t, page_after_ms: Math.round(first - t) };
  },
  async nav({ side, path }) {
    await focus(side); const target = "/" + path[0] + path.slice(2);
    { const b = await page.locator(`[data-testid="pane-${side}-rows"]`).boundingBox(); await page.mouse.click(b.x + b.width / 2, b.y + b.height - 6); await focus(side); await sleep(80); }
    if (await pathOf(side) !== target) { await disp({ Navigate: { path: target } }); }
    await until(async () => await pathOf(side) === target, `nav ${side} ${target}`); await sleep(300); return { path: await pathOf(side), foot: await foot(side) };
  },
  async probe({ keys, ms }) {
    await focus("left");
    await page.evaluate(() => { window.__log = []; const t0 = performance.now(); const o = new MutationObserver(ms => { for (const m of ms) { const e = m.target.nodeType === 1 ? m.target : m.target.parentElement; const s = e?.closest?.("[data-testid],[data-job-state],[class*=job],[class*=status]"); if (s) window.__log.push([Math.round(performance.now() - t0), s.getAttribute("data-testid") || s.className, s.getAttribute("data-job-state"), s.textContent.slice(0, 90)]); } }); o.observe(document.body, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ["data-job-state", "aria-label", "aria-disabled", "open"] }); });
    for (const k of keys) { if (typeof k === "number") await sleep(k); else await page.keyboard.press(k); }
    await sleep(ms); const log = await page.evaluate(() => window.__log);
    const out = []; for (const l of log) { const p = out.at(-1); if (!p || p[1] !== l[1] || p[3] !== l[3]) out.push(l); }
    return { n: log.length, log: out.slice(0, 25).concat([["..."]], out.slice(-40)) };
  },
  async job({ key, dir, sel, guard }) {   // dir: folder the left pane must show; sel: number of items to mark
    const want = "/" + dir[0] + dir.slice(2);
    if (!roots.some(r => want.startsWith(r)) && !/F5/.test(key)) throw new Error("refused folder " + want);
    if (await pathOf("left") !== want) throw new Error("left pane is " + await pathOf("left"));
    await page.evaluate(() => { const w = window; w.__t0 = w.__t1 = w.__end = null; w.__busy = false; w.__arm = null; w.__ob?.disconnect(); w.__kd && removeEventListener("keydown", w.__kd, true);
      w.__kd = e => { if (w.__arm && e.key === w.__arm) { w.__arm = null; w.__t0 = performance.now(); } }; addEventListener("keydown", w.__kd, true);
      w.__ob = new MutationObserver(() => { if (w.__t0 == null || w.__t1 != null) return; const s = document.querySelector('[data-testid="global-activity-row"]')?.innerText ?? ""; if (/Running|Queued/.test(s)) w.__busy = true; const m = /Completed with errors|Completed|Failed|Cancelled/.exec(s); if (m || (w.__busy && /No active operations/.test(s))) { w.__t1 = performance.now(); w.__end = m ? m[0] : "idle"; } });
      w.__ob.observe(document.body, { subtree: true, childList: true, characterData: true, attributes: true }); });
    if (sel) { await page.keyboard.press("Control+a"); await until(async () => new RegExp("(^|\\D)" + sel + " items? selected").test(await page.evaluate(() => document.querySelector('[data-testid="pane-left-summary"]')?.textContent ?? "") + await foot("left")), "selection " + sel); }
    const arm = k => page.evaluate(k => { window.__arm = k; }, k);
    const last = key.split("+").at(-1), delta = Date.now();
    if (key === "Control+z") { await arm("z"); await page.keyboard.press(key); }
    else {
      await arm(last); await page.keyboard.press(key);
      const kind = await until(() => page.evaluate(() => document.querySelector('[data-testid="confirm-delete-accept"]') ? "delete" : document.querySelector("dialog[open] .transfer-request__status") ? "transfer" : document.querySelector('[data-testid="pack-prompt"], dialog.operation-form[open]') ? "form" : window.__busy || window.__t1 ? "none" : null), "dialog or job");
      if (kind === "delete") { const t = await page.evaluate(() => document.querySelector('[data-testid="confirm-delete-prompt"]').innerText); if (guard && !t.includes(guard)) throw new Error("prompt: " + t); await sleep(250); await page.evaluate(() => { window.__t0 = null; document.querySelector('[data-testid="confirm-delete-accept"]').focus(); }); await arm("Enter"); await page.keyboard.press("Enter"); }
      if (kind === "form") { await sleep(400); await page.evaluate(() => { window.__t0 = null; }); await arm("Enter"); await page.keyboard.press("Enter"); }
      if (kind === "transfer") { await until(() => page.evaluate(() => !/Checking/.test(document.querySelector("dialog[open] .transfer-request__status").textContent)), "destination checked"); await sleep(250); await page.evaluate(() => { window.__t0 = null; }); await arm("Enter"); await page.keyboard.press("Enter"); }
    }
    await until(() => page.evaluate(() => window.__t1 != null), "job end " + await page.evaluate(() => document.querySelector("dialog[open]")?.innerText?.slice(0, 200) ?? ""), 120000);
    return await page.evaluate(() => ({ s: (window.__t1 - window.__t0) / 1000, end: window.__end }));
  },
  async enter({ expect, prefix }) {   // open the folder under the cursor; time to first rows and to the full count
    await focus("left"); await page.keyboard.press("Home"); await page.keyboard.press("ArrowDown"); await sleep(250);
    await page.evaluate(({ expect, prefix }) => { const w = window; w.__r = {}; const f = e => { if (e.key !== "Enter") return; removeEventListener("keydown", f, true); const t0 = performance.now(); const tick = () => { const t = performance.now() - t0; if (!w.__r.first && [...document.querySelectorAll('[data-testid="pane-left-rows"] .row')].some(r => (r.getAttribute("aria-label") ?? "").startsWith(prefix))) w.__r.first = t / 1000; if ((document.querySelector('[data-testid="pane-left-footer"]')?.innerText ?? "").replace(/[.,\s]/g, "").includes(expect + "items") && w.__r.first) { w.__r.s = t / 1000; return; } requestAnimationFrame(tick); }; tick(); }; addEventListener("keydown", f, true); }, { expect, prefix });
    await page.keyboard.press("Enter"); return await until(() => page.evaluate(() => window.__r.s ? window.__r : null), "listing");
  },
  async find({ name, content }) {
    await focus("left"); await page.keyboard.press("Alt+F7"); await page.waitForSelector('[data-testid="find-overlay"][open]'); await sleep(500);
    await page.locator('[data-testid="find-name-input"]').fill(name ?? "");
    if (content) await page.locator('[data-testid="find-content-input"]').fill(content);
    await sleep(200);
    await page.evaluate(() => { const w = window; w.__r = null; const b = document.querySelector('[data-testid="find-start"]'); b.addEventListener("click", () => { const t0 = performance.now(); let busy = false; const tick = () => { const t = performance.now() - t0; const x = document.querySelector('[data-testid="find-start"]'); const c = document.querySelector('[data-testid="find-result-counts"]')?.textContent; if (x && x.textContent.trim() !== "Search") busy = true; if ((busy || t > 60) && x && x.textContent.trim() === "Search" && !x.disabled && c) { w.__r = { s: t / 1000, counts: c.trim() }; return; } requestAnimationFrame(tick); }; requestAnimationFrame(tick); }, { once: true, capture: true }); });
    const b = await page.locator('[data-testid="find-start"]').boundingBox(); await page.mouse.click(b.x + b.width / 2, b.y + b.height / 2);
    const r = await until(() => page.evaluate(() => window.__r), "find", 60000); await page.keyboard.press("Escape"); await sleep(200); return r;
  },
  async dist({ dir }) {   // show a frontend built into `dir` (vite build --outDir) in the running app: no app build needed to try a change
    const css = await page.evaluate(() => document.querySelector('link[rel="stylesheet"]').href);
    await (await page.context().newCDPSession(page)).send("Page.setBypassCSP", { enabled: true });
    await page.goto(css);   // a page of the app without its script
    await page.setContent(readFileSync(dir + "/index.html", "utf8").replace(/<script[^]*?<\/script>|<link rel="(?:stylesheet|modulepreload)"[^>]*>/g, ""));
    const main = ext => readFileSync(dir + "/" + new RegExp(`assets/index-[^"]*\\.${ext}`).exec(readFileSync(dir + "/index.html", "utf8"))[0], "utf8");
    await page.addStyleTag({ content: main("css") }); await page.addScriptTag({ content: main("js"), type: "module" });
    await page.waitForSelector('[data-testid="pane-left-rows"] .row', { timeout: 30000 }); return {};
  },
  async cpu({ file }) {   // without a file: start a CPU profile; with one: stop and write it
    if (!file) { cdp = await page.context().newCDPSession(page); await cdp.send("Profiler.enable"); await cdp.send("Profiler.setSamplingInterval", { interval: 200 }); await cdp.send("Profiler.start"); return {}; }
    writeFileSync(file, JSON.stringify((await cdp.send("Profiler.stop")).profile)); return {};
  },
  async trace({ file }) {   // the same for drawing: script, style, layout and paint, as Chrome's Performance panel reads it
    if (!file) { await browser.startTracing(page, { categories: ["devtools.timeline", "blink.user_timing", "toplevel"] }); return {}; }
    writeFileSync(file, await browser.stopTracing()); return {};
  },
  async calls() {   // what the app asked Rust since the last time
    if (!cdp) { cdp = await page.context().newCDPSession(page); cdp.asked = []; cdp.on("Network.requestWillBeSent", e => { if (e.request.method === "POST") cdp.asked.push([e.timestamp, e.request.url.split("/").pop(), (e.request.postData ?? "").slice(0, 160)]); }); await cdp.send("Network.enable"); }
    return { asked: cdp.asked.splice(0) };
  },
  async shot({ file }) { await page.screenshot({ path: file }); return {}; },
  async eval({ js }) { return { v: await page.evaluate(js) }; },
  async quit() { await browser?.close().catch(() => {}); child?.kill(); setTimeout(() => process.exit(0), 200); return {}; },
};
if (process.argv[2] === "noop") process.exit(0);
export { ops };
for await (const line of createInterface({ input: process.stdin })) { if (!line.trim()) continue; const c = JSON.parse(line); try { say({ ok: true, ...(await ops[c.op](c)) }); } catch (e) { say({ ok: false, error: String(e).slice(0, 400) }); } }
