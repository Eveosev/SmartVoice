import type {
  Alias,
  EntityCard,
  HistoryRecord,
  MicInfo,
  ModelSpec,
  ModelStatus,
  Phase,
  RetrievalLogEntry,
  UiState,
} from "./api";
import { displayText } from "./format";

export function normalizeHistory(raw: unknown): HistoryRecord[] {
  if (!Array.isArray(raw)) return [];
  return raw.map((row, index) => {
    const item = row && typeof row === "object" ? (row as Partial<HistoryRecord>) : {};
    const created = item.created_at;
    return {
      id: typeof item.id === "string" && item.id.trim() ? item.id : `history-${index}`,
      mode: typeof item.mode === "string" && item.mode.trim() ? item.mode : "voice_transcript",
      transcript: typeof item.transcript === "string" ? item.transcript : "",
      refined_text: typeof item.refined_text === "string" ? item.refined_text : "",
      duration_ms:
        typeof item.duration_ms === "number" && Number.isFinite(item.duration_ms) && item.duration_ms >= 0
          ? item.duration_ms
          : -1,
      audio_path: typeof item.audio_path === "string" && item.audio_path.trim() ? item.audio_path : null,
      model: typeof item.model === "string" && item.model.trim() && item.model !== "undefined" ? item.model : null,
      created_at: typeof created === "number" && Number.isFinite(created) ? created : 0,
    };
  });
}

function normalizeAlias(raw: unknown): Alias | null {
  if (!raw || typeof raw !== "object") return null;
  const alias = raw as Partial<Alias>;
  const surface = typeof alias.surface === "string" ? alias.surface.trim() : "";
  if (!surface || surface.toLowerCase() === "undefined") return null;
  const hits = alias.hits;
  return {
    surface,
    kind: alias.kind === "misrecognition" ? "misrecognition" : "alias",
    pinyin_key: typeof alias.pinyin_key === "string" ? alias.pinyin_key : null,
    source: typeof alias.source === "string" && alias.source.trim() ? alias.source : "manual",
    hits: typeof hits === "number" && Number.isFinite(hits) && hits >= 0 ? hits : 0,
  };
}

export function normalizeCards(raw: unknown): EntityCard[] {
  if (!Array.isArray(raw)) return [];
  return raw.flatMap((row, index) => {
    if (!row || typeof row !== "object") return [];
    const card = row as Partial<EntityCard>;
    const scope = card.privacy_scope;
    return [
      {
        id: typeof card.id === "string" && card.id.trim() ? card.id : `card-${index}`,
        name: displayText(card.name, "未命名"),
        aliases: Array.isArray(card.aliases)
          ? card.aliases.flatMap((alias) => {
              const normalized = normalizeAlias(alias);
              return normalized ? [normalized] : [];
            })
          : [],
        description: typeof card.description === "string" ? card.description : "",
        project_tags: Array.isArray(card.project_tags)
          ? card.project_tags.filter((tag): tag is string => typeof tag === "string" && tag.trim().length > 0)
          : [],
        lang: typeof card.lang === "string" && card.lang.trim() ? card.lang : "zh",
        links: Array.isArray(card.links)
          ? card.links.filter((link): link is string => typeof link === "string" && link.trim().length > 0)
          : [],
        privacy_scope: scope === "project_only" || scope === "never_cloud" ? scope : "global",
        created_at: typeof card.created_at === "number" ? card.created_at : undefined,
        updated_at: typeof card.updated_at === "number" ? card.updated_at : undefined,
      },
    ];
  });
}

export function normalizeLogs(raw: unknown): RetrievalLogEntry[] {
  if (!Array.isArray(raw)) return [];
  return raw.flatMap((row, index) => {
    if (!row || typeof row !== "object") return [];
    const entry = row as Partial<RetrievalLogEntry>;
    const score = entry.score;
    return [
      {
        history_id: typeof entry.history_id === "string" ? entry.history_id : "",
        phase: typeof entry.phase === "number" && Number.isFinite(entry.phase) ? entry.phase : 0,
        card_id: typeof entry.card_id === "string" ? entry.card_id : `missing-${index}`,
        score: typeof score === "number" && Number.isFinite(score) ? score : 0,
        tier: typeof entry.tier === "string" ? entry.tier : "",
        kept: Boolean(entry.kept),
        action: typeof entry.action === "string" ? entry.action : "",
        surface: typeof entry.surface === "string" ? entry.surface : "",
        start: typeof entry.start === "number" && Number.isFinite(entry.start) ? entry.start : 0,
        end: typeof entry.end === "number" && Number.isFinite(entry.end) ? entry.end : 0,
        created_at: typeof entry.created_at === "number" && Number.isFinite(entry.created_at) ? entry.created_at : 0,
      },
    ];
  });
}

export function normalizePhase(raw: unknown): Phase {
  if (!raw || typeof raw !== "object") return { kind: "idle" };
  const kind = (raw as { kind?: unknown }).kind;
  if (kind === "idle" || kind === "recording" || kind === "transcribing") return { kind };
  if (kind === "downloading") {
    const received = (raw as { received?: unknown }).received;
    const total = (raw as { total?: unknown }).total;
    return {
      kind: "downloading",
      received: typeof received === "number" && Number.isFinite(received) ? received : 0,
      total: typeof total === "number" && Number.isFinite(total) ? total : null,
    };
  }
  return { kind: "idle" };
}

export function normalizeUiState(raw: unknown): UiState {
  const obj = raw && typeof raw === "object" ? (raw as Partial<UiState>) : {};
  const last = obj.last_text;
  const error = obj.error;
  return {
    phase: normalizePhase(obj.phase),
    last_text: typeof last === "string" && last.trim() && last !== "undefined" ? last : null,
    error: typeof error === "string" && error.trim() && error !== "undefined" ? error : null,
    hotkey_ok: Boolean(obj.hotkey_ok),
    applied_cards: Array.isArray(obj.applied_cards)
      ? obj.applied_cards.filter((id): id is string => typeof id === "string" && id.trim().length > 0)
      : [],
  };
}

export function normalizeMics(raw: unknown): MicInfo[] {
  if (!Array.isArray(raw)) return [];
  return raw.flatMap((row) => {
    if (!row || typeof row !== "object") return [];
    const mic = row as Partial<MicInfo>;
    if (typeof mic.name !== "string" || !mic.name.trim() || mic.name === "undefined") return [];
    return [{ name: mic.name, is_default: Boolean(mic.is_default) }];
  });
}

export function normalizeModels(raw: unknown): ModelSpec[] {
  if (!Array.isArray(raw)) return [];
  return raw.flatMap((row) => {
    if (!row || typeof row !== "object") return [];
    const model = row as Partial<ModelSpec>;
    if (typeof model.id !== "string" || !model.id.trim() || model.id === "undefined") return [];
    return [
      {
        id: model.id,
        notes: typeof model.notes === "string" && model.notes.trim() ? model.notes : null,
        default: Boolean(model.default),
      },
    ];
  });
}

const SOURCES = new Set(["env", "settings", "platform", "xdg", "missing"]);

export function normalizeModelStatus(raw: unknown): ModelStatus | null {
  if (!raw || typeof raw !== "object") return null;
  const model = raw as Partial<ModelStatus>;
  const source = model.source;
  return {
    id: typeof model.id === "string" ? model.id : "",
    path: typeof model.path === "string" ? model.path : "",
    present: Boolean(model.present),
    verified: Boolean(model.verified),
    filename: typeof model.filename === "string" ? model.filename : "",
    source: typeof source === "string" && SOURCES.has(source) ? (source as ModelStatus["source"]) : undefined,
  };
}

export function normalizeKeys(raw: unknown): string[] {
  if (!Array.isArray(raw)) return [];
  return raw.filter((key): key is string => typeof key === "string" && key.trim().length > 0 && key !== "undefined");
}

export function cardHits(card: EntityCard): number {
  return (card.aliases ?? []).reduce((sum, alias) => {
    const hits = alias.hits;
    return sum + (typeof hits === "number" && Number.isFinite(hits) ? hits : 0);
  }, 0);
}

export function aliasSurfaces(card: EntityCard): string[] {
  return (card.aliases ?? []).filter((alias) => alias.kind !== "misrecognition").map((alias) => alias.surface);
}

export function misSurfaces(card: EntityCard): string[] {
  return (card.aliases ?? []).filter((alias) => alias.kind === "misrecognition").map((alias) => alias.surface);
}
