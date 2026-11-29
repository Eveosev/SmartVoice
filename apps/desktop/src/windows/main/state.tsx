import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  api,
  inTauri,
  listenBackendStatus,
  listenKb,
  listenOverlayPrefs,
  listenState,
  publishOverlayPrefs,
  type BackendKindName,
  type BackendStateName,
  type BackendStatus,
  type EntityCard,
  type FallbackDecisionName,
  type HistoryRecord,
  type HotkeyStatus,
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

export type PageId = "home" | "history" | "dict" | "general" | "model" | "backend" | "hotkey" | "adv";

const PAGES: PageId[] = ["home", "history", "dict", "general", "model", "backend", "hotkey", "adv"];

export function isPage(value: unknown): value is PageId {
  return typeof value === "string" && PAGES.includes(value as PageId);
}

export function pageFromLocation(): PageId {
  try {
    const query = new URLSearchParams(location.search);
    const value = query.get("page");
    if (value === "model" && ["svc", "src", "dialog", "down"].some((key) => query.has(key))) return "backend";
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
  hotkeyNeedsAccess: boolean;
  hotkeyStatus: HotkeyStatus | null;
  tauri: boolean;
  modelStatus: ModelStatus | null;
  asrStatus: BackendStatus | null;
  decideFallback: (decision: FallbackDecisionName, remember: boolean) => Promise<void>;
  lastText: string | null;
  refreshHistory: () => Promise<void>;
  toggleRecord: () => Promise<void>;
  downloadModel: () => Promise<void>;
  page: PageId;
  navigate: (page: PageId) => void;
};

const AppContext = createContext<AppStateValue | null>(null);

function queryValue(name: string): string | null {
  try {
    return new URLSearchParams(location.search).get(name);
  } catch {
    return null;
  }
}

function previewState(): BackendStateName | null {
  if (queryValue("fallback") === "1") return "awaiting_fallback_confirm";
  switch (queryValue("dot")) {
    case "ready":
      return "ready";
    case "loading":
      return "loading";
    case "downloading":
      return "downloading";
    case "unavailable":
      return "unavailable";
    case "awaiting":
      return "awaiting_fallback_confirm";
    case "degraded":
      return "degraded_local";
    case "idle":
      return "idle_unloaded";
    case "unconfigured":
      return "unconfigured";
    default:
      return null;
  }
}

function previewKind(): BackendKindName {
  const value = queryValue("preview");
  if (value === "cloud" || value === "cloud_openai") return "cloud_openai";
  if (value === "whisper" || value === "whisper_inproc") return "whisper_inproc";
  if (previewState() === "ready" && !value) return "whisper_inproc";
  return "lan_server";
}

const previewAsrStatus: BackendStatus | null = (() => {
  const state = previewState();
  if (!state) return null;
  return {
    role: "asr",
    backend_id: "preview",
    kind: previewKind(),
    state,
    model: "whisper-1",
    progress: state === "downloading" ? 0.4 : null,
    eta_ms: null,
    eta_is_estimate: false,
    error:
      state === "ready" || state === "unconfigured" || state === "idle_unloaded"
        ? null
        : {
            code: "E_CONNECT",
            message_zh: "连接不上「局域网服务」（http://192.168.1.20:8000/v1）：connection refused",
            detail: "connection refused",
            actions: ["use_local_asr", "retry_later", "open_settings"],
          },
    retry_in_ms: null,
    fallback_active: state === "degraded_local",
    updated_at: "",
    seq: 1,
  };
})();

function previewLocked(): boolean {
  return previewAsrStatus != null;
}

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
  const [hotkeyNeedsAccess, setHotkeyNeedsAccess] = useState(false);
  const [hotkeyStatus, setHotkeyStatus] = useState<HotkeyStatus | null>(null);
  const [tauri, setTauri] = useState(false);
  const [modelStatus, setModelStatus] = useState<ModelStatus | null>(null);
  const [asrStatus, setAsrStatus] = useState<BackendStatus | null>(previewAsrStatus);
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
    const next = await api.settings();
    setSettings(next);
    if (!themeLockedByQuery()) applyTheme(next.theme);
  }, []);

  useEffect(() => {
    let stopped = false;
    let stop = () => {};
    void inTauri().then(setTauri);
    void loadSettings().then(() => { if (!stopped) setReady(true); });
    // Device discovery, model checks and history can finish after the window opens.
    void api.mics().then((rows) => { if (!stopped) setMics(rows); });
    void api.models().then((rows) => { if (!stopped) setModels(rows); });
    void api.hotkeys().then((rows) => { if (!stopped) setKeys(rows); });
    void refreshHistory();
    void loadModel();
    let receivedState = false;
    void api.phase().then((state) => {
      if (!stopped && !receivedState) {
        setPhase(state.phase);
        setHotkeyOk(state.hotkey_ok);
        if (state.last_text) setLastText(state.last_text);
      }
    });
    void listenState((state) => {
      if (stopped) return;
      receivedState = true;
      setPhase(state.phase);
      setHotkeyOk(state.hotkey_ok);
      if (state.last_text) {
        setLastText(state.last_text);
        void refreshHistory();
      }
      if (state.error) toast(state.error);
    }).then((unlisten) => {
      if (stopped) unlisten();
      else stop = unlisten;
    });
    let stopKb = () => {};
    void listenKb(() => {
      if (stopped) return;
      void refreshHistory();
    }).then((unlisten) => {
      if (stopped) unlisten();
      else stopKb = unlisten;
    });
    let stopBackend = () => {};
    void api.backendStatus("asr").then((rows) => {
      if (previewLocked()) return;
      const asr = rows.find((row) => row.role === "asr");
      if (asr) setAsrStatus(asr);
    });
    void listenBackendStatus((status) => {
      if (stopped || previewLocked() || status.role !== "asr") return;
      setAsrStatus(status);
    }).then((unlisten) => {
      if (stopped) unlisten();
      else stopBackend = unlisten;
    });
    return () => {
      stopped = true;
      stop();
      stopKb();
      stopBackend();
    };
  }, [loadModel, loadSettings, refreshHistory, toast]);

  useEffect(() => {
    if (!tauri || !navigator.platform.startsWith("Mac") || (page !== "home" && page !== "hotkey")) return;
    let active = true;
    const refresh = () => {
      void api.hotkeyStatus().then((status) => {
        if (active && status) {
          setHotkeyOk(status.listener === "listening");
          setHotkeyNeedsAccess(status.listener === "permission_required" || status.listener === "access_unconfirmed");
          setHotkeyStatus(status);
        }
      }).catch(() => {});
    };
    void refresh();
    const timer = window.setInterval(refresh, 2000);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [tauri, page]);

  useEffect(() => {
    if (!ready) return;
    const splash = document.getElementById("boot");
    if (!splash) return;
    let gone = false;
    const finish = () => {
      if (gone) return;
      gone = true;
      splash.remove();
    };
    splash.classList.add("is-done");
    const onEnd = (event: TransitionEvent) => {
      if (event.target === splash && event.propertyName === "opacity") finish();
    };
    splash.addEventListener("transitionend", onEnd);
    const timer = window.setTimeout(finish, 420);
    return () => {
      splash.removeEventListener("transitionend", onEnd);
      window.clearTimeout(timer);
    };
  }, [ready]);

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
    let stopped = false;
    let stop = () => {};
    void listenOverlayPrefs((prefs) => {
      if (stopped) return;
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
      if (stopped) unlisten();
      else stop = unlisten;
    });
    return () => {
      stopped = true;
      stop();
    };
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

  const decideFallback = useCallback(
    async (decision: FallbackDecisionName, remember: boolean) => {
      if (decision === "open_settings") setPage("backend");
      setBusy(true);
      try {
        await api.fallbackDecide(decision, remember);
        if (!previewLocked()) {
          const [next, rows] = await Promise.all([api.settings(), api.backendStatus("asr")]);
          setSettings(next);
          const asr = rows.find((row) => row.role === "asr");
          if (asr) setAsrStatus(asr);
        } else if (decision !== "open_settings") {
          setAsrStatus((prev) =>
            prev
              ? {
                  ...prev,
                  state: decision === "local" ? "degraded_local" : "unavailable",
                  error: null,
                }
              : prev,
          );
        }
        if (decision === "local") toast("已切到本地 whisper，结果在历史里");
        if (decision === "retry_later") toast("稍后再试，录音已保留");
      } catch (err) {
        toast(formatError(err));
      } finally {
        setBusy(false);
      }
    },
    [toast],
  );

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
      hotkeyOk: hotkeyStatus ? hotkeyStatus.listener === "listening" : hotkeyOk,
      hotkeyNeedsAccess,
      hotkeyStatus,
      tauri,
      modelStatus,
      asrStatus,
      decideFallback,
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
      hotkeyNeedsAccess,
      hotkeyStatus,
      tauri,
      modelStatus,
      asrStatus,
      decideFallback,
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
