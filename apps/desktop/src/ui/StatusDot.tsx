import type { BackendStateName, Phase } from "../api";

export type DotTone = "ready" | "busy" | "danger" | "muted" | "info" | "warn";

export function StatusDot({
  tone,
  pulse = false,
  hollow = false,
}: {
  tone: DotTone;
  pulse?: boolean;
  hollow?: boolean;
}) {
  const names = ["status-dot", `tone-${tone}`, pulse ? "is-pulse" : "", hollow ? "is-hollow" : ""]
    .filter(Boolean)
    .join(" ");
  return <span className={names} aria-hidden />;
}

export function backendDot(state: BackendStateName | undefined): {
  tone: DotTone;
  pulse: boolean;
  hollow: boolean;
  badge: string;
  label: string;
} {
  switch (state) {
    case "ready":
      return { tone: "ready", pulse: false, hollow: false, badge: "", label: "就绪" };
    case "loading":
      return { tone: "busy", pulse: true, hollow: false, badge: "", label: "加载中" };
    case "downloading":
      return { tone: "busy", pulse: true, hollow: false, badge: "", label: "下载中" };
    case "unavailable":
      return { tone: "danger", pulse: false, hollow: false, badge: "", label: "连接失败" };
    case "awaiting_fallback_confirm":
      return { tone: "danger", pulse: false, hollow: false, badge: "?", label: "等待确认" };
    case "degraded_local":
      return { tone: "warn", pulse: false, hollow: false, badge: "", label: "已用本地" };
    case "idle_unloaded":
      return { tone: "ready", pulse: false, hollow: true, badge: "", label: "空闲已卸载" };
    default:
      return { tone: "muted", pulse: false, hollow: false, badge: "", label: "未配置" };
  }
}

export function StatusMark({ state }: { state: BackendStateName | undefined }) {
  const spec = backendDot(state);
  return (
    <span className={spec.badge ? "status-mark has-badge" : "status-mark"}>
      <StatusDot tone={spec.tone} pulse={spec.pulse} hollow={spec.hollow} />
      {spec.badge ? <span className="status-badge">{spec.badge}</span> : null}
    </span>
  );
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
