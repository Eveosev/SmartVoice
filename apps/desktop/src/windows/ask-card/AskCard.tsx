export function AskCard() {
  return (
    <article className="card" style={{ margin: 12, maxWidth: 420 }}>
      <p className="pill">Ask · M3</p>
      <h1 style={{ fontSize: 18 }}>结果卡片</h1>
      <p className="muted">选中文本或口述问题的回答将显示在这里，可一键替换原文。</p>
      <p>占位：尚未连接 LLM 后端。</p>
    </article>
  );
}
