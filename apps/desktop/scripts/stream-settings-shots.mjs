import { mkdir } from "node:fs/promises";
import { chromium } from "playwright-core";

const base = process.env.SHOT_URL ?? "http://127.0.0.1:1420/src/windows/main/index.html";
const outDir = process.env.SHOT_DIR ?? "/workspace/docs/ui/shots";
const chrome = process.env.CHROME_PATH ?? "/usr/bin/google-chrome";

const browser = await chromium.launch({
  executablePath: chrome,
  args: ["--no-sandbox", "--disable-dev-shm-usage"],
});
await mkdir(outDir, { recursive: true });
const failures = [];

function installMock(theme) {
  const settings = {
    hotkey: "RightAlt",
    hold_to_talk: true,
    model_id: "whisper-base",
    mic_device_id: null,
    language: "zh",
    models_dir: "/Users/me/.cache/smartvoice/models",
    llm_enabled: false,
    llm_base_url: "http://127.0.0.1:11434/v1",
    llm_model: "qwen2.5:3b",
    asr_backend: "whisper_inproc",
    asr_endpoint: "",
    asr_remote_model: "",
    fallback_policy: "ask",
    fallback_model: "whisper-base",
    pending_max_items: 20,
    allow_cloud_audio_upload: false,
    llm_backend: "ollama",
    asr_has_key: false,
    llm_has_key: false,
    theme,
    encrypt_local_data: false,
    asr_confidence_weighting: false,
    polish_timeout_secs: 3,
    polish_temperature: 0.2,
    overlay_enabled: true,
    overlay_show_idle: false,
    overlay_locked: false,
    overlay_positions: {},
    asr_enabled: true,
    tts_enabled: false,
    asr_warmup: true,
    llm_warmup: false,
    endpoints: [],
    streaming_asr: true,
    show_partial_in_overlay: true,
    stream_revision_enabled: true,
    stream_lookback_ms: 8000,
    stream_revision_confirm: 2,
    stream_hop_ms: 400,
    stream_window_ms: 1200,
    stream_min_speech_ms: 280,
    vad_margin_db: 9,
    stream_draft_model: "whisper-base",
    kb_stream_phase_a: "auto",
    kb_stream_rewrite_high_only: false,
    polish_mode: "end_only",
  };
  localStorage.setItem("smartvoice.theme", theme);
  window.__SV_MOCK_INVOKE__ = async (cmd, args) => {
    switch (cmd) {
      case "app_info":
        return { name: "SmartVoice" };
      case "get_settings":
        return settings;
      case "save_settings":
        Object.assign(settings, args?.settings ?? {});
        return null;
      case "list_history":
        return [];
      case "list_mics":
        return [{ name: "MacBook Microphone", is_default: true }];
      case "list_models":
        return [
          { id: "whisper-base", notes: "148 MB · 保底", default: true },
          { id: "whisper-tiny", notes: "75 MB" },
        ];
      case "list_hotkeys":
        return ["RightAlt", "F8"];
      case "get_phase":
        return { phase: { kind: "idle" }, last_text: null, error: null, hotkey_ok: true, applied_cards: [] };
      case "model_status":
        return {
          id: "whisper-base",
          path: "/Users/me/.cache/smartvoice/models/whisper-base/ggml-base.bin",
          present: true,
          verified: true,
          filename: "ggml-base.bin",
        };
      case "list_cards":
        return [
          {
            id: "c1",
            name: "通富微电",
            aliases: [{ surface: "通富为电", kind: "misrecognition", pinyin_key: null, source: "learned", hits: 2 }],
            description: "封测",
            project_tags: ["公司"],
            lang: "zh",
            links: [],
            privacy_scope: "global",
          },
        ];
      case "find_duplicate_card":
        return null;
      case "retrieval_debug":
        return [];
      case "host_info":
        return {
          chip: "Apple M4",
          mem_bytes: 17179869184,
          free_disk_bytes: 128849018880,
          accel: "Metal",
          models_dir: "/Users/me/.cache/smartvoice/models",
          arch: "aarch64",
          os: "macOS",
          apple_silicon: true,
        };
      case "model_catalog":
        return [];
      case "list_endpoints":
        return [];
      case "partial_downloads":
        return [];
      case "backend_statuses":
        return [];
      default:
        return null;
    }
  };
}

async function shoot(page, theme, name, needle) {
  const text = await page.locator("body").innerText();
  if (!text.includes(needle)) failures.push(`${theme}/${name}: missing ${needle}`);
  if (text.includes("undefined") || text.includes("Invalid Date")) {
    failures.push(`${theme}/${name}: ${text.includes("Invalid Date") ? "Invalid Date" : "undefined"}`);
  }
  await page.screenshot({ path: `${outDir}/impl_stream_settings_${theme}_${name}.png` });
}

for (const theme of ["light", "dark"]) {
  const context = await browser.newContext({
    viewport: { width: 1280, height: 1100 },
    deviceScaleFactor: 1,
    colorScheme: theme,
  });
  await context.addInitScript(installMock, theme);
  const page = await context.newPage();

  await page.goto(`${base}?theme=${theme}&page=general`, { waitUntil: "domcontentloaded" });
  await page.waitForSelector('[data-page="general"]');
  await page.getByText("边说边出字", { exact: true }).waitFor();
  await shoot(page, theme, "general", "浮窗显示中间结果");

  await page.goto(`${base}?theme=${theme}&page=adv`, { waitUntil: "domcontentloaded" });
  await page.waitForSelector('[data-page="adv"]');
  await page.getByText("回看窗口", { exact: true }).waitFor();
  await shoot(page, theme, "advanced", "修订确认次数");

  await page.goto(`${base}?theme=${theme}&page=dict`, { waitUntil: "domcontentloaded" });
  await page.waitForSelector('[data-page="dict"]');
  const phase = page.locator(".settings-block", { hasText: "说话中候选" });
  await phase.waitFor();
  await phase.evaluate((el) => el.scrollIntoView({ block: "center" }));
  await shoot(page, theme, "dictionary", "说话中候选");

  await page.goto(`${base}?theme=${theme}&page=model`, { waitUntil: "domcontentloaded" });
  await page.waitForSelector('[data-page="model"]');
  const draft = page.getByRole("combobox", { name: "草稿模型" });
  await draft.waitFor();
  await draft.scrollIntoViewIfNeeded();
  await shoot(page, theme, "model_asr", "草稿模型");

  await page.getByRole("radio", { name: "LLM 润色" }).click();
  const polish = page.getByRole("combobox", { name: "润色时机" });
  await polish.waitFor();
  await polish.scrollIntoViewIfNeeded();
  await shoot(page, theme, "model_llm", "润色时机");

  await context.close();
}

await browser.close();
if (failures.length) {
  console.error(failures.join("\n"));
  process.exit(1);
}
console.log(`wrote stream settings screenshots to ${outDir}`);
