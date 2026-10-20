import { mkdir } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../../..");
const mockup = resolve(repo, "docs/ui/mockup/models.html");
const outDir = process.env.SHOT_DIR ?? resolve(repo, "docs/ui/shots");
const appBase = process.env.SHOT_URL ?? "http://127.0.0.1:1420/src/windows/main/index.html";
const chrome = process.env.CHROME_PATH ?? "/usr/bin/google-chrome";

const GB = 1024 ** 3;
const host = {
  chip: "Apple M4 Pro",
  mem_bytes: 24 * GB,
  free_disk_bytes: 458 * GB,
  accel: "Metal",
  models_dir: "/Users/me/Library/Application Support/SmartVoice/models",
  arch: "aarch64",
  os: "macos",
  apple_silicon: true,
};

function model(partial) {
  return {
    size_bytes: null,
    min_mem_gb: null,
    lang_label: "",
    context_tokens: null,
    capabilities: [],
    planned: false,
    family: "",
    engine: "sglang-omni",
    is_default: false,
    is_fallback: false,
    present: false,
    verified: false,
    running: false,
    download_state: null,
    download_bytes: 0,
    download_total: null,
    download_bps: 0,
    download_error: null,
    ...partial,
  };
}

const catalog = [
  model({
    id: "qwen3-asr-0.6b",
    service: "asr",
    display_name: "Qwen3-ASR-0.6B",
    variant: "极速版",
    size_bytes: Math.round(1.2 * GB),
    min_mem_gb: 4,
    lang_label: "中/英/粤 + 30 语种",
    capabilities: ["流式识别", "热词偏置", "标点", "时间戳"],
    family: "qwen3-asr",
    is_default: true,
    present: true,
    verified: true,
    running: true,
  }),
  model({
    id: "qwen3-asr-1.7b",
    service: "asr",
    display_name: "Qwen3-ASR-1.7B",
    variant: "高精度版",
    size_bytes: Math.round(3.4 * GB),
    min_mem_gb: 8,
    lang_label: "中/英/粤 + 30 语种",
    capabilities: ["长音频", "热词偏置", "标点", "噪声鲁棒"],
    family: "qwen3-asr",
    present: true,
    verified: true,
  }),
  model({
    id: "whisper-large-v3-turbo",
    service: "asr",
    display_name: "whisper.cpp large-v3-turbo",
    variant: "均衡版",
    size_bytes: Math.round(1.6 * GB),
    min_mem_gb: 6,
    lang_label: "99 语种",
    capabilities: ["离线兜底", "标点", "不依赖服务进程"],
    family: "whisper.cpp",
    engine: "whisper.cpp",
    is_fallback: true,
    present: true,
    verified: true,
  }),
  model({
    id: "sensevoice-small",
    service: "asr",
    display_name: "SenseVoice-Small",
    variant: "极速版",
    size_bytes: Math.round(0.9 * GB),
    min_mem_gb: 4,
    lang_label: "中/英/日/韩/粤",
    capabilities: ["情绪标签", "事件检测"],
    family: "sensevoice",
    download_state: "running",
    download_bytes: 380 * 1024 * 1024,
    download_total: Math.round(0.9 * GB),
    download_bps: 6.1 * 1024 * 1024,
  }),
  model({
    id: "qwen3-asr-1.7b-q4",
    service: "asr",
    display_name: "Qwen3-ASR-1.7B",
    variant: "4-bit 量化",
    size_bytes: Math.round(1.1 * GB),
    min_mem_gb: 6,
    lang_label: "中/英/粤 + 30 语种",
    capabilities: ["长音频", "热词偏置"],
    family: "qwen3-asr",
  }),
  model({
    id: "qwen3-1.7b",
    service: "llm",
    display_name: "Qwen3-1.7B",
    variant: "极速版",
    size_bytes: Math.round(1.1 * GB),
    min_mem_gb: 6,
    lang_label: "32K 上下文",
    capabilities: ["润色", "标点修复", "词典改写"],
    family: "qwen3",
    is_default: true,
    is_fallback: true,
    present: true,
    verified: true,
    running: true,
  }),
  model({
    id: "qwen3-4b",
    service: "llm",
    display_name: "Qwen3-4B",
    variant: "均衡版",
    size_bytes: Math.round(2.4 * GB),
    min_mem_gb: 8,
    lang_label: "32K 上下文",
    capabilities: ["润色", "改写语气", "翻译", "指令模式"],
    family: "qwen3",
    present: true,
    verified: true,
  }),
  model({
    id: "qwen3-8b",
    service: "llm",
    display_name: "Qwen3-8B",
    variant: "高精度版",
    size_bytes: Math.round(4.7 * GB),
    min_mem_gb: 16,
    lang_label: "32K 上下文",
    capabilities: ["润色", "长文改写", "翻译"],
    family: "qwen3",
  }),
  model({
    id: "qwen3-0.6b",
    service: "llm",
    display_name: "Qwen3-0.6B",
    variant: "极速版",
    size_bytes: Math.round(0.5 * GB),
    min_mem_gb: 4,
    lang_label: "32K 上下文",
    capabilities: ["标点修复", "轻量润色"],
    family: "qwen3",
  }),
  model({
    id: "cosyvoice2-0.5b",
    service: "tts",
    display_name: "CosyVoice2-0.5B",
    variant: "均衡版",
    size_bytes: Math.round(1.0 * GB),
    min_mem_gb: 6,
    lang_label: "中/英/日/韩/粤",
    capabilities: ["朗读回放", "零样本音色", "流式合成"],
    planned: true,
    family: "cosyvoice",
  }),
  model({
    id: "kokoro-82m",
    service: "tts",
    display_name: "Kokoro-82M",
    variant: "极速版",
    size_bytes: Math.round(0.3 * GB),
    min_mem_gb: 2,
    lang_label: "英/中",
    capabilities: ["朗读回放", "低延迟"],
    planned: true,
    family: "kokoro",
  }),
];

const endpoints = [
  {
    id: "lan-rtx",
    service: "asr",
    kind: "lan",
    name: "RTX 3090 工作站",
    base_url: "http://192.168.1.42:8000/v1",
    auth: "lan_token",
    remote_model: "Qwen3-ASR-1.7B",
    primary: true,
    secret_set: true,
    secret_hint: "…a91f",
    latency_ms: null,
    last_check_at: 1,
    last_error: "连接超时 3 s",
    last_check_text: "15:31 失败（连接超时 3 s）",
  },
  {
    id: "cloud-demo",
    service: "asr",
    kind: "cloud",
    name: "云端服务（示例）",
    base_url: "https://api.example.com/v1",
    auth: "api_key",
    remote_model: "Qwen3-ASR-1.7B",
    primary: false,
    secret_set: true,
    secret_hint: "sk-…abcd",
    latency_ms: 212,
    last_check_at: 1,
    last_error: null,
    last_check_text: "15:33 正常",
  },
  {
    id: "llm-lan",
    service: "llm",
    kind: "lan",
    name: "RTX 3090 工作站",
    base_url: "http://192.168.1.42:8000/v1",
    auth: "lan_token",
    remote_model: "Qwen3-8B",
    primary: true,
    secret_set: true,
    secret_hint: "…a91f",
    latency_ms: 38,
    last_check_at: 1,
    last_error: null,
    last_check_text: "15:33 正常",
  },
  {
    id: "llm-cloud",
    service: "llm",
    kind: "cloud",
    name: "云端服务（示例）",
    base_url: "https://api.example.com/v1",
    auth: "api_key",
    remote_model: "Qwen3-8B",
    primary: false,
    secret_set: true,
    secret_hint: "sk-…abcd",
    latency_ms: 212,
    last_check_at: 1,
    last_error: null,
    last_check_text: "15:33 正常",
  },
];

const designShots = [
  ["models_light_asr_local.png", "theme=light&svc=asr&src=local"],
  ["models_light_asr_lan_unreachable.png", "theme=light&svc=asr&src=lan&down=1"],
  ["models_dark_asr_lan_unreachable_dialog.png", "theme=dark&svc=asr&src=lan&down=1&dialog=1"],
];

const implShots = [
  ["impl_models_light_asr_local.png", "theme=light&page=model&svc=asr&src=local"],
  ["impl_models_dark_asr_local.png", "theme=dark&page=model&svc=asr&src=local"],
  ["impl_models_light_llm_local.png", "theme=light&page=model&svc=llm&src=local"],
  ["impl_models_light_tts.png", "theme=light&page=model&svc=tts&src=local"],
  ["impl_models_light_asr_lan_unreachable.png", "theme=light&page=model&svc=asr&src=lan&down=1"],
  ["impl_models_dark_asr_lan_dialog.png", "theme=dark&page=model&svc=asr&src=lan&down=1&dialog=1"],
  ["impl_models_light_asr_cloud.png", "theme=light&page=model&svc=asr&src=cloud"],
];

const browser = await chromium.launch({
  executablePath: chrome,
  args: ["--no-sandbox", "--disable-dev-shm-usage"],
});
await mkdir(outDir, { recursive: true });
const failures = [];

for (const [name, query] of designShots) {
  const theme = query.includes("theme=dark") ? "dark" : "light";
  const context = await browser.newContext({
    viewport: { width: 1280, height: 800 },
    deviceScaleFactor: 1,
    colorScheme: theme,
  });
  const page = await context.newPage();
  await page.goto(`file://${mockup}?${query}`, { waitUntil: "domcontentloaded" });
  await page.waitForTimeout(150);
  const text = await page.locator("body").innerText();
  if (text.includes("undefined") || text.includes("Invalid Date")) failures.push(`design ${name}`);
  if (query.includes("svc=asr") && query.includes("src=lan") && text.includes("流式识别")) {
    failures.push(`${name}: LAN card reused ASR chips`);
  }
  await page.screenshot({ path: resolve(outDir, name) });
  await context.close();
}

for (const [name, query] of implShots) {
  const theme = query.includes("theme=dark") ? "dark" : "light";
  const context = await browser.newContext({
    viewport: { width: 1280, height: 800 },
    deviceScaleFactor: 1,
    colorScheme: theme,
  });
  await context.addInitScript(
    ({ catalog, endpoints, host, statusForSrc }) => {
      const params = new URLSearchParams(location.search);
      const shotTheme = params.get("theme") === "dark" ? "dark" : "light";
      const src = params.get("src") || "local";
      localStorage.setItem("smartvoice.theme", shotTheme);
      const settings = {
        hotkey: "RightAlt",
        hold_to_talk: true,
        model_id: "qwen3-asr-0.6b",
        mic_device_id: null,
        language: "zh",
        models_dir: host.models_dir,
        llm_enabled: true,
        llm_base_url: "http://127.0.0.1:8081/v1",
        llm_model: "qwen3-1.7b",
        asr_backend: src === "cloud" ? "cloud_openai" : src === "lan" ? "lan_server" : "whisper_inproc",
        asr_endpoint: src === "lan" ? "http://192.168.1.42:8000/v1" : "",
        asr_remote_model: src === "local" ? "" : "Qwen3-ASR-1.7B",
        fallback_policy: "ask",
        fallback_model: "whisper-large-v3-turbo",
        pending_max_items: 20,
        allow_cloud_audio_upload: src === "cloud",
        llm_backend: "ollama",
        asr_has_key: true,
        llm_has_key: false,
        theme: shotTheme,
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
        endpoints,
      };
      const asrStatus = {
        role: "asr",
        backend_id: statusForSrc === "lan" ? "lan-rtx" : "local",
        kind: statusForSrc === "cloud" ? "cloud_openai" : statusForSrc === "lan" ? "lan_server" : "whisper_inproc",
        state: statusForSrc === "lan" ? "awaiting_fallback_confirm" : "ready",
        model: statusForSrc === "lan" ? "Qwen3-ASR-1.7B" : "qwen3-asr-0.6b",
        progress: null,
        eta_ms: null,
        eta_is_estimate: false,
        error:
          statusForSrc === "lan"
            ? {
                code: "timeout",
                message_zh: "http://192.168.1.42:8000/v1 连接超时（3 s，已重试 2 次）。听写已暂停，不会自动切换。",
                detail: "connect timeout",
                actions: ["retry", "fallback"],
              }
            : null,
        retry_in_ms: null,
        fallback_active: false,
        updated_at: "2026-10-20T07:31:00Z",
        seq: 4,
      };
      window.__SV_MOCK_INVOKE__ = async (cmd) => {
        switch (cmd) {
          case "app_info":
            return { name: "SmartVoice" };
          case "get_settings":
            return settings;
          case "save_settings":
            return null;
          case "host_info":
            return host;
          case "model_catalog":
            return catalog;
          case "list_endpoints":
            return endpoints.map((row) => {
              if (row.service !== "asr") return row;
              const primary = statusForSrc === "cloud" ? row.kind === "cloud" : row.kind === "lan";
              const failed = statusForSrc === "lan" && row.kind === "lan";
              return {
                ...row,
                primary,
                latency_ms: failed ? null : row.kind === "cloud" ? 212 : 38,
                last_error: failed ? "连接超时 3 s" : null,
                last_check_text: failed ? "15:31 失败（连接超时 3 s）" : "15:33 正常",
              };
            });
          case "backend_status":
            return [asrStatus, { ...asrStatus, role: "llm", kind: "ollama", state: "ready", error: null, model: "qwen3-1.7b" }];
          case "list_history":
            return [];
          case "list_mics":
            return [{ name: "MacBook Microphone", is_default: true }];
          case "list_models":
            return [{ id: "whisper-base", notes: "保底", default: true }];
          case "list_hotkeys":
            return ["RightAlt"];
          case "get_phase":
            return { phase: { kind: "idle" }, last_text: null, error: null, hotkey_ok: true, applied_cards: [] };
          default:
            return null;
        }
      };
    },
    { catalog, endpoints, host, statusForSrc: new URLSearchParams(query).get("src") || "local" },
  );
  const page = await context.newPage();
  await page.goto(`${appBase}?${query}`, { waitUntil: "domcontentloaded" });
  await page.waitForSelector('[data-models-ready="1"]', { timeout: 10000 });
  await page.waitForTimeout(200);
  const text = await page.locator("body").innerText();
  if (text.includes("undefined") || text.includes("Invalid Date")) failures.push(`impl ${name}: bad text`);
  if (query.includes("src=cloud") && !text.includes("sk-…abcd")) failures.push(`${name}: masked key missing`);
  if (query.includes("src=cloud") && !text.includes("备用")) failures.push(`${name}: spare badge missing`);
  if (query.includes("svc=tts") && !/可下载\s+2/.test(text)) failures.push(`${name}: tts catalog count`);
  if (query.includes("src=lan") && !text.includes("…a91f")) failures.push(`${name}: lan hint missing`);
  if (query.includes("dialog=1") && !text.includes("切到本机兜底识别")) failures.push(`${name}: dialog missing`);
  if (query.includes("svc=tts") && !text.includes("规划中")) failures.push(`${name}: tts banner missing`);
  await page.screenshot({ path: resolve(outDir, name) });
  await context.close();
}

const flow = await browser.newContext({
  viewport: { width: 1280, height: 800 },
  deviceScaleFactor: 1,
});
await flow.addInitScript(
  ({ catalog, endpoints, host }) => {
    localStorage.setItem("smartvoice.theme", "light");
    const settings = {
      hotkey: "RightAlt",
      hold_to_talk: true,
      model_id: "qwen3-asr-0.6b",
      mic_device_id: null,
      language: "zh",
      models_dir: host.models_dir,
      llm_enabled: true,
      llm_base_url: "http://127.0.0.1:8081/v1",
      llm_model: "qwen3-1.7b",
      asr_backend: "lan_server",
      asr_endpoint: "http://192.168.1.42:8000/v1",
      asr_remote_model: "Qwen3-ASR-1.7B",
      fallback_policy: "ask",
      fallback_model: "whisper-large-v3-turbo",
      pending_max_items: 20,
      allow_cloud_audio_upload: false,
      llm_backend: "ollama",
      asr_has_key: true,
      llm_has_key: false,
      theme: "light",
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
      endpoints,
    };
    const asrStatus = {
      role: "asr",
      backend_id: "lan-rtx",
      kind: "lan_server",
      state: "awaiting_fallback_confirm",
      model: "Qwen3-ASR-1.7B",
      progress: null,
      eta_ms: null,
      eta_is_estimate: false,
      error: {
        code: "timeout",
        message_zh: "http://192.168.1.42:8000/v1 连接超时（3 s，已重试 2 次）。听写已暂停，不会自动切换。",
        detail: "connect timeout",
        actions: ["retry"],
      },
      retry_in_ms: null,
      fallback_active: false,
      updated_at: "2026-10-20T07:31:00Z",
      seq: 4,
    };
    window.__SV_MOCK_INVOKE__ = async (cmd, args) => {
      if (cmd === "upsert_endpoint" && args?.endpoint) {
        return { ...args.endpoint, secret_set: false, secret_hint: null, latency_ms: null, last_check_at: null, last_error: null, last_check_text: null };
      }
      switch (cmd) {
        case "app_info":
          return { name: "SmartVoice" };
        case "get_settings":
          return settings;
        case "save_settings":
          return null;
        case "host_info":
          return host;
        case "model_catalog":
          return catalog;
        case "list_endpoints":
          return endpoints;
        case "backend_status":
          return [asrStatus];
        case "backend_fallback_decide":
          return { state: "degraded_local", policy: "ask", processed: 0, notice: "已切到本机" };
        case "backend_retry_now":
          return null;
        default:
          return null;
      }
    };
  },
  { catalog, endpoints, host },
);
const flowPage = await flow.newPage();
await flowPage.goto(`${appBase}?theme=light&page=model`, { waitUntil: "domcontentloaded" });
await flowPage.waitForSelector('[data-models-ready="1"]');
await flowPage.getByRole("dialog", { name: "切到本机兜底识别？" }).waitFor();
await flowPage.getByRole("button", { name: "取消听写" }).click();
await flowPage.getByRole("dialog").waitFor({ state: "hidden" });
await flowPage.getByRole("button", { name: "切到本机兜底…" }).click();
await flowPage.getByRole("dialog", { name: "切到本机兜底识别？" }).waitFor();
await flowPage.getByRole("button", { name: "重试局域网" }).click();
await flowPage.getByRole("dialog").waitFor({ state: "hidden" });
await flowPage.getByRole("radio", { name: "LLM 润色" }).click();
await flowPage.getByText("远程 OpenAI 兼容").waitFor();
await flowPage.getByRole("radio", { name: /TTS 朗读/ }).click();
await flowPage.getByText("TTS 还没有接入产品").waitFor();
const ttsDownload = flowPage.getByRole("button", { name: "下载" }).first();
if (await ttsDownload.isEnabled()) failures.push("tts download stayed enabled");
await flowPage.getByRole("radio", { name: "ASR 识别" }).click();
await flowPage.getByRole("radio", { name: "云端" }).click();
await flowPage.getByRole("button", { name: "+ 添加端点" }).click();
await flowPage.getByRole("dialog", { name: "添加端点" }).waitFor();
await flowPage.getByLabel("名称").fill("备用工作站");
await flowPage.getByRole("button", { name: "取消" }).click();
await flowPage.getByRole("radio", { name: "本机" }).click();
await flowPage.getByText("Qwen3-ASR-0.6B").first().waitFor();
await flowPage.getByText("SenseVoice-Small").waitFor();
const body = await flowPage.locator("body").innerText();
if (body.includes("undefined") || body.includes("Invalid Date")) failures.push("flow: bad text");
await flow.close();

await browser.close();
if (failures.length) {
  console.error(failures.join("\n"));
  process.exit(1);
}
console.log(`wrote ${designShots.length + implShots.length} screenshots to ${outDir}`);
