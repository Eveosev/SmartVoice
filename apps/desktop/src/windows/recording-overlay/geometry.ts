/** Logical pixels. `anchor` is the window's bottom-center. */

export const HUD_MARGIN = 80;

export type HudMode = "dot" | "capsule" | "error" | "card" | "draft" | "confirm";

export type Point = { x: number; y: number };
export type Size = { width: number; height: number };
export type Rect = Point & Size;
export type Anchor = Point;

export function windowSize(mode: HudMode, draftHeight = 100): Size {
  switch (mode) {
    case "dot":
      return { width: 48, height: 48 };
    case "error":
      return { width: 392, height: 80 };
    case "draft":
      return { width: 452, height: draftHeight };
    case "card":
      return { width: 452, height: 132 };
    case "confirm":
      return { width: 440, height: 196 };
    case "capsule":
      return { width: 332, height: 80 };
  }
}

export function windowOrigin(anchor: Anchor, size: Size): Point {
  return { x: anchor.x - size.width / 2, y: anchor.y - size.height };
}

export function anchorFromOrigin(origin: Point, size: Size): Anchor {
  return { x: origin.x + size.width / 2, y: origin.y + size.height };
}

export function clampOrigin(origin: Point, size: Size, bounds: Rect): Point {
  const maxX = bounds.x + bounds.width - size.width;
  const maxY = bounds.y + bounds.height - size.height;
  return {
    x: maxX < bounds.x ? bounds.x : Math.min(Math.max(origin.x, bounds.x), maxX),
    y: maxY < bounds.y ? bounds.y : Math.min(Math.max(origin.y, bounds.y), maxY),
  };
}

/** Bottom-center, `HUD_MARGIN` above the work-area bottom. */
export function defaultAnchor(work: Rect): Anchor {
  return { x: work.x + work.width / 2, y: work.y + work.height - HUD_MARGIN };
}

export function monitorKey(monitor: {
  name: string | null;
  position: { x: number; y: number };
  size: { width: number; height: number };
}): string {
  const name = monitor.name?.trim();
  if (name) return name;
  const { x, y } = monitor.position;
  const { width, height } = monitor.size;
  return `display:${x}:${y}:${width}x${height}`;
}
