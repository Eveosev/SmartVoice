import { useEffect, useMemo, useState } from "react";
import { api } from "../../../api";
import type { CorrectionEvent, HistoryRecord, RetrievalLogEntry } from "../../../api";
import { displayText, formatDuration, formatError, formatTime } from "../../../format";
import { hasReplacement, replacementMarks } from "../../../stats";
import { Button } from "../../../ui/Button";
import { Chip } from "../../../ui/Chip";
import { EmptyState } from "../../../ui/EmptyState";
import { HighlightedText } from "../../../ui/Highlight";
import { Input } from "../../../ui/Input";
import { Segmented } from "../../../ui/Segmented";
import { useToast } from "../../../ui/Toast";
import { useApp } from "../state";

type Filter = "all" | "replaced" | "edited";

function replacementCount(logs: RetrievalLogEntry[]): number {
  return logs.filter((row) => row.kept && row.action === "rewrite").length;
}

export function History() {
  const app = useApp();
  const toast = useToast();
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<Filter>("all");
  const [openId, setOpenId] = useState<string | null>(null);
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [edited, setEdited] = useState<Record<string, boolean>>({});
  const [debugId, setDebugId] = useState<string | null>(null);
  const [suggestions, setSuggestions] = useState<Record<string, CorrectionEvent | null>>({});
  const cards = useMemo(() => new Map(app.cards.map((card) => [card.id, card])), [app.cards]);

  useEffect(() => {
    setDrafts((prev) => {
      const next = { ...prev };
      for (const item of app.history) {
        if (next[item.id] === undefined) next[item.id] = item.refined_text;
      }
      return next;
    });
  }, [app.history]);

  const rows = app.history.filter((item) => {
    const logs = app.logs[item.id] ?? [];
    const replaced = hasReplacement(item, logs);
    const manual = edited[item.id] || (replaced && replacementCount(logs) === 0);
    if (filter === "replaced" && !replaced) return false;
    if (filter === "edited" && !manual) return false;
    const haystack = `${item.transcript} ${item.refined_text} ${item.model ?? ""}`.toLowerCase();
    return haystack.includes(query.trim().toLowerCase());
  });

  async function save(item: HistoryRecord, text = drafts[item.id] ?? item.refined_text) {
    try {
      const event = await api.updateHistoryText(item.id, text);
      setEdited((prev) => ({ ...prev, [item.id]: true }));
      setSuggestions(prev => ({ ...prev, [item.id]: event?.status === "pending" && event.card_id ? event : null }));
      toast(event?.status === "accepted" ? `已记住 ${event.wrong} → ${event.right}` : "修改已保存");
      setDrafts((prev) => {
        const next = { ...prev };
        delete next[item.id];
        return next;
      });
      await app.refreshHistory();
    } catch (err) {
      toast(formatError(err));
    }
  }

  async function remember(item: HistoryRecord) {
    const id = suggestions[item.id]?.id;
    if (id == null) return;
    try {
      await api.confirmCorrection(id);
      setSuggestions(prev => ({ ...prev, [item.id]: null }));
      toast("已加入该词条的误听写法");
    } catch (err) {
      toast(formatError(err));
    }
  }

  async function addTerm(item: HistoryRecord) {
    const field = document.getElementById(`hist-${item.id}`) as HTMLTextAreaElement | null;
    const selected = field ? field.value.slice(field.selectionStart, field.selectionEnd).trim() : "";
    const surface = selected || (drafts[item.id] ?? item.refined_text).trim();
    if (!surface) {
      toast("没有可加入词典的文本");
      return;
    }
    try {
      await api.addTerm(surface);
      toast(`已加入词典：${surface}`);
      app.navigate("dict");
    } catch (err) {
      toast(formatError(err));
    }
  }

  async function undo(item: HistoryRecord) {
    try {
      await api.undoRewrite(item.id);
      setDrafts((prev) => {
        const next = { ...prev };
        delete next[item.id];
        return next;
      });
      toast("已撤销替换");
      await app.refreshHistory();
    } catch (err) {
      toast(formatError(err));
    }
  }

  async function copy(item: HistoryRecord) {
    const text = drafts[item.id] ?? item.refined_text;
    try {
      await navigator.clipboard.writeText(text);
      toast("已复制");
    } catch {
      toast("复制失败");
    }
  }

  return (
    <>
      <header className="page-head">
        <h1>历史</h1>
        <p className="sub">修改词条后可直接记住这次误听。相同纠正出现两次也会自动学习。</p>
      </header>
      <div className="toolbar">
        <Input plain value={query} onChange={setQuery} placeholder="搜索历史…" />
        <Segmented
          ariaLabel="筛选历史"
          value={filter}
          onChange={setFilter}
          options={[
            { value: "all", label: "全部" },
            { value: "replaced", label: "有替换" },
            { value: "edited", label: "已编辑" },
          ]}
        />
      </div>
      {rows.length === 0 ? (
        <section className="card">
          <EmptyState title={app.history.length === 0 ? "还没有听写记录。转写结果只存在本机。" : "没有符合筛选的记录。"} />
        </section>
      ) : (
        <section className="card list-card">
          {rows.map((item) => {
            const logs = app.logs[item.id] ?? [];
            const open = openId === item.id;
            const count = replacementCount(logs);
            const marks = replacementMarks(item, logs, cards);
            const draft = drafts[item.id] ?? item.refined_text;
            const candidates = new Map<string, string>();
            if (open && draft === item.refined_text) {
              const raw = Array.from(item.transcript);
              for (const row of logs.filter(row => row.kept && row.action === "inject")) {
                const name = cards.get(row.card_id)?.name;
                const heard = raw.slice(row.start, row.end).join("");
                if (name && heard && name !== heard && draft.includes(heard) && draft.indexOf(heard) === draft.lastIndexOf(heard)) {
                  candidates.set(heard, name);
                }
              }
            }
            return (
              <article key={item.id} className={open ? "history-item is-open" : "history-item"}>
                <button
                  type="button"
                  className="list-row"
                  aria-expanded={open}
                  onClick={() => {
                    const next = open ? null : item.id;
                    setOpenId(next);
                    if (next) void app.ensureLogs(next);
                  }}
                >
                  <div className="list-main">
                    <HighlightedText text={item.refined_text || item.transcript} marks={marks} />
                    <div className="list-meta num">
                      <span>{formatTime(item.created_at)}</span>
                      <span>{formatDuration(item.duration_ms)}</span>
                      <span>{displayText(item.model, "模型未知")}</span>
                    </div>
                  </div>
                </button>
                <div className="row-side">
                  {count > 0 ? <Chip tone="accent">替换 {count}</Chip> : null}
                  <div className="row-actions">
                    <Button variant="ghost" onClick={() => void copy(item)}>
                      复制
                    </Button>
                  </div>
                </div>
                {open ? (
                  <div className="history-edit">
                    {item.transcript !== item.refined_text ? (
                      <p className="muted">原文：{displayText(item.transcript, "（空文本）")}</p>
                    ) : null}
                    <Input
                      id={`hist-${item.id}`}
                      multiline
                      value={drafts[item.id] ?? item.refined_text ?? ""}
                      onChange={(value) => setDrafts((prev) => ({ ...prev, [item.id]: value }))}
                    />
                    {candidates.size > 0 && <div className="editor-actions">
                      {Array.from(candidates, ([heard, name]) => (
                        <Button key={heard} onClick={() => void save(item, draft.replace(heard, () => name))}>
                          将「{heard}」改为「{name}」
                        </Button>
                      ))}
                    </div>}
                    <div className="editor-actions">
                      <Button variant="primary" disabled={app.busy} onClick={() => void save(item)}>
                        保存修改
                      </Button>
                      {suggestions[item.id] && <Button onClick={() => void remember(item)}>
                        记住「{suggestions[item.id]?.wrong} → {suggestions[item.id]?.right}」
                      </Button>}
                      <Button disabled={app.busy} onClick={() => void addTerm(item)}>
                        加入词典
                      </Button>
                      {item.transcript !== item.refined_text ? (
                        <Button disabled={app.busy} onClick={() => void undo(item)}>
                          撤销替换
                        </Button>
                      ) : null}
                      <Button
                        variant="ghost"
                        onClick={() => setDebugId((prev) => (prev === item.id ? null : item.id))}
                      >
                        检索调试
                      </Button>
                    </div>
                    {debugId === item.id ? (
                      <div className="debug-list">
                        {logs.length === 0 ? (
                          <p className="muted">这次没有检索记录。</p>
                        ) : (
                          logs.map((row) => (
                            <div key={`${row.card_id}-${row.start}-${row.action}`} className="debug-item">
                              <span>{displayText(row.surface, "（空片段）")}</span>
                              <span className="num">{Number.isFinite(row.score) ? row.score.toFixed(2) : "—"}</span>
                              <Chip>{displayText(row.tier, "未知")}</Chip>
                              <Chip>{displayText(row.action, "未知")}</Chip>
                              {row.kept ? (
                                <Button
                                  variant="ghost"
                                  disabled={app.busy}
                                  onClick={() =>
                                    void api
                                      .rejectRetrieval(item.id, row.card_id)
                                      .then(() => app.refreshHistory())
                                      .catch((err) => toast(formatError(err)))
                                  }
                                >
                                  拒绝
                                </Button>
                              ) : null}
                            </div>
                          ))
                        )}
                      </div>
                    ) : null}
                  </div>
                ) : null}
              </article>
            );
          })}
        </section>
      )}
    </>
  );
}
