import {
  normalizeCards,
  normalizeHistory,
  normalizeKeys,
  normalizeLogs,
  normalizeMics,
  normalizeModels,
  normalizeUiState,
} from "./normalize";
import { backendSettings, commandSettings, fallbackSettings, hydrateSettings, prefsFromSettings, saveUiPrefs } from "./prefs";
import type { ThemeChoice } from "./theme";

export type { ThemeChoice };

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
  asr_backend: "whisper_inproc" | "sherpa_onnx" | "mlx_sidecar" | "lan_server" | "cloud_openai";
  asr_endpoint: string;
  asr_remote_model: string;
  fallback_policy: "ask" | "always" | "never";
  fallback_model: string;
  pending_max_items: number;
  allow_cloud_audio_upload: boolean;
  llm_backend: string;
  asr_has_key: boolean;
  llm_has_key: boolean;
  /** Draft secret. Sent only after the user types or clears it. Never loaded back. */
  asr_api_key?: string;
  llm_api_key?: string;
  /** UI preference. Forwarded on save; older engines ignore it. */
  theme: ThemeChoice;
  /** Experimental, default off. Persisted locally until the engine stores it. */
  encrypt_local_data: boolean;
  asr_confidence_weighting: boolean;
  polish_timeout_secs: number;
  polish_temperature: number;
  /** Recording HUD. Persisted in settings and mirrored to local prefs. */
  overlay_enabled: boolean;
  overlay_show_idle: boolean;
  overlay_locked: boolean;
  overlay_positions: Record<string, { x: number; y: number }>;
  asr_enabled: boolean;
  tts_enabled: boolean;
  asr_warmup: boolean;
  llm_warmup: boolean;
  endpoints: StoredEndpoint[];
  /** Master switch. On unless the user turns edge-to-text off. */
  streaming_asr: boolean;
  show_partial_in_overlay: boolean;
  stream_revision_enabled: boolean;
  stream_lookback_ms: number;
  stream_revision_confirm: number;
  stream_hop_ms: number;
  stream_window_ms: number;
  stream_min_speech_ms: number;
  vad_margin_db: number;
  stream_draft_model: string;
  /** Per whisper model. `auto` follows the catalog table. */
  model_devices: Record<string, "auto" | "cpu" | "gpu">;
  kb_stream_phase_a: "auto" | "always" | "never";
  kb_stream_rewrite_high_only: boolean;
  polish_mode: "end_only" | "debounce" | "off";
  /** Local sglang-omni process. Off until the user turns it on or starts that model. */
  local_omni_enabled: boolean;
  /** Catalog id. The on-disk folder name is not this id and is never renamed. */
  local_omni_model: string;
  /** Auto-unload local sglang-omni after idle seconds (0 = disabled). */
  omni_idle_unload_secs: number;
  /** Mute system audio output while recording dictation. */
  auto_punctuation: boolean;
  mute_output_while_recording: boolean;
  /** Synthesized recording cue preset. */
  recording_sound: "off" | "soft" | "kalimba" | "wood";
  /** VAD engine selection (`auto` prefers in-process Silero ONNX). */
  vad_engine: "auto" | "silero" | "energy";
  /** Silero VAD speech probability threshold (0.1..0.95). */
  vad_threshold: number;
};

export type AssistMode = "rewrite" | "translate" | "ask";

export type AssistTurn = {
  role: "user" | "assistant" | string;
  content: string;
};

export type AssistRequest = {
  mode: AssistMode;
  selected_text?: string | null;
  instruction: string;
  target_language?: string | null;
  history?: AssistTurn[];
};

export type AssistResponse = {
  mode: AssistMode;
  result: string;
  model: string;
  applied_cards: string[];
  history_id: string;
  turns: AssistTurn[];
};

export type AskCardInit = {
  mode: AssistMode | string;
  selected_text: string | null;
};

export type ImportStrategy = "merge" | "replace";

export type LibraryImportReport = {
  settings_updated: boolean;
  cards_inserted: number;
  cards_updated: number;
  cards_skipped: number;
  history_inserted: number;
  history_skipped: number;
  warnings: string[];
};

export type ServiceId = "asr" | "llm" | "tts";
export type SourceId = "local" | "lan" | "cloud";

export type StoredEndpoint = {
  id: string;
  service: ServiceId | string;
  kind: "lan" | "cloud" | string;
  name: string;
  base_url: string;
  auth: "lan_token" | "api_key" | "none" | string;
  remote_model: string;
  primary: boolean;
};

export type EndpointView = StoredEndpoint & {
  secret_set: boolean;
  secret_hint: string | null;
  /** False while the keychain read is still in the background. Missing means known. */
  secret_known: boolean;
  latency_ms: number | null;
  last_check_at: number | null;
  last_error: string | null;
  last_check_text: string | null;
};

export type ModelIndexEntry = {
  display_name: string;
  upstream_languages: string;
  quality_evidence: string;
  quality_source: string;
  model_url: string;
  size_mb: number;
  size_basis: string;
};

export type CatalogModel = {
  info: ModelIndexEntry | null;
  acquisition: "download" | "publisher" | "unavailable";
  id: string;
  service: ServiceId | string;
  display_name: string;
  variant: string;
  size_bytes: number | null;
  min_mem_gb: number | null;
  lang_label: string;
  context_tokens: number | null;
  capabilities: string[];
  planned: boolean;
  family: string;
  engine: string;
  is_default: boolean;
  is_fallback: boolean;
  present: boolean;
  verified: boolean;
  running: boolean;
  download_state: string | null;
  download_bytes: number;
  download_total: number | null;
  download_bps: number;
  download_error: string | null;
  located_path: string;
  folder_name: string;
  direct_note: string;
  custom: boolean;
};

export type PartialDownload = {
  path: string;
  bytes: number;
};

export type HostInfo = {
  chip: string;
  mem_bytes: number | null;
  free_disk_bytes: number | null;
  accel: string;
  models_dir: string;
  arch: string;
  os: string;
  apple_silicon: boolean;
};

export type DownloadSnap = {
  id: string;
  bytes: number;
  total: number | null;
  bps: number;
  state: string;
  error: string | null;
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

type MockInvoke = <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;

declare global {
  interface Window {
    __SV_MOCK_INVOKE__?: MockInvoke;
  }
}

async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    if (typeof window !== "undefined" && window.__SV_MOCK_INVOKE__) {
      return await window.__SV_MOCK_INVOKE__<T>(cmd, args);
    }
    const mod = await import("@tauri-apps/api/core");
    return await mod.invoke<T>(cmd, args);
  } catch (err) {
    const message = String(err);
    if (
      (err instanceof TypeError && message.includes("invoke")) ||
      message.includes("__TAURI_INTERNALS__")
    ) {
      throw new Error("需要在 SmartVoice 桌面应用里操作");
    }
    throw err;
  }
}

export async function inTauri(): Promise<boolean> {
  try {
    if (typeof window !== "undefined" && window.__SV_MOCK_INVOKE__) {
      await window.__SV_MOCK_INVOKE__("app_info");
      return true;
    }
    const { invoke: inv } = await import("@tauri-apps/api/core");
    await inv("app_info");
    return true;
  } catch {
    return false;
  }
}

const idleState = (): UiState => ({
  phase: { kind: "idle" },
  last_text: null,
  error: null,
  hotkey_ok: false,
  applied_cards: [],
});

async function saveSettings(settings: Settings): Promise<void> {
  saveUiPrefs(prefsFromSettings(settings));
  const full = commandSettings(settings);
  try {
    await invoke<void>("save_settings", { settings: full });
  } catch (err) {
    const message = String(err);
    if (message.includes("unknown field") || message.includes("invalid args")) {
      await invoke<void>("save_settings", { settings: backendSettings(settings) });
      return;
    }
    throw err;
  }
}

export type HotkeyStatus = {
  listener: "listening" | "access_unconfirmed" | "permission_required" | "starting";
  key: string | null;
  presses: number;
  background_presses: number;
  releases: number;
};

export const api = {
  hotkeyStatus: () => invoke<HotkeyStatus>("hotkey_status"),
  requestHotkeyAccess: () => invoke<void>("request_hotkey_access"),
  settings: () =>
    invoke<unknown>("get_settings")
      .then((raw) => hydrateSettings(raw))
      .catch(() => hydrateSettings(fallbackSettings())),
  saveSettings,
  history: () => invoke<unknown>("list_history").then(normalizeHistory).catch(() => []),
  mics: () => invoke<unknown>("list_mics").then(normalizeMics).catch(() => []),
  models: () =>
    invoke<unknown>("list_models")
      .then(normalizeModels)
      .catch(() => normalizeModels([{ id: "whisper-tiny" }, { id: "whisper-base" }, { id: "whisper-small" }])),
  hotkeys: () =>
    invoke<unknown>("list_hotkeys")
      .then(normalizeKeys)
      .catch(() => ["RightAlt", "LeftAlt", "RightCtrl", "F8"]),
  phase: () => invoke<unknown>("get_phase").then(normalizeUiState).catch(idleState),
  modelStatus: () => invoke<ModelStatus>("model_status"),
  cards: (search?: string) =>
    invoke<unknown>("list_cards", { search: search || null, project_id: null, limit: 200 })
      .then(normalizeCards)
      .catch(() => []),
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
  confirmCorrection: (id: number) => invoke<void>("confirm_correction", { id }),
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
    invoke<unknown>("retrieval_debug", { history_id: historyId }).then(normalizeLogs).catch(() => []),
  rejectRetrieval: (historyId: string, cardId: string) =>
    invoke<void>("reject_retrieval", { history_id: historyId, card_id: cardId }),
  undoRewrite: (historyId: string) => invoke<void>("undo_rewrite", { history_id: historyId }),
  begin: () => invoke<void>("begin_dictation"),
  finish: () => invoke<unknown>("finish_dictation"),
  ensureModel: () => invoke<ModelStatus>("ensure_model"),
  backendStatus: async (role?: BackendRole | null) => {
    const raw = await invoke<unknown>("backend_status", { role: role ?? null }).catch(() => []);
    return Array.isArray(raw) ? raw.filter(isBackendStatus) : [];
  },
  testConnection: (args: {
    kind: BackendKindName;
    endpoint: string;
    api_key?: string;
    model: string;
    allow_cloud: boolean;
  }) =>
    invoke<TestReport>("backend_test_connection", {
      kind: args.kind,
      endpoint: args.endpoint,
      api_key: args.api_key,
      model: args.model,
      allow_cloud: args.allow_cloud,
    }),
  fallbackDecide: (decision: FallbackDecisionName, remember: boolean) =>
    invoke<FallbackDecideReport>("backend_fallback_decide", {
      role: "asr",
      decision,
      remember,
    }),
  hostInfo: () => invoke<unknown>("host_info").then(normalizeHost).catch(() => null),
  modelCatalog: () => invoke<unknown>("model_catalog").then(normalizeCatalog).catch(() => []),
  omniStatus: () => invoke<unknown>("omni_status").then(normalizeOmni).catch(() => STOPPED_OMNI),
  openModelReference: (id: string, quality: boolean) => invoke<void>("open_model_reference", { id, quality }),
  startModel: (id: string) => invoke<void>("start_model", { id }),
  stopModel: (id: string) => invoke<void>("stop_model", { id }),
  reloadModel: (id: string) => invoke<void>("reload_model", { id }),
  setDefaultModel: (service: string, id: string) => invoke<void>("set_default_model", { service, id }),
  deleteModel: (id: string) => invoke<void>("delete_model", { id }),
  verifyModel: (id: string) => invoke<ModelStatus>("verify_model", { id }),
  downloadModel: (id: string) => invoke<void>("download_model", { id }),
  pauseDownload: (id: string) => invoke<void>("pause_download", { id }),
  partialDownloads: () => invoke<unknown>("partial_downloads").then(normalizePartials).catch(() => []),
  clearPartialDownloads: () => invoke<number>("clear_partial_downloads"),
  endpoints: (service?: string | null) =>
    invoke<unknown>("list_endpoints", { service: service ?? null }).then(normalizeEndpoints).catch(() => []),
  upsertEndpoint: (endpoint: StoredEndpoint) => invoke<EndpointView>("upsert_endpoint", { endpoint }),
  deleteEndpoint: (id: string) => invoke<void>("delete_endpoint", { id }),
  setEndpointSecret: (id: string, secret: string) => invoke<EndpointView>("set_endpoint_secret", { id, secret }),
  testEndpoint: (id: string) => invoke<EndpointView>("test_endpoint", { id }),
  retryBackend: (role: BackendRole) => invoke<void>("backend_retry_now", { role }),
  previewRecordingSound: (preset: string) => invoke<void>("preview_recording_sound", { preset }),
  captureSelection: () => invoke<string | null>("capture_selection"),
  openAskCard: (args?: { mode?: AssistMode; selected_text?: string | null; capture?: boolean }) =>
    invoke<void>("open_ask_card", {
      mode: args?.mode ?? null,
      selected_text: args?.selected_text ?? null,
      capture: args?.capture ?? false,
    }),
  takeAskCardInit: () => invoke<AskCardInit | null>("take_ask_card_init").catch(() => null),
  assistRun: (request: AssistRequest) => invoke<AssistResponse>("assist_run", { request }),
  assistReplaceSelection: (text: string) => invoke<void>("assist_replace_selection", { text }),
  assistVoiceStart: () => invoke<void>("assist_voice_start"),
  assistVoiceStop: () => invoke<string>("assist_voice_stop"),
  exportLibraryBundle: (includeHistory: boolean) =>
    invoke<string>("export_library_bundle", { include_history: includeHistory }),
  importLibraryBundle: (content: string, strategy: ImportStrategy) =>
    invoke<LibraryImportReport>("import_library_bundle", { content, strategy }),
};

function asText(value: unknown, fallback = ""): string {
  return typeof value === "string" ? value : fallback;
}

function asBool(value: unknown): boolean {
  return value === true;
}

function asNum(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

export function normalizeHost(raw: unknown): HostInfo | null {
  if (!raw || typeof raw !== "object") return null;
  const row = raw as Partial<HostInfo>;
  return {
    chip: asText(row.chip, "—"),
    mem_bytes: asNum(row.mem_bytes),
    free_disk_bytes: asNum(row.free_disk_bytes),
    accel: asText(row.accel, "CPU"),
    models_dir: asText(row.models_dir),
    arch: asText(row.arch),
    os: asText(row.os),
    apple_silicon: asBool(row.apple_silicon),
  };
}

export function normalizeCatalog(raw: unknown): CatalogModel[] {
  if (!Array.isArray(raw)) return [];
  return raw.flatMap((item) => {
    if (!item || typeof item !== "object") return [];
    const row = item as Partial<CatalogModel>;
    if (typeof row.id !== "string" || !row.id.trim()) return [];
    return [
      {
        id: row.id,
        service: row.service === "llm" || row.service === "tts" ? row.service : "asr",
        display_name: asText(row.display_name, row.id),
        info: row.info ?? null,
        acquisition: row.acquisition ?? "unavailable",
        variant: asText(row.variant),
        size_bytes: asNum(row.size_bytes),
        min_mem_gb: asNum(row.min_mem_gb),
        lang_label: asText(row.lang_label),
        context_tokens: asNum(row.context_tokens),
        capabilities: Array.isArray(row.capabilities)
          ? row.capabilities.filter((cap): cap is string => typeof cap === "string" && cap.trim().length > 0)
          : [],
        planned: asBool(row.planned),
        family: asText(row.family),
        engine: asText(row.engine),
        is_default: asBool(row.is_default),
        is_fallback: asBool(row.is_fallback),
        present: asBool(row.present),
        verified: asBool(row.verified),
        running: asBool(row.running),
        download_state: typeof row.download_state === "string" ? row.download_state : null,
        download_bytes: asNum(row.download_bytes) ?? 0,
        download_total: asNum(row.download_total),
        download_bps: asNum(row.download_bps) ?? 0,
        download_error: typeof row.download_error === "string" ? row.download_error : null,
        located_path: asText(row.located_path),
        folder_name: asText(row.folder_name),
        direct_note: asText(row.direct_note),
        custom: asBool(row.custom),
      },
    ];
  });
}

export function normalizePartials(raw: unknown): PartialDownload[] {
  if (!Array.isArray(raw)) return [];
  return raw.flatMap((item) => {
    if (!item || typeof item !== "object") return [];
    const row = item as Partial<PartialDownload>;
    if (typeof row.path !== "string" || !row.path.trim()) return [];
    return [{ path: row.path, bytes: asNum(row.bytes) ?? 0 }];
  });
}

export function normalizeEndpoints(raw: unknown): EndpointView[] {
  if (!Array.isArray(raw)) return [];
  return raw.flatMap((item) => {
    if (!item || typeof item !== "object") return [];
    const row = item as Partial<EndpointView>;
    if (typeof row.id !== "string" || !row.id.trim()) return [];
    if (typeof row.base_url !== "string") return [];
    return [
      {
        id: row.id,
        service: row.service === "llm" || row.service === "tts" ? row.service : "asr",
        kind: row.kind === "cloud" ? "cloud" : "lan",
        name: asText(row.name, "端点"),
        base_url: row.base_url,
        auth: asText(row.auth, "lan_token"),
        remote_model: asText(row.remote_model),
        primary: asBool(row.primary),
        secret_set: asBool(row.secret_set),
        secret_hint: typeof row.secret_hint === "string" && row.secret_hint.trim() ? row.secret_hint : null,
        secret_known: row.secret_known !== false,
        latency_ms: asNum(row.latency_ms),
        last_check_at: asNum(row.last_check_at),
        last_error: typeof row.last_error === "string" && row.last_error.trim() ? row.last_error : null,
        last_check_text:
          typeof row.last_check_text === "string" && row.last_check_text.trim() ? row.last_check_text : null,
      },
    ];
  });
}

export function normalizeStoredEndpoints(raw: unknown): StoredEndpoint[] {
  return normalizeEndpoints(raw).map((row) => ({
    id: row.id,
    service: row.service,
    kind: row.kind,
    name: row.name,
    base_url: row.base_url,
    auth: row.auth,
    remote_model: row.remote_model,
    primary: row.primary,
  }));
}

export type OverlayPrefs = {
  show_partial_in_overlay: boolean;
  overlay_enabled: boolean;
  overlay_show_idle: boolean;
  overlay_locked: boolean;
  overlay_positions: Settings["overlay_positions"];
  reset?: boolean;
};

export async function publishOverlayPrefs(settings: Settings, extra?: { reset?: boolean }): Promise<void> {
  const payload: OverlayPrefs = {
    show_partial_in_overlay: settings.show_partial_in_overlay,
    overlay_enabled: settings.overlay_enabled,
    overlay_show_idle: settings.overlay_show_idle,
    overlay_locked: settings.overlay_locked,
    overlay_positions: settings.overlay_positions,
    reset: Boolean(extra?.reset),
  };
  try {
    if (typeof window !== "undefined" && window.__SV_MOCK_INVOKE__) return;
    const { emit } = await import("@tauri-apps/api/event");
    await emit("overlay-prefs", payload);
  } catch {
    /* browser preview */
  }
}

export async function listenOverlayPrefs(cb: (prefs: OverlayPrefs) => void): Promise<() => void> {
  try {
    if (typeof window !== "undefined" && window.__SV_MOCK_INVOKE__) return () => {};
    const { listen } = await import("@tauri-apps/api/event");
    const un = await listen<OverlayPrefs>("overlay-prefs", (event) => cb(event.payload));
    return () => {
      un();
    };
  } catch {
    return () => {};
  }
}

export async function listenKb(cb: (reason: string) => void): Promise<() => void> {
  try {
    if (typeof window !== "undefined" && window.__SV_MOCK_INVOKE__) return () => {};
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
  | "sherpa_onnx"
  | "mlx_sidecar"
  | "lan_server"
  | "cloud_openai"
  | "ollama";

export type OmniPhaseName = "stopped" | "starting" | "ready" | "failed";

export type OmniStatus = {
  phase: OmniPhaseName;
  phase_zh: string;
  endpoint: string;
  model_id: string;
  model_name: string;
  message_zh: string;
  detail: string;
};

export const STOPPED_OMNI: OmniStatus = {
  phase: "stopped",
  phase_zh: "已停止",
  endpoint: "",
  model_id: "",
  model_name: "",
  message_zh: "已停止",
  detail: "",
};

function normalizeOmni(raw: unknown): OmniStatus {
  if (!raw || typeof raw !== "object") return STOPPED_OMNI;
  const obj = raw as Record<string, unknown>;
  const phase = obj.phase;
  const known =
    phase === "stopped" || phase === "starting" || phase === "ready" || phase === "failed";
  return {
    phase: known ? phase : "stopped",
    phase_zh: typeof obj.phase_zh === "string" && obj.phase_zh ? obj.phase_zh : "已停止",
    endpoint: typeof obj.endpoint === "string" ? obj.endpoint : "",
    model_id: typeof obj.model_id === "string" ? obj.model_id : "",
    model_name: typeof obj.model_name === "string" ? obj.model_name : "",
    message_zh: typeof obj.message_zh === "string" ? obj.message_zh : "",
    detail: typeof obj.detail === "string" ? obj.detail : "",
  };
}

export type TestStep = { name: string; ok: boolean; detail: string };

export type TestReport = {
  ok: boolean;
  steps: TestStep[];
  rtt_ms: number;
  error: BackendStatus["error"];
};

export type FallbackDecisionName = "local" | "retry_later" | "open_settings";

export type FallbackDecideReport = {
  state: BackendStateName;
  policy: "ask" | "always" | "never";
  processed: number;
  notice: string;
};

function isBackendStatus(value: unknown): value is BackendStatus {
  if (!value || typeof value !== "object") return false;
  const row = value as Partial<BackendStatus>;
  return typeof row.role === "string" && typeof row.state === "string" && typeof row.kind === "string";
}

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

export async function listenEndpoints(cb: (rows: EndpointView[]) => void): Promise<() => void> {
  try {
    if (typeof window !== "undefined" && window.__SV_MOCK_INVOKE__) return () => {};
    const { listen } = await import("@tauri-apps/api/event");
    const un = await listen<unknown>("endpoints-updated", (event) => cb(normalizeEndpoints(event.payload)));
    return () => {
      un();
    };
  } catch {
    return () => {};
  }
}

export async function listenOmniStatus(cb: (snap: OmniStatus) => void): Promise<() => void> {
  try {
    if (typeof window !== "undefined" && window.__SV_MOCK_INVOKE__) return () => {};
    const { listen } = await import("@tauri-apps/api/event");
    const un = await listen<unknown>("omni-status", (event) => cb(normalizeOmni(event.payload)));
    return () => {
      un();
    };
  } catch {
    return () => {};
  }
}

export async function listenModelDownload(cb: (snap: DownloadSnap) => void): Promise<() => void> {
  try {
    if (typeof window !== "undefined" && window.__SV_MOCK_INVOKE__) return () => {};
    const { listen } = await import("@tauri-apps/api/event");
    const un = await listen<DownloadSnap>("model-download", (event) => cb(event.payload));
    return () => {
      un();
    };
  } catch {
    return () => {};
  }
}

export async function listenBackendStatus(cb: (status: BackendStatus) => void): Promise<() => void> {
  try {
    if (typeof window !== "undefined" && window.__SV_MOCK_INVOKE__) return () => {};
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
    if (typeof window !== "undefined" && window.__SV_MOCK_INVOKE__) return () => {};
    const { listen } = await import("@tauri-apps/api/event");
    const un = await listen<UiState>("dictation-state", (e) => cb(normalizeUiState(e.payload)));
    return () => {
      un();
    };
  } catch {
    return () => {};
  }
}

export async function listenAskCardInit(cb: (init: AskCardInit) => void): Promise<() => void> {
  try {
    if (typeof window !== "undefined" && window.__SV_MOCK_INVOKE__) return () => {};
    const { listen } = await import("@tauri-apps/api/event");
    const un = await listen<AskCardInit>("ask-card-init", (e) => {
      if (e.payload && typeof e.payload === "object") {
        cb({
          mode: typeof e.payload.mode === "string" ? e.payload.mode : "rewrite",
          selected_text: typeof e.payload.selected_text === "string" ? e.payload.selected_text : null,
        });
      }
    });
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

export function backendKindLabel(kind: BackendKindName | string | undefined): string {
  switch (kind) {
    case "whisper_inproc":
      return "本机 whisper";
    case "lan_server":
      return "局域网服务";
    case "cloud_openai":
      return "云端";
    case "ollama":
      return "润色";
    case "sherpa_onnx":
      return "本机 sherpa-onnx";
    case "mlx_sidecar":
      return "本机 MLX";
    default:
      return "后端";
  }
}

export function phaseLabel(phase: Phase | null | undefined): string {
  switch (phase?.kind) {
    case "idle":
      return "空闲";
    case "recording":
      return "录音中";
    case "transcribing":
      return "转写中";
    case "downloading": {
      const received = Number.isFinite(phase.received) ? phase.received : 0;
      const tot =
        typeof phase.total === "number" && Number.isFinite(phase.total)
          ? ` / ${Math.round(phase.total / 1e6)} MB`
          : "";
      return `下载模型 ${Math.round(received / 1e6)} MB${tot}`;
    }
    default:
      return "空闲";
  }
}
