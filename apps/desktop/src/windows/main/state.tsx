import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  api,
  inTauri,
  listenKb,
  listenOverlayPrefs,
  listenState,
  publishOverlayPrefs,
  type EntityCard,
  type HistoryRecord,
  type MicInfo,
  type ModelSpec,
  type ModelStatus,
  type Phase,
  type RetrievalLogEntry,
  type Settings,
} from "../../api";
import { formatError } from "../../format";
import { normalizeLogs, normalizeModelStatus } from "../../normalize";
import { applyTheme, themeLockedByQuery, watchSystemTheme } from "../../theme";
import { useToast } from "../../ui/Toast";

export type PageId = "home" | "history" | "dict" | "general" | "model" | "hotkey" | "adv";

const PAGES: PageId[] = ["home", "history", "dict", "general", "model", "hotkey", "adv"];

export function isPage(value: unknown): value is PageId {
  return typeof value === "string" && PAGES.includes(value as PageId);
}

export function pageFromLocation(): PageId {
  try {
    const value = new URLSearchParams(location.search).get("page");
    return isPage(value) ? value : "home";
  } catch {
    return "home";
  }
}

type AppStateValue = {
  ready: boolean;
  settings: Settings | null;
  patchSettings: (partial: Partial<Settings>) => void;
  saveSettings: () => Promise<void>;
  applyOverlay: (partial: Partial<Settings>, options?: { reset?: boolean }) => Promise<void>;
  busy: boolean;
  history: HistoryRecord[];
  logs: Record<string, RetrievalLogEntry[]>;
  ensureLogs: (id: string) => Promise<void>;
  cards: EntityCard[];
  mics: MicInfo[];
  models: ModelSpec[];
  keys: string[];
  phase: Phase;
  hotkeyOk: boolean;
  tauri: boolean;
  modelStatus: ModelStatus | null;
  lastText: string | null;
  refreshHistory: () => Promise<void>;
  toggleRecord: () => Promise<void>;
  downloadModel: () => Promise<void>;
  page: PageId;
  navigate: (page: PageId) => void;
};

const AppContext = createContext<AppStateValue | null>(null);

export function AppState({ children }: { children: ReactNode }) {
  const toast = useToast();
  const [ready, setReady] = useState(false);
  const [settings, setSettings] = useState<Settings | null>(null);
  const [busy, setBusy] = useState(false);
  const [history, setHistory] = useState<HistoryRecord[]>([]);
  const [logs, setLogs] = useState<Record<string, RetrievalLogEntry[]>>({});
  const [cards, setCards] = useState<EntityCard[]>([]);
  const [mics, setMics] = useState<MicInfo[]>([]);
  const [models, setModels] = useState<ModelSpec[]>([]);
  const [keys, setKeys] = useState<string[]>([]);
  const [phase, setPhase] = useState<Phase>({ kind: "idle" });
  const [hotkeyOk, setHotkeyOk] = useState(false);
  const [tauri, setTauri] = useState(false);
  const [modelStatus, setModelStatus] = useState<ModelStatus | null>(null);
  const [lastText, setLastText] = useState<string | null>(null);
  const [page, setPage] = useState<PageId>(pageFromLocation);

  const loadModel = useCallback(async () => {
    try {
      setModelStatus(normalizeModelStatus(await api.modelStatus()));
    } catch {
      setModelStatus(null);
    }
  }, []);

  const refreshHistory = useCallback(async () => {
    const [rows, cardRows] = await Promise.all([api.history(), api.cards()]);
    const pairs = await Promise.all(
      rows.slice(0, 20).map(async (item) => [item.id, await api.retrievalDebug(item.id)] as const),
    );
    setHistory(rows);
    setCards(cardRows);
    setLogs(Object.fromEntries(pairs));
  }, []);

  const loadSettings = useCallback(async () => {
    const [next, mic, mods, ks, st] = await Promise.all([
      api.settings(),
      api.mics(),
      api.models(),
      api.hotkeys(),
      api.phase(),
    ]);
    setSettings(next);
    if (!themeLockedByQuery()) applyTheme(next.theme);
    setMics(mic);
    setModels(mods);
    setKeys(ks);
    setPhase(st.phase);
    setHotkeyOk(st.hotkey_ok);
    if (st.last_text) setLastText(st.last_text);
  }, []);

  useEffect(() => {
    let stop = () => {};
    void inTauri().then(setTauri);
    void (async () => {
      await Promise.all([loadSettings(), refreshHistory(), loadModel()]);
      setReady(true);
    })();
    void listenState((state) => {
      setPhase(state.phase);
      setHotkeyOk(state.hotkey_ok);
      if (state.last_text) {
        setLastText(state.last_text);
        void refreshHistory();
      }
      if (state.error) toast(state.error);
    }).then((unlisten) => {
      stop = unlisten;
    });
    let stopKb = () => {};
    void listenKb(() => {
      void refreshHistory();
    }).then((unlisten) => {
      stopKb = unlisten;
    });
    return () => {
      stop();
      stopKb();
    };
  }, [loadModel, loadSettings, refreshHistory, toast]);

  useEffect(() => {
    return watchSystemTheme(() => {
      if (!themeLockedByQuery() && settings?.theme === "system") applyTheme("system");
    });
  }, [settings?.theme]);

  const patchSettings = useCallback((partial: Partial<Settings>) => {
    setSettings((prev) => (prev ? { ...prev, ...partial } : prev));
  }, []);

  const saveSettings = useCallback(async () => {
    if (!settings) return;
    setBusy(true);
    try {
      await api.saveSettings(settings);
      await publishOverlayPrefs(settings);
      toast("设置已保存");
      await loadSettings();
    } catch (err) {
      toast(formatError(err));
    } finally {
      setBusy(false);
    }
  }, [loadSettings, settings, toast]);

  const settingsRef = useRef(settings);
  settingsRef.current = settings;
  const applyOverlay = useCallback(
    async (partial: Partial<Settings>, options?: { reset?: boolean }) => {
      const prev = settingsRef.current;
      if (!prev) return;
      const next = { ...prev, ...partial };
      settingsRef.current = next;
      setSettings(next);
      try {
        await api.saveSettings(next);
        await publishOverlayPrefs(next, { reset: options?.reset });
      } catch (err) {
        toast(formatError(err));
      }
    },
    [toast],
  );

  useEffect(() => {
    let stop = () => {};
    void listenOverlayPrefs((prefs) => {
      setSettings((prev) =>
        prev
          ? {
              ...prev,
              overlay_enabled: prefs.overlay_enabled,
              overlay_show_idle: prefs.overlay_show_idle,
              overlay_locked: prefs.overlay_locked,
              overlay_positions: prefs.overlay_positions ?? prev.overlay_positions,
            }
          : prev,
      );
    }).then((unlisten) => {
      stop = unlisten;
    });
    return () => stop();
  }, []);

  const toggleRecord = useCallback(async () => {
    setBusy(true);
    try {
      if (phase.kind === "recording") await api.finish();
      else await api.begin();
      const state = await api.phase();
      setPhase(state.phase);
      setHotkeyOk(state.hotkey_ok);
      await refreshHistory();
    } catch (err) {
      toast(formatError(err));
    } finally {
      setBusy(false);
    }
  }, [phase.kind, refreshHistory, toast]);

  const downloadModel = useCallback(async () => {
    setBusy(true);
    try {
      const status = normalizeModelStatus(await api.ensureModel());
      setModelStatus(status);
      toast(status?.verified ? "模型已就绪" : status?.present ? "模型已下载" : "模型状态已更新");
    } catch (err) {
      toast(formatError(err));
    } finally {
      setBusy(false);
    }
  }, [toast]);

  const logsRef = useRef(logs);
  logsRef.current = logs;
  const ensureLogs = useCallback(async (id: string) => {
    if (logsRef.current[id]) return;
    const rows = normalizeLogs(await api.retrievalDebug(id).catch(() => []));
    setLogs((prev) => (prev[id] ? prev : { ...prev, [id]: rows }));
  }, []);

  const value = useMemo<AppStateValue>(
    () => ({
      ready,
      settings,
      patchSettings,
      saveSettings,
      applyOverlay,
      busy,
      history,
      logs,
      ensureLogs,
      cards,
      mics,
      models,
      keys,
      phase,
      hotkeyOk,
      tauri,
      modelStatus,
      lastText,
      refreshHistory,
      toggleRecord,
      downloadModel,
      page,
      navigate: setPage,
    }),
    [
      ready,
      settings,
      patchSettings,
      saveSettings,
      applyOverlay,
      busy,
      history,
      logs,
      ensureLogs,
      cards,
      mics,
      models,
      keys,
      phase,
      hotkeyOk,
      tauri,
      modelStatus,
      lastText,
      refreshHistory,
      toggleRecord,
      downloadModel,
      page,
    ],
  );

  return <AppContext.Provider value={value}>{children}</AppContext.Provider>;
}

export function useApp(): AppStateValue {
  const value = useContext(AppContext);
  if (!value) throw new Error("useApp 需要放在应用壳里");
  return value;
}
