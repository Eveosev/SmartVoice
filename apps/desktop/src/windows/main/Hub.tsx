import { useEffect, useState } from "react";
import {
  api,
  inTauri,
  listenState,
  phaseLabel,
  type HistoryRecord,
  type MicInfo,
  type ModelSpec,
  type Phase,
  type Settings,
} from "../../api";

export function Hub() {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [history, setHistory] = useState<HistoryRecord[]>([]);
  const [mics, setMics] = useState<MicInfo[]>([]);
  const [models, setModels] = useState<ModelSpec[]>([]);
  const [keys, setKeys] = useState<string[]>([]);
  const [phase, setPhase] = useState<Phase>({ kind: "idle" });
  const [hotkeyOk, setHotkeyOk] = useState(false);
  const [tauri, setTauri] = useState(false);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);

  async function refresh() {
    const [s, h, mic, mods, ks, st] = await Promise.all([
      api.settings(),
      api.history(),
      api.mics(),
      api.models(),
      api.hotkeys(),
      api.phase(),
    ]);
    setSettings(s);
    setHistory(h);
    setMics(mic);
    setModels(mods);
    setKeys(ks);
    setPhase(st.phase);
    setHotkeyOk(st.hotkey_ok);
  }

  useEffect(() => {
    void inTauri().then(setTauri);
    void refresh();
    let stop: () => void = () => {};
    void listenState((s) => {
      setPhase(s.phase);
      setHotkeyOk(s.hotkey_ok);
      if (s.last_text) {
        setMessage(s.last_text);
        void api.history().then(setHistory);
      }
      if (s.error) setMessage(s.error);
    }).then((u) => {
      stop = u;
    });
    return () => stop();
  }, []);

  async function persist() {
    if (!settings) return;
    setBusy(true);
    try {
      await api.saveSettings(settings);
      setMessage("设置已保存");
    } catch (e) {
      setMessage(String(e));
    } finally {
      setBusy(false);
    }
  }

  async function toggleRecord() {
    setBusy(true);
    try {
      if (phase.kind === "recording") {
        await api.finish();
      } else {
        await api.begin();
      }
      await refresh();
    } catch (e) {
      setMessage(String(e));
    } finally {
      setBusy(false);
    }
  }

  async function downloadModel() {
    setBusy(true);
    try {
      const st = await api.ensureModel();
      setMessage(
        st.verified
          ? `模型已就绪：${st.filename}`
          : `已下载：${st.filename}`,
      );
    } catch (e) {
      setMessage(String(e));
    } finally {
      setBusy(false);
    }
  }

  if (!settings) {
    return (
      <main style={{ padding: 28 }}>
        <p className="muted">加载中…</p>
      </main>
    );
  }

  return (
    <main className="hub">
      <header className="hub-head">
        <div>
          <p className="pill">M0 + M1</p>
          <h1>SmartVoice</h1>
          <p className="muted">
            本地听写 · 无遥测 · 仅在首次下载模型时联网
          </p>
        </div>
        <div className="status">
          <span className={`dot ${phase.kind}`} />
          <strong>{phaseLabel(phase)}</strong>
        </div>
      </header>

      {!tauri && (
        <p className="banner">当前是浏览器预览，热键 / 录音 / 转写需要 Tauri 外壳。</p>
      )}

      <section className="grid">
        <article className="card">
          <h2>听写</h2>
          <p className="muted">
            {hotkeyOk
              ? `按住 ${settings.hotkey} 说话，松开后转写并粘贴。`
              : "全局热键不可用（Linux 需 input 组）。请用下面的按钮。"}
          </p>
          <div className="row">
            <button
              className={phase.kind === "recording" ? "danger" : "primary"}
              disabled={busy || phase.kind === "transcribing"}
              onClick={() => void toggleRecord()}
            >
              {phase.kind === "recording" ? "停止并转写" : "按住式录音（点击切换）"}
            </button>
            <button disabled={busy} onClick={() => void downloadModel()}>
              下载 / 校验模型
            </button>
          </div>
          {message && <p className="result">{message}</p>}
        </article>

        <article className="card">
          <h2>设置</h2>
          <label>
            热键
            <select
              value={settings.hotkey}
              onChange={(e) => setSettings({ ...settings, hotkey: e.target.value })}
            >
              {keys.map((k) => (
                <option key={k} value={k}>
                  {k}
                </option>
              ))}
            </select>
          </label>
          <label className="check">
            <input
              type="checkbox"
              checked={settings.hold_to_talk}
              onChange={(e) =>
                setSettings({ ...settings, hold_to_talk: e.target.checked })
              }
            />
            按住说话（松开结束）
          </label>
          <label>
            模型
            <select
              value={settings.model_id}
              onChange={(e) => setSettings({ ...settings, model_id: e.target.value })}
            >
              {models.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.id}
                </option>
              ))}
            </select>
          </label>
          <label>
            麦克风
            <select
              value={settings.mic_device_id ?? ""}
              onChange={(e) =>
                setSettings({
                  ...settings,
                  mic_device_id: e.target.value || null,
                })
              }
            >
              <option value="">系统默认</option>
              {mics.map((m) => (
                <option key={m.name} value={m.name}>
                  {m.name}
                  {m.is_default ? "（默认）" : ""}
                </option>
              ))}
            </select>
          </label>
          <button className="primary" disabled={busy} onClick={() => void persist()}>
            保存设置
          </button>
        </article>
      </section>

      <article className="card">
        <h2>历史</h2>
        {history.length === 0 ? (
          <p className="muted">还没有听写记录。转写结果只存在本机 SQLite。</p>
        ) : (
          <ul className="history">
            {history.map((h) => (
              <li key={h.id}>
                <div className="meta">
                  <span>{new Date(h.created_at * 1000).toLocaleString()}</span>
                  <span>{h.duration_ms} ms</span>
                  <span>{h.model ?? ""}</span>
                </div>
                <p>{h.transcript || "（空）"}</p>
              </li>
            ))}
          </ul>
        )}
      </article>
    </main>
  );
}
