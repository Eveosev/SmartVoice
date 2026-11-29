import { backendKindLabel, phaseLabel, sourceLabel } from "../../api";
import { displayText } from "../../format";
import { FallbackCard } from "../../ui/FallbackCard";
import { IconBook, IconCpu, IconFlask, IconHistory, IconHome, IconKey, IconSliders } from "../../ui/icons";
import { backendDot, phaseTone, StatusDot, StatusMark } from "../../ui/StatusDot";
import { ToastProvider } from "../../ui/Toast";
import { Advanced } from "./pages/settings/Advanced";
import { General } from "./pages/settings/General";
import { Hotkey } from "./pages/settings/Hotkey";
import { ModelSelection } from "./pages/settings/ModelSelection";
import { ModelBackend } from "./pages/settings/ModelBackend";
import { Dictionary } from "./pages/Dictionary";
import { History } from "./pages/History";
import { Home } from "./pages/Home";
import { AppState, useApp, type PageId } from "./state";

const MAIN: { id: PageId; label: string; icon: typeof IconHome }[] = [
  { id: "home", label: "首页", icon: IconHome },
  { id: "history", label: "历史", icon: IconHistory },
  { id: "dict", label: "词典", icon: IconBook },
];

const SETTINGS: { id: PageId; label: string; icon: typeof IconHome }[] = [
  { id: "general", label: "通用", icon: IconSliders },
  { id: "model", label: "模型选择", icon: IconCpu },
  { id: "hotkey", label: "热键", icon: IconKey },
  { id: "adv", label: "高级 / 实验", icon: IconFlask },
];

function NavButton({
  id,
  label,
  icon: Icon,
  current,
  onSelect,
}: {
  id: PageId;
  label: string;
  icon: typeof IconHome;
  current: PageId;
  onSelect: (page: PageId) => void;
}) {
  const active = current === id;
  return (
    <button
      type="button"
      data-nav={id}
      className={active ? "nav-item is-active" : "nav-item"}
      aria-current={active ? "page" : undefined}
      onClick={() => onSelect(id)}
    >
      <Icon />
      {label}
    </button>
  );
}

function StatusFoot() {
  const app = useApp();
  const phase = app.phase;
  if (phase.kind === "recording" || phase.kind === "transcribing" || phase.kind === "downloading") {
    return (
      <div className="sidebar-foot">
        <StatusDot tone={phaseTone(phase)} pulse={phase.kind !== "recording"} />
        <span className="label">{phaseLabel(phase)}</span>
      </div>
    );
  }
  const asr = app.asrStatus;
  if (asr) {
    const spec = backendDot(asr.state);
    return (
      <div className="sidebar-foot" data-backend-state={asr.state}>
        <StatusMark state={asr.state} />
        <span className="label">
          {backendKindLabel(asr.kind)} · {spec.label}
        </span>
      </div>
    );
  }
  const status = app.modelStatus;
  if (!status || !status.present) {
    return (
      <div className="sidebar-foot">
        <StatusDot tone="muted" />
        <span className="label">{status ? "未配置模型" : "模型状态未知"}</span>
      </div>
    );
  }
  const name = displayText(status.filename || status.id, "模型");
  const where = sourceLabel(status.source) || "本机";
  return (
    <div className="sidebar-foot">
      <StatusDot tone={status.verified ? "ready" : "busy"} />
      <span className="label">
        {name} · {status.verified ? "就绪" : "未校验"}
      </span>
      <span className="side">{where}</span>
    </div>
  );
}

function Frame() {
  const app = useApp();
  if (!app.ready || !app.settings) {
    return (
      <main className="shell-main">
        <p className="muted">加载中…</p>
      </main>
    );
  }
  return (
    <div className="shell">
      <aside className="sidebar">
        <div className="brand">
          <svg className="logo" viewBox="0 0 72 72" aria-hidden>
            <use href="../../../logo.svg#mark" width="72" height="72" />
          </svg>
          SmartVoice
        </div>
        <nav aria-label="主导航">
          {MAIN.map((item) => (
            <NavButton key={item.id} {...item} current={app.page} onSelect={app.navigate} />
          ))}
          <div className="nav-section">设置</div>
          {SETTINGS.map((item) => (
            <NavButton key={item.id} {...item} current={app.page === "backend" ? "model" : app.page} onSelect={app.navigate} />
          ))}
        </nav>
        <StatusFoot />
      </aside>
      <main className={app.page === "backend" ? "shell-main is-flush" : "shell-main"} data-page={app.page}>
        {app.page !== "backend" && app.asrStatus?.state === "awaiting_fallback_confirm" ? (
          <FallbackCard
            showSettings
            busy={app.busy}
            message={app.asrStatus.error?.message_zh || "连接不上所选后端"}
            onDecide={(decision, remember) => void app.decideFallback(decision, remember)}
          />
        ) : null}
        {app.page === "home" ? <Home /> : null}
        {app.page === "history" ? <History /> : null}
        {app.page === "dict" ? <Dictionary /> : null}
        {app.page === "general" ? <General /> : null}
        {app.page === "model" ? <ModelSelection /> : null}
        {app.page === "backend" ? <ModelBackend /> : null}
        {app.page === "hotkey" ? <Hotkey /> : null}
        {app.page === "adv" ? <Advanced /> : null}
      </main>
    </div>
  );
}

export function Shell() {
  return (
    <ToastProvider>
      <AppState>
        <Frame />
      </AppState>
    </ToastProvider>
  );
}
