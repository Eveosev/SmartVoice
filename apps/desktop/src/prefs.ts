import type { Settings } from "./api";
import { isTheme, persistTheme, readStoredTheme, type ThemeChoice } from "./theme";

const PREFS_KEY = "smartvoice.ui-prefs";

export type UiPrefs = {
  theme: ThemeChoice;
  encrypt_local_data: boolean;
  asr_confidence_weighting: boolean;
  polish_timeout_secs: number;
  polish_temperature: number;
};

export const defaultUiPrefs = (): UiPrefs => ({
  theme: readStoredTheme(),
  encrypt_local_data: false,
  asr_confidence_weighting: false,
  polish_timeout_secs: 3,
  polish_temperature: 0.2,
});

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
    llm_model: "qwen2.5:3b",
    theme: prefs.theme,
    encrypt_local_data: false,
    asr_confidence_weighting: false,
    polish_timeout_secs: 3,
    polish_temperature: 0.2,
  };
};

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
  };
}

export function prefsFromSettings(settings: Settings): UiPrefs {
  return {
    theme: settings.theme,
    encrypt_local_data: settings.encrypt_local_data,
    asr_confidence_weighting: settings.asr_confidence_weighting,
    polish_timeout_secs: settings.polish_timeout_secs,
    polish_temperature: settings.polish_temperature,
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
  };
}

export function commandSettings(settings: Settings): Record<string, unknown> {
  return {
    ...backendSettings(settings),
    theme: settings.theme,
    encrypt_local_data: settings.encrypt_local_data,
    asr_confidence_weighting: settings.asr_confidence_weighting,
    polish_timeout_secs: settings.polish_timeout_secs,
    polish_temperature: settings.polish_temperature,
  };
}
