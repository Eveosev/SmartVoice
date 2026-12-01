import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { api, listenBackendStatus, listenState, publishOverlayPrefs, type Phase, type Settings } from "../../api";
import { displayText } from "../../format";
import { FallbackCard } from "../../ui/FallbackCard";
import { HighlightedText } from "../../ui/Highlight";
import { StatusDot } from "../../ui/StatusDot";
import type { Anchor, HudMode } from "./geometry";
import { anchorAt, dragOverlay, inDesktop, isPlacing, placeOverlay } from "./placement";

type Visual =
  | { mode: "hidden" }
  | { mode: "dot" }
  | { mode: "capsule"; kind: "recording" | "transcribing" | "downloading"; elapsed: number | null }
  | { mode: "draft"; text: string; elapsed: number; finalizing: boolean }
  | { mode: "error"; message: string }
  | { mode: "card"; text: string; marks: string[] }
  | { mode: "confirm"; message: string };

type Preview = "idle" | "dot" | "recording" | "transcribing" | "downloading" | "done" | "error" | "confirm";

const CONFIRM_PREVIEW =
  "连接不上「局域网服务」（http://192.168.1.20:8000/v1）：connection refused";

const DEMO: Preview[] = ["recording", "transcribing", "downloading", "done", "error", "dot"];

function queryFlag(name: string): boolean {
  try {
    return new URLSearchParams(location.search).get(name) === "1";
  } catch {
    return false;
  }
}

function queryPreview(): Preview | null {
  try {
    const value = new URLSearchParams(location.search).get("state");
    if (
      value === "idle" ||
      value === "dot" ||
      value === "recording" ||
      value === "transcribing" ||
      value === "downloading" ||
      value === "done" ||
      value === "error" ||
      value === "confirm"
    ) {
      return value;
    }
  } catch {
    /* ignore */
  }
  return null;
}

function queryElapsed(): number | null {
  try {
    const raw = new URLSearchParams(location.search).get("elapsed");
    if (!raw) return null;
    const value = Number(raw);
    return Number.isFinite(value) ? value : null;
  } catch {
    return null;
  }
}

function clock(seconds: number): string {
  const whole = Math.max(0, Math.floor(seconds));
  return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, "0")}`;
}

function Waveform({ level }: { level: number | null }) {
  return (
    <span className="hud-wave" aria-hidden="true">
      {Array.from({ length: 16 }, (_, index) => {
        const shape = 0.35 + ((index * 7) % 10) / 10;
        const height = level == null ? undefined : 4 + Math.min(1, level * shape) * 18;
        return (
          <i
            key={index}
            style={
              height == null
                ? { animationDelay: `${(index % 8) * 70}ms` }
                : { height, animation: "none" }
            }
          />
        );
      })}
    </span>
  );
}

function LiveDraft({ visual, onHeight }: {
  visual: Extract<Visual, { mode: "draft" }>;
  onHeight?: (height: number) => void;
}) {
  const header = useRef<HTMLDivElement>(null);
  const box = useRef<HTMLDivElement>(null);
  const content = useRef<HTMLParagraphElement>(null);
  const following = useRef(true);
  const manualScroll = useRef(false);
  const tallest = useRef(0);
  const [expanded, setExpanded] = useState(false);
  const [paused, setPaused] = useState(false);
  const [canExpand, setCanExpand] = useState(false);

  useLayoutEffect(() => {
    const viewport = box.current;
    const body = content.current;
    const row = header.current;
    if (!viewport || !body || !row || !row.parentElement) return;
    const panel = row.parentElement;
    const layout = () => {
      const line = parseFloat(getComputedStyle(body).lineHeight);
      const natural = body.getBoundingClientRect().height;
      const cap = (expanded ? 10 : 4) * line;
      const height = Math.min(cap, Math.max(tallest.current, natural));
      tallest.current = height;
      viewport.style.height = `${height}px`;
      setCanExpand(natural > 4 * line + 0.5 || expanded);
      const style = getComputedStyle(panel);
      const chrome = row.offsetHeight + parseFloat(style.paddingTop) + parseFloat(style.paddingBottom) + parseFloat(style.rowGap);
      onHeight?.(Math.ceil(chrome + height + 32));
      if (following.current) viewport.scrollTop = viewport.scrollHeight;
    };
    layout();
    const observer = new ResizeObserver(layout);
    observer.observe(body);
    observer.observe(row);
    observer.observe(viewport);
    return () => observer.disconnect();
  }, [expanded, visual.text, onHeight]);

  function followLatest() {
    following.current = true;
    manualScroll.current = false;
    setPaused(false);
    if (box.current) box.current.scrollTop = box.current.scrollHeight;
  }

  return <>
    <div className="hud-row" ref={header}>
      <StatusDot tone={visual.finalizing ? "busy" : "danger"} />
      <span>{visual.finalizing ? "正在定稿…" : "实时草稿"}</span>
      <span className="hud-hint">{visual.finalizing ? "" : clock(visual.elapsed)}</span>
      {paused && <button type="button" className="hud-action" onMouseDown={e => e.preventDefault()} onClick={followLatest}>回到最新</button>}
      {canExpand && <button type="button" className="hud-action" aria-expanded={expanded} onMouseDown={e => e.preventDefault()}
        onClick={() => setExpanded(value => !value)}>{expanded ? "收起" : "展开"}</button>}
    </div>
    <div className="hud-draft-viewport" ref={box}
      onWheel={e => {
        manualScroll.current = true;
        if (e.deltaY < 0 && (box.current?.scrollTop ?? 0) > 0) {
          following.current = false;
          setPaused(true);
        }
      }}
      onPointerDown={() => { manualScroll.current = true; }}
      onKeyDown={() => { manualScroll.current = true; }}
      onScroll={() => {
      const el = box.current;
      if (!el || !manualScroll.current) return;
      following.current = el.scrollHeight - el.clientHeight - el.scrollTop <= 2;
      if (following.current) manualScroll.current = false;
      setPaused(!following.current);
    }}>
      <p className="hud-draft-text" ref={content}>{visual.text}</p>
    </div>
  </>;
}

function HudFace({
  visual,
  level,
  locked,
  onDrag,
  onDraftHeight,
}: {
  visual: Exclude<Visual, { mode: "hidden" }>;
  level: number | null;
  locked: boolean;
  onDrag: () => void;
  onDraftHeight?: (height: number) => void;
}) {
  const mode: HudMode = visual.mode === "capsule" ? "capsule" : visual.mode;
  const fleeting = visual.mode === "error" && visual.message === "没听到说话";
  return (
    <div
      className={locked ? "hud is-locked" : "hud"}
      data-mode={mode}
      data-fleeting={fleeting ? "true" : "false"}
      role="status"
      aria-live="polite"
      aria-label={visual.mode === "dot" ? "SmartVoice 空闲" : undefined}
      onMouseDown={(event) => {
        if (locked || event.button !== 0 || (event.target as Element).closest("button, .hud-draft-viewport")) return;
        onDrag();
      }}
    >
      {visual.mode === "dot" ? null : visual.mode === "capsule" && visual.kind === "recording" ? (
        <>
          <StatusDot tone="danger" />
          <Waveform level={level} />
          <span className="hud-time">{clock(visual.elapsed ?? 0)}</span>
          <span className="hud-hint">松开结束</span>
        </>
      ) : visual.mode === "capsule" && visual.kind === "transcribing" ? (
        <>
          <StatusDot tone="busy" pulse />
          <span>正在识别…</span>
          <span className="hud-hint">{(visual.elapsed ?? 0).toFixed(1)}s</span>
        </>
      ) : visual.mode === "capsule" ? (
        <>
          <StatusDot tone="busy" pulse />
          <span className="hud-ellipsis">模型加载中，说完会自动识别</span>
        </>
      ) : visual.mode === "draft" ? (
        <LiveDraft visual={visual} onHeight={onDraftHeight} />
      ) : visual.mode === "confirm" ? (
        <FallbackCard
          compact
          message={visual.message}
          onDecide={(decision, remember) => {
            void api.fallbackDecide(decision, remember);
          }}
        />
      ) : visual.mode === "error" ? (
        <>
          <StatusDot tone="danger" />
          <span className="hud-ellipsis" title={visual.message}>
            {visual.message}
          </span>
        </>
      ) : (
        <>
          <div className="hud-row">
            <StatusDot tone="ready" />
            <span>已粘贴</span>
            <span className="hud-hint">撤销替换 ⌘Z</span>
          </div>
          <p className="hud-text">
            <HighlightedText text={visual.text} marks={visual.marks} />
          </p>
        </>
      )}
    </div>
  );
}

function previewVisual(preview: Preview, elapsed: number | null): Visual {
  switch (preview) {
    case "idle":
      return { mode: "hidden" };
    case "dot":
      return { mode: "dot" };
    case "recording":
      return { mode: "capsule", kind: "recording", elapsed: elapsed ?? 4 };
    case "transcribing":
      return { mode: "capsule", kind: "transcribing", elapsed: elapsed ?? 1.1 };
    case "downloading":
      return { mode: "capsule", kind: "downloading", elapsed: null };
    case "error":
      return { mode: "error", message: "识别失败，录音已保存" };
    case "confirm":
      return { mode: "confirm", message: CONFIRM_PREVIEW };
    case "done":
      return { mode: "card", text: "通富微电今天发布了三季度财报", marks: ["通富微电"] };
  }
}

const SHEET: { label: string; preview: Preview }[] = [
  { label: "空闲（默认隐藏）", preview: "idle" },
  { label: "空闲时显示", preview: "dot" },
  { label: "录音中", preview: "recording" },
  { label: "识别中", preview: "transcribing" },
  { label: "模型加载中", preview: "downloading" },
  { label: "识别失败", preview: "error" },
  { label: "完成", preview: "done" },
];

function overlaySlice(settings: Settings) {
  return {
    overlay_enabled: settings.overlay_enabled,
    show_partial_in_overlay: settings.show_partial_in_overlay,
    overlay_show_idle: settings.overlay_show_idle,
    overlay_locked: settings.overlay_locked,
    overlay_positions: settings.overlay_positions,
  };
}

export function Overlay() {
  const sheet = queryFlag("sheet");
  const demo = queryFlag("demo");
  const forced = queryPreview();
  const [demoPreview, setDemoPreview] = useState<Preview>("recording");
  const [phase, setPhase] = useState<Phase>({ kind: "idle" });
  const [enabled, setEnabled] = useState(true);
  const [showIdle, setShowIdle] = useState(false);
  const [locked, setLocked] = useState(false);
  const [positions, setPositions] = useState<Record<string, Anchor>>({});
  const display = useRef<string | null>(null);
  const activeRecording = useRef(false);
  const [showPartial, setShowPartial] = useState(false);
  const [draft, setDraft] = useState("");
  const [draftHeight, setDraftHeight] = useState(100);
  const [prefsReady, setPrefsReady] = useState(sheet || demo || Boolean(forced));
  const [level, setLevel] = useState<number | null>(null);
  const [elapsed, setElapsed] = useState(0);
  const [done, setDone] = useState<{ text: string; marks: string[] } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [confirm, setConfirm] = useState<string | null>(forced === "confirm" ? CONFIRM_PREVIEW : null);
  const started = useRef(Date.now());
  const positionsRef = useRef(positions);
  positionsRef.current = positions;

  useEffect(() => {
    if (!demo) return;
    const id = window.setInterval(() => {
      setDemoPreview((current) => DEMO[(DEMO.indexOf(current) + 1) % DEMO.length] ?? "recording");
    }, 1600);
    return () => window.clearInterval(id);
  }, [demo]);

  useEffect(() => {
    if (sheet || forced || demo) return;
    let stopped = false;
    let stop = () => {};
    void api.settings().then((settings) => {
      const slice = overlaySlice(settings);
      if (stopped) return;
      setEnabled(slice.overlay_enabled);
      setShowPartial(slice.show_partial_in_overlay);
      setShowIdle(slice.overlay_show_idle);
      setLocked(slice.overlay_locked);
      setPositions(slice.overlay_positions);
      setPrefsReady(true);
    });
    let receivedState = false;
    void api.phase().then((state) => {
      if (stopped || receivedState) return;
      activeRecording.current = state.phase.kind === "recording";
      setPhase(state.phase);
    });
    void listenState((state) => {
      if (stopped) return;
      receivedState = true;
      const wasRecording = activeRecording.current;
      activeRecording.current = state.phase.kind === "recording";
      if ((!wasRecording && activeRecording.current) || state.phase.kind === "idle") setDraft("");
      setPhase(state.phase);
      if (state.phase.kind === "recording" || state.phase.kind === "transcribing" || state.phase.kind === "downloading") {
        setDone(null);
        setError(null);
        if (state.phase.kind === "recording" && !wasRecording) {
          started.current = Date.now();
          setElapsed(0);
        }
      }
      if (state.error) {
        setDone(null);
        setError(displayText(state.error, "识别失败，录音已保存"));
      } else if (state.phase.kind === "idle" && state.last_text) {
        setError(null);
        setDone({ text: state.last_text, marks: state.applied_cards ?? [] });
      }
    }).then((unlisten) => {
      if (stopped) unlisten();
      else stop = unlisten;
    });
    return () => {
      stopped = true;
      stop();
    };
  }, [demo, forced, sheet]);

  useEffect(() => {
    if (sheet || forced || demo) return;
    let stopped = false;
    let stop = () => {};
    void listenBackendStatus((status) => {
      if (stopped || status.role !== "asr") return;
      if (status.state === "awaiting_fallback_confirm") {
        setConfirm(status.error?.message_zh || "连接不上所选后端");
      } else {
        setConfirm(null);
      }
    }).then((unlisten) => {
      if (stopped) unlisten();
      else stop = unlisten;
    });
    return () => {
      stopped = true;
      stop();
    };
  }, [demo, forced, sheet]);

  useEffect(() => {
    if (sheet || forced || demo || !inDesktop()) return;
    let stop = () => {};
    let stopped = false;
    void import("@tauri-apps/api/event").then(async ({ listen }) => {
      const un = await listen<{
        overlay_enabled?: boolean;
        overlay_show_idle?: boolean;
        overlay_locked?: boolean;
        show_partial_in_overlay?: boolean;
        overlay_positions?: Record<string, Anchor>;
        reset?: boolean;
      }>("overlay-prefs", (event) => {
        const payload = event.payload;
        if (typeof payload.overlay_enabled === "boolean") setEnabled(payload.overlay_enabled);
        if (typeof payload.overlay_show_idle === "boolean") setShowIdle(payload.overlay_show_idle);
        if (typeof payload.show_partial_in_overlay === "boolean") setShowPartial(payload.show_partial_in_overlay);
        if (typeof payload.overlay_locked === "boolean") setLocked(payload.overlay_locked);
        if (payload.overlay_positions && typeof payload.overlay_positions === "object") {
          setPositions(payload.overlay_positions);
        }
        if (payload.reset) display.current = null;
      });
      if (stopped) un();
      else stop = un;
    });
    return () => {
      stopped = true;
      stop();
    };
  }, [demo, forced, sheet]);

  useEffect(() => {
    if (sheet || forced || demo || !inDesktop()) return;
    let stop = () => {};
    let stopped = false;
    void import("@tauri-apps/api/event").then(async ({ listen }) => {
      const [unLevel, unDraft] = await Promise.all([
        listen<number>("audio://level", ({ payload }) => {
          if (!stopped && Number.isFinite(payload)) setLevel(Math.min(1, Math.max(0, payload)));
        }),
        listen<{ locked: string; tentative: string; partial: string }>("dictation-partial", ({ payload }) => {
          if (!stopped && activeRecording.current) setDraft(payload.locked + payload.tentative + payload.partial);
        }),
      ]);
      stop = () => { unLevel(); unDraft(); };
      if (stopped) stop();
    });
    return () => {
      stopped = true;
      stop();
    };
  }, [demo, forced, sheet]);

  useEffect(() => {
    if (!done) return;
    const id = window.setTimeout(() => setDone(null), 1500);
    return () => window.clearTimeout(id);
  }, [done]);

  useEffect(() => {
    if (!error) return;
    const dwell = error === "没听到说话" ? 240 : 3500;
    const id = window.setTimeout(() => setError(null), dwell);
    return () => window.clearTimeout(id);
  }, [error]);

  useEffect(() => {
    if (phase.kind !== "recording" && phase.kind !== "transcribing") return;
    const id = window.setInterval(() => setElapsed((Date.now() - started.current) / 1000), 200);
    return () => window.clearInterval(id);
  }, [phase.kind]);

  const liveVisual = useMemo<Visual>(() => {
    if (!enabled) return { mode: "hidden" };
    if (showPartial && draft && (phase.kind === "recording" || phase.kind === "transcribing")) {
      return { mode: "draft", text: draft, elapsed, finalizing: phase.kind === "transcribing" };
    }
    if (phase.kind === "recording") return { mode: "capsule", kind: "recording", elapsed };
    if (phase.kind === "transcribing") return { mode: "capsule", kind: "transcribing", elapsed };
    if (phase.kind === "downloading") return { mode: "capsule", kind: "downloading", elapsed: null };
    if (confirm) return { mode: "confirm", message: confirm };
    if (error) return { mode: "error", message: error };
    if (done) return { mode: "card", text: done.text, marks: done.marks };
    if (showIdle) return { mode: "dot" };
    return { mode: "hidden" };
  }, [confirm, done, draft, elapsed, enabled, error, phase.kind, showIdle, showPartial]);

  const shown: Visual = forced ? previewVisual(forced, queryElapsed()) : demo ? previewVisual(demoPreview, null) : liveVisual;
  const placeMode: HudMode = shown.mode === "hidden" ? "capsule" : shown.mode === "capsule" ? "capsule" : shown.mode;


  useEffect(() => {
    if (sheet || !prefsReady || !inDesktop()) return;
    let cancelled = false;
    if (shown.mode === "hidden" || shown.mode === "dot") display.current = null;
    void placeOverlay({
      visible: shown.mode !== "hidden",
      mode: placeMode,
      draftHeight,
      previousDisplay: shown.mode === "dot" ? null : display.current,
      positions,
    }).then((placed) => {
      if (cancelled || !placed) return;
      if (shown.mode !== "dot") display.current = placed.key;
    });
    return () => {
      cancelled = true;
    };
  }, [draftHeight, placeMode, positions, prefsReady, sheet, shown.mode]);

  useEffect(() => {
    if (sheet || demo || forced || !inDesktop()) return;
    let unlisten = () => {};
    let timer = 0;
    let stopped = false;
    void (async () => {
      const { getCurrentWindow } = await import("@tauri-apps/api/window");
      const un = await getCurrentWindow().onMoved(({ payload }) => {
        if (isPlacing()) return;
        window.clearTimeout(timer);
        timer = window.setTimeout(() => {
          void (async () => {
            const next = await anchorAt(payload);
            if (!next || stopped) return;
            display.current = next.key;
            const settings = await api.settings();
            const merged = {
              ...settings,
              overlay_positions: { ...settings.overlay_positions, ...positionsRef.current, [next.key]: next.anchor },
            };
            await api.saveSettings(merged);
            await publishOverlayPrefs(merged);
          })();
        }, 400);
      });
      if (stopped) un();
      else unlisten = un;
    })();
    return () => {
      stopped = true;
      window.clearTimeout(timer);
      unlisten();
    };
  }, [demo, forced, sheet]);

  if (sheet) {
    return (
      <div className="hud-sheet">
        {SHEET.map((item) => {
          const visual = previewVisual(item.preview, null);
          return (
            <div className="hud-shot" key={item.preview}>
              <div className="hudlbl">{item.label}</div>
              {visual.mode === "hidden" ? (
                <p className="hud-hidden-note">空闲时不占屏幕</p>
              ) : (
                <HudFace visual={visual} level={null} locked={false} onDrag={() => {}} />
              )}
            </div>
          );
        })}
      </div>
    );
  }

  if (shown.mode === "hidden") return <div className="hud-stage" />;

  return (
    <div className="hud-stage">
      <HudFace
        visual={shown}
        onDraftHeight={setDraftHeight}
        level={level}
        locked={locked}
        onDrag={() => {
          void dragOverlay();
        }}
      />
    </div>
  );
}
