import { useEffect, useState } from "react";
import {
  api,
  duplicateMessage,
  listenKb,
  readCardError,
  type DuplicateHit,
  type EntityCard,
  type ImportReport,
} from "../../../api";
import { displayText, ensureOption, formatCount, formatError } from "../../../format";
import { aliasSurfaces, cardHits, misSurfaces, normalizeCards } from "../../../normalize";
import { Button } from "../../../ui/Button";
import { Chip } from "../../../ui/Chip";
import { EmptyState } from "../../../ui/EmptyState";
import { FileButton } from "../../../ui/FileButton";
import { Input } from "../../../ui/Input";
import { Select } from "../../../ui/Select";
import { Segmented } from "../../../ui/Segmented";
import { SettingsGroup, SettingsRow } from "../../../ui/Settings";
import { useToast } from "../../../ui/Toast";
import { useMedia } from "../../../ui/useMedia";
import { useApp } from "../state";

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
    .map((part) => part.trim())
    .filter((part) => part.length > 0 && part !== "undefined");
}

export function Dictionary() {
  const app = useApp();
  const toast = useToast();
  const narrow = useMedia("(max-width: 859px)");
  const [cards, setCards] = useState<EntityCard[]>([]);
  const [search, setSearch] = useState("");
  const [draft, setDraft] = useState<EntityCard>(emptyCard());
  const [aliases, setAliases] = useState("");
  const [mis, setMis] = useState("");
  const [tags, setTags] = useState("");
  const [dup, setDup] = useState<DuplicateHit | null>(null);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [drawer, setDrawer] = useState(false);

  async function load(q = search) {
    setCards(normalizeCards(await api.cards(q)));
  }

  useEffect(() => {
    void load("");
    let stop: () => void = () => {};
    void listenKb(() => {
      void load();
    }).then((unlisten) => {
      stop = unlisten;
    });
    return () => stop();
    // The dictionary list reloads itself; search is read from the latest closure on events.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const name = draft.name.trim();
    if (!name && !aliases.trim() && !mis.trim()) {
      setDup(null);
      return;
    }
    let cancelled = false;
    const timer = setTimeout(() => {
      void api
        .findDuplicateCard(draft.name, splitList(aliases), splitList(mis), editingId)
        .then((hit) => {
          if (cancelled) return;
          if (hit && editingId && hit.existing_id === editingId) setDup(null);
          else setDup(hit);
        })
        .catch(() => {
          if (!cancelled) setDup(null);
        });
    }, 150);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [draft.name, editingId, aliases, mis]);

  function edit(card: EntityCard) {
    const aliasesOnCard = card.aliases ?? [];
    setEditingId(card.id);
    setDup(null);
    setDraft({
      ...emptyCard(),
      ...card,
      description: card.description ?? "",
      project_tags: card.project_tags ?? [],
      links: card.links ?? [],
      aliases: aliasesOnCard,
    });
    setAliases(aliasSurfaces(card).join("|"));
    setMis(misSurfaces(card).join("|"));
    setTags((card.project_tags ?? []).join("|"));
    if (narrow) setDrawer(true);
  }

  function startNew() {
    setEditingId(null);
    setDup(null);
    setDraft(emptyCard());
    setAliases("");
    setMis("");
    setTags("");
    if (narrow) setDrawer(true);
  }

  async function openExisting(id: string) {
    const known = cards.find((card) => card.id === id);
    if (known) {
      edit(known);
      return;
    }
    const all = normalizeCards(await api.cards(""));
    setCards(all);
    const found = all.find((card) => card.id === id);
    if (found) edit(found);
    else toast("没有找到已有词条");
  }

  async function save() {
    setBusy(true);
    try {
      const card: EntityCard = {
        ...draft,
        id: editingId ?? draft.id,
        name: draft.name.trim(),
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
      toast(`已保存「${displayText(card.name, "词条")}」`);
      startNew();
      if (narrow) setDrawer(false);
      await load();
    } catch (err) {
      const parsed = readCardError(err);
      if (
        (parsed?.kind === "duplicate_card" || parsed?.kind === "duplicate_surface") &&
        parsed.existing_id !== editingId
      ) {
        setDup({
          existing_id: parsed.existing_id ?? "",
          name: parsed.name ?? "",
          surface: parsed.surface,
        });
      } else if (parsed?.existing_id && parsed.existing_id === editingId) {
        setDup(null);
      } else {
        toast(parsed?.message ? formatError(parsed.message) : formatError(err));
      }
    } finally {
      setBusy(false);
    }
  }

  async function remove(id: string) {
    if (!id) return;
    setBusy(true);
    try {
      await api.deleteCard(id);
      if (editingId === id || draft.id === id) startNew();
      await load();
    } catch (err) {
      toast(formatError(err));
    } finally {
      setBusy(false);
    }
  }

  async function onImport(file: File) {
    setBusy(true);
    try {
      const csv = await file.text();
      const report: ImportReport = await api.importCardsCsv(csv);
      const created = report.created ?? report.inserted ?? 0;
      const merged = report.merged ?? report.updated ?? 0;
      const skipped = report.skipped ?? 0;
      const firstError = report.errors?.[0];
      toast(
        `导入 新增 ${created} · 合并 ${merged} · 跳过 ${skipped}${firstError ? ` · ${firstError}` : ""}`,
      );
      await load();
    } catch (err) {
      toast(formatError(err));
    } finally {
      setBusy(false);
    }
  }

  async function onExport() {
    setBusy(true);
    try {
      const csv = await api.exportCardsCsv();
      const blob = new Blob([typeof csv === "string" ? csv : ""], { type: "text/csv;charset=utf-8" });
      const url = URL.createObjectURL(blob);
      const link = document.createElement("a");
      link.href = url;
      link.download = "smartvoice-cards.csv";
      link.click();
      URL.revokeObjectURL(url);
    } catch (err) {
      toast(formatError(err));
    } finally {
      setBusy(false);
    }
  }

  const dupMessage = dup ? duplicateMessage({ name: displayText(dup.name, "未命名"), surface: dup.surface }) : null;
  const langOptions = ensureOption(
    [
      { value: "zh", label: "中文" },
      { value: "en", label: "English" },
    ],
    draft.lang,
  );

  const editor = (
    <section className={narrow && drawer ? "card detail-panel is-drawer" : "card detail-panel"}>
      <div className="card-title">
        <h2>{editingId ? `编辑 · ${displayText(draft.name, "未命名")}` : "新建词条"}</h2>
      </div>
      <Input
        label="规范写法"
        value={draft.name}
        error={dupMessage}
        onChange={(name) => setDraft({ ...draft, name })}
      />
      {dup ? (
        <Button variant="ghost" onClick={() => void openExisting(dup.existing_id)}>
          打开编辑
        </Button>
      ) : null}
      <Input label="别名（| 分隔）" value={aliases} onChange={setAliases} />
      <Input label="常被听成（多个写法用 | 分隔）" value={mis} onChange={setMis} />
      <Input
        label="一句话说明（≤40 字）"
        value={draft.description}
        onChange={(description) => setDraft({ ...draft, description })}
      />
      <Input label="项目标签（| 分隔）" value={tags} onChange={setTags} />
      <Select
        label="语言"
        value={draft.lang ?? "zh"}
        options={langOptions}
        onChange={(lang) => setDraft({ ...draft, lang })}
      />
      <Select
        label="隐私"
        value={draft.privacy_scope}
        options={[
          { value: "global", label: "全局" },
          { value: "project_only", label: "仅项目" },
          { value: "never_cloud", label: "不进云端润色" },
        ]}
        onChange={(privacy) =>
          setDraft({ ...draft, privacy_scope: privacy as EntityCard["privacy_scope"] })
        }
      />
      <div className="editor-actions">
        <Button variant="primary" disabled={busy || !draft.name.trim() || dup !== null} onClick={() => void save()}>
          保存
        </Button>
        <Button
          disabled={busy}
          onClick={() => {
            startNew();
            if (narrow) setDrawer(false);
          }}
        >
          取消
        </Button>
        {editingId ? (
          <span className="spacer">
            <Button variant="danger-ghost" disabled={busy} onClick={() => void remove(editingId)}>
              删除
            </Button>
          </span>
        ) : null}
      </div>
    </section>
  );

  return (
    <>
      <header className="page-head">
        <h1>词典</h1>
        <p className="sub">专有名词知识库：精确匹配和拼音模糊匹配，高置信度时在本地替换</p>
      </header>
      <div className="toolbar">
        <Input plain value={search} onChange={(value) => { setSearch(value); void load(value); }} placeholder="搜索名称、别名或误识…" />
        <FileButton accept=".csv,text/csv" disabled={busy} onFile={(file) => void onImport(file)}>
          导入 CSV
        </FileButton>
        <Button disabled={busy} onClick={() => void onExport()}>
          导出
        </Button>
        <Button variant="primary" onClick={startNew}>
          ＋ 新建词条
        </Button>
      </div>
      <div className="master-detail">
        <section className="card list-card">
          {cards.length === 0 ? (
            <EmptyState title="还没有词条。可以手工添加，或导入 CSV。" action={<Button variant="primary" onClick={startNew}>新建词条</Button>} />
          ) : (
            cards.map((card) => {
              const aliasesOnCard = aliasSurfaces(card);
              const misOnCard = misSurfaces(card);
              const category = card.project_tags[0] ? displayText(card.project_tags[0], "未分类") : "未分类";
              return (
                <button
                  key={card.id}
                  type="button"
                  data-dict-row={card.id}
                  className={editingId === card.id ? "dict-row is-active" : "dict-row"}
                  onClick={() => edit(card)}
                >
                  <div className="list-main">
                    <div>
                      <span className="name">{displayText(card.name, "未命名")}</span>{" "}
                      {aliasesOnCard.map((alias) => (
                        <Chip key={alias}>{alias}</Chip>
                      ))}
                    </div>
                    <div className="list-meta">
                      误识：{misOnCard.length ? misOnCard.join(" · ") : "暂无"}
                    </div>
                  </div>
                  <div className="chips">
                    <Chip>{category}</Chip>
                    <Chip tone="accent">命中 {formatCount(cardHits(card))}</Chip>
                  </div>
                </button>
              );
            })
          )}
        </section>
        {narrow && drawer ? (
          <button type="button" className="drawer-backdrop is-open" aria-label="关闭编辑" onClick={() => setDrawer(false)} />
        ) : null}
        {narrow && !drawer ? null : editor}
      </div>
      {app.settings ? (
        <SettingsGroup label="高级">
          <SettingsRow
            title="说话中候选"
            hint="收集词典候选，不改最终文本。自动会在低端机上跳过。可以关成「关闭」。"
          >
            <Segmented
              ariaLabel="说话中候选"
              value={app.settings.kb_stream_phase_a}
              options={[
                { value: "auto", label: "自动" },
                { value: "always", label: "始终" },
                { value: "never", label: "关闭" },
              ]}
              onChange={(kb_stream_phase_a) => {
                const prev = app.settings;
                if (!prev) return;
                const next = { ...prev, kb_stream_phase_a };
                app.patchSettings({ kb_stream_phase_a });
                void api.saveSettings(next);
              }}
            />
          </SettingsRow>
        </SettingsGroup>
      ) : null}
    </>
  );
}
