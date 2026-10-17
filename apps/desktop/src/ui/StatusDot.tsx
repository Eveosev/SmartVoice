import type { Phase } from "../api";

export type DotTone = "ready" | "busy" | "danger" | "muted" | "info";

export function StatusDot({ tone, pulse = false }: { tone: DotTone; pulse?: boolean }) {
  return <span className={pulse ? `status-dot tone-${tone} is-pulse` : `status-dot tone-${tone}`} aria-hidden />;
}

export function phaseTone(phase: Phase | null | undefined): DotTone {
  switch (phase?.kind) {
    case "recording":
      return "danger";
    case "transcribing":
    case "downloading":
      return "busy";
    case "idle":
      return "ready";
    default:
      return "muted";
  }
}
