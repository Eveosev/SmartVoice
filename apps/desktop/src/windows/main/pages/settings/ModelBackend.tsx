import { sourceLabel } from "../../../../api";
import { displayText as textOf, ensureOption } from "../../../../format";
import { Button } from "../../../../ui/Button";
import { Input } from "../../../../ui/Input";
import { Select } from "../../../../ui/Select";
import { SettingsGroup, SettingsRow, SaveBar } from "../../../../ui/Settings";
import { StatusDot } from "../../../../ui/StatusDot";
import { useApp } from "../../state";

export function ModelBackend() {
  const app = useApp();
  const settings = app.settings;
  if (!settings) return null;
  const status = app.modelStatus;
  const ready = Boolean(status?.present);
  const tone = ready ? (status?.verified ? "ready" : "busy") : "muted";
  const stateLabel = !status ? "状态未知" : !status.present ? "未就绪" : status.verified ? "就绪" : "未校验";
  const filename = textOf(status?.filename || status?.id, "未选择模型");
  const path = textOf(status?.path, ready ? "路径未知" : "模型将在下载后写入本地缓存");
  const source = status ? sourceLabel(status.source) : "";
  const models = ensureOption(
    app.models.map((model) => ({ value: model.id, label: model.id })),
    settings.model_id,
  );

  return (
    <>
      <header className="page-head">
        <h1>模型与后端</h1>
        <p className="sub">选择识别模型、可选目录，并下载或校验本地权重</p>
      </header>
      <section className="card status-card">
        <StatusDot tone={tone} />
        <div className="copy">
          <b>
            {stateLabel} · {filename}
          </b>
          <div className="path">
            {ready ? "模型路径：" : "将下载到："}
            {path}
            {source ? `（${source}${status?.verified ? " · 已校验" : ""}）` : ""}
          </div>
        </div>
        <Button disabled={app.busy} onClick={() => void app.downloadModel()}>
          下载 / 校验模型
        </Button>
      </section>
      <SettingsGroup label="模型">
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
        {app.models.map((model) => {
          const current = model.id === settings.model_id;
          const installed = current && Boolean(status?.present);
          return (
            <SettingsRow key={model.id} title={model.id} hint={textOf(model.notes, current ? "当前使用" : "可选模型")}>
              <span className="model-state">
                <StatusDot tone={installed ? "ready" : "muted"} />
                {installed ? (status?.verified ? "已安装" : "未校验") : current ? "未下载" : "未选择"}
              </span>
            </SettingsRow>
          );
        })}
      </SettingsGroup>
      <SaveBar busy={app.busy} onSave={() => void app.saveSettings()} />
    </>
  );
}
