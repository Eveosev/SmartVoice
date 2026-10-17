import type { ReactNode } from "react";

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

export function HighlightedText({ text, marks }: { text: string; marks: string[] }) {
  const source = text.trim() ? text : "";
  if (!source) return <span className="muted">（空文本）</span>;
  const unique = [...new Set(marks.map((mark) => mark.trim()).filter((mark) => mark.length > 0))].sort(
    (a, b) => b.length - a.length,
  );
  if (!unique.length) return <>{source}</>;
  const pattern = new RegExp(unique.map(escapeRegExp).join("|"), "g");
  const nodes: ReactNode[] = [];
  let last = 0;
  let key = 0;
  for (const match of source.matchAll(pattern)) {
    const found = match[0];
    const index = match.index ?? 0;
    if (!found) continue;
    if (index > last) nodes.push(source.slice(last, index));
    nodes.push(<mark key={key}>{found}</mark>);
    key += 1;
    last = index + found.length;
  }
  if (last < source.length) nodes.push(source.slice(last));
  return <>{nodes}</>;
}
