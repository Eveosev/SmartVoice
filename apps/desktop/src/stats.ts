import type { EntityCard, HistoryRecord, RetrievalLogEntry } from "./api";
import { displayText } from "./format";

const WEEKDAYS = ["日", "一", "二", "三", "四", "五", "六"];

export type DayCount = { label: string; chars: number; today: boolean };

export type HomeStats = {
  durationMs: number;
  chars: number;
  speed: number | null;
  hits: number;
};

export type CorrectionView = {
  id: string;
  wrong: string;
  right: string;
  badge: string;
};

function dayStart(date: Date): Date {
  const next = new Date(date);
  next.setHours(0, 0, 0, 0);
  return next;
}

function charsOf(text: string): number {
  return Array.from(text).length;
}

export function weekChars(history: HistoryRecord[], now = new Date()): DayCount[] {
  const startToday = dayStart(now);
  return Array.from({ length: 7 }, (_, index) => {
    const start = new Date(startToday);
    start.setDate(start.getDate() - (6 - index));
    const end = new Date(start);
    end.setDate(end.getDate() + 1);
    const from = start.getTime() / 1000;
    const to = end.getTime() / 1000;
    const chars = history.reduce((sum, item) => {
      if (item.created_at < from || item.created_at >= to) return sum;
      return sum + charsOf(item.refined_text || item.transcript || "");
    }, 0);
    return { label: WEEKDAYS[start.getDay()] ?? "", chars, today: index === 6 };
  });
}

function keptRewrites(logs: RetrievalLogEntry[]): RetrievalLogEntry[] {
  return logs.filter((row) => row.kept && (row.action === "rewrite" || row.action === "inject"));
}

export function summarizeToday(
  history: HistoryRecord[],
  logs: Record<string, RetrievalLogEntry[]>,
  now = new Date(),
): HomeStats {
  const start = dayStart(now).getTime() / 1000;
  const end = start + 86400;
  const today = history.filter((item) => item.created_at >= start && item.created_at < end);
  const durationMs = today.reduce(
    (sum, item) => sum + (item.duration_ms > 0 ? item.duration_ms : 0),
    0,
  );
  const chars = today.reduce((sum, item) => sum + charsOf(item.refined_text || item.transcript || ""), 0);
  const hits = today.reduce((sum, item) => sum + keptRewrites(logs[item.id] ?? []).length, 0);
  const speed = durationMs > 0 ? Math.round(chars / (durationMs / 60000)) : null;
  return { durationMs, chars, speed, hits };
}

// A punctuation-only insertion changes the displayed text without correcting a word.
function sameWords(before: string, after: string): boolean {
  let offset = 0;
  for (const char of after) {
    if (before.startsWith(char, offset)) offset += char.length;
    else if (!"，。？、,.?".includes(char)) return false;
  }
  return offset === before.length;
}

export function spanDiff(before: string, after: string): { wrong: string; right: string } | null {
  if (!before || !after || sameWords(before, after)) return null;
  let start = 0;
  const limit = Math.min(before.length, after.length);
  while (start < limit && before[start] === after[start]) start += 1;
  let endBefore = before.length;
  let endAfter = after.length;
  while (endBefore > start && endAfter > start && before[endBefore - 1] === after[endAfter - 1]) {
    endBefore -= 1;
    endAfter -= 1;
  }
  const wrong = before.slice(start, endBefore).trim();
  const right = after.slice(start, endAfter).trim();
  if (!wrong || !right || wrong === right) return null;
  if (wrong.length > 32 || right.length > 32) return null;
  return { wrong: displayText(wrong, ""), right: displayText(right, "") };
}

export function replacementMarks(
  item: HistoryRecord,
  logs: RetrievalLogEntry[],
  cards: Map<string, EntityCard>,
): string[] {
  const marks = new Set<string>();
  for (const row of keptRewrites(logs)) {
    const name = cards.get(row.card_id)?.name;
    const right = displayText(name, "");
    if (right && item.refined_text.includes(right)) marks.add(right);
  }
  const diff = spanDiff(item.transcript, item.refined_text);
  if (diff?.right && item.refined_text.includes(diff.right)) marks.add(diff.right);
  return [...marks];
}

export function hasReplacement(item: HistoryRecord, logs: RetrievalLogEntry[]): boolean {
  return keptRewrites(logs).length > 0 || !sameWords(item.transcript, item.refined_text);
}

export function recentCorrections(
  history: HistoryRecord[],
  logs: Record<string, RetrievalLogEntry[]>,
  cards: EntityCard[],
): CorrectionView[] {
  const byId = new Map(cards.map((card) => [card.id, card]));
  const out: CorrectionView[] = [];
  for (const item of history) {
    const rows = keptRewrites(logs[item.id] ?? []);
    if (rows.length) {
      for (const row of rows) {
        const wrong = displayText(row.surface, "");
        const right = displayText(byId.get(row.card_id)?.name, "") || spanDiff(item.transcript, item.refined_text)?.right || "";
        if (!wrong || !right || wrong === right) continue;
        out.push({ id: `${item.id}:${row.card_id}:${row.start}`, wrong, right, badge: "本地替换" });
      }
      continue;
    }
    const diff = spanDiff(item.transcript, item.refined_text);
    if (diff?.wrong && diff.right) {
      out.push({ id: item.id, wrong: diff.wrong, right: diff.right, badge: "本地替换" });
    }
  }
  return out.slice(0, 6);
}
