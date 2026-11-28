import type { Settings } from "../../../../api";
import { Chip } from "../../../../ui/Chip";
import { Select } from "../../../../ui/Select";
import { SettingsGroup, SettingsRow, SaveBar } from "../../../../ui/Settings";
import { Switch } from "../../../../ui/Switch";
import { useApp } from "../../state";

function NumberField({
  label,
  value,
  min,
  max,
  step,
  decimal,
  onChange,
}: {
  label: string;
  value: number;
  min: number;
  max: number;
  step?: number;
  decimal?: boolean;
  onChange: (value: number) => void;
}) {
  return (
    <input
      className="field field-compact"
      type="number"
      aria-label={label}
      min={min}
      max={max}
      step={step ?? 1}
      value={Number.isFinite(value) ? value : min}
      onChange={(event) => {
        const next = Number(event.target.value);
        if (!Number.isFinite(next)) return;
        const clamped = Math.min(max, Math.max(min, next));
        onChange(decimal ? Number(clamped.toFixed(2)) : Math.round(clamped));
      }}
    />
  );
}

export function Advanced() {
  const app = useApp();
  const settings = app.settings;
  if (!settings) return null;
  return (
    <>
      <header className="page-head">
        <h1>高级 / 实验</h1>
        <p className="sub">语音端点检测（Silero VAD ONNX）与边说边出字参数。下面的实验项仍默认关闭。</p>
      </header>
      <SettingsGroup label="语音检测（VAD）">
        <SettingsRow
          title="VAD 引擎"
          hint="默认自动优先使用进程内 Silero VAD v5 (ONNX)，能有效过滤键盘敲击、咳嗽和环境噪音；初始化失败时自动回退能量门。"
        >
          <Select
            ariaLabel="VAD 引擎"
            value={settings.vad_engine}
            options={[
              { value: "auto", label: "自动（优先 Silero ONNX）" },
              { value: "silero", label: "Silero VAD ONNX" },
              { value: "energy", label: "能量门（经典）" },
            ]}
            onChange={(value) => app.patchSettings({ vad_engine: value as Settings["vad_engine"] })}
          />
        </SettingsRow>
        <SettingsRow
          title="Silero 灵敏度阈值"
          hint="语音概率阈值（0.10–0.95，默认 0.50）。环境嘈杂可调高至 0.60–0.70，轻声说话可调低至 0.35。"
        >
          <NumberField
            label="Silero 灵敏度阈值"
            value={settings.vad_threshold}
            min={0.1}
            max={0.95}
            step={0.05}
            decimal
            onChange={(vad_threshold) => app.patchSettings({ vad_threshold })}
          />
        </SettingsRow>
        <SettingsRow title="能量门余量（dB）" hint="仅能量门模式或回退时生效。相对环境噪声的分贝余量，默认 9。">
          <NumberField
            label="能量门余量"
            value={settings.vad_margin_db}
            min={0}
            max={40}
            onChange={(vad_margin_db) => app.patchSettings({ vad_margin_db })}
          />
        </SettingsRow>
      </SettingsGroup>
      <SettingsGroup label="边说边出字">
        <SettingsRow title="允许修订已出现的字" hint="关闭后，浮窗里的暂定文本只增不改。">
          <Switch
            label="允许修订已出现的字"
            checked={settings.stream_revision_enabled}
            onChange={(stream_revision_enabled) => app.patchSettings({ stream_revision_enabled })}
          />
        </SettingsRow>
        <SettingsRow title="回看窗口" hint="修订时往回看的毫秒数。默认 8000。">
          <NumberField
            label="回看窗口"
            value={settings.stream_lookback_ms}
            min={200}
            max={30000}
            onChange={(stream_lookback_ms) => app.patchSettings({ stream_lookback_ms })}
          />
        </SettingsRow>
        <SettingsRow title="修订确认次数" hint="连续几次一致才改已出现的字。默认 2。">
          <NumberField
            label="修订确认次数"
            value={settings.stream_revision_confirm}
            min={1}
            max={8}
            onChange={(stream_revision_confirm) => app.patchSettings({ stream_revision_confirm })}
          />
        </SettingsRow>
        <SettingsRow title="步进" hint="whisper 备选路径两次解码的间隔，毫秒。默认 400。">
          <NumberField
            label="步进"
            value={settings.stream_hop_ms}
            min={100}
            max={5000}
            onChange={(stream_hop_ms) => app.patchSettings({ stream_hop_ms })}
          />
        </SettingsRow>
        <SettingsRow title="窗口" hint="一次草稿解码覆盖的毫秒数。默认 1200。">
          <NumberField
            label="窗口"
            value={settings.stream_window_ms}
            min={200}
            max={20000}
            onChange={(stream_window_ms) => app.patchSettings({ stream_window_ms })}
          />
        </SettingsRow>
        <SettingsRow title="最短语音" hint="短于这个毫秒数先不出字。默认 280。">
          <NumberField
            label="最短语音"
            value={settings.stream_min_speech_ms}
            min={0}
            max={5000}
            onChange={(stream_min_speech_ms) => app.patchSettings({ stream_min_speech_ms })}
          />
        </SettingsRow>
        <SettingsRow title="浮窗显示高置信专名" hint="只影响浮窗。关闭时不把高置信替换画进中间结果。">
          <Switch
            label="浮窗显示高置信专名"
            checked={settings.kb_stream_rewrite_high_only}
            onChange={(kb_stream_rewrite_high_only) => app.patchSettings({ kb_stream_rewrite_high_only })}
          />
        </SettingsRow>
      </SettingsGroup>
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
