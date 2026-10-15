import { useEffect, useState } from "react";
import { api, listenKb, type EntityCard, type ImportReport } from "../../api";

const emptyCard = (): EntityCard => ({
  id: "",
  name: "",
  aliases: [],
  description: "",
  project_tags: [],
  lang: "zh",
  links: [],
  privacy_scope: "global",
});

function splitList(raw: string): string[] {
  return raw
    .split(/[|,，、]/)
    .map((s) => s.trim())
    .filter(Boolean);
}

export function Dictionary() {
  const [cards, setCards] = useState<EntityCard[]>([]);
  const [search, setSearch] = useState("");
  const [draft, setDraft] = useState<EntityCard>(emptyCard());
  const [aliases, setAliases] = useState("");
  const [mis, setMis] = useState("");
  const [tags, setTags] = useState("");
  const [message, setMessage] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function load(q = search) {
    setCards(await api.cards(q));
  }

  useEffect(() => {
    void load("");
    let stop: () => void = () => {};
    void listenKb(() => {
      void load();
    }).then((u) => {
      stop = u;
    });
    return () => stop();
  }, []);

  function edit(card: EntityCard) {
    setDraft(card);
    setAliases(
      card.aliases
        .filter((a) => a.kind === "alias")
        .map((a) => a.surface)
        .join("|"),
    );
    setMis(
      card.aliases
        .filter((a) => a.kind === "misrecognition")
        .map((a) => a.surface)
        .join("|"),
    );
    setTags(card.project_tags.join("|"));
  }

  async function save() {
    setBusy(true);
    try {
      const card: EntityCard = {
        ...draft,
        aliases: [
          ...splitList(aliases).map((surface) => ({
            surface,
            kind: "alias",
            pinyin_key: null,
            source: "manual",
          })),
          ...splitList(mis).map((surface) => ({
            surface,
            kind: "misrecognition",
            pinyin_key: null,
            source: "manual",
          })),
        ],
        project_tags: splitList(tags),
        links: draft.links ?? [],
      };
      await api.upsertCard(card);
      setMessage(`已保存「${card.name}」`);
      setDraft(emptyCard());
      setAliases("");
      setMis("");
      setTags("");
      await load();
    } catch (e) {
      setMessage(String(e));
    } finally {
      setBusy(false);
    }
  }

  async function remove(id: string) {
    setBusy(true);
    try {
      await api.deleteCard(id);
      if (draft.id === id) setDraft(emptyCard());
      await load();
    } catch (e) {
      setMessage(String(e));
    } finally {
      setBusy(false);
    }
  }

  async function onImport(file: File) {
    setBusy(true);
    try {
      const csv = await file.text();
      const report: ImportReport = await api.importCardsCsv(csv);
      setMessage(
        `导入 新增 ${report.inserted} · 更新 ${report.updated} · 跳过 ${report.skipped}${
          report.errors.length ? ` · ${report.errors[0]}` : ""
        }`,
      );
      await load();
    } catch (e) {
      setMessage(String(e));
    } finally {
      setBusy(false);
    }
  }

  async function onExport() {
    setBusy(true);
    try {
      const csv = await api.exportCardsCsv();
      const blob = new Blob([csv], { type: "text/csv;charset=utf-8" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = "smartvoice-cards.csv";
      a.click();
      URL.revokeObjectURL(url);
    } catch (e) {
      setMessage(String(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <section className="grid">
      <article className="card">
        <h2>{draft.id ? "编辑词条" : "新增词条"}</h2>
        <label>
          规范写法
          <input
            type="text"
            value={draft.name}
            onChange={(e) => setDraft({ ...draft, name: e.target.value })}
          />
        </label>
        <label>
          别名（| 分隔）
          <input type="text" value={aliases} onChange={(e) => setAliases(e.target.value)} />
        </label>
        <label>
          误识（| 分隔）
          <input type="text" value={mis} onChange={(e) => setMis(e.target.value)} />
        </label>
        <label>
          一句话说明（≤40 字）
          <input
            type="text"
            value={draft.description}
            onChange={(e) => setDraft({ ...draft, description: e.target.value })}
          />
        </label>
        <label>
          项目标签（| 分隔）
          <input type="text" value={tags} onChange={(e) => setTags(e.target.value)} />
        </label>
        <label>
          语言
          <select
            value={draft.lang ?? "zh"}
            onChange={(e) => setDraft({ ...draft, lang: e.target.value })}
          >
            <option value="zh">中文</option>
            <option value="en">English</option>
          </select>
        </label>
        <label>
          隐私
          <select
            value={draft.privacy_scope}
            onChange={(e) =>
              setDraft({
                ...draft,
                privacy_scope: e.target.value as EntityCard["privacy_scope"],
              })
            }
          >
            <option value="global">全局</option>
            <option value="project_only">仅项目</option>
            <option value="never_cloud">不进云端润色</option>
          </select>
        </label>
        <div className="row">
          <button className="primary" disabled={busy || !draft.name.trim()} onClick={() => void save()}>
            保存
          </button>
          <button
            disabled={busy}
            onClick={() => {
              setDraft(emptyCard());
              setAliases("");
              setMis("");
              setTags("");
            }}
          >
            清空
          </button>
        </div>
        {message && <p className="result">{message}</p>}
      </article>

      <article className="card">
        <h2>词典</h2>
        <label>
          搜索
          <input
            type="text"
            value={search}
            placeholder="名称或别名"
            onChange={(e) => {
              setSearch(e.target.value);
              void load(e.target.value);
            }}
          />
        </label>
        <div className="row">
          <label>
            导入 CSV
            <input
              type="file"
              accept=".csv,text/csv"
              onChange={(e) => {
                const file = e.target.files?.[0];
                if (file) void onImport(file);
                e.target.value = "";
              }}
            />
          </label>
          <button disabled={busy} onClick={() => void onExport()}>
            导出 CSV
          </button>
        </div>
        {cards.length === 0 ? (
          <p className="muted">还没有词条。可手工添加，或导入 name,aliases,misrecognitions,…</p>
        ) : (
          <ul className="dict-list">
            {cards.map((card) => (
              <li key={card.id}>
                <strong>{card.name}</strong>
                <p className="muted">
                  {card.description || "（无说明）"}
                  {card.aliases.length
                    ? ` · ${card.aliases.map((a) => `${a.surface}(${a.kind === "misrecognition" ? "误识" : "别名"})`).join("、")}`
                    : ""}
                </p>
                <div className="row">
                  <button disabled={busy} onClick={() => edit(card)}>
                    编辑
                  </button>
                  <button className="danger" disabled={busy} onClick={() => void remove(card.id)}>
                    删除
                  </button>
                </div>
              </li>
            ))}
          </ul>
        )}
      </article>
    </section>
  );
}
