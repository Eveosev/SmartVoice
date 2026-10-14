export function Hub() {
  return (
    <main style={{ padding: 28, maxWidth: 720 }}>
      <p className="pill">M0 skeleton</p>
      <h1>SmartVoice</h1>
      <p className="muted">本地优先的开源语音听写。按住 Right Alt 说话（M1）。</p>
      <section className="card" style={{ marginTop: 20 }}>
        <h2>主界面</h2>
        <p>历史、个人知识库、设置将出现在这里。</p>
        <ul>
          <li>录音与转写默认不出网</li>
          <li>知识库：实体卡片 + 两阶段检索（M2）</li>
          <li>上下文采集默认关闭</li>
        </ul>
      </section>
    </main>
  );
}
