import { useEffect, useState } from "react";
import {
  api,
  inTauri,
  listenState,
  phaseLabel,
  type DictationDebug,
  type HistoryRecord,
  type MicInfo,
  type ModelSpec,
  type ModelStatus,
  type Phase,
  type Settings,
  sourceLabel,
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
  const [modelStatus, setModelStatus] = useState<ModelStatus | null>(null);
  const [polishModels, setPolishModels] = useState<string[]>([]);
  const [openDebug, setOpenDebug] = useState<string | null>(null);
  const [debug, setDebug] = useState<DictationDebug | null>(null);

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
    if (st.error) setMessage(st.error);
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

  async function fetchPolishModels() {
    if (!settings) return;
    setBusy(true);
    try {
      const ids = await api.listPolishModels(
        settings.polish_endpoint,
        settings.polish_timeout_secs,
      );
      setPolishModels(ids);
      setMessage(`已获取 ${ids.length} 个模型`);
      if (ids.length > 0 && !ids.includes(settings.polish_model)) {
        setSettings({ ...settings, polish_model: ids[0] });
      }
    } catch (e) {
      setMessage(String(e));
    } finally {
      setBusy(false);
    }
  }

  async function testPolish() {
    if (!settings) return;
    setBusy(true);
    try {
      const note = await api.testPolishConnection(
        settings.polish_endpoint,
        settings.polish_timeout_secs,
      );
      setMessage(note);
    } catch (e) {
      setMessage(String(e));
    } finally {
      setBusy(false);
    }
  }

  async function toggleDebug(id: string) {
    if (openDebug === id) {
      setOpenDebug(null);
      setDebug(null);
      return;
    }
    setBusy(true);
    try {
      const row = await api.dictationDebug(id);
      setOpenDebug(id);
      setDebug(row);
      if (!row) setMessage("这条历史没有调试记录");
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
          <p className="pill">M0 + M1</p>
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
          <h3>高级 / 实验</h3>
          <p className="hint">
            三项都可单独开关，并写入本机设置。全部关闭时，听写、粘贴和历史与现在一致。
          </p>
          <label className="check">
            <input
              type="checkbox"
              checked={settings.encrypt_local_data}
              onChange={(e) =>
                setSettings({ ...settings, encrypt_local_data: e.target.checked })
              }
            />
            加密本地数据
          </label>
          <p className="hint">
            用 SQLCipher 加密本机数据库。密钥随机生成，只放在系统钥匙串（macOS
            钥匙串、Linux 密钥环、Windows 凭据管理器），不会写入日志。开启时把现有明文库迁到加密文件并校验后再替换；关闭时解密回去。钥匙串不可用会提示错误，数据库保持明文。
          </p>
          <label className="check">
            <input
              type="checkbox"
              checked={settings.asr_confidence_weighting}
              onChange={(e) =>
                setSettings({
                  ...settings,
                  asr_confidence_weighting: e.target.checked,
                })
              }
            />
            按识别置信度加权纠错
          </label>
          <p className="hint">
            从 whisper 读取每个词的概率，映射到转写的字区间。打分加上
            w_a×(1−置信度)，低置信片段会略微放宽模糊匹配阈值。关闭时不改写文本。
          </p>
          <label>
            模糊匹配阈值（{settings.asr_fuzzy_threshold.toFixed(2)}）
            <input
              type="range"
              min={0.5}
              max={0.95}
              step={0.05}
              value={settings.asr_fuzzy_threshold}
              onChange={(e) =>
                setSettings({
                  ...settings,
                  asr_fuzzy_threshold: Number(e.target.value),
                })
              }
            />
          </label>
          <label>
            低置信上限（{settings.asr_low_conf_below.toFixed(2)}）
            <input
              type="range"
              min={0.2}
              max={0.9}
              step={0.05}
              value={settings.asr_low_conf_below}
              onChange={(e) =>
                setSettings({
                  ...settings,
                  asr_low_conf_below: Number(e.target.value),
                })
              }
            />
          </label>
          <label>
            低置信时阈值放宽量（{settings.asr_low_conf_fuzzy_delta.toFixed(2)}）
            <input
              type="range"
              min={0}
              max={0.3}
              step={0.05}
              value={settings.asr_low_conf_fuzzy_delta}
              onChange={(e) =>
                setSettings({
                  ...settings,
                  asr_low_conf_fuzzy_delta: Number(e.target.value),
                })
              }
            />
          </label>
          <label className="check">
            <input
              type="checkbox"
              checked={settings.polish_enabled}
              onChange={(e) =>
                setSettings({ ...settings, polish_enabled: e.target.checked })
              }
            />
            启用润色
          </label>
          <p className="hint">
            把转写发给本机 OpenAI 兼容接口（默认 Ollama）。超时或校验失败就用原文。默认关闭。
          </p>
          <label>
            接口地址
            <input
              type="text"
              value={settings.polish_endpoint}
              onChange={(e) =>
                setSettings({ ...settings, polish_endpoint: e.target.value })
              }
            />
          </label>
          <label>
            润色模型
            <input
              type="text"
              value={settings.polish_model}
              onChange={(e) =>
                setSettings({ ...settings, polish_model: e.target.value })
              }
            />
          </label>
          {polishModels.length > 0 && (
            <label>
              从接口选择
              <select
                value={settings.polish_model}
                onChange={(e) =>
                  setSettings({ ...settings, polish_model: e.target.value })
                }
              >
                {polishModels.map((id) => (
                  <option key={id} value={id}>
                    {id}
                  </option>
                ))}
              </select>
            </label>
          )}
          <div className="row">
            <button disabled={busy} onClick={() => void fetchPolishModels()}>
              获取模型
            </button>
            <button disabled={busy} onClick={() => void testPolish()}>
              测试连接
            </button>
          </div>
          <label>
            超时（{settings.polish_timeout_secs} 秒）
            <input
              type="range"
              min={1}
              max={10}
              step={1}
              value={settings.polish_timeout_secs}
              onChange={(e) =>
                setSettings({
                  ...settings,
                  polish_timeout_secs: Number(e.target.value),
                })
              }
            />
          </label>
          <label>
            温度（{settings.polish_temperature.toFixed(1)}）
            <input
              type="range"
              min={0}
              max={1}
              step={0.1}
              value={settings.polish_temperature}
              onChange={(e) =>
                setSettings({
                  ...settings,
                  polish_temperature: Number(e.target.value),
                })
              }
            />
          </label>
          <label>
            润色模式
            <select
              value={settings.polish_mode}
              onChange={(e) =>
                setSettings({
                  ...settings,
                  polish_mode:
                    e.target.value === "entity_spelling"
                      ? "entity_spelling"
                      : "light_polish",
                })
              }
            >
              <option value="light_polish">轻度润色</option>
              <option value="entity_spelling">只修正专名写法</option>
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
                <p>{h.refined_text || h.transcript || "（空）"}</p>
                <button disabled={busy} onClick={() => void toggleDebug(h.id)}>
                  {openDebug === h.id ? "收起调试" : "调试"}
                </button>
                {openDebug === h.id && debug && debug.history_id === h.id && (
                  <div className="debug">
                    <p className="meta">检索 / 润色调试</p>
                    <h4>原始转写</h4>
                    <pre>{debug.original_transcript || "（空）"}</pre>
                    <h4>改写计划</h4>
                    <pre>{JSON.stringify(debug.rewrite_plan, null, 2)}</pre>
                    <h4>发送的提示（注入的词条）</h4>
                    <pre>{debug.prompt_sent || "（未发送）"}</pre>
                    {(debug.cards_injected ?? []).length > 0 && (
                      <ul>
                        {debug.cards_injected.map((line) => (
                          <li key={line}>{line}</li>
                        ))}
                      </ul>
                    )}
                    <h4>模型输出</h4>
                    <pre>{debug.llm_output || "（无）"}</pre>
                    <h4>校验结果</h4>
                    <pre>{debug.validation}</pre>
                    <h4>耗时分解</h4>
                    <pre>
                      {`识别 ${debug.latency_ms?.asr ?? 0} ms\n检索 ${
                        debug.latency_ms?.retrieve ?? 0
                      } ms\n润色 ${debug.latency_ms?.polish ?? 0} ms\n校验 ${
                        debug.latency_ms?.validate ?? 0
                      } ms\n合计 ${debug.latency_ms?.total ?? 0} ms`}
                    </pre>
                  </div>
                )}
              </li>
            ))}
          </ul>
        )}
      </article>
    </main>
  );
}
