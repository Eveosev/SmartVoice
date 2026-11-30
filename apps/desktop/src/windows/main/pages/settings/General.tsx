import { useState } from "react";
import { api, type ImportStrategy, type Settings } from "../../../../api";
import { formatError, ensureOption } from "../../../../format";
import type { ThemeChoice } from "../../../../theme";
import { persistTheme } from "../../../../theme";
import { Button } from "../../../../ui/Button";
import { Chip } from "../../../../ui/Chip";
import { FileButton } from "../../../../ui/FileButton";
import { Segmented } from "../../../../ui/Segmented";
import { Select } from "../../../../ui/Select";
import { SettingsGroup, SettingsRow, SaveBar } from "../../../../ui/Settings";
import { Switch } from "../../../../ui/Switch";
import { useToast } from "../../../../ui/Toast";
import { useApp } from "../../state";

export function General() {
  const app = useApp();
  const toast = useToast();
  const settings = app.settings;
  const [includeHistory, setIncludeHistory] = useState(true);
  const [importStrategy, setImportStrategy] = useState<ImportStrategy>("merge");
  const [libBusy, setLibBusy] = useState(false);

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

  const exportLibrary = async () => {
    setLibBusy(true);
    try {
      const content = await api.exportLibraryBundle(includeHistory);
      const blob = new Blob([content], { type: "application/json;charset=utf-8" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      const stamp = new Date().toISOString().slice(0, 10);
      a.href = url;
      a.download = `smartvoice-library-${stamp}.svlib`;
      document.body.appendChild(a);
      a.click();
      a.remove();
      URL.revokeObjectURL(url);
      toast("已导出 .svlib 配置文件（不含 API 密钥）");
    } catch (err) {
      toast(formatError(err));
    } finally {
      setLibBusy(false);
    }
  };

  const importLibrary = async (file: File) => {
    setLibBusy(true);
    try {
      const content = await file.text();
      const report = await api.importLibraryBundle(content, importStrategy);
      const nextSettings = await api.settings();
      app.patchSettings(nextSettings);
      const summary = [
        `词典新增 ${report.cards_inserted} / 更新 ${report.cards_updated} / 跳过 ${report.cards_skipped}`,
        `历史新增 ${report.history_inserted}`,
      ].join("，");
      toast([`导入完成，${summary}`, ...report.warnings].join("。"));
    } catch (err) {
      toast(formatError(err));
    } finally {
      setLibBusy(false);
    }
  };

  return (
    <>
      <header className="page-head">
        <h1>通用</h1>
        <p className="sub">语言、麦克风、提示音、录音浮窗与数据迁移</p>
      </header>
      <SettingsGroup label="听写">
        <SettingsRow title="识别语言" hint="转写时传给本地模型的语言提示">
          <Select
            ariaLabel="识别语言"
            value={settings.language ?? "zh"}
            options={[
              { value: "zh", label: "普通话" },
              { value: "yue", label: "粤语（SenseVoice）" },
              { value: "en", label: "English" },
              { value: "auto", label: "自动检测" },
            ]}
            onChange={(language) => app.patchSettings({ language })}
          />
        </SettingsRow>
        <SettingsRow title="听写自动标点" hint="松开听写键后，在本机为中文和英文补全标点。">
          <Switch label="听写自动标点" checked={settings.auto_punctuation}
            onChange={(auto_punctuation) => app.patchSettings({ auto_punctuation })} />
        </SettingsRow>
        <SettingsRow title="麦克风" hint="留空则使用系统默认输入设备">
          <Select
            ariaLabel="麦克风"
            value={settings.mic_device_id ?? ""}
            options={mics}
            onChange={(value) => app.patchSettings({ mic_device_id: value || null })}
          />
        </SettingsRow>
        <SettingsRow
          title="录音时静音系统输出"
          hint="开始听写时暂时静音电脑外放，防止扬声器回音串入麦克风；松手或异常退出自动恢复"
        >
          <Switch
            label="录音时静音系统输出"
            checked={settings.mute_output_while_recording}
            onChange={(mute_output_while_recording) => app.patchSettings({ mute_output_while_recording })}
          />
        </SettingsRow>
        <SettingsRow title="录音提示音" hint="开始/结束/取消录音时的轻量合成提示音，不阻塞热键响应">
          <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
            <Select
              ariaLabel="录音提示音"
              value={settings.recording_sound}
              options={[
                { value: "off", label: "关闭" },
                { value: "soft", label: "柔和提示音" },
                { value: "kalimba", label: "卡林巴琴" },
                { value: "wood", label: "轻木鱼" },
              ]}
              onChange={(value) =>
                app.patchSettings({
                  recording_sound: value as Settings["recording_sound"],
                })
              }
            />
            <Button
              disabled={settings.recording_sound === "off"}
              onClick={() => void api.previewRecordingSound(settings.recording_sound).catch((err) => toast(formatError(err)))}
            >
              试听
            </Button>
          </div>
        </SettingsRow>
        <SettingsRow title="自动粘贴" hint="转写完成后粘贴到光标处。听写前请把光标放在普通文本框中。">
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
      <SettingsGroup label="数据迁移与备份（.svlib）">
        <SettingsRow
          title="导出单文件备份"
          hint="打包设置、个人词典与可选历史记录为 .svlib 文件，自动剔除 API 密钥与本机路径"
        >
          <div style={{ display: "flex", gap: 10, alignItems: "center" }}>
            <label style={{ display: "inline-flex", gap: 6, alignItems: "center", fontSize: 13 }}>
              <input
                type="checkbox"
                checked={includeHistory}
                onChange={(event) => setIncludeHistory(event.target.checked)}
              />
              包含历史
            </label>
            <Button disabled={libBusy} onClick={() => void exportLibrary()}>
              导出 .svlib
            </Button>
          </div>
        </SettingsRow>
        <SettingsRow
          title="导入 .svlib 备份"
          hint="合并模式幂等去重；覆盖模式会用备份替换现有词典和历史。绝不覆盖本机密钥。"
        >
          <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
            <Segmented
              ariaLabel="导入策略"
              value={importStrategy}
              options={[
                { value: "merge", label: "合并" },
                { value: "replace", label: "覆盖" },
              ]}
              onChange={(value) => setImportStrategy(value as ImportStrategy)}
            />
            <FileButton accept=".svlib,.json" disabled={libBusy} onFile={(file) => void importLibrary(file)}>
              选择文件导入
            </FileButton>
          </div>
        </SettingsRow>
      </SettingsGroup>
      <SaveBar busy={app.busy} onSave={() => void app.saveSettings()} />
    </>
  );
}
