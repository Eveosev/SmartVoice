import { mkdir } from "node:fs/promises";
import { chromium } from "playwright-core";

const base = process.env.SHOT_URL ?? "http://127.0.0.1:1420/src/windows/recording-overlay/index.html";
const mainBase = process.env.MAIN_URL ?? "http://127.0.0.1:1420/src/windows/main/index.html";
const outDir = process.env.SHOT_DIR ?? "/opt/cursor/artifacts/screenshots";
const chrome = process.env.CHROME_PATH ?? "/usr/bin/google-chrome";

const browser = await chromium.launch({
  executablePath: chrome,
  args: ["--no-sandbox", "--disable-dev-shm-usage"],
});
await mkdir(outDir, { recursive: true });
const failures = [];

for (const theme of ["light", "dark"]) {
  const context = await browser.newContext({
    viewport: { width: 1100, height: 520 },
    deviceScaleFactor: 2,
    colorScheme: theme,
  });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  await page.goto(`${base}?sheet=1&theme=${theme}`, { waitUntil: "networkidle" });
  await page.waitForSelector(".hud[data-mode='capsule']");
  const text = await page.locator("body").innerText();
  if (text.includes("undefined") || text.includes("Invalid Date")) failures.push(`${theme} sheet has invalid text`);
  const modes = await page.locator(".hud").evaluateAll((nodes) => nodes.map((node) => node.getAttribute("data-mode")));
  const expected = ["dot", "capsule", "capsule", "capsule", "error", "card"];
  if (modes.join() !== expected.join()) failures.push(`${theme} modes ${modes.join()}`);
  await page.screenshot({ path: `${outDir}/overlay_after_${theme}_sheet.png` });
  const capsule = page.locator(".hud[data-mode='capsule']").first();
  await capsule.screenshot({ path: `${outDir}/overlay_after_${theme}_capsule.png`, omitBackground: true });
  if (errors.length) failures.push(`${theme} pageerror ${errors.join("; ")}`);
  await context.close();
}

const context = await browser.newContext({
  viewport: { width: 1180, height: 760 },
  deviceScaleFactor: 1,
  colorScheme: "light",
});
await context.addInitScript(() => {
  localStorage.setItem("smartvoice.theme", "light");
  window.__SV_MOCK_INVOKE__ = async (cmd) => {
    if (cmd === "get_settings") {
      return {
        hotkey: "RightAlt",
        hold_to_talk: true,
        model_id: "qwen3-asr",
        mic_device_id: null,
        language: "zh",
        models_dir: null,
        llm_enabled: false,
        llm_base_url: "http://127.0.0.1:11434/v1",
        llm_model: "qwen2.5:3b",
        theme: "light",
        encrypt_local_data: false,
        asr_confidence_weighting: false,
        polish_timeout_secs: 3,
        polish_temperature: 0.2,
        overlay_enabled: true,
        overlay_show_idle: false,
        overlay_locked: false,
        overlay_positions: { BuiltIn: { x: 640, y: 800 } },
      };
    }
    if (cmd === "save_settings") return null;
    if (cmd === "get_phase") return { phase: { kind: "idle" }, last_text: null, error: null, hotkey_ok: true, applied_cards: [] };
    if (cmd === "list_mics") return [{ name: "MacBook Microphone", is_default: true }];
    if (cmd === "list_models") return [{ id: "qwen3-asr", default: true }];
    if (cmd === "list_hotkeys") return ["RightAlt"];
    if (cmd === "list_history" || cmd === "list_cards") return [];
    if (cmd === "model_status") return { id: "qwen3-asr", path: "/tmp/model", present: true, verified: true, filename: "model" };
    if (cmd === "app_info") return { name: "SmartVoice" };
    return null;
  };
});
const page = await context.newPage();
const errors = [];
page.on("pageerror", (error) => errors.push(String(error)));
await page.goto(`${mainBase}?theme=light&page=general`, { waitUntil: "domcontentloaded" });
await page.waitForSelector("[data-page='general']");
const show = page.getByRole("switch", { name: "显示录音浮窗" });
const idle = page.getByRole("switch", { name: "空闲时显示" });
const lock = page.getByRole("switch", { name: "锁定位置" });
if ((await show.getAttribute("aria-checked")) !== "true") failures.push("show overlay default off");
if ((await idle.getAttribute("aria-checked")) !== "false") failures.push("show idle default on");
if ((await lock.getAttribute("aria-checked")) !== "false") failures.push("lock default on");
await page.screenshot({ path: `${outDir}/overlay_after_light_general.png` });
await show.click();
if ((await idle.isDisabled()) !== true) failures.push("idle switch stays enabled when overlay is off");
await show.click();
await idle.click();
await lock.click();
if ((await idle.getAttribute("aria-checked")) !== "true") failures.push("idle toggle failed");
if ((await lock.getAttribute("aria-checked")) !== "true") failures.push("lock toggle failed");
await page.getByRole("button", { name: "重置位置" }).click();
const body = await page.locator("body").innerText();
if (body.includes("undefined") || body.includes("Invalid Date")) failures.push("general overlay settings invalid text");
if (errors.length) failures.push(`general pageerror ${errors.join("; ")}`);
await context.close();

await browser.close();
if (failures.length) {
  console.error(failures.join("\n"));
  process.exit(1);
}
console.log(`wrote overlay screenshots to ${outDir}`);
