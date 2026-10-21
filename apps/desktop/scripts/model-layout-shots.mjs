import { mkdir } from "node:fs/promises";
import { chromium } from "playwright-core";

const base = process.env.SHOT_URL ?? "http://127.0.0.1:1420/src/windows/main/index.html";
const outDir = process.env.SHOT_DIR ?? "/workspace/docs/ui/shots";
const chrome = process.env.CHROME_PATH ?? "/usr/bin/google-chrome";

const headed = process.env.SHOT_HEADED === "1";
const browser = await chromium.launch({
  executablePath: chrome,
  headless: !headed,
  slowMo: headed ? 280 : 0,
  args: ["--no-sandbox", "--disable-dev-shm-usage", "--window-position=40,40", "--window-size=1320,940"],
});
await mkdir(outDir, { recursive: true });

function installMock() {
  const params = new URLSearchParams(location.search);
  const shotTheme = params.get("theme") === "dark" ? "dark" : "light";
  localStorage.setItem("smartvoice.theme", shotTheme);
  const state = {
    partials: [
      { path: "/Users/me/Library/Caches/smartvoice/models/ggml-base.bin.part", bytes: 67108864 },
      { path: "/Users/me/.cache/smartvoice/models/whisper-small/ggml-small.bin.part", bytes: 1048576 },
    ],
    alias: true,
  };
  const catalog = () => [
    {
      id: "whisper-base",
      service: "asr",
      display_name: "Whisper Base",
      variant: "均衡",
      size_bytes: 147951465,
      min_mem_gb: 1,
      lang_label: "多语种",
      context_tokens: null,
      capabilities: ["离线识别"],
      planned: false,
      family: "whisper.cpp",
      engine: "whisper.cpp",
      is_default: true,
      is_fallback: true,
      present: true,
      verified: true,
      running: false,
      download_state: null,
      download_bytes: 0,
      download_total: null,
      download_bps: 0,
      download_error: null,
      located_path: "/Users/me/.cache/smartvoice/models/whisper-base/ggml-base.bin",
      folder_name: "whisper-base",
      alias_folder: false,
      direct_note: "",
    },
    {
      id: "qwen3-asr-0.6b",
      service: "asr",
      display_name: "Qwen3-ASR-0.6B",
      variant: "极速版",
      size_bytes: 1610612736,
      min_mem_gb: 4,
      lang_label: "中/英/粤 + 30 语种",
      context_tokens: null,
      capabilities: ["流式识别", "热词偏置"],
      planned: false,
      family: "sglang-omni",
      engine: "sglang-omni",
      is_default: false,
      is_fallback: false,
      present: true,
      verified: true,
      running: false,
      download_state: null,
      download_bytes: 0,
      download_total: null,
      download_bps: 0,
      download_error: null,
      located_path: state.alias
        ? "/Users/me/.cache/smartvoice/models/Qwen3-ASR-0.6B-hf"
        : "/Users/me/.cache/smartvoice/models/qwen3-asr-0.6b",
      folder_name: state.alias ? "Qwen3-ASR-0.6B-hf" : "qwen3-asr-0.6b",
      alias_folder: state.alias,
      direct_note: "该目录可直接作为 sglang-omni 的 --model 路径（来源：用户实测确认）",
    },
  ];
  window.__SV_MOCK_INVOKE__ = async (cmd) => {
    switch (cmd) {
      case "app_info":
        return { name: "SmartVoice" };
      case "get_settings":
        return {
          hotkey: "RightAlt",
          hold_to_talk: true,
          model_id: "whisper-base",
          language: "zh",
          models_dir: "/Users/me/.cache/smartvoice/models",
          llm_enabled: false,
          llm_base_url: "http://127.0.0.1:11434/v1",
          llm_model: "qwen2.5:3b",
          theme: shotTheme,
          asr_backend: "whisper_inproc",
          fallback_model: "whisper-base",
          fallback_policy: "ask",
          asr_enabled: true,
          overlay_enabled: true,
          overlay_show_idle: false,
          overlay_locked: false,
          overlay_positions: {},
        };
      case "save_settings":
        return null;
      case "list_history":
        return [];
      case "list_mics":
        return [{ name: "MacBook Microphone", is_default: true }];
      case "list_models":
        return [{ id: "whisper-base", notes: "均衡", default: true }];
      case "list_hotkeys":
        return ["RightAlt"];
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
        return [];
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
        return catalog();
      case "backend_status":
        return [];
      case "list_endpoints":
        return [];
      case "partial_downloads":
        return state.partials;
      case "clear_partial_downloads":
        const removed = state.partials.length;
        state.partials = [];
        return removed;
      case "canonicalize_model_dir":
        state.alias = false;
        return null;
      default:
        return null;
    }
  };
}

async function open(theme) {
  const context = await browser.newContext({
    viewport: { width: 1280, height: 900 },
    deviceScaleFactor: 1,
    colorScheme: theme,
  });
  await context.addInitScript(installMock);
  const page = await context.newPage();
  await page.goto(`${base}?theme=${theme}&page=model`, { waitUntil: "domcontentloaded" });
  await page.waitForSelector('[data-models-ready="1"]', { timeout: 10000 });
  await page.getByText("发现未完成下载").waitFor();
  await page.getByText("当前目录名 Qwen3-ASR-0.6B-hf，规范名 qwen3-asr-0.6b").waitFor();
  await page.getByText("该目录可直接作为 sglang-omni 的 --model 路径（来源：用户实测确认）").waitFor();
  const text = await page.locator("body").innerText();
  if (text.includes("undefined") || text.includes("Invalid Date")) {
    throw new Error(`${theme} page rendered undefined or Invalid Date`);
  }
  return { context, page };
}

const light = await open("light");
await light.page.screenshot({ path: `${outDir}/impl_models_layout_light.png` });
await light.page.getByRole("button", { name: "改为规范目录名" }).click();
await light.page.getByRole("dialog").getByText("把目录 Qwen3-ASR-0.6B-hf 改名为 qwen3-asr-0.6b？不会删除 .git。").waitFor();
await light.page.screenshot({ path: `${outDir}/impl_models_layout_canon_light.png` });
await light.page.getByRole("button", { name: "取消" }).click();
await light.page.getByRole("dialog").waitFor({ state: "hidden" });
await light.page.getByText("当前目录名 Qwen3-ASR-0.6B-hf，规范名 qwen3-asr-0.6b").waitFor();
await light.page.getByRole("button", { name: "改为规范目录名" }).click();
await light.page.getByRole("button", { name: "改名" }).click();
await light.page.getByText("已改为规范目录名").waitFor();
await light.page.getByText("当前目录名 Qwen3-ASR-0.6B-hf").waitFor({ state: "hidden" });
await light.page.getByText("该目录可直接作为 sglang-omni 的 --model 路径（来源：用户实测确认）").waitFor();
await light.page.getByRole("button", { name: "清理" }).click();
await light.page.getByText("已清理未完成下载").waitFor();
await light.page.getByText("发现未完成下载").waitFor({ state: "hidden" });
await light.context.close();

const dark = await open("dark");
await dark.page.screenshot({ path: `${outDir}/impl_models_layout_dark.png` });
await dark.page.getByRole("button", { name: "清理" }).click();
await dark.page.getByText("已清理未完成下载").waitFor();
await dark.page.getByText("发现未完成下载").waitFor({ state: "hidden" });
await dark.context.close();

await browser.close();
console.log(`wrote layout screenshots to ${outDir}`);
