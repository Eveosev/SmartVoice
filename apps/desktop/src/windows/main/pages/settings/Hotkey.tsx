import { hotkeyLabel, ensureOption } from "../../../../format";
import { Kbd } from "../../../../ui/Kbd";
import { Select } from "../../../../ui/Select";
import { SettingsGroup, SettingsRow, SaveBar } from "../../../../ui/Settings";
import { Switch } from "../../../../ui/Switch";
import { useApp } from "../../state";

export function Hotkey() {
  const app = useApp();
  const settings = app.settings;
  if (!settings) return null;
  const keys = ensureOption(
    (app.keys.length ? app.keys : [settings.hotkey]).map((key) => ({
      value: key,
      label: hotkeyLabel(key),
    })),
    settings.hotkey,
  );
  return (
    <>
      <header className="page-head">
        <h1>热键</h1>
        <p className="sub">
          当前为 <Kbd>{hotkeyLabel(settings.hotkey)}</Kbd>
          {settings.hold_to_talk ? "，按住说话，松开结束" : "，点按开始和结束"}
        </p>
      </header>
      <SettingsGroup label="全局热键">
        <SettingsRow title="热键" hint={app.hotkeyOk ? "已注册全局热键" : "全局热键不可用时，用首页按钮录音"}>
          <Select
            ariaLabel="热键"
            value={settings.hotkey}
            options={keys}
            onChange={(hotkey) => app.patchSettings({ hotkey })}
          />
        </SettingsRow>
        <SettingsRow title="按住说话" hint="松开按键后结束录音并开始转写">
          <Switch
            label="按住说话"
            checked={settings.hold_to_talk}
            onChange={(hold_to_talk) => app.patchSettings({ hold_to_talk })}
          />
        </SettingsRow>
      </SettingsGroup>
      <SaveBar busy={app.busy} onSave={() => void app.saveSettings()} />
    </>
  );
}
