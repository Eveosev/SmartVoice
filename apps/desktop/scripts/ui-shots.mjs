import { mkdir } from "node:fs/promises";
import { chromium } from "playwright-core";

const base = process.env.SHOT_URL ?? "http://127.0.0.1:1420/src/windows/main/index.html";
const outDir = process.env.SHOT_DIR ?? "/opt/cursor/artifacts/screenshots";
const chrome = process.env.CHROME_PATH ?? "/usr/bin/google-chrome";
const pages = ["home", "history", "dict", "general", "model", "hotkey", "adv"];
const themes = ["light", "dark"];

const browser = await chromium.launch({
  executablePath: chrome,
  args: ["--no-sandbox", "--disable-dev-shm-usage"],
});
await mkdir(outDir, { recursive: true });
const failures = [];

for (const theme of themes) {
  for (const pageName of pages) {
    const context = await browser.newContext({
      viewport: { width: 1180, height: 760 },
      deviceScaleFactor: 1,
      colorScheme: theme,
    });
    await context.addInitScript(() => {
      const params = new URLSearchParams(location.search);
      const shotTheme = params.get("theme") === "dark" ? "dark" : "light";
      const now = Math.floor(Date.now() / 1000);
      const day = 86400;
      const cards = [
        {
          id: "c1",
          name: "通富微电",
          aliases: [
            { surface: "TFME", kind: "alias", pinyin_key: null, source: "manual", hits: 4 },
            { surface: "通富为电", kind: "misrecognition", pinyin_key: null, source: "learned", hits: 8 },
            { surface: "通富未电", kind: "misrecognition", pinyin_key: null, source: "learned", hits: 4 },
          ],
          description: "封测龙头，A 股 002156",
          project_tags: ["公司"],
          lang: "zh",
          links: [],
          privacy_scope: "global",
        },
        {
          id: "c2",
          name: "金盘科技",
          aliases: [{ surface: "金盘可几", kind: "misrecognition", pinyin_key: null, source: "learned", hits: 7 }],
          description: "干式变压器与储能",
          project_tags: ["公司"],
          lang: "zh",
          links: [],
          privacy_scope: "global",
        },
        {
          id: "c3",
          name: "Qwen3-ASR",
          aliases: [
            { surface: "千问 ASR", kind: "alias", pinyin_key: null, source: "manual", hits: 2 },
            { surface: "queen three", kind: "misrecognition", pinyin_key: null, source: "learned", hits: 1 },
          ],
          description: "本地识别模型",
          project_tags: ["模型"],
          lang: "en",
          links: [],
          privacy_scope: "global",
        },
        {
          id: "c4",
          name: "SGLang",
          aliases: [{ surface: "S G 浪", kind: "misrecognition", pinyin_key: null, source: "learned", hits: 2 }],
          description: "",
          project_tags: ["项目"],
          lang: "en",
          links: [],
          privacy_scope: "project_only",
        },
      ];
      const history = [
        {
          id: "h1",
          mode: "voice_transcript",
          transcript: "通富为电今天发布了三季度财报，营收同比增长 18%",
          refined_text: "通富微电今天发布了三季度财报，营收同比增长 18%",
          duration_ms: 4200,
          audio_path: null,
          model: "Qwen3-ASR",
          created_at: now - 120,
        },
        {
          id: "h2",
          mode: "voice_transcript",
          transcript: "金盘可几的储能业务增长很快",
          refined_text: "金盘科技的储能业务增长很快",
          duration_ms: 3800,
          audio_path: null,
          model: "Qwen3-ASR",
          created_at: now - 900,
        },
        {
          id: "h3",
          mode: "voice_transcript",
          transcript: "明天上午十点和产品组过一下方案",
          refined_text: "明天上午十点和产品组过一下方案",
          duration_ms: 3100,
          audio_path: null,
          model: "Qwen3-ASR",
          created_at: now - 3600,
        },
        {
          id: "h4",
          mode: "voice_transcript",
          transcript: "昨天写了接口说明",
          refined_text: "昨天写了接口说明",
          duration_ms: 2800,
          audio_path: null,
          model: "whisper-base",
          created_at: now - day,
        },
        {
          id: "h5",
          mode: "voice_transcript",
          transcript: "把词典里的别名再核对一遍",
          refined_text: "把词典里的别名再核对一遍",
          duration_ms: 5100,
          audio_path: null,
          model: "Qwen3-ASR",
          created_at: now - day * 2,
        },
        {
          id: "h6",
          mode: "voice_transcript",
          transcript: "周会纪要先记在本地",
          refined_text: "周会纪要先记在本地",
          duration_ms: 6400,
          audio_path: null,
          model: "Qwen3-ASR",
          created_at: now - day * 4,
        },
        {
          id: "h-bad",
          mode: "voice_transcript",
          transcript: null,
          refined_text: undefined,
          duration_ms: "nope",
          audio_path: null,
          model: undefined,
          created_at: "not-a-date",
        },
      ];
      const logs = {
        h1: [
          {
            history_id: "h1",
            phase: 2,
            card_id: "c1",
            score: 0.93,
            tier: "high",
            kept: true,
            action: "rewrite",
            surface: "通富为电",
            start: 0,
            end: 4,
            created_at: now,
          },
        ],
        h2: [
          {
            history_id: "h2",
            phase: 2,
            card_id: "c2",
            score: 0.88,
            tier: "high",
            kept: true,
            action: "rewrite",
            surface: "金盘可几",
            start: 0,
            end: 4,
            created_at: now,
          },
        ],
      };
      localStorage.setItem("smartvoice.theme", shotTheme);
      window.__SV_MOCK_INVOKE__ = async (cmd, args) => {
        switch (cmd) {
          case "app_info":
            return { name: "SmartVoice" };
          case "get_settings":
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
              theme: shotTheme,
              encrypt_local_data: false,
              asr_confidence_weighting: false,
              polish_timeout_secs: 3,
              polish_temperature: 0.2,
              overlay_enabled: true,
              overlay_show_idle: false,
              overlay_locked: false,
              overlay_positions: {},
            };
          case "save_settings":
            return null;
          case "list_history":
            return history;
          case "list_mics":
            return [{ name: "MacBook Microphone", is_default: true }];
          case "list_models":
            return [
              { id: "qwen3-asr", notes: "1.2 GB · 推荐", default: true },
              { id: "whisper-base", notes: "148 MB · 保底" },
              { id: "whisper-small", notes: "488 MB" },
            ];
          case "list_hotkeys":
            return ["RightAlt", "LeftAlt", "RightCtrl", "F8"];
          case "get_phase":
            return { phase: { kind: "idle" }, last_text: null, error: null, hotkey_ok: true, applied_cards: [] };
          case "model_status":
            return {
              id: "qwen3-asr",
              path: "/Users/me/Library/Caches/smartvoice/models/qwen3-asr",
              present: true,
              verified: true,
              filename: "Qwen3-ASR",
            };
          case "list_cards": {
            const q = String(args?.search ?? "").trim().toLowerCase();
            if (!q) return cards;
            return cards.filter((card) =>
              `${card.name} ${card.aliases.map((alias) => alias.surface).join(" ")}`.toLowerCase().includes(q),
            );
          }
          case "find_duplicate_card":
            return null;
          case "retrieval_debug":
            return logs[args?.history_id] ?? [];
          case "export_cards_csv":
            return "name,aliases\n通富微电,TFME\n";
          default:
            return null;
        }
      };
    });
    const page = await context.newPage();
    const url = `${base}?theme=${theme}&page=${pageName}`;
    await page.goto(url, { waitUntil: "domcontentloaded" });
    await page.waitForSelector(`[data-page="${pageName}"]`, { timeout: 10000 });
    if (pageName === "dict") {
      await page.waitForSelector("[data-dict-row]");
      await page.click("[data-dict-row]");
    }
    await page.waitForTimeout(200);
    const text = await page.locator("body").innerText();
    if (text.includes("undefined") || text.includes("Invalid Date")) {
      failures.push(`${theme}/${pageName}: ${text.includes("Invalid Date") ? "Invalid Date" : "undefined"}`);
    }
    await page.screenshot({ path: `${outDir}/impl_${theme}_${pageName}.png` });
    await context.close();
  }
}

await browser.close();
if (failures.length) {
  console.error(failures.join("\n"));
  process.exit(1);
}
console.log(`wrote ${themes.length * pages.length} screenshots to ${outDir}`);
