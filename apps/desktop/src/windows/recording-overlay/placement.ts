import { invoke } from "@tauri-apps/api/core";
import {
  LogicalPosition,
  LogicalSize,
  availableMonitors,
  cursorPosition,
  monitorFromPoint,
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
  const pointer = await cursorPosition().catch(() => null);
  // Tao reports macOS cursor coordinates in primary-display pixels, while its
  // monitor lookup uses Core Graphics points. Other platforms use pixels.
  const primary = await primaryMonitor().catch(() => null);
  const point = pointer && navigator.platform.startsWith("Mac") ? pointer.toLogical(primary?.scaleFactor || 1) : pointer;
  const active = point && await monitorFromPoint(point.x, point.y).catch(() => null);
  return active || await currentMonitor().catch(() => null) || primary;
}

let placeGeneration = 0;
let placing = false;

export function isPlacing(): boolean {
  return placing;
}

export async function placeOverlay(options: {
  visible: boolean;
  mode: HudMode;
  previousDisplay: string | null;
  positions: Record<string, Anchor>;
}): Promise<{ key: string; anchor: Anchor } | null> {
  if (!inDesktop()) return null;
  const generation = ++placeGeneration;
  placing = true;
  try {
    const win = getCurrentWindow();
    if (!options.visible) {
      await win.hide();
      return null;
    }
    const previous = options.previousDisplay && (await availableMonitors().catch(() => []))
      .find((item) => monitorKey(item) === options.previousDisplay);
    const monitor = previous || await monitorForHud();
    if (!monitor || generation !== placeGeneration) return null;
    const scale = monitor.scaleFactor || 1;
    const bounds = logicalRect(monitor.position, monitor.size, scale);
    const work = logicalRect(monitor.workArea.position, monitor.workArea.size, scale);
    const key = monitorKey(monitor);
    const anchor = options.positions[key] ?? defaultAnchor(work);
    const size = windowSize(options.mode);
    const origin = clampOrigin(windowOrigin(anchor, size), size, bounds);
    await win.setSize(new LogicalSize(size.width, size.height));
    if (generation !== placeGeneration) return null;
    await win.setPosition(new LogicalPosition(origin.x, origin.y));
    if (generation !== placeGeneration) return null;
    await invoke("show_recording_overlay");
    return { key, anchor: anchorFromOrigin(origin, size) };
  } catch (err) {
    console.warn("SmartVoice overlay placement failed", err);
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
