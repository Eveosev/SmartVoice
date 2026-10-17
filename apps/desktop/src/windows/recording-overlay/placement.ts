import {
  LogicalPosition,
  LogicalSize,
  Window,
  availableMonitors,
  currentMonitor,
  getCurrentWindow,
  primaryMonitor,
} from "@tauri-apps/api/window";
import {
  anchorFromOrigin,
  clampOrigin,
  defaultAnchor,
  monitorKey,
  windowOrigin,
  windowSize,
  type Anchor,
  type HudMode,
  type Rect,
} from "./geometry";

export function inDesktop(): boolean {
  return typeof window !== "undefined" && ("__TAURI_INTERNALS__" in window || "__TAURI__" in window);
}

type MonitorLike = NonNullable<Awaited<ReturnType<typeof currentMonitor>>>;

function logicalRect(
  position: { toLogical: (scale: number) => { x: number; y: number } },
  size: { toLogical: (scale: number) => { width: number; height: number } },
  scale: number,
): Rect {
  const origin = position.toLogical(scale);
  const logical = size.toLogical(scale);
  return { x: origin.x, y: origin.y, width: logical.width, height: logical.height };
}

async function monitorForHud(): Promise<MonitorLike | null> {
  const monitors = await availableMonitors().catch(() => []);
  try {
    const main = await Window.getByLabel("main");
    if (main && monitors.length) {
      const pos = await main.outerPosition();
      const size = await main.outerSize();
      const cx = pos.x + size.width / 2;
      const cy = pos.y + size.height / 2;
      const hit = monitors.find(
        (monitor) =>
          cx >= monitor.position.x &&
          cy >= monitor.position.y &&
          cx < monitor.position.x + monitor.size.width &&
          cy < monitor.position.y + monitor.size.height,
      );
      if (hit) return hit;
    }
  } catch {
    /* main window may not be on a display yet */
  }
  return (await currentMonitor()) ?? (await primaryMonitor()) ?? monitors[0] ?? null;
}

let placeGeneration = 0;
let placing = false;

export function isPlacing(): boolean {
  return placing;
}

async function prepare(win: ReturnType<typeof getCurrentWindow>) {
  await Promise.allSettled([
    win.setFocusable(false),
    win.setAlwaysOnTop(true),
    win.setSkipTaskbar(true),
    win.setShadow(false),
    win.setVisibleOnAllWorkspaces(true),
  ]);
}

export async function placeOverlay(options: {
  visible: boolean;
  mode: HudMode;
  anchor: Anchor | null;
  positions: Record<string, Anchor>;
}): Promise<{ key: string; anchor: Anchor } | null> {
  if (!inDesktop()) return null;
  const generation = ++placeGeneration;
  placing = true;
  try {
    const win = getCurrentWindow();
    await prepare(win);
    if (!options.visible) {
      await win.hide();
      return null;
    }
    const monitor = await monitorForHud();
    if (!monitor || generation !== placeGeneration) return null;
    const scale = monitor.scaleFactor || 1;
    const bounds = logicalRect(monitor.position, monitor.size, scale);
    const work = logicalRect(monitor.workArea.position, monitor.workArea.size, scale);
    const key = monitorKey(monitor);
    const anchor = options.anchor ?? options.positions[key] ?? defaultAnchor(work);
    const size = windowSize(options.mode);
    let from = size;
    try {
      const outer = await win.outerSize();
      const logical = outer.toLogical(scale);
      if (logical.width > 1 && logical.height > 1) from = { width: logical.width, height: logical.height };
    } catch {
      /* first show */
    }
    const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    const frames = reduce ? 1 : 8;
    for (let frame = 1; frame <= frames; frame += 1) {
      if (generation !== placeGeneration) return null;
      const t = 1 - (1 - frame / frames) ** 3;
      const next = {
        width: Math.max(1, Math.round(from.width + (size.width - from.width) * t)),
        height: Math.max(1, Math.round(from.height + (size.height - from.height) * t)),
      };
      const origin = clampOrigin(windowOrigin(anchor, next), next, bounds);
      await win.setSize(new LogicalSize(next.width, next.height));
      await win.setPosition(new LogicalPosition(origin.x, origin.y));
    }
    if (generation !== placeGeneration) return null;
    await win.show();
    const origin = clampOrigin(windowOrigin(anchor, size), size, bounds);
    return { key, anchor: anchorFromOrigin(origin, size) };
  } catch {
    return null;
  } finally {
    if (generation === placeGeneration) placing = false;
  }
}

export async function anchorAt(
  payload: { toLogical: (scale: number) => { x: number; y: number } },
): Promise<{ key: string; anchor: Anchor } | null> {
  if (!inDesktop()) return null;
  try {
    const win = getCurrentWindow();
    const monitor = (await currentMonitor()) ?? (await primaryMonitor());
    if (!monitor) return null;
    const scale = monitor.scaleFactor || 1;
    const origin = payload.toLogical(scale);
    const outer = (await win.outerSize()).toLogical(scale);
    return {
      key: monitorKey(monitor),
      anchor: anchorFromOrigin(origin, { width: outer.width, height: outer.height }),
    };
  } catch {
    return null;
  }
}

export async function dragOverlay(): Promise<void> {
  if (!inDesktop()) return;
  try {
    await getCurrentWindow().startDragging();
  } catch {
    /* browser preview */
  }
}
