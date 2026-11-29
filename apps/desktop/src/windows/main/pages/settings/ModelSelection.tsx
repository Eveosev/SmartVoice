import { Fragment, useRef, useState } from "react";
import { api, type CatalogModel } from "../../../../api";
import { formatError } from "../../../../format";
import { Button } from "../../../../ui/Button";
import { useToast } from "../../../../ui/Toast";
import { useApp } from "../../state";
import { CurrentDictationModel, selectedLocalModel } from "./CurrentDictationModel";
import { useSpeechCatalog } from "./useSpeechCatalog";

function sizeLabel(mb?: number) {
  if (!mb) return "—";
  return mb >= 1000 ? `${Number((mb / 1000).toFixed(2))} GB` : `${Number(mb.toFixed(1))} MB`;
}

function recognitionMode(model: CatalogModel) {
  if (model.family === "nemotron") return "原生流式";
  if (model.family === "sensevoice") return "离线识别";
  if (model.engine === "sglang-omni") return "本机 MLX";
  return model.family === "whisper.cpp" ? "离线识别" : model.engine;
}

export function ModelSelection() {
  const app = useApp();
  const toast = useToast();
  const { models, refresh } = useSpeechCatalog();
  const [detail, setDetail] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const lock = useRef(false);
  const settings = app.settings;
  if (!settings) return null;
  const active = selectedLocalModel(settings);
  const dictating = app.phase.kind === "recording" || app.phase.kind === "transcribing";
  async function action(model: CatalogModel, kind: "use" | "get" | "pause") {
    if (lock.current) return;
    lock.current = true;
    setBusy(model.id);
    try {
      if (kind === "use") await api.startModel(model.id);
      else if (kind === "pause") await api.pauseDownload(model.id);
      else await api.downloadModel(model.id);
    } catch (err) {
      toast(formatError(err));
    } finally {
      try {
        if (kind === "use") app.patchSettings(await api.settings());
      } catch (err) {
        toast(formatError(err));
      } finally {
        refresh();
        lock.current = false;
        setBusy(null);
      }
    }
  }
  async function openReference(id: string, quality: boolean) {
    try { await api.openModelReference(id, quality); }
    catch (err) { toast(formatError(err)); }
  }
  const first = ["sensevoice-small", "nemotron-3.5-asr-streaming-0.6b", "whisper-base", "whisper-large-v3-turbo"];
  const rank = (model: CatalogModel) => {
    const position = first.indexOf(model.id);
    return position < 0 ? first.length : position;
  };
  const ordered = models?.slice().sort((a, b) => rank(a) - rank(b));
  return (
    <div className="dictation-picker" data-models-ready={models === null ? "0" : "1"}>
      <header className="page-head picker-head">
        <div><h1>模型选择</h1><p className="sub">选择本机听写使用的语音模型。</p></div>
        <div className="picker-links">
          <Button onClick={() => app.navigate("backend")}>端点与服务</Button>
          <Button onClick={() => app.navigate("hotkey")}>热键设置</Button>
        </div>
      </header>
      <CurrentDictationModel models={models} />
      <h2>本机模型</h2>
      <div className="picker-table-scroll">
        <table className="picker-table" aria-label="本机听写模型">
          <thead><tr><th>模型</th><th>识别方式</th><th>模型大小</th><th>操作</th></tr></thead>
          <tbody>
            {!ordered?.length && <tr><td colSpan={4}>
              {models === null ? "正在读取模型…" : "未读取到本机模型目录。"}
              {models !== null && <Button onClick={refresh}>重新读取</Button>}
            </td></tr>}
            {ordered?.map((model) => {
              const info = model.info;
              const name = info?.display_name || model.display_name;
              const selected = model.id === active && model.present;
              const running = model.download_state === "running";
              const paused = model.download_state === "paused";
              const failed = model.download_state === "error";
              const pct = model.download_total ? Math.min(100, Math.round(model.download_bytes * 100 / model.download_total)) : null;
              const expanded = detail === model.id;
              const unavailable = model.acquisition === "unavailable" || model.planned;
              const label = unavailable ? "仅登记" : running ? "暂停" : model.present ? "使用" :
                paused || failed ? "重新下载" : model.acquisition === "publisher" ? "获取模型" : "下载";
              return (
                <Fragment key={model.id}>
                  <tr data-model-id={model.id}>
                    <td>
                      <button type="button" className="picker-name" aria-expanded={expanded}
                        aria-controls={expanded ? `info-${model.id}` : undefined}
                        onClick={() => setDetail(expanded ? null : model.id)}>{name}</button>
                      <small>{info?.upstream_languages.split(/[（；]/)[0] || model.lang_label || "—"}</small>
                      {running && <small role="status"><progress aria-label={`${name} 下载进度`} value={pct ?? undefined} max={100} />
                        下载中{pct !== null && ` ${pct}%`}</small>}
                      {paused && <small>下载已暂停</small>}
                      {failed && <small className="picker-error">下载失败 · {model.download_error || "请重试"}</small>}
                    </td>
                    <td>{recognitionMode(model)}</td>
                    <td title={info?.size_basis}>{sizeLabel(info?.size_mb ?? (model.size_bytes ? model.size_bytes / 1e6 : undefined))}</td>
                    <td>{selected && !running ? <span className="picker-selected">{app.asrStatus?.fallback_active ? "已选择" : "使用中"}</span> :
                      <Button disabled={busy !== null || unavailable || (model.present && dictating)}
                        aria-label={`${label} ${name}`}
                        onClick={() => void action(model, running ? "pause" : model.present ? "use" : "get")}>
                        {busy === model.id ? "处理中…" : label}
                      </Button>}
                    </td>
                  </tr>
                  {expanded && <tr className="picker-details" id={`info-${model.id}`}><td colSpan={4}>
                    <dl>
                      <dt>支持语言</dt><dd>{info?.upstream_languages || model.lang_label || "待核实"}</dd>
                      <dt>识别质量</dt><dd>{info?.quality_evidence || "暂无公开数据"}</dd>
                      {info && <><dt>大小依据</dt><dd>{info.size_basis}</dd></>}
                      {model.acquisition === "publisher" && <><dt>安装方式</dt><dd>将完整的 4-bit 模型目录放入 SmartVoice 模型目录，配置本机 MLX 服务后即可使用。</dd></>}
                    </dl>
                    {info?.model_url && <Button onClick={() => void openReference(model.id, false)}>模型来源</Button>}
                    {info?.quality_source && <Button onClick={() => void openReference(model.id, true)}>评测来源</Button>}
                  </td></tr>}
                </Fragment>
              );
            })}
          </tbody>
        </table>
      </div>
    </div>
  );
}
