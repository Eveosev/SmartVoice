import assert from "node:assert/strict";
import { mkdir } from "node:fs/promises";
import { chromium } from "playwright-core";

const base = process.env.TEST_URL ?? "http://127.0.0.1:1421";
const chrome = process.env.CHROME_PATH ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const out = process.env.SHOT_DIR;
const browser = await chromium.launch({ executablePath: chrome });
const failures = [];

try {
  if (out) await mkdir(out, { recursive: true });
  for (const windowName of ["main", "recording-overlay"]) {
    const page = await browser.newPage({ viewport: { width: 1180, height: 760 } });
    const errors = [];
    page.on("pageerror", (error) => errors.push(error.message));
    await page.addInitScript(() => {
      let nextId = 0;
      const callbacks = new Map();
      const listeners = new Map();
      const registrations = [];
      window.__eventTest = {
        pending: (event) => registrations.filter((item) => item.event === event).length,
        flush() {
          for (const item of registrations.splice(0)) {
            const id = ++nextId;
            listeners.set(id, item);
            item.resolve(id);
          }
        },
        emit(event, payload) {
          for (const [id, item] of listeners) {
            if (item.event === event) callbacks.get(item.handler)?.({ event, id, payload });
          }
        },
        count: (event) => [...listeners.values()].filter((item) => item.event === event).length,
      };
      window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
        unregisterListener: (_event, id) => listeners.delete(id),
      };
      window.__TAURI_INTERNALS__ = {
        metadata: { currentWindow: { label: "test" }, currentWebview: { label: "test" } },
        transformCallback(callback) {
          const id = ++nextId;
          callbacks.set(id, callback);
          return id;
        },
        async invoke(command, args) {
          if (command === "plugin:event|listen") {
            // Hold completion until after StrictMode has cleaned up its first effect.
            return new Promise((resolve) => registrations.push({ ...args, resolve }));
          }
          if (command === "plugin:event|unlisten") return null;
          if (command === "get_settings") return { overlay_enabled: true, overlay_show_idle: false, show_partial_in_overlay: true };
          if (command === "get_phase") {
            return { phase: { kind: "idle" }, last_text: null, error: null, hotkey_ok: true, applied_cards: [] };
          }
          if (command.startsWith("list_") || command === "backend_status") return [];
          return null;
        },
      };
    });
    await page.goto(`${base}/src/windows/${windowName}/index.html`, { waitUntil: "networkidle" });
    await page.waitForFunction(() => window.__eventTest.pending("dictation-state") === 2);
    await page.evaluate(() => window.__eventTest.flush());
    // Let registration promises and any immediate unsubscription finish.
    await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => resolve())));
    await page.evaluate(() => {
      window.__eventTest.emit("dictation-state", {
        phase: { kind: "idle" }, last_text: null, error: "没听到说话", hotkey_ok: true, applied_cards: [],
      });
    });
    const selector = windowName === "main" ? ".toast" : '.hud[data-mode="error"]';
    await page.waitForSelector(selector);
    const notices = await page.locator(selector).allTextContents();
    const counts = await page.evaluate(() => Object.fromEntries(
      ["dictation-state", "kb-changed", "backend://status", "overlay-prefs"].map((event) => [event, window.__eventTest.count(event)]),
    ));
    console.log(windowName, JSON.stringify({ notices, counts }));
    if (out) await page.screenshot({ path: `${out}/${windowName}.png` });
    try {
      assert.deepEqual(notices, ["没听到说话"], `${windowName}: one event must show one notice`);
      assert.equal(counts["dictation-state"], 1, `${windowName}: one state subscription after remount`);
      assert.equal(counts["backend://status"], 1, `${windowName}: one backend subscription after remount`);
      if (windowName === "main") {
        assert.equal(counts["kb-changed"], 1);
        assert.equal(counts["overlay-prefs"], 1);
        // A later recording still produces its own notice after the first expires.
        await page.waitForSelector(".toast", { state: "detached" });
        await page.evaluate(() => window.__eventTest.emit("dictation-state", {
          phase: { kind: "idle" }, last_text: null, error: "没听到说话", hotkey_ok: true, applied_cards: [],
        }));
        await page.waitForSelector(".toast");
        assert.equal(await page.locator(".toast").count(), 1);
      }
      if (windowName === "recording-overlay") {
        assert.equal(await page.evaluate(() => window.__eventTest.count("dictation-partial")), 1);
        await page.evaluate(() => {
          window.__eventTest.emit("dictation-state", { phase: { kind: "recording" } });
          window.__eventTest.emit("dictation-partial", { locked: "欢迎", tentative: "大家", partial: "来" });
        });
        await page.waitForSelector(".hud-draft-text");
        assert.equal(await page.locator(".hud-draft-text").textContent(), "欢迎大家来");
        await page.evaluate(() => window.__eventTest.emit("overlay-prefs", { show_partial_in_overlay: false }));
        await page.waitForSelector(".hud-draft-text", { state: "detached" });
        await page.evaluate(() => {
          window.__eventTest.emit("dictation-state", { phase: { kind: "idle" } });
          window.__eventTest.emit("dictation-partial", { locked: "上一段", tentative: "", partial: "" });
          window.__eventTest.emit("overlay-prefs", { show_partial_in_overlay: true });
          window.__eventTest.emit("dictation-state", { phase: { kind: "recording" } });
        });
        await page.waitForSelector('.hud[data-mode="capsule"]');
        assert.equal(await page.locator(".hud-draft-text").count(), 0);
      }
      assert.deepEqual(errors, [], `${windowName}: browser errors`);
    } catch (error) {
      failures.push(error.message);
    }
    await page.close();
  }
} finally {
  await browser.close();
}
assert.deepEqual(failures, []);
