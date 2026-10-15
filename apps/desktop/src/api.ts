export type Phase =
  | { kind: "idle" }
  | { kind: "recording" }
  | { kind: "transcribing" }
  | { kind: "downloading"; received: number; total: number | null };

export type PolishMode = "light_polish" | "entity_spelling";

export type Settings = {
  hotkey: string;
  hold_to_talk: boolean;
  model_id: string;
  mic_device_id: string | null;
  language: string | null;
  models_dir: string | null;
  encrypt_local_data: boolean;
  asr_confidence_weighting: boolean;
  asr_fuzzy_threshold: number;
  asr_low_conf_below: number;
  asr_low_conf_fuzzy_delta: number;
  polish_enabled: boolean;
  polish_endpoint: string;
  polish_model: string;
  polish_timeout_secs: number;
  polish_temperature: number;
  polish_mode: PolishMode;
};

export type DictationDebug = {
  history_id: string;
  original_transcript: string;
  rewrite_plan: unknown;
  prompt_sent: string;
  cards_injected: string[];
  llm_output: string;
  validation: string;
  latency_ms: {
    asr: number;
    retrieve: number;
    polish: number;
    validate: number;
    total: number;
  };
};

export type HistoryRecord = {
  id: string;
  mode: string;
  transcript: string;
  refined_text: string;
  duration_ms: number;
  audio_path: string | null;
  model: string | null;
  created_at: number;
};

export type MicInfo = { name: string; is_default: boolean };
export type ModelSpec = { id: string; notes?: string | null; default?: boolean };
export type ModelStatus = {
  id: string;
  path: string;
  present: boolean;
  verified: boolean;
  filename: string;
  source?: "env" | "settings" | "platform" | "xdg" | "missing";
};
export type UiState = {
  phase: Phase;
  last_text: string | null;
  error: string | null;
  hotkey_ok: boolean;
};

const fallbackSettings: Settings = {
  hotkey: "RightAlt",
  hold_to_talk: true,
  model_id: "whisper-base",
  mic_device_id: null,
  language: "zh",
  models_dir: null,
  encrypt_local_data: false,
  asr_confidence_weighting: false,
  asr_fuzzy_threshold: 0.75,
  asr_low_conf_below: 0.6,
  asr_low_conf_fuzzy_delta: 0.1,
  polish_enabled: false,
  polish_endpoint: "http://127.0.0.1:11434/v1",
  polish_model: "qwen2.5:3b",
  polish_timeout_secs: 3,
  polish_temperature: 0.2,
  polish_mode: "light_polish",
};

async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const mod = await import("@tauri-apps/api/core");
  return mod.invoke<T>(cmd, args);
}

export async function inTauri(): Promise<boolean> {
  try {
    const { invoke: inv } = await import("@tauri-apps/api/core");
    await inv("app_info");
    return true;
  } catch {
    return false;
  }
}

export const api = {
  settings: () => invoke<Settings>("get_settings").catch(() => fallbackSettings),
  saveSettings: (settings: Settings) => invoke<void>("save_settings", { settings }),
  history: () => invoke<HistoryRecord[]>("list_history").catch(() => []),
  mics: () => invoke<MicInfo[]>("list_mics").catch(() => []),
  models: () => invoke<ModelSpec[]>("list_models").catch(() => [
    { id: "whisper-tiny" },
    { id: "whisper-base" },
    { id: "whisper-small" },
  ]),
  hotkeys: () =>
    invoke<string[]>("list_hotkeys").catch(() => [
      "RightAlt",
      "LeftAlt",
      "RightCtrl",
      "F8",
    ]),
  phase: () =>
    invoke<UiState>("get_phase").catch(
      (): UiState => ({
        phase: { kind: "idle" },
        last_text: null,
        error: null,
        hotkey_ok: false,
      }),
    ),
  modelStatus: () => invoke<ModelStatus>("model_status"),
  begin: () => invoke<void>("begin_dictation"),
  finish: () => invoke<unknown>("finish_dictation"),
  ensureModel: () => invoke<ModelStatus>("ensure_model"),
  dictationDebug: (historyId: string) =>
    invoke<DictationDebug | null>("dictation_debug", { historyId }),
  listPolishModels: (endpoint: string, timeoutSecs: number) =>
    invoke<string[]>("list_polish_models", { endpoint, timeoutSecs }),
  testPolishConnection: (endpoint: string, timeoutSecs: number) =>
    invoke<string>("test_polish_connection", { endpoint, timeoutSecs }),
};

export async function listenState(cb: (s: UiState) => void): Promise<() => void> {
  try {
    const { listen } = await import("@tauri-apps/api/event");
    const un = await listen<UiState>("dictation-state", (e) => cb(e.payload));
    return () => {
      un();
    };
  } catch {
    return () => {};
  }
}

export function sourceLabel(source?: ModelStatus["source"]): string {
  switch (source) {
    case "env":
      return "SMARTVOICE_MODELS_DIR";
    case "settings":
      return "设置目录";
    case "platform":
      return "平台缓存";
    case "xdg":
      return "~/.cache";
    case "missing":
      return "未找到";
    default:
      return "";
  }
}

export function phaseLabel(phase: Phase): string {
  switch (phase.kind) {
    case "idle":
      return "空闲";
    case "recording":
      return "录音中";
    case "transcribing":
      return "转写中";
    case "downloading": {
      const tot = phase.total ? ` / ${Math.round(phase.total / 1e6)} MB` : "";
      return `下载模型 ${Math.round(phase.received / 1e6)} MB${tot}`;
    }
  }
}
