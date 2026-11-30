import { normalizeStoredEndpoints, type Settings } from "./api";
import { isTheme, persistTheme, readStoredTheme, type ThemeChoice } from "./theme";

const PREFS_KEY = "smartvoice.ui-prefs";

export type OverlayPoint = { x: number; y: number };

export type UiPrefs = {
  theme: ThemeChoice;
  encrypt_local_data: boolean;
  asr_confidence_weighting: boolean;
  polish_timeout_secs: number;
  polish_temperature: number;
  overlay_enabled: boolean;
  overlay_show_idle: boolean;
  overlay_locked: boolean;
  overlay_positions: Record<string, OverlayPoint>;
};

export const defaultUiPrefs = (): UiPrefs => ({
  theme: readStoredTheme(),
  encrypt_local_data: false,
  asr_confidence_weighting: false,
  polish_timeout_secs: 3,
  polish_temperature: 0.2,
  overlay_enabled: true,
  overlay_show_idle: false,
  overlay_locked: false,
  overlay_positions: {},
});

function readPositions(value: unknown): Record<string, OverlayPoint> | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const positions: Record<string, OverlayPoint> = {};
  for (const [key, point] of Object.entries(value)) {
    if (!key || !point || typeof point !== "object") continue;
    const x = (point as { x?: unknown }).x;
    const y = (point as { y?: unknown }).y;
    if (typeof x !== "number" || typeof y !== "number" || !Number.isFinite(x) || !Number.isFinite(y)) continue;
    positions[key] = { x, y };
  }
  return positions;
}

function clamp(value: unknown, min: number, max: number, fallback: number): number {
  const n = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(n)) return fallback;
  return Math.min(max, Math.max(min, n));
}

export function loadUiPrefs(): UiPrefs {
  const base = defaultUiPrefs();
  try {
    const raw = localStorage.getItem(PREFS_KEY);
    if (!raw) return base;
    const parsed = JSON.parse(raw) as Partial<UiPrefs>;
    return {
      theme: isTheme(parsed.theme) ? parsed.theme : base.theme,
      encrypt_local_data: typeof parsed.encrypt_local_data === "boolean" ? parsed.encrypt_local_data : false,
      asr_confidence_weighting:
        typeof parsed.asr_confidence_weighting === "boolean" ? parsed.asr_confidence_weighting : false,
      polish_timeout_secs: clamp(parsed.polish_timeout_secs, 1, 10, 3),
      polish_temperature: clamp(parsed.polish_temperature, 0, 1.5, 0.2),
      overlay_enabled: typeof parsed.overlay_enabled === "boolean" ? parsed.overlay_enabled : true,
      overlay_show_idle: typeof parsed.overlay_show_idle === "boolean" ? parsed.overlay_show_idle : false,
      overlay_locked: typeof parsed.overlay_locked === "boolean" ? parsed.overlay_locked : false,
      overlay_positions: readPositions(parsed.overlay_positions) ?? {},
    };
  } catch {
    return base;
  }
}

export function saveUiPrefs(prefs: UiPrefs) {
  persistTheme(prefs.theme);
  try {
    localStorage.setItem(PREFS_KEY, JSON.stringify(prefs));
  } catch {
    /* private mode */
  }
}

function asrBackend(value: unknown): Settings["asr_backend"] {
  if (
    value === "lan_server" ||
    value === "cloud_openai" ||
    value === "whisper_inproc" ||
    value === "sherpa_onnx" ||
    value === "mlx_sidecar"
  ) {
    return value;
  }
  return "whisper_inproc";
}

function fallbackPolicy(value: unknown): Settings["fallback_policy"] {
  if (value === "always" || value === "never" || value === "ask") return value;
  return "ask";
}

function text(value: unknown, fallback: string): string {
  return typeof value === "string" && value.trim() && value !== "undefined" ? value : fallback;
}

function optionalText(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  if (!trimmed || trimmed === "undefined" || trimmed === "null") return null;
  return trimmed;
}

export const fallbackSettings = (): Settings => {
  const prefs = defaultUiPrefs();
  return {
    hotkey: "RightAlt",
    hold_to_talk: true,
    model_id: "whisper-base",
    mic_device_id: null,
    language: "zh",
    models_dir: null,
    llm_enabled: false,
    llm_base_url: "http://127.0.0.1:11434/v1",
    llm_model: "qwen3:1.7b-q4_K_M",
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
    theme: prefs.theme,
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
    model_devices: {},
    kb_stream_phase_a: "auto",
    kb_stream_rewrite_high_only: false,
    polish_mode: "end_only",
    local_omni_enabled: false,
    local_omni_model: "qwen3-asr-0.6b-q4",
    omni_idle_unload_secs: 0,
    auto_punctuation: true,
    mute_output_while_recording: false,
    recording_sound: "off",
    vad_engine: "auto",
    vad_threshold: 0.5,
  };
};

function flag(value: unknown, fallback: boolean): boolean {
  return typeof value === "boolean" ? value : fallback;
}

function readModelDevices(value: unknown): Record<string, "auto" | "cpu" | "gpu"> {
  if (!value || typeof value !== "object") return {};
  const out: Record<string, "auto" | "cpu" | "gpu"> = {};
  for (const [key, raw] of Object.entries(value as Record<string, unknown>)) {
    if (raw === "auto" || raw === "cpu" || raw === "gpu") out[key] = raw;
  }
  return out;
}

function choice<T extends string>(value: unknown, allowed: readonly T[], fallback: T): T {
  return typeof value === "string" && (allowed as readonly string[]).includes(value) ? (value as T) : fallback;
}

export function hydrateSettings(raw: unknown): Settings {
  const fallback = fallbackSettings();
  const prefs = loadUiPrefs();
  const obj = raw && typeof raw === "object" ? (raw as Record<string, unknown>) : {};
  return {
    hotkey: text(obj.hotkey, fallback.hotkey),
    hold_to_talk: typeof obj.hold_to_talk === "boolean" ? obj.hold_to_talk : fallback.hold_to_talk,
    model_id: text(obj.model_id, fallback.model_id),
    mic_device_id: optionalText(obj.mic_device_id),
    language: optionalText(obj.language) ?? fallback.language,
    models_dir: optionalText(obj.models_dir),
    llm_enabled: typeof obj.llm_enabled === "boolean" ? obj.llm_enabled : false,
    llm_base_url: text(obj.llm_base_url, fallback.llm_base_url),
    llm_model: text(obj.llm_model, fallback.llm_model),
    asr_backend: asrBackend(obj.asr_backend),
    asr_endpoint: typeof obj.asr_endpoint === "string" ? obj.asr_endpoint : "",
    asr_remote_model: typeof obj.asr_remote_model === "string" ? obj.asr_remote_model : "",
    fallback_policy: fallbackPolicy(obj.fallback_policy),
    fallback_model: text(obj.fallback_model, fallback.fallback_model),
    pending_max_items: clamp(obj.pending_max_items, 1, 20, 20),
    allow_cloud_audio_upload: obj.allow_cloud_audio_upload === true,
    llm_backend: text(obj.llm_backend, "ollama"),
    asr_has_key: obj.asr_has_key === true,
    llm_has_key: obj.llm_has_key === true,
    theme: isTheme(obj.theme) ? obj.theme : prefs.theme,
    encrypt_local_data:
      typeof obj.encrypt_local_data === "boolean" ? obj.encrypt_local_data : prefs.encrypt_local_data,
    asr_confidence_weighting:
      typeof obj.asr_confidence_weighting === "boolean"
        ? obj.asr_confidence_weighting
        : prefs.asr_confidence_weighting,
    polish_timeout_secs: clamp(
      obj.polish_timeout_secs ?? prefs.polish_timeout_secs,
      1,
      10,
      prefs.polish_timeout_secs,
    ),
    polish_temperature: clamp(
      obj.polish_temperature ?? prefs.polish_temperature,
      0,
      1.5,
      prefs.polish_temperature,
    ),
    overlay_enabled: typeof obj.overlay_enabled === "boolean" ? obj.overlay_enabled : prefs.overlay_enabled,
    overlay_show_idle: typeof obj.overlay_show_idle === "boolean" ? obj.overlay_show_idle : prefs.overlay_show_idle,
    overlay_locked: typeof obj.overlay_locked === "boolean" ? obj.overlay_locked : prefs.overlay_locked,
    overlay_positions: readPositions(obj.overlay_positions) ?? prefs.overlay_positions,
    asr_enabled: typeof obj.asr_enabled === "boolean" ? obj.asr_enabled : true,
    tts_enabled: obj.tts_enabled === true,
    asr_warmup: typeof obj.asr_warmup === "boolean" ? obj.asr_warmup : true,
    llm_warmup: obj.llm_warmup === true,
    endpoints: normalizeStoredEndpoints(obj.endpoints),
    streaming_asr: flag(obj.streaming_asr, true),
    show_partial_in_overlay: flag(obj.show_partial_in_overlay, true),
    stream_revision_enabled: flag(obj.stream_revision_enabled, true),
    stream_lookback_ms: clamp(obj.stream_lookback_ms, 200, 30000, 8000),
    stream_revision_confirm: clamp(obj.stream_revision_confirm, 1, 8, 2),
    stream_hop_ms: clamp(obj.stream_hop_ms, 100, 5000, 400),
    stream_window_ms: clamp(obj.stream_window_ms, 200, 20000, 1200),
    stream_min_speech_ms: clamp(obj.stream_min_speech_ms, 0, 5000, 280),
    vad_margin_db: clamp(obj.vad_margin_db, 0, 40, 9),
    stream_draft_model: text(obj.stream_draft_model, "whisper-base"),
    model_devices: readModelDevices(obj.model_devices),
    kb_stream_phase_a: choice(obj.kb_stream_phase_a, ["auto", "always", "never"] as const, "auto"),
    kb_stream_rewrite_high_only: flag(obj.kb_stream_rewrite_high_only, false),
    polish_mode: choice(obj.polish_mode, ["end_only", "debounce", "off"] as const, "end_only"),
    local_omni_enabled: flag(obj.local_omni_enabled, false),
    local_omni_model: text(obj.local_omni_model, "qwen3-asr-0.6b-q4"),
    omni_idle_unload_secs: Math.round(clamp(obj.omni_idle_unload_secs, 0, 86400, 0)),
    auto_punctuation: flag(obj.auto_punctuation, true),
    mute_output_while_recording: flag(obj.mute_output_while_recording, false),
    recording_sound: choice(obj.recording_sound, ["off", "soft", "kalimba", "wood"] as const, "off"),
    vad_engine: choice(obj.vad_engine, ["auto", "silero", "energy"] as const, "auto"),
    vad_threshold: Number(clamp(obj.vad_threshold, 0.1, 0.95, 0.5).toFixed(2)),
  };
}

export function prefsFromSettings(settings: Settings): UiPrefs {
  return {
    theme: settings.theme,
    encrypt_local_data: settings.encrypt_local_data,
    asr_confidence_weighting: settings.asr_confidence_weighting,
    polish_timeout_secs: settings.polish_timeout_secs,
    polish_temperature: settings.polish_temperature,
    overlay_enabled: settings.overlay_enabled,
    overlay_show_idle: settings.overlay_show_idle,
    overlay_locked: settings.overlay_locked,
    overlay_positions: settings.overlay_positions,
  };
}

/** Fields the current engine persists. UI-only keys are retried without if serde rejects them. */
export function backendSettings(settings: Settings): Record<string, unknown> {
  return {
    hotkey: settings.hotkey,
    hold_to_talk: settings.hold_to_talk,
    model_id: settings.model_id,
    mic_device_id: settings.mic_device_id,
    language: settings.language,
    models_dir: settings.models_dir,
    llm_enabled: settings.llm_enabled,
    llm_base_url: settings.llm_base_url,
    llm_model: settings.llm_model,
    asr_backend: settings.asr_backend,
    asr_endpoint: settings.asr_endpoint,
    asr_remote_model: settings.asr_remote_model,
    fallback_policy: settings.fallback_policy,
    fallback_model: settings.fallback_model,
    pending_max_items: settings.pending_max_items,
    allow_cloud_audio_upload: settings.allow_cloud_audio_upload,
    llm_backend: settings.llm_backend,
    polish_timeout_secs: settings.polish_timeout_secs,
    polish_temperature: settings.polish_temperature,
    asr_has_key: settings.asr_has_key,
    llm_has_key: settings.llm_has_key,
    overlay_enabled: settings.overlay_enabled,
    overlay_show_idle: settings.overlay_show_idle,
    overlay_locked: settings.overlay_locked,
    overlay_positions: settings.overlay_positions,
    asr_enabled: settings.asr_enabled,
    tts_enabled: settings.tts_enabled,
    asr_warmup: settings.asr_warmup,
    llm_warmup: settings.llm_warmup,
    endpoints: settings.endpoints,
    streaming_asr: settings.streaming_asr,
    show_partial_in_overlay: settings.show_partial_in_overlay,
    stream_revision_enabled: settings.stream_revision_enabled,
    stream_lookback_ms: settings.stream_lookback_ms,
    stream_revision_confirm: settings.stream_revision_confirm,
    stream_hop_ms: settings.stream_hop_ms,
    stream_window_ms: settings.stream_window_ms,
    stream_min_speech_ms: settings.stream_min_speech_ms,
    vad_margin_db: settings.vad_margin_db,
    stream_draft_model: settings.stream_draft_model,
    model_devices: settings.model_devices,
    kb_stream_phase_a: settings.kb_stream_phase_a,
    kb_stream_rewrite_high_only: settings.kb_stream_rewrite_high_only,
    polish_mode: settings.polish_mode,
    local_omni_enabled: settings.local_omni_enabled,
    local_omni_model: settings.local_omni_model,
    omni_idle_unload_secs: settings.omni_idle_unload_secs,
    auto_punctuation: settings.auto_punctuation,
    mute_output_while_recording: settings.mute_output_while_recording,
    recording_sound: settings.recording_sound,
    vad_engine: settings.vad_engine,
    vad_threshold: settings.vad_threshold,
  };
}

export function commandSettings(settings: Settings): Record<string, unknown> {
  const body: Record<string, unknown> = {
    ...backendSettings(settings),
    theme: settings.theme,
    encrypt_local_data: settings.encrypt_local_data,
    asr_confidence_weighting: settings.asr_confidence_weighting,
  };
  if (typeof settings.asr_api_key === "string") body.asr_api_key = settings.asr_api_key;
  if (typeof settings.llm_api_key === "string") body.llm_api_key = settings.llm_api_key;
  return body;
}
