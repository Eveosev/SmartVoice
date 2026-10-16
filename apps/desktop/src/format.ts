const BAD_TEXT = new Set(["undefined", "null", "nan", "invalid date"]);

export function displayText(value: unknown, fallback: string): string {
  if (typeof value !== "string" && typeof value !== "number" && typeof value !== "boolean") {
    return fallback;
  }
  const text = String(value).trim();
  if (!text || BAD_TEXT.has(text.toLowerCase())) return fallback;
  return text;
}

export function formatError(err: unknown): string {
  if (typeof err === "string") return displayText(err, "操作失败");
  if (err instanceof Error) return displayText(err.message, "操作失败");
  if (err && typeof err === "object" && "message" in err) {
    return displayText((err as { message: unknown }).message, "操作失败");
  }
  return "操作失败";
}

export function toDate(value: unknown): Date | null {
  if (typeof value === "string") {
    const text = value.trim();
    if (!text || BAD_TEXT.has(text.toLowerCase())) return null;
    const numeric = Number(text);
    if (Number.isFinite(numeric)) return toDate(numeric);
    const parsed = new Date(text);
    return Number.isNaN(parsed.getTime()) ? null : parsed;
  }
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) return null;
  const ms = value < 1e12 ? value * 1000 : value;
  const date = new Date(ms);
  return Number.isNaN(date.getTime()) ? null : date;
}

export function formatDateTime(value: unknown, fallback = "时间未知"): string {
  const date = toDate(value);
  if (!date) return fallback;
  try {
    return displayText(date.toLocaleString(), fallback);
  } catch {
    return fallback;
  }
}

export function formatTime(value: unknown, fallback = "时间未知"): string {
  const date = toDate(value);
  if (!date) return fallback;
  try {
    return displayText(date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }), fallback);
  } catch {
    return fallback;
  }
}

export function formatDuration(value: unknown, fallback = "耗时未知"): string {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) return fallback;
  if (value < 1000) return `${Math.round(value)} ms`;
  const seconds = value / 1000;
  if (seconds < 60) return `${seconds.toFixed(1)} s`;
  const minutes = Math.floor(seconds / 60);
  const rest = Math.round(seconds % 60);
  return rest ? `${minutes} 分 ${rest} 秒` : `${minutes} 分`;
}

export function formatClockSpan(ms: number): { value: string; unit?: string } {
  if (!Number.isFinite(ms) || ms <= 0) return { value: "0", unit: "秒" };
  const total = Math.round(ms / 1000);
  if (total < 60) return { value: String(total), unit: "秒" };
  const minutes = Math.floor(total / 60);
  const seconds = total % 60;
  if (!seconds) return { value: String(minutes), unit: "分" };
  return { value: String(minutes), unit: `分 ${seconds} 秒` };
}

export function formatCount(value: unknown, fallback = "0"): string {
  const n = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(n)) return fallback;
  return Math.max(0, Math.round(n)).toLocaleString("zh-CN");
}

const HOTKEY_LABELS: Record<string, string> = {
  RightAlt: "右 ⌥",
  LeftAlt: "左 ⌥",
  RightCtrl: "右 Ctrl",
  LeftCtrl: "左 Ctrl",
  RightShift: "右 Shift",
  LeftShift: "左 Shift",
  Super: "Super",
  CapsLock: "Caps Lock",
  Space: "空格",
};

export function hotkeyLabel(value: unknown): string {
  const text = displayText(value, "热键");
  return HOTKEY_LABELS[text] ?? text;
}

export function ensureOption(
  options: { value: string; label: string }[],
  current: string | null | undefined,
): { value: string; label: string }[] {
  const value = displayText(current, "");
  if (!value || options.some((option) => option.value === value)) return options;
  return [{ value, label: value }, ...options];
}
