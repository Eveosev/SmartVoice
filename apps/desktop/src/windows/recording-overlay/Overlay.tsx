export function Overlay() {
  return (
    <div
      className="card"
      style={{
        margin: 8,
        display: "flex",
        alignItems: "center",
        gap: 12,
        userSelect: "none",
      }}
    >
      <span
        aria-hidden
        style={{
          width: 10,
          height: 10,
          borderRadius: "50%",
          background: "#e85d4c",
        }}
      />
      <strong>正在聆听</strong>
      <span className="muted">松开热键结束 · 本地 ASR</span>
    </div>
  );
}
