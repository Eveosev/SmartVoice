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
  llm_enabled: boolean;
  llm_base_url: string;
  llm_model: string;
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
  applied_cards?: string[];
};

export type Alias = {
  surface: string;
  kind: string;
  pinyin_key: string | null;
  source: string;
  hits?: number;
};

export type EntityCard = {
  id: string;
  name: string;
  aliases: Alias[];
  description: string;
  project_tags: string[];
  lang: string | null;
  links: string[];
  privacy_scope: "global" | "project_only" | "never_cloud";
  created_at?: number;
  updated_at?: number;
};

export type ImportReport = {
  inserted: number;
  created?: number;
  merged?: number;
  updated: number;
  skipped: number;
  errors: string[];
};

export type DuplicateHit = {
  existing_id: string;
  name: string;
  surface?: string | null;
};

export type CardCommandError = {
  kind: "duplicate_card" | "duplicate_surface" | "other";
  existing_id?: string;
  name?: string;
  surface?: string;
  message?: string;
};

export type RetrievalLogEntry = {
  history_id: string;
  phase: number;
  card_id: string;
  score: number;
  tier: string;
  kept: boolean;
  action: string;
  surface: string;
  start: number;
  end: number;
  created_at: number;
};

export type CorrectionEvent = {
  id: number | null;
  history_id: string;
  wrong: string;
  right: string;
  card_id: string | null;
  status: string;
  created_at: number;
};

const fallbackSettings: Settings = {
  hotkey: "RightAlt",
  hold_to_talk: true,
  model_id: "whisper-base",
  mic_device_id: null,
  language: "zh",
  models_dir: null,
  llm_enabled: false,
  llm_base_url: "http://127.0.0.1:11434/v1",
  llm_model: "qwen2.5:3b",
};

async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    const mod = await import("@tauri-apps/api/core");
    return await mod.invoke<T>(cmd, args);
  } catch (err) {
    if (err instanceof TypeError && String(err).includes("invoke")) {
      throw new Error("需要在 SmartVoice 桌面应用里操作");
    }
    throw err;
  }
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
        applied_cards: [],
      }),
    ),
  modelStatus: () => invoke<ModelStatus>("model_status"),
  cards: (search?: string) =>
    invoke<EntityCard[]>("list_cards", { search: search || null, project_id: null, limit: 200 }).catch(
      () => [],
    ),
  upsertCard: (card: EntityCard) => invoke<EntityCard>("upsert_card", { card }),
  findDuplicateCard: (
    name: string,
    aliases: string[],
    misrecognitions: string[],
    excludeId?: string | null,
  ) =>
    invoke<DuplicateHit | null>("find_duplicate_card", {
      name,
      aliases,
      misrecognitions,
      exclude_id: excludeId ?? null,
    }),
  deleteCard: (id: string) => invoke<void>("delete_card", { id }),
  importCardsCsv: (csv: string) => invoke<ImportReport>("import_cards_csv", { csv }),
  exportCardsCsv: () => invoke<string>("export_cards_csv"),
  updateHistoryText: (historyId: string, newText: string) =>
    invoke<CorrectionEvent | null>("update_history_text", {
      history_id: historyId,
      new_text: newText,
    }),
  addTerm: (surface: string, cardId?: string) =>
    invoke<EntityCard>("add_term_to_dictionary", {
      surface,
      card_id: cardId ?? null,
    }),
  retrievalDebug: (historyId: string) =>
    invoke<RetrievalLogEntry[]>("retrieval_debug", { history_id: historyId }).catch(() => []),
  rejectRetrieval: (historyId: string, cardId: string) =>
    invoke<void>("reject_retrieval", { history_id: historyId, card_id: cardId }),
  undoRewrite: (historyId: string) => invoke<void>("undo_rewrite", { history_id: historyId }),
  begin: () => invoke<void>("begin_dictation"),
  finish: () => invoke<unknown>("finish_dictation"),
  ensureModel: () => invoke<ModelStatus>("ensure_model"),
  backendStatus: (role?: BackendRole | null) =>
    invoke<BackendStatus[]>("backend_status", { role: role ?? null }),
};

export async function listenKb(cb: (reason: string) => void): Promise<() => void> {
  try {
    const { listen } = await import("@tauri-apps/api/event");
    const un = await listen<{ reason: string }>("kb-changed", (e) => cb(e.payload.reason));
    return () => {
      un();
    };
  } catch {
    return () => {};
  }
}

export type BackendRole = "asr" | "llm";

export type BackendStateName =
  | "unconfigured"
  | "downloading"
  | "loading"
  | "ready"
  | "idle_unloaded"
  | "unavailable"
  | "awaiting_fallback_confirm"
  | "degraded_local";

export type BackendKindName =
  | "whisper_inproc"
  | "mlx_sidecar"
  | "lan_server"
  | "cloud_openai"
  | "ollama";

export type BackendStatus = {
  role: BackendRole;
  backend_id: string;
  kind: BackendKindName;
  state: BackendStateName;
  model: string | null;
  progress: number | null;
  eta_ms: number | null;
  eta_is_estimate: boolean;
  error: {
    code: string;
    message_zh: string;
    detail: string;
    actions: string[];
  } | null;
  retry_in_ms: number | null;
  fallback_active: boolean;
  updated_at: string;
  seq: number;
};

export async function listenBackendStatus(cb: (status: BackendStatus) => void): Promise<() => void> {
  try {
    const { listen } = await import("@tauri-apps/api/event");
    const un = await listen<BackendStatus>("backend://status", (event) => cb(event.payload));
    return () => {
      un();
    };
  } catch {
    return () => {};
  }
}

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

export function readCardError(err: unknown): CardCommandError | null {
  const value = typeof err === "string" ? tryParse(err) : err;
  if (!value || typeof value !== "object" || !("kind" in value)) return null;
  const kind = (value as { kind?: string }).kind;
  if (kind !== "duplicate_card" && kind !== "duplicate_surface" && kind !== "other") return null;
  return value as CardCommandError;
}

function tryParse(raw: string): unknown {
  try {
    return JSON.parse(raw);
  } catch {
    return null;
  }
}

export function duplicateMessage(hit: { name: string; surface?: string | null }): string {
  if (hit.surface) return `“${hit.surface}”已属于词条“${hit.name}”`;
  return `已存在词条“${hit.name}”`;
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
