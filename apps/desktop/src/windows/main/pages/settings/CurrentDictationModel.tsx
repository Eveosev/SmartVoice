import type { CatalogModel, Settings } from "../../../../api";
import { Button } from "../../../../ui/Button";
import { IconCpu } from "../../../../ui/icons";
import { backendDot, StatusDot } from "../../../../ui/StatusDot";
import { useApp } from "../../state";
import { useSpeechCatalog } from "./useSpeechCatalog";

export function selectedLocalModel(settings: Settings): string | null {
  if (!settings.asr_enabled || settings.asr_backend === "lan_server" || settings.asr_backend === "cloud_openai") return null;
  return settings.asr_backend === "mlx_sidecar" ? settings.local_omni_model : settings.model_id;
}

export function CurrentDictationModel({ models, showPicker = false }: { models: CatalogModel[] | null; showPicker?: boolean }) {
  const app = useApp();
  const settings = app.settings;
  if (!settings) return null;
  const status = app.asrStatus;
  const selected = selectedLocalModel(settings);
  const current = status?.fallback_active ? status.model : selected ?? settings.asr_remote_model;
  const model = models?.find((row) => row.id === current);
  const name = model?.info?.display_name || model?.display_name || current || "未选择模型";
  const local = selected !== null || status?.fallback_active;
  const source = local ? "本机识别" : settings.asr_backend === "lan_server" ? "局域网识别" : "云端识别";
  const state = backendDot(status?.state);
  const device = !settings.asr_enabled ? "已停用" : status?.fallback_active ? "已用本机兜底" : source;
  return (
    <section className="dictation-current" aria-label="当前听写模型" data-working-model={current || ""}>
      <span className="dictation-current-icon"><IconCpu /></span>
      <div className="dictation-current-name">
        <span>当前听写模型</span>
        <strong>{settings.asr_enabled ? name : "识别服务已停止"}</strong>
        {settings.asr_enabled && selected && settings.asr_backend === "mlx_sidecar" && (
          <small>松键定稿使用 {settings.fallback_model}</small>
        )}
      </div>
      {showPicker && <Button variant="primary" onClick={() => app.navigate("model")}>选择模型</Button>}
      <span className="dictation-location" title={state.label}>
        <StatusDot tone={settings.asr_enabled ? state.tone : "muted"} />{device}
      </span>
    </section>
  );
}

export function HomeDictationModel() {
  const { models } = useSpeechCatalog();
  return <CurrentDictationModel models={models} showPicker />;
}
