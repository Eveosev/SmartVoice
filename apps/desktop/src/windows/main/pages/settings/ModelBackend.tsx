import { useState } from "react";
import { api, type Settings, type TestReport } from "../../../../api";
import { displayText as textOf, ensureOption, formatError } from "../../../../format";
import { Button } from "../../../../ui/Button";
import { Input } from "../../../../ui/Input";
import { Select } from "../../../../ui/Select";
import { SettingsGroup, SettingsRow, SaveBar } from "../../../../ui/Settings";
import { Segmented } from "../../../../ui/Segmented";
import { StatusDot } from "../../../../ui/StatusDot";
import { Switch } from "../../../../ui/Switch";
import { useApp } from "../../state";

type AsrKind = Settings["asr_backend"];

function queryValue(name: string): string | null {
  try {
    return new URLSearchParams(location.search).get(name);
  } catch {
    return null;
  }
}

function previewKind(): AsrKind | null {
  const value = queryValue("preview");
  if (value === "lan" || value === "lan_server") return "lan_server";
  if (value === "cloud" || value === "cloud_openai") return "cloud_openai";
  if (value === "whisper" || value === "whisper_inproc") return "whisper_inproc";
  return null;
}

function previewReport(): TestReport | null {
  const value = queryValue("conn");
  if (value === "ok") {
    return {
      ok: true,
      rtt_ms: 18,
      error: null,
      steps: [
        { name: "连通", ok: true, detail: "GET /health" },
        { name: "模型存在", ok: true, detail: "qwen2.5:3b" },
        { name: "静音转写", ok: true, detail: "空文本" },
      ],
    };
  }
  if (value === "fail") {
    return {
      ok: false,
      rtt_ms: 12,
      steps: [{ name: "连通", ok: false, detail: "connection refused" }],
      error: {
        code: "E_CONNECT",
        message_zh: "连接不上「局域网服务」（http://192.168.1.20:8000/v1）：connection refused",
        detail: "connection refused",
        actions: ["use_local_asr", "retry_later", "open_settings"],
      },
    };
  }
  return null;
}

export function ModelBackend() {
  const app = useApp();
  const settings = app.settings;
  const [report, setReport] = useState<TestReport | null>(previewReport);
  const [testing, setTesting] = useState(false);
  if (!settings) return null;
  const forced = previewKind();
  const kind: AsrKind = forced ?? settings.asr_backend;
  const polish = settings.llm_enabled;
  const status = app.modelStatus;
  const ready = Boolean(status?.present);
  const tone = ready ? (status?.verified ? "ready" : "busy") : "muted";
  const stateLabel = !status ? "状态未知" : !status.present ? "未就绪" : status.verified ? "就绪" : "未校验";
  const filename = textOf(status?.filename || status?.id, "未选择模型");
  const path = textOf(status?.path, ready ? "路径未知" : "模型将在下载后写入本地缓存");
  const models = ensureOption(
    app.models.map((model) => ({ value: model.id, label: model.id })),
    settings.model_id,
  );
  const endpointShown =
    settings.asr_endpoint ||
    (forced === "lan_server"
      ? "http://192.168.1.20:8000/v1"
      : forced === "cloud_openai"
        ? "https://api.openai.com/v1"
        : "");
  const remoteModel = settings.asr_remote_model || (forced && kind !== "whisper_inproc" ? "whisper-1" : "");

  const setKind = (next: AsrKind) => {
    app.patchSettings({ asr_backend: next });
  };

  const testAsr = async () => {
    setTesting(true);
    try {
      const model = kind === "whisper_inproc" ? settings.model_id : remoteModel;
      const next = await api.testConnection({
        kind,
        endpoint: endpointShown,
        api_key: settings.asr_api_key,
        model,
        allow_cloud: settings.allow_cloud_audio_upload,
      });
      setReport(next);
    } catch (err) {
      setReport({
        ok: false,
        steps: [],
        rtt_ms: 0,
        error: { code: "E_CONNECT", message_zh: formatError(err), detail: formatError(err), actions: [] },
      });
    } finally {
      setTesting(false);
    }
  };

  const testPolish = async () => {
    setTesting(true);
    try {
      const next = await api.testConnection({
        kind: "ollama",
        endpoint: settings.llm_base_url,
        api_key: settings.llm_api_key,
        model: settings.llm_model,
        allow_cloud: false,
      });
      setReport(next);
    } catch (err) {
      setReport({
        ok: false,
        steps: [],
        rtt_ms: 0,
        error: { code: "E_CONNECT", message_zh: formatError(err), detail: formatError(err), actions: [] },
      });
    } finally {
      setTesting(false);
    }
  };

  return (
    <>
      <header className="page-head">
        <h1>模型与后端</h1>
        <p className="sub">本机 whisper 是默认路径。局域网和云端走同一个 OpenAI 兼容接口。</p>
      </header>
      {kind === "whisper_inproc" ? (
        <section className="card status-card">
          <StatusDot tone={tone} />
          <div className="copy">
            <b>
              {stateLabel} · {filename}
            </b>
            <div className="path">{ready ? "模型路径：" : "将下载到："}{path}</div>
          </div>
          <Button disabled={app.busy} onClick={() => void app.downloadModel()}>
            下载 / 校验模型
          </Button>
        </section>
      ) : null}
      <SettingsGroup label="识别后端">
        <SettingsRow title="后端种类" hint="默认仍是本机 whisper，听写路径不变">
          <Segmented
            ariaLabel="识别后端"
            value={kind}
            options={[
              { value: "whisper_inproc", label: "本机 whisper" },
              { value: "lan_server", label: "局域网 / 自定义" },
              { value: "cloud_openai", label: "云端" },
            ]}
            onChange={setKind}
          />
        </SettingsRow>
        {kind === "whisper_inproc" ? (
          <>
            <SettingsRow title="当前模型" hint="保存后，下次转写使用这个权重">
              <Select
                ariaLabel="当前模型"
                value={settings.model_id}
                options={models}
                onChange={(model_id) => app.patchSettings({ model_id })}
              />
            </SettingsRow>
            <SettingsRow title="模型目录" hint="留空则自动搜索平台缓存与 ~/.cache/smartvoice/models">
              <Input
                wide
                plain
                value={settings.models_dir ?? ""}
                placeholder="可选目录"
                onChange={(value) => app.patchSettings({ models_dir: value.trim() ? value : null })}
              />
            </SettingsRow>
          </>
        ) : null}
        {kind === "lan_server" ? (
          <>
            <SettingsRow title="Endpoint" hint="HTTP 可用。音频在 HTTP 下明文传输，只在可信网络使用。">
              <Input
                wide
                plain
                value={endpointShown}
                placeholder="http://192.168.1.20:8000/v1"
                onChange={(asr_endpoint) => app.patchSettings({ asr_endpoint })}
              />
            </SettingsRow>
            <SettingsRow title="模型" hint="服务器上的模型名">
              <Input
                wide
                plain
                value={remoteModel}
                placeholder="whisper-1"
                onChange={(asr_remote_model) => app.patchSettings({ asr_remote_model })}
              />
            </SettingsRow>
            <SettingsRow title="访问 token" hint={settings.asr_has_key ? "已保存在系统钥匙串，不会回传到界面" : "局域网必须填写 token"}>
              <Input
                wide
                plain
                secret
                value={settings.asr_api_key ?? ""}
                placeholder={settings.asr_has_key ? "已保存，留空不修改" : "必填"}
                onChange={(asr_api_key) => app.patchSettings({ asr_api_key })}
              />
            </SettingsRow>
          </>
        ) : null}
        {kind === "cloud_openai" ? (
          <>
            <SettingsRow title="Endpoint" hint="OpenAI 兼容地址。未允许上传前不会发送音频。">
              <Input
                wide
                plain
                value={endpointShown}
                placeholder="https://api.openai.com/v1"
                onChange={(asr_endpoint) => app.patchSettings({ asr_endpoint })}
              />
            </SettingsRow>
            <SettingsRow title="模型">
              <Input
                wide
                plain
                value={remoteModel}
                placeholder="whisper-1"
                onChange={(asr_remote_model) => app.patchSettings({ asr_remote_model })}
              />
            </SettingsRow>
            <SettingsRow title="API Key" hint={settings.asr_has_key ? "已保存在系统钥匙串，不会回传到界面" : "可选。明文不会写进设置文件"}>
              <Input
                wide
                plain
                secret
                value={settings.asr_api_key ?? ""}
                placeholder={settings.asr_has_key ? "已保存，留空不修改" : "sk-…"}
                onChange={(asr_api_key) => app.patchSettings({ asr_api_key })}
              />
            </SettingsRow>
            <SettingsRow title="允许上传音频" hint="默认关闭。打开后，云端识别才会把音频发到上面的地址。">
              <Switch
                label="允许上传音频"
                checked={settings.allow_cloud_audio_upload}
                onChange={(allow_cloud_audio_upload) => app.patchSettings({ allow_cloud_audio_upload })}
              />
            </SettingsRow>
          </>
        ) : null}
      </SettingsGroup>
      <SettingsGroup label="连不上时">
        <SettingsRow title="回退策略" hint="默认先问你。不会悄悄改用本地模型。">
          <Select
            ariaLabel="回退策略"
            value={settings.fallback_policy}
            options={[
              { value: "ask", label: "询问我" },
              { value: "always", label: "切到本地 whisper" },
              { value: "never", label: "只保存录音" },
            ]}
            onChange={(fallback_policy) =>
              app.patchSettings({
                fallback_policy: fallback_policy === "always" || fallback_policy === "never" ? fallback_policy : "ask",
              })
            }
          />
        </SettingsRow>
        <SettingsRow title="本地保底模型" hint="确认降级后用这个 whisper 权重。识别结果只进历史，不会自动粘贴。">
          <Select
            ariaLabel="本地保底模型"
            value={settings.fallback_model}
            options={models}
            onChange={(fallback_model) => app.patchSettings({ fallback_model })}
          />
        </SettingsRow>
        <SettingsRow title="测试连接" hint="只探测，不保存设置">
          <Button disabled={testing || app.busy} onClick={() => void testAsr()}>
            {testing ? "测试中…" : "测试连接"}
          </Button>
        </SettingsRow>
      </SettingsGroup>
      {report ? <ConnectionReport report={report} /> : null}
      <SettingsGroup label="润色">
        <SettingsRow title="LLM 润色" hint="默认关闭。失败或超时则保留已经本地替换的文本。">
          <Switch
            label="LLM 润色"
            checked={settings.llm_enabled}
            onChange={(llm_enabled) => app.patchSettings({ llm_enabled })}
          />
        </SettingsRow>
        <SettingsRow title="接口地址" hint="Ollama 默认是 127.0.0.1:11434">
          <Input
            wide
            plain
            disabled={!polish}
            value={settings.llm_base_url}
            onChange={(llm_base_url) => app.patchSettings({ llm_base_url })}
          />
        </SettingsRow>
        <SettingsRow title="模型">
          <Input
            wide
            plain
            disabled={!polish}
            value={settings.llm_model}
            onChange={(llm_model) => app.patchSettings({ llm_model })}
          />
        </SettingsRow>
        <SettingsRow title="API Key" hint={settings.llm_has_key ? "已保存在系统钥匙串" : "本地 Ollama 通常不需要"}>
          <Input
            wide
            plain
            secret
            disabled={!polish}
            value={settings.llm_api_key ?? ""}
            placeholder={settings.llm_has_key ? "已保存，留空不修改" : "可选"}
            onChange={(llm_api_key) => app.patchSettings({ llm_api_key })}
          />
        </SettingsRow>
        <SettingsRow title="超时 / 温度" hint="超时 1–10 秒，温度 0–1.5。默认 3 秒、0.2。">
          <Input
            plain
            compact
            disabled={!polish}
            value={String(settings.polish_timeout_secs)}
            onChange={(value) => {
              const next = Number(value);
              if (Number.isFinite(next)) {
                app.patchSettings({ polish_timeout_secs: Math.min(10, Math.max(1, next)) });
              }
            }}
          />
          <Input
            plain
            compact
            disabled={!polish}
            value={String(settings.polish_temperature)}
            onChange={(value) => {
              const next = Number(value);
              if (Number.isFinite(next)) {
                app.patchSettings({ polish_temperature: Math.min(1.5, Math.max(0, next)) });
              }
            }}
          />
        </SettingsRow>
        <SettingsRow title="测试润色接口" hint="请求 /v1/chat/completions，不保存设置">
          <Button disabled={!polish || testing || app.busy} onClick={() => void testPolish()}>
            测试润色
          </Button>
        </SettingsRow>
      </SettingsGroup>
      <SaveBar busy={app.busy} onSave={() => void app.saveSettings()} />
    </>
  );
}

function ConnectionReport({ report }: { report: TestReport }) {
  return (
    <section className={report.ok ? "conn-report is-ok" : "conn-report is-fail"} data-conn-report>
      <b>{report.ok ? "连接成功" : report.error?.message_zh || "连接失败"}</b>
      <ul>
        {report.steps.map((step) => (
          <li key={step.name}>
            {step.ok ? "通过" : "失败"} · {step.name}
            {step.detail ? ` · ${step.detail}` : ""}
          </li>
        ))}
      </ul>
      {report.rtt_ms ? <small>{report.rtt_ms} ms</small> : null}
    </section>
  );
}
