import { useState } from "react";
import { api } from "../../../../api";
import { Button } from "../../../../ui/Button";
import { hotkeyLabel, ensureOption, formatError } from "../../../../format";
import { Kbd } from "../../../../ui/Kbd";
import { Select } from "../../../../ui/Select";
import { SettingsGroup, SettingsRow, SaveBar } from "../../../../ui/Settings";
import { Switch } from "../../../../ui/Switch";
import { useApp } from "../../state";

export function Hotkey() {
  const app = useApp();
  const settings = app.settings;
  const mac = navigator.platform.startsWith("Mac");
  const [opening, setOpening] = useState(false);
  const [accessMessage, setAccessMessage] = useState("");
  async function openInputMonitoring() {
    setOpening(true);
    setAccessMessage("");
    try {
      await api.requestHotkeyAccess();
      setAccessMessage("请在系统设置中打开 SmartVoice 的开关。若列表中没有 SmartVoice，可点「＋」添加当前应用。");
    } catch (err) {
      setAccessMessage(`${formatError(err)}。请手动前往「系统设置 → 隐私与安全性 → 输入监控」。`);
    } finally {
      setOpening(false);
    }
  }
  const hint = app.hotkeyStatus?.listener === "access_unconfirmed"
    ? "监听器已启动，macOS 尚未确认当前版本的跨应用监听权限。"
    : app.hotkeyOk
    ? "全局热键监听中"
    : app.hotkeyNeedsAccess ? "请在系统设置 → 隐私与安全性 → 输入监控中允许 SmartVoice"
    : mac ? "正在连接全局热键监听器…" : "全局热键不可用时，用首页按钮录音";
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
          当前为 <Kbd>{hotkeyLabel(app.hotkeyStatus?.key ?? settings.hotkey)}</Kbd>
          {settings.hold_to_talk ? "，按住说话，松开结束" : "，点按开始和结束"}
        </p>
      </header>
      <SettingsGroup label="全局热键">
        <SettingsRow title="热键" hint={hint}>
          <Select
            ariaLabel="热键"
            value={settings.hotkey}
            options={keys}
            onChange={(hotkey) => app.patchSettings({ hotkey })}
          />
        </SettingsRow>
        {mac && app.hotkeyStatus && (
          <SettingsRow title="本次启动收到的听写热键" hint={app.hotkeyStatus.key !== settings.hotkey ? "保存设置后，新选择的热键才会生效。" : undefined}>
            <span>按下 {app.hotkeyStatus.presses} 次，松开 {app.hotkeyStatus.releases} 次；其中在其他应用按下 {app.hotkeyStatus.background_presses} 次</span>
          </SettingsRow>
        )}
        {mac && (
          <SettingsRow title="输入监控" hint={accessMessage}>
            <Button disabled={opening} onClick={() => void openInputMonitoring()}>
              {opening ? "正在打开…" : "打开输入监控设置"}
            </Button>
          </SettingsRow>
        )}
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
