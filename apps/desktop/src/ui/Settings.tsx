import type { ReactNode } from "react";

export function SettingsGroup({ label, children }: { label: string; children: ReactNode }) {
  return (
    <section className="settings-block">
      <h2 className="overline">{label}</h2>
      <div className="settings-list">{children}</div>
    </section>
  );
}

export function SettingsRow({
  title,
  hint,
  badge,
  children,
}: {
  title: string;
  hint?: string;
  badge?: ReactNode;
  children: ReactNode;
}) {
  return (
    <div className="settings-row">
      <div>
        <div className="settings-row-title">
          <span>{title}</span>
          {badge}
        </div>
        {hint ? <small>{hint}</small> : null}
      </div>
      <div className="settings-row-control">{children}</div>
    </div>
  );
}

export function SaveBar({ busy, onSave }: { busy: boolean; onSave: () => void }) {
  return (
    <div className="save-bar">
      <button type="button" className="btn primary" disabled={busy} onClick={onSave}>
        保存设置
      </button>
    </div>
  );
}
