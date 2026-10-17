import { useState } from "react";
import type { FallbackDecisionName } from "../api";
import { Button } from "./Button";

export function FallbackCard({
  message,
  compact = false,
  showSettings = false,
  busy = false,
  onDecide,
}: {
  message: string;
  compact?: boolean;
  showSettings?: boolean;
  busy?: boolean;
  onDecide: (decision: FallbackDecisionName, remember: boolean) => void;
}) {
  const [remember, setRemember] = useState(false);
  const text = message.includes("录音已保存") ? message : `${message}。录音已保存，不会丢。`;
  return (
    <section className={compact ? "fallback-card is-compact" : "fallback-card"} data-fallback-card>
      <p>{text}</p>
      <label className="fallback-remember">
        <input
          type="checkbox"
          checked={remember}
          onChange={(event) => setRemember(event.target.checked)}
        />
        记住我的选择
      </label>
      <div className="fallback-actions">
        <Button variant="primary" disabled={busy} onClick={() => onDecide("local", remember)}>
          切到本地 whisper
        </Button>
        <Button disabled={busy} onClick={() => onDecide("retry_later", remember)}>
          稍后重试
        </Button>
        {showSettings ? (
          <Button disabled={busy} onClick={() => onDecide("open_settings", remember)}>
            检查设置
          </Button>
        ) : null}
      </div>
    </section>
  );
}
