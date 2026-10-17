import { Chip } from "../../../../ui/Chip";
import { Input } from "../../../../ui/Input";
import { SettingsGroup, SettingsRow, SaveBar } from "../../../../ui/Settings";
import { Switch } from "../../../../ui/Switch";
import { useApp } from "../../state";

export function Advanced() {
  const app = useApp();
  const settings = app.settings;
  if (!settings) return null;
  const polish = settings.llm_enabled;
  return (
    <>
      <header className="page-head">
        <h1>高级 / 实验</h1>
        <p className="sub">实验功能默认关闭，可随时开关</p>
      </header>
      <SettingsGroup label="实验功能">
        <SettingsRow
          title="本地数据加密"
          badge={<Chip tone="amber">实验</Chip>}
          hint="SQLCipher，密钥存于系统钥匙串。当前版本会记住开关，加密随存储改造生效。"
        >
          <Switch
            label="本地数据加密"
            checked={settings.encrypt_local_data}
            onChange={(encrypt_local_data) => app.patchSettings({ encrypt_local_data })}
          />
        </SettingsRow>
        <SettingsRow
          title="ASR 置信度加权"
          badge={<Chip tone="amber">实验</Chip>}
          hint="用识别置信度调整词典匹配分数。当前版本会记住开关，加权随识别改造生效。"
        >
          <Switch
            label="ASR 置信度加权"
            checked={settings.asr_confidence_weighting}
            onChange={(asr_confidence_weighting) => app.patchSettings({ asr_confidence_weighting })}
          />
        </SettingsRow>
        <SettingsRow
          title="LLM 润色"
          badge={<Chip tone="amber">实验</Chip>}
          hint="OpenAI 兼容接口。失败或超时则粘贴已经本地替换的文本。"
        >
          <Switch
            label="LLM 润色"
            checked={settings.llm_enabled}
            onChange={(llm_enabled) => app.patchSettings({ llm_enabled })}
          />
        </SettingsRow>
      </SettingsGroup>
      <SettingsGroup label="润色参数">
        <SettingsRow title="接口地址" hint="Ollama 默认是本机 11434">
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
        <SettingsRow title="超时 / 温度" hint="超时 1–10 秒。当前引擎仍按 3 秒和 0.2 请求，数值会随设置保存。">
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
      </SettingsGroup>
      <SaveBar busy={app.busy} onSave={() => void app.saveSettings()} />
    </>
  );
}
