import type { ReactNode } from "react";

type Tone = "neutral" | "accent" | "amber" | "danger";

export function Chip({ tone = "neutral", children }: { tone?: Tone; children: ReactNode }) {
  return <span className={tone === "neutral" ? "chip" : `chip ${tone}`}>{children}</span>;
}
