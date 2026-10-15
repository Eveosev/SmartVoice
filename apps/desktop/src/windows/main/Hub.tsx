import { useEffect, useState } from "react";
import {
  api,
  inTauri,
  listenState,
  phaseLabel,
  type HistoryRecord,
  type MicInfo,
  type ModelSpec,
  type ModelStatus,
  type Phase,
  type RetrievalLogEntry,
  type Settings,
  sourceLabel,
} from "../../api";
import { Dictionary } from "./Dictionary";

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
  const [modelStatus, setModelStatus] = useState<ModelStatus | null>(null);
  const [tab, setTab] = useState<"dictation" | "dictionary">("dictation");
  const [logs, setLogs] = useState<Record<string, RetrievalLogEntry[]>>({});
  const [drafts, setDrafts] = useState<Record<string, string>>({});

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
    const pairs = await Promise.all(
      h.slice(0, 20).map(async (item) => [item.id, await api.retrievalDebug(item.id)] as const),
    );
    setLogs(Object.fromEntries(pairs));
    setDrafts((prev) => {
      const next = { ...prev };
      for (const item of h) {
        if (next[item.id] === undefined) next[item.id] = item.refined_text;
      }
      return next;
    });
    setMics(mic);
    setModels(mods);
    setKeys(ks);
    setPhase(st.phase);
    setHotkeyOk(st.hotkey_ok);
    try {
      setModelStatus(await api.modelStatus());
    } catch {
      setModelStatus(null);
    }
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
      await refresh();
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
      setModelStatus(st);
      setMessage(
        st.verified
          ? `模型已就绪：${st.path}`
          : `已下载：${st.path}`,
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
          <p className="pill">M2 词典</p>
          <h1>SmartVoice</h1>
          <p className="muted">
            本地听写 · 无遥测 · 仅在首次下载模型时联网
          </p>
        </div>
        <div className="status">
          <span className={`dot ${phase.kind}`} />
          <strong>{phaseLabel(phase)}</strong>
          {modelStatus && (
            <span className="muted" title={modelStatus.path} style={{ fontSize: 12 }}>
              {modelStatus.present
                ? `${modelStatus.filename} · ${sourceLabel(modelStatus.source)}`
                : "模型未就绪"}
            </span>
          )}
        </div>
      </header>
      {modelStatus && (
        <p className="muted" style={{ wordBreak: "break-all", fontSize: 12, margin: "-8px 0 16px" }}>
          {modelStatus.present
            ? `模型路径：${modelStatus.path}（${sourceLabel(modelStatus.source)}）`
            : `模型将下载到：${modelStatus.path}`}
        </p>
      )}

      <div className="tabs">
        <button
          className={tab === "dictation" ? "active" : ""}
          onClick={() => setTab("dictation")}
        >
          听写
        </button>
        <button
          className={tab === "dictionary" ? "active" : ""}
          onClick={() => setTab("dictionary")}
        >
          词典
        </button>
      </div>

      {tab === "dictionary" ? (
        <Dictionary />
      ) : (
        <>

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
            识别语言
            <select
              value={settings.language ?? "zh"}
              onChange={(e) => setSettings({ ...settings, language: e.target.value })}
            >
              <option value="zh">中文</option>
              <option value="en">English</option>
              <option value="auto">自动检测</option>
            </select>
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
          <p className="muted" style={{ wordBreak: "break-all", fontSize: 12 }}>
            {modelStatus
              ? modelStatus.present
                ? `路径：${modelStatus.path}（${sourceLabel(modelStatus.source)}${
                    modelStatus.verified ? " · 已校验" : ""
                  }）`
                : `将下载到：${modelStatus.path}`
              : "模型路径待解析"}
          </p>
          <label>
            模型目录（可选）
            <input
              type="text"
              placeholder="留空则自动搜索平台缓存与 ~/.cache/smartvoice/models"
              value={settings.models_dir ?? ""}
              onChange={(e) =>
                setSettings({
                  ...settings,
                  models_dir: e.target.value.trim() ? e.target.value : null,
                })
              }
            />
          </label>
          <label className="check">
            <input
              type="checkbox"
              checked={settings.llm_enabled}
              onChange={(e) =>
                setSettings({ ...settings, llm_enabled: e.target.checked })
              }
            />
            启用本地润色（默认关闭，失败则粘贴已替换文本）
          </label>
          <label>
            润色接口（OpenAI 兼容 / Ollama）
            <input
              type="text"
              value={settings.llm_base_url}
              onChange={(e) => setSettings({ ...settings, llm_base_url: e.target.value })}
            />
          </label>
          <label>
            润色模型
            <input
              type="text"
              value={settings.llm_model}
              onChange={(e) => setSettings({ ...settings, llm_model: e.target.value })}
            />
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
            {history.map((h) => {
              const hits = (logs[h.id] ?? []).filter((row) => row.kept);
              return (
                <li key={h.id}>
                  <div className="meta">
                    <span>{new Date(h.created_at * 1000).toLocaleString()}</span>
                    <span>{h.duration_ms} ms</span>
                    <span>{h.model ?? ""}</span>
                  </div>
                  {h.transcript !== h.refined_text && (
                    <p className="muted">原文：{h.transcript}</p>
                  )}
                  <textarea
                    id={`hist-${h.id}`}
                    value={drafts[h.id] ?? h.refined_text}
                    onChange={(e) =>
                      setDrafts((prev) => ({ ...prev, [h.id]: e.target.value }))
                    }
                  />
                  {hits.length > 0 && (
                    <div className="hits">
                      {hits.map((row) => (
                        <span key={`${row.card_id}-${row.start}`} className={`hit ${row.tier}`}>
                          {row.surface} · {row.score.toFixed(2)} · {row.tier} · {row.action}
                          <button
                            disabled={busy}
                            onClick={() =>
                              void api.rejectRetrieval(h.id, row.card_id).then(() => refresh())
                            }
                          >
                            拒绝
                          </button>
                        </span>
                      ))}
                    </div>
                  )}
                  <div className="row">
                    <button
                      className="primary"
                      disabled={busy}
                      onClick={() =>
                        void api
                          .updateHistoryText(h.id, drafts[h.id] ?? h.refined_text)
                          .then((ev) => {
                            setMessage(ev ? `已学习 ${ev.wrong} → ${ev.right}（${ev.status}）` : "没有改动");
                            return refresh();
                          })
                          .catch((e) => setMessage(String(e)))
                      }
                    >
                      保存修改
                    </button>
                    <button
                      disabled={busy}
                      onClick={() => {
                        const el = document.getElementById(`hist-${h.id}`) as HTMLTextAreaElement | null;
                        const selected = el
                          ? el.value.slice(el.selectionStart, el.selectionEnd).trim()
                          : "";
                        const surface = selected || (drafts[h.id] ?? h.refined_text).trim();
                        void api
                          .addTerm(surface)
                          .then(() => {
                            setMessage(`已加入词典：${surface}`);
                            setTab("dictionary");
                          })
                          .catch((e) => setMessage(String(e)));
                      }}
                    >
                      加入词典
                    </button>
                    {h.transcript !== h.refined_text && (
                      <button
                        disabled={busy}
                        onClick={() =>
                          void api
                            .undoRewrite(h.id)
                            .then(() => refresh())
                            .catch((e) => setMessage(String(e)))
                        }
                      >
                        撤销替换
                      </button>
                    )}
                  </div>
                </li>
              );
            })}
          </ul>
        )}
      </article>
        </>
      )}
    </main>
  );
}
