import { api } from "../../../api";
import { displayText, formatClockSpan, formatCount, hotkeyLabel } from "../../../format";
import { summarizeToday, recentCorrections, weekChars } from "../../../stats";
import { Button } from "../../../ui/Button";
import { Card } from "../../../ui/Card";
import { Chip } from "../../../ui/Chip";
import { Kbd } from "../../../ui/Kbd";
import { StatCard } from "../../../ui/StatCard";
import { EmptyState } from "../../../ui/EmptyState";
import { HomeDictationModel } from "./settings/CurrentDictationModel";
import { useApp } from "../state";

export function Home() {
  const app = useApp();
  const settings = app.settings;
  const stats = summarizeToday(app.history, app.logs);
  const days = weekChars(app.history);
  const weekTotal = days.reduce((sum, day) => sum + day.chars, 0);
  const max = Math.max(1, ...days.map((day) => day.chars));
  const duration = formatClockSpan(stats.durationMs);
  const corrections = recentCorrections(app.history, app.logs, app.cards);
  const recording = app.phase.kind === "recording";
  const hotkey = hotkeyLabel(settings?.hotkey);

  return (
    <>
      <header className="page-head">
        <h1>说清楚，剩下的交给我</h1>
        <p className="sub">
          按住 <Kbd>{hotkey}</Kbd> 说话，松开后自动粘贴到光标处
        </p>
      </header>
      {!app.tauri ? <p className="banner">当前是浏览器预览，热键、录音和转写需要桌面外壳。</p> : null}
      {app.tauri && !app.hotkeyOk ? (
        <p className="banner">{navigator.platform.startsWith("Mac")
          ? "跨应用热键尚未就绪。打开「热键」查看监听状态和输入监控权限，或用下方按钮录音。"
          : "全局热键不可用（Linux 需 input 组）。请用下面的按钮。"}</p>
      ) : null}
      <div className="home-actions">
        <Button
          variant={recording ? "danger" : "primary"}
          disabled={app.busy || app.phase.kind === "transcribing"}
          onClick={() => void app.toggleRecord()}
        >
          {recording ? "停止并转写" : "开始录音"}
        </Button>
        <Button onClick={() => void api.openAskCard({ mode: "rewrite", capture: false })}>
          改写 / 翻译 / 问答卡片
        </Button>
        {app.lastText ? <span className="muted">{displayText(app.lastText, "")}</span> : null}
      </div>
      <HomeDictationModel />
      <div className="stat-grid">
        <StatCard label="今日听写" value={duration.value} unit={duration.unit} />
        <StatCard label="今日字数" value={formatCount(stats.chars)} unit="字" />
        <StatCard label="平均速度" value={stats.speed == null ? "—" : formatCount(stats.speed)} unit="字/分" />
        <StatCard label="词典命中" value={formatCount(stats.hits)} unit="次" />
      </div>
      <div className="home-split">
        <Card title="近 7 天字数" extra={<Chip>本周 {formatCount(weekTotal)}</Chip>}>
          <div className="chart" role="img" aria-label="近 7 天字数">
            {days.map((day) => (
              <div key={day.label} className="chart-col">
                <div className="chart-track">
                  <div
                    className={day.today ? "chart-bar today" : "chart-bar"}
                    style={{ height: `${Math.max(day.chars > 0 ? 8 : 4, Math.round((day.chars / max) * 100))}%` }}
                  />
                </div>
                <span>{day.label}</span>
              </div>
            ))}
          </div>
        </Card>
        <Card title="最近纠正">
          {corrections.length === 0 ? (
            <EmptyState title="还没有纠正。听写里的替换会出现在这里。" />
          ) : (
            corrections.map((item) => (
              <div key={item.id} className="correction-row">
                <del>{item.wrong}</del>
                <span aria-hidden>→</span>
                <b>{item.right}</b>
                <span style={{ marginLeft: "auto" }}>
                  <Chip tone="accent">{item.badge}</Chip>
                </span>
              </div>
            ))
          )}
        </Card>
      </div>
    </>
  );
}
