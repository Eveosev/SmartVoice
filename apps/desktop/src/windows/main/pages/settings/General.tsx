import type { ThemeChoice } from "../../../../theme";
import { persistTheme } from "../../../../theme";
import { Button } from "../../../../ui/Button";
import { Chip } from "../../../../ui/Chip";
import { Segmented } from "../../../../ui/Segmented";
import { Select } from "../../../../ui/Select";
import { SettingsGroup, SettingsRow, SaveBar } from "../../../../ui/Settings";
import { Switch } from "../../../../ui/Switch";
import { ensureOption } from "../../../../format";
import { useApp } from "../../state";

export function General() {
  const app = useApp();
  const settings = app.settings;
  if (!settings) return null;
  const mics = ensureOption(
    [
      { value: "", label: "系统默认" },
      ...app.mics.map((mic) => ({
        value: mic.name,
        label: mic.is_default ? `${mic.name}（默认）` : mic.name,
      })),
    ],
    settings.mic_device_id,
  );
  return (
    <>
      <header className="page-head">
        <h1>通用</h1>
        <p className="sub">语言、麦克风、外观和录音浮窗</p>
      </header>
      <SettingsGroup label="听写">
        <SettingsRow title="识别语言" hint="转写时传给本地模型的语言提示">
          <Select
            ariaLabel="识别语言"
            value={settings.language ?? "zh"}
            options={[
              { value: "zh", label: "中文" },
              { value: "en", label: "English" },
              { value: "auto", label: "自动检测" },
            ]}
            onChange={(language) => app.patchSettings({ language })}
          />
        </SettingsRow>
        <SettingsRow title="麦克风" hint="留空则使用系统默认输入设备">
          <Select
            ariaLabel="麦克风"
            value={settings.mic_device_id ?? ""}
            options={mics}
            onChange={(value) => app.patchSettings({ mic_device_id: value || null })}
          />
        </SettingsRow>
        <SettingsRow title="自动粘贴" hint="转写完成后写入当前光标。密码框会自动跳过。">
          <Chip tone="accent">已开启</Chip>
        </SettingsRow>
        <SettingsRow
          title="边说边出字"
          badge={<Chip tone="amber">实验</Chip>}
          hint="关闭后和现在一样，松开再识别。不支持的后端会提示，不会在说话中途换引擎。"
        >
          <Switch
            label="边说边出字"
            checked={settings.streaming_asr}
            onChange={(streaming_asr) => app.patchSettings({ streaming_asr })}
          />
        </SettingsRow>
        <SettingsRow title="浮窗显示中间结果" hint="说话过程中在浮窗里显示未定稿的字。可以单独关掉。">
          <Switch
            label="浮窗显示中间结果"
            checked={settings.show_partial_in_overlay}
            onChange={(show_partial_in_overlay) => app.patchSettings({ show_partial_in_overlay })}
          />
        </SettingsRow>
      </SettingsGroup>
      <SettingsGroup label="录音浮窗">
        <SettingsRow title="显示录音浮窗" hint="听写时在屏幕上显示深色胶囊，不抢占当前应用的焦点">
          <Switch
            label="显示录音浮窗"
            checked={settings.overlay_enabled}
            onChange={(overlay_enabled) => void app.applyOverlay({ overlay_enabled })}
          />
        </SettingsRow>
        <SettingsRow title="空闲时显示" hint="关闭后空闲时隐藏；打开后缩成一个小圆点">
          <Switch
            label="空闲时显示"
            checked={settings.overlay_show_idle}
            disabled={!settings.overlay_enabled}
            onChange={(overlay_show_idle) => void app.applyOverlay({ overlay_show_idle })}
          />
        </SettingsRow>
        <SettingsRow title="锁定位置" hint="锁定后不能拖动胶囊">
          <Switch
            label="锁定位置"
            checked={settings.overlay_locked}
            disabled={!settings.overlay_enabled}
            onChange={(overlay_locked) => void app.applyOverlay({ overlay_locked })}
          />
        </SettingsRow>
        <SettingsRow title="重置浮窗位置" hint="回到当前屏幕底部居中，距底边 80 像素">
          <Button
            disabled={!settings.overlay_enabled}
            onClick={() => void app.applyOverlay({ overlay_positions: {} }, { reset: true })}
          >
            重置位置
          </Button>
        </SettingsRow>
      </SettingsGroup>
      <SettingsGroup label="外观">
        <SettingsRow title="主题" hint="默认跟随系统，也可以固定浅色或深色">
          <Segmented
            ariaLabel="主题"
            value={settings.theme}
            options={[
              { value: "system", label: "跟随系统" },
              { value: "light", label: "浅色" },
              { value: "dark", label: "深色" },
            ]}
            onChange={(theme: ThemeChoice) => {
              persistTheme(theme);
              app.patchSettings({ theme });
            }}
          />
        </SettingsRow>
      </SettingsGroup>
      <SaveBar busy={app.busy} onSave={() => void app.saveSettings()} />
    </>
  );
}
