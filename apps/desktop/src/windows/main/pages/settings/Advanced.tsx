import { Chip } from "../../../../ui/Chip";
import { SettingsGroup, SettingsRow, SaveBar } from "../../../../ui/Settings";
import { Switch } from "../../../../ui/Switch";
import { useApp } from "../../state";

export function Advanced() {
  const app = useApp();
  const settings = app.settings;
  if (!settings) return null;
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
        <SettingsRow title="LLM 润色" hint="接口、模型、超时和温度在「模型与后端」。默认关闭。">
          <span className="muted">已移到模型与后端</span>
        </SettingsRow>
      </SettingsGroup>
      <SaveBar busy={app.busy} onSave={() => void app.saveSettings()} />
    </>
  );
}
