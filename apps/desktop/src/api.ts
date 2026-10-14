export type Phase =
  | { kind: "idle" }
  | { kind: "recording" }
  | { kind: "transcribing" }
  | { kind: "downloading"; received: number; total: number | null };

export type Settings = {
  hotkey: string;
  hold_to_talk: boolean;
  model_id: string;
  mic_device_id: string | null;
  language: string | null;
  models_dir: string | null;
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
  language: null,
  models_dir: null,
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
