import { useEffect, useMemo, useRef, useState } from "react";
import {
  api,
  listenEndpoints,
  listenModelDownload,
  listenOmniStatus,
  type BackendStatus,
  type CatalogModel,
  type DownloadSnap,
  type PartialDownload,
  type EndpointView,
  type HostInfo,
  type OmniStatus,
  type ServiceId,
  type Settings,
  type SourceId,
  type StoredEndpoint,
} from "../../../../api";
import { bindAsyncUnlisten } from "../../../../bindAsyncUnlisten";
import { formatError } from "../../../../format";
import { Switch } from "../../../../ui/Switch";
import { useToast } from "../../../../ui/Toast";
import { useApp } from "../../state";

const SESSION_KEY = "smartvoice.fallback-session";

/** Matches `default_device` in models/manifest.toml. Auto uses this label. */
const WHISPER_DEVICE_ROWS = [
  { id: "whisper-tiny", auto: "CPU" },
  { id: "whisper-base", auto: "CPU" },
  { id: "whisper-small", auto: "CPU" },
  { id: "whisper-large-v3-turbo", auto: "GPU" },
] as const;

const BLANK_HOST: HostInfo = {
  chip: "",
  mem_bytes: null,
  free_disk_bytes: null,
  accel: "",
  models_dir: "",
  arch: "",
  os: "",
  apple_silicon: false,
};

/** Last successful payload, so a second visit paints cards before the commands return. */
const pageCache: {
  catalog: CatalogModel[] | null;
  endpoints: EndpointView[] | null;
  host: HostInfo | null;
  statuses: BackendStatus[] | null;
} = {
  catalog: null,
  endpoints: null,
  host: null,
  statuses: null,
};

function queryValue(name: string): string | null {
  try {
    return new URLSearchParams(location.search).get(name);
  } catch {
    return null;
  }
}

function queryFlag(name: string): boolean {
  return queryValue(name) === "1";
}

function isService(value: string | null): value is ServiceId {
  return value === "asr" || value === "llm" || value === "tts";
}

function isSource(value: string | null): value is SourceId {
  return value === "local" || value === "lan" || value === "cloud";
}

function sourceOf(settings: Settings, service: ServiceId): SourceId {
  if (service === "tts") return "local";
  const kind = service === "llm" ? settings.llm_backend : settings.asr_backend;
  if (kind === "lan_server") return "lan";
  if (kind === "cloud_openai") return "cloud";
  return "local";
}

function formatBytes(bytes?: number | null): string {
  if (!bytes || bytes <= 0) return "";
  const gb = bytes / 1024 ** 3;
  if (gb >= 1) {
    const rounded = Math.round(gb * 10) / 10;
    return `${Number.isInteger(rounded) ? rounded.toFixed(0) : rounded.toFixed(1)} GB`;
  }
  return `${Math.max(1, Math.round(bytes / 1024 ** 2))} MB`;
}

function memLabel(value?: number | null): string {
  if (value == null || !Number.isFinite(value)) return "";
  const rounded = Math.round(value * 10) / 10;
  const text = Number.isInteger(rounded) ? String(rounded) : rounded.toFixed(1);
  return `建议 ${text} GB 内存`;
}

function metaLine(model: CatalogModel): string {
  return [formatBytes(model.size_bytes), memLabel(model.min_mem_gb), model.lang_label].filter(Boolean).join(" · ");
}

function gb(bytes?: number | null): string {
  if (!bytes || bytes <= 0) return "—";
  return `${Math.round(bytes / 1024 ** 3)} GB`;
}

function shortPath(path: string): string {
  if (!path) return "—";
  const home = path.replace(/^\/(?:home|Users)\/[^/]+/, "~");
  if (home.length <= 28) return home;
  const parts = home.split("/").filter(Boolean);
  return `~/…/${parts.slice(-2).join("/")}`;
}

function localUrl(service: ServiceId, settings: Settings, omni: OmniStatus | null): string {
  if (service === "llm" && settings.llm_base_url.startsWith("http://127.0.0.1")) return settings.llm_base_url;
  if (service === "llm") return "http://127.0.0.1:8081/v1";
  if (service === "tts") return "http://127.0.0.1:8082/v1";
  if (settings.local_omni_enabled && settings.asr_backend === "mlx_sidecar") {
    return omni?.endpoint || "等待分配端口";
  }
  return "http://127.0.0.1:8080/v1";
}

function applySnap(model: CatalogModel, snap?: DownloadSnap): CatalogModel {
  if (!snap) return model;
  return {
    ...model,
    download_state: snap.state,
    download_bytes: snap.bytes,
    download_total: snap.total,
    download_bps: snap.bps,
    download_error: snap.error,
    present: snap.state === "done" ? true : model.present,
    verified: snap.state === "done" ? true : model.verified,
  };
}

function IconCopy() {
  return (
    <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden>
      <rect x="5.5" y="5.5" width="7" height="7" rx="1.4" />
      <path d="M10.5 5.5V4.2A1.2 1.2 0 0 0 9.3 3H4.2A1.2 1.2 0 0 0 3 4.2v5.1a1.2 1.2 0 0 0 1.2 1.2h1.3" />
    </svg>
  );
}

function IconPlay() {
  return (
    <svg viewBox="0 0 16 16" aria-hidden>
      <path d="M5.2 3.6v8.8l7-4.4-7-4.4Z" fill="currentColor" />
    </svg>
  );
}

function IconDown() {
  return (
    <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" aria-hidden>
      <path d="M8 3v7" />
      <path d="M5.2 7.6 8 10.4 10.8 7.6" />
      <path d="M3.5 13h9" />
    </svg>
  );
}

function IconRefresh() {
  return (
    <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" aria-hidden>
      <path d="M13 8a5 5 0 1 1-1.4-3.4" />
      <path d="M13 3.2V6H10.2" />
    </svg>
  );
}

function SkeletonGrid({ label }: { label: string }) {
  return (
    <div className="m-grid" aria-busy="true" aria-label={label}>
      <div className="m-skel" aria-hidden>
        <b />
        <span />
        <span />
      </div>
      <div className="m-skel" aria-hidden>
        <b />
        <span />
        <span />
      </div>
      <div className="m-skel" aria-hidden>
        <b />
        <span />
        <span />
      </div>
    </div>
  );
}

function secretCopy(endpoint: EndpointView): string {
  if (endpoint.secret_known === false) return "…";
  return endpoint.secret_hint || (endpoint.secret_set ? "••••" : "未设置");
}

function IconTrash() {
  return (
    <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" aria-hidden>
      <path d="M3.5 4.5h9" />
      <path d="M6.2 4.5V3.4h3.6v1.1" />
      <path d="M4.6 4.5l.6 8.2h5.6l.6-8.2" />
    </svg>
  );
}

export function ModelBackend() {
  const app = useApp();
  const toast = useToast();
  const settings = app.settings;
  const lockedService = queryValue("svc");
  const lockedSource = queryValue("src");
  const [service, setService] = useState<ServiceId>(isService(lockedService) ? lockedService : "asr");
  const [source, setSource] = useState<SourceId>(isSource(lockedSource) ? lockedSource : "local");
  const [catalog, setCatalog] = useState<CatalogModel[] | null>(pageCache.catalog);
  const [endpoints, setEndpoints] = useState<EndpointView[] | null>(pageCache.endpoints);
  const [host, setHost] = useState<HostInfo | null>(pageCache.host);
  const [statuses, setStatuses] = useState<BackendStatus[]>(pageCache.statuses ?? []);
  const [snaps, setSnaps] = useState<Record<string, DownloadSnap>>({});
  const [dialog, setDialog] = useState(queryFlag("dialog"));
  const [rememberSession, setRememberSession] = useState(false);
  const [editor, setEditor] = useState<StoredEndpoint | null>(null);
  const [secretDraft, setSecretDraft] = useState("");
  const [pendingDelete, setPendingDelete] = useState<{ kind: "model" | "endpoint"; id: string; name: string } | null>(
    null,
  );
  const [partials, setPartials] = useState<PartialDownload[]>([]);
  const [ready, setReady] = useState(pageCache.catalog !== null);
  const [omni, setOmni] = useState<OmniStatus | null>(null);
  const askedFallback = useRef(queryFlag("dialog"));
  const patchSettings = app.patchSettings;

  const reload = (includeSettings = true) => {
    const catalogP = api.modelCatalog().then((rows) => {
      pageCache.catalog = rows;
      setCatalog(rows);
      setReady(true);
    });
    const endsP = api.endpoints(null).then((rows) => {
      pageCache.endpoints = rows;
      setEndpoints(rows);
    });
    const hostP = api.hostInfo().then((info) => {
      const next = info ?? BLANK_HOST;
      pageCache.host = next;
      setHost(next);
    });
    const statusP = api.backendStatus(null).then((rows) => {
      pageCache.statuses = rows;
      setStatuses(rows);
    });
    const partialsP = api.partialDownloads().then(setPartials);
    const omniP = api.omniStatus().then(setOmni);
    const settingsP = includeSettings
      ? api.settings().then((next) => {
          patchSettings(next);
        })
      : Promise.resolve();
    return Promise.all([catalogP, endsP, hostP, statusP, partialsP, omniP, settingsP]);
  };

  useEffect(() => {
    let stopDownload = () => {};
    let stopEndpoints = () => {};
    void reload(false);
    void listenModelDownload((snap) => {
      setSnaps((prev) => ({ ...prev, [snap.id]: snap }));
      if (snap.state === "done" || snap.state === "error" || snap.state === "paused") {
        void api.modelCatalog().then((rows) => {
          pageCache.catalog = rows;
          setCatalog(rows);
          setReady(true);
        });
      }
    }).then((unlisten) => {
      stopDownload = unlisten;
    });
    void listenEndpoints((rows) => {
      pageCache.endpoints = rows;
      setEndpoints(rows);
    }).then((unlisten) => {
      stopEndpoints = unlisten;
    });
    return () => {
      stopDownload();
      stopEndpoints();
    };
    // First paint must not wait on these commands. Mutations call reload() themselves.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (!settings || lockedSource) return;
    setSource(sourceOf(settings, service));
  }, [settings, service, lockedSource]);

  const omniActive =
    service === "asr" &&
    source === "local" &&
    Boolean(settings?.local_omni_enabled) &&
    settings?.asr_backend === "mlx_sidecar";

  useEffect(() => {
    return bindAsyncUnlisten(() =>
      listenOmniStatus((snap) => {
        setOmni((prev) => {
          if (prev?.phase !== snap.phase || prev?.endpoint !== snap.endpoint) {
            void api.modelCatalog().then((rows) => {
              pageCache.catalog = rows;
              setCatalog(rows);
            });
          }
          return snap;
        });
      }),
    );
  }, []);

  useEffect(() => {
    if (!omniActive) return;
    const timer = window.setInterval(() => {
      void api.omniStatus().then((snap) => {
        setOmni((prev) => {
          if (prev?.phase !== snap.phase) {
            void api.modelCatalog().then((rows) => {
              pageCache.catalog = rows;
              setCatalog(rows);
            });
          }
          return snap;
        });
      });
    }, 1000);
    return () => window.clearInterval(timer);
  }, [omniActive]);

  const catalogPending = catalog === null;
  const endpointsPending = endpoints === null;
  const models = useMemo(
    () => (catalog ?? []).filter((row) => row.service === service).map((row) => applySnap(row, snaps[row.id])),
    [catalog, service, snaps],
  );
  const downloaded = models.filter((row) => row.present || row.running);
  const available = models.filter((row) => !row.present && !row.running);
  const serviceEndpoints = (endpoints ?? []).filter((row) => row.service === service);
  const primary = serviceEndpoints.find((row) => row.primary) ?? serviceEndpoints[0] ?? null;
  const roleStatus = statuses.find((row) => row.role === (service === "llm" ? "llm" : "asr")) ?? null;
  const unreachable =
    source !== "local" &&
    service !== "tts" &&
    (queryFlag("down") ||
      roleStatus?.state === "unavailable" ||
      roleStatus?.state === "awaiting_fallback_confirm");

  useEffect(() => {
    if (service !== "asr" || source === "local") return;
    if (roleStatus?.state !== "awaiting_fallback_confirm") {
      askedFallback.current = false;
      return;
    }
    const choice = sessionStorage.getItem(SESSION_KEY);
    if (choice === "local") {
      void app.decideFallback("local", false);
      return;
    }
    if (choice === "retry" || askedFallback.current) return;
    askedFallback.current = true;
    setDialog(true);
  }, [app, roleStatus?.state, service, source]);

  if (!settings) {
    return (
      <div className="models-page" data-models-ready="0">
        <aside className="models-side" />
        <section className="models-main">
          <SkeletonGrid label="正在打开模型与后端" />
        </section>
      </div>
    );
  }

  const commit = async (partial: Partial<Settings>) => {
    const next = { ...settings, ...partial };
    app.patchSettings(partial);
    try {
      await api.saveSettings(next);
    } catch (err) {
      toast(formatError(err));
    }
  };

  const chooseSource = (next: SourceId) => {
    setSource(next);
    if (service === "tts") return;
    if (service === "llm") {
      const llm_backend = next === "lan" ? "lan_server" : next === "cloud" ? "cloud_openai" : "ollama";
      void commit({ llm_backend, llm_enabled: next === "local" ? settings.llm_enabled : true });
      return;
    }
    const asr_backend =
      next === "lan"
        ? "lan_server"
        : next === "cloud"
          ? "cloud_openai"
          : settings.local_omni_enabled || settings.asr_backend === "mlx_sidecar"
            ? "mlx_sidecar"
            : models.some((row) => row.id === settings.model_id && row.engine === "sherpa-onnx") ? "sherpa_onnx" : "whisper_inproc";
    void commit({ asr_backend });
  };

  const run = async (work: () => Promise<unknown>, ok?: string) => {
    try {
      await work();
      if (ok) toast(ok);
      await reload();
    } catch (err) {
      toast(formatError(err));
    }
  };

  const enabled = service === "asr" ? settings.asr_enabled : service === "llm" ? settings.llm_enabled : settings.tts_enabled;
  const warmup = service === "asr" ? settings.asr_warmup : service === "llm" ? settings.llm_warmup : false;
  const running = models.find((row) => row.running);
  const fallback = models.find((row) => row.is_fallback) ?? downloaded[0] ?? null;
  const remoteUrl = source === "local" || service === "tts" ? localUrl(service, settings, omni) : primary?.base_url || "—";
  const engine =
    omniActive && omni?.phase === "ready"
      ? "sglang-omni"
      : running?.engine || (service === "asr" && source === "local" ? "whisper.cpp" : "");
  const statusTitle = omniActive
    ? omniPhaseCopy(omni?.phase)
    : statusCopy(service, source, unreachable, Boolean(running));
  const sentence = omniActive
    ? omniSentence(omni)
    : sentenceCopy(service, source, unreachable, running, primary, roleStatus);

  const saveEndpoint = async () => {
    if (!editor) return;
    await run(async () => {
      const saved = await api.upsertEndpoint(editor);
      if (secretDraft.trim()) await api.setEndpointSecret(saved.id, secretDraft.trim());
      setEditor(null);
      setSecretDraft("");
    }, "端点已保存");
  };

  return (
    <div className="models-page" data-models-ready={ready ? "1" : "0"}>
      <aside className="models-side">
        <div className="models-kicker">后端来源</div>
        <div className="m-seg" role="radiogroup" aria-label="后端来源">
          {(
            [
              ["local", "本机"],
              ["lan", "局域网"],
              ["cloud", "云端"],
            ] as const
          ).map(([value, label]) => (
              <button
              key={value}
              type="button"
              role="radio"
              className={source === value ? "is-on" : ""}
              aria-checked={source === value}
              disabled={service === "tts" && value !== "local"}
              onClick={() => chooseSource(value)}
            >
              {label}
            </button>
          ))}
        </div>
        <div className="models-kicker">服务状态</div>
        <div className="models-status">
          <b>
            <i className={`dot ${statusTitle.tone}`} />
            {statusTitle.label}
          </b>
          <p>
            {service === "tts"
              ? "—"
              : source === "local"
                ? `${running?.display_name || "未选择模型"}${engine ? ` · ${engineLabel(engine)}` : ""}`
                : primary?.name || "还没有端点"}
          </p>
        </div>
        {!(source === "local" && service === "asr" && settings.asr_backend === "sherpa_onnx") && (
          <>
            <div className="models-kicker">OpenAI 兼容接口</div>
            <div className="models-url">
              <span>{remoteUrl}</span>
              <button
                type="button"
                className="m-copy"
                aria-label="复制接口地址"
                onClick={() => {
                  void navigator.clipboard?.writeText(remoteUrl).then(
                    () => toast("已复制接口地址"),
                    () => toast("复制失败"),
                  );
                }}
              >
                <IconCopy />
              </button>
            </div>
            <p className="models-note">{endpointNote(service, source, omniActive, omni?.endpoint || "")}</p>
          </>
        )}
        {source === "local" || service === "tts" ? (
          <>
            <div className="models-kicker">本机</div>
            <div className="models-kv">
              芯片<b>{host ? host.chip || "—" : <i className="m-skel-line" />}</b>
            </div>
            <div className="models-kv">
              内存<b>{host ? gb(host.mem_bytes) : <i className="m-skel-line" />}</b>
            </div>
            <div className="models-kv">
              可用空间<b>{host ? gb(host.free_disk_bytes) : <i className="m-skel-line" />}</b>
            </div>
            <div className="models-kv">
              加速<b>{host ? accelLabel(host) : <i className="m-skel-line" />}</b>
            </div>
            <div className="models-kv">
              模型目录<span className="path">{shortPath(host?.models_dir || settings.models_dir || "")}</span>
            </div>
          </>
        ) : (
          <>
            <div className="models-kicker">本机兜底</div>
            <div className="models-kv">
              兜底模型<b>{fallback?.display_name || settings.fallback_model}</b>
            </div>
            <div className="models-kv">
              切换方式<b>{settings.fallback_policy === "always" ? "自动" : settings.fallback_policy === "never" ? "不切换" : "需确认"}</b>
            </div>
            <div className="models-kv">
              就绪<b>{fallback?.present ? "已下载" : "未下载"}</b>
            </div>
          </>
        )}
        <div className="models-kicker">开关</div>
        <div className="models-kv">
          启用{service === "asr" ? "识别服务" : service === "llm" ? "润色" : "朗读回放"}
          <Switch
            label={service === "asr" ? "启用识别服务" : service === "llm" ? "启用润色" : "启用朗读回放"}
            checked={enabled}
            disabled={service === "tts"}
            onChange={(value) => {
              if (service === "asr") void commit({ asr_enabled: value });
              else if (service === "llm") void commit({ llm_enabled: value });
              else void commit({ tts_enabled: value });
            }}
          />
        </div>
        <div className="models-kv">
          启动时预热
          <Switch
            label="启动时预热"
            checked={warmup}
            disabled={service === "tts"}
            onChange={(value) => {
              if (service === "asr") void commit({ asr_warmup: value });
              else void commit({ llm_warmup: value });
            }}
          />
        </div>
        {service === "asr" && source === "local" ? (
          <>
            <div className="models-kv">
              本机 sglang-omni
              <Switch
                label="本机 sglang-omni"
                checked={settings.local_omni_enabled && settings.asr_backend === "mlx_sidecar"}
                onChange={(value) => {
                  const partial: Partial<Settings> = value
                    ? {
                        local_omni_enabled: true,
                        local_omni_model: settings.local_omni_model || "qwen3-asr-0.6b-q4",
                        asr_backend: "mlx_sidecar",
                        asr_enabled: true,
                      }
                    : {
                        local_omni_enabled: false,
                        asr_backend: settings.asr_backend === "mlx_sidecar" ? "whisper_inproc" : settings.asr_backend,
                      };
                  void commit(partial).then(() => reload());
                }}
              />
            </div>
            {settings.local_omni_enabled ? (
              <label className="models-field">
                空闲自动卸载
                <select
                  className="select"
                  aria-label="空闲自动卸载"
                  value={String(settings.omni_idle_unload_secs)}
                  onChange={(event) =>
                    void commit({
                      omni_idle_unload_secs: Number(event.target.value) || 0,
                    })
                  }
                >
                  <option value="0">不自动卸载</option>
                  <option value="300">空闲 5 分钟</option>
                  <option value="600">空闲 10 分钟</option>
                  <option value="1800">空闲 30 分钟</option>
                </select>
                <small>长时间未听写时自动停止本地 sglang-omni 子进程以释放统一内存。</small>
              </label>
            ) : null}
          </>
        ) : null}
        {service === "asr" ? (
          <label className="models-field">
            草稿模型
            <select
              className="select"
              aria-label="草稿模型"
              value={settings.stream_draft_model}
              onChange={(event) => void commit({ stream_draft_model: event.target.value })}
            >
              <option value="whisper-tiny">whisper-tiny</option>
              <option value="whisper-base">whisper-base</option>
              <option value="whisper-small">whisper-small</option>
              <option value="whisper-large-v3-turbo">whisper-large-v3-turbo</option>
            </select>
            <small>只给 whisper 备选路径。第一次打开边说边出字时再下载。</small>
          </label>
        ) : null}
        {service === "asr"
          ? WHISPER_DEVICE_ROWS.map((row) => {
              const choice = settings.model_devices[row.id] ?? "auto";
              return (
                <label className="models-field" key={row.id}>
                  {row.id} 设备
                  <select
                    className="select"
                    aria-label={`${row.id} 设备`}
                    value={choice}
                    onChange={(event) => {
                      const next = event.target.value as "auto" | "cpu" | "gpu";
                      void commit({
                        model_devices: { ...settings.model_devices, [row.id]: next },
                      });
                    }}
                  >
                    <option value="auto">自动（{row.auto}）</option>
                    <option value="cpu">CPU</option>
                    <option value="gpu">GPU</option>
                  </select>
                </label>
              );
            })
          : null}
        {service === "llm" ? (
          <label className="models-field">
            润色时机
            <select
              className="select"
              aria-label="润色时机"
              value={settings.polish_mode}
              onChange={(event) =>
                void commit({
                  polish_mode: event.target.value as Settings["polish_mode"],
                })
              }
            >
              <option value="end_only">松手后一次</option>
              <option value="debounce">停顿预览</option>
              <option value="off">不润色</option>
            </select>
            <small>总开关仍是上面的「启用润色」。停顿预览先记住，这一轮还不跑。</small>
          </label>
        ) : null}
      </aside>
      <section className="models-main">
        <div className="models-top">
          <h1>端点与服务</h1>
          <div className="m-seg svc" role="radiogroup" aria-label="服务">
            {(
              [
                ["asr", "ASR 识别"],
                ["llm", "LLM 润色"],
                ["tts", "TTS 朗读"],
              ] as const
            ).map(([value, label]) => (
              <button
                key={value}
                type="button"
                role="radio"
                className={service === value ? "is-on" : ""}
                aria-checked={service === value}
                onClick={() => setService(value)}
              >
                {label}
                {value === "tts" ? <i className="m-plan-tag">规划中</i> : null}
              </button>
            ))}
          </div>
        </div>
        <p className="models-sub">{sentence}</p>
        {service === "tts" ? (
          <div className="m-plan">
            <strong>规划中</strong> · TTS 还没有接入产品。这里只示意卡片布局，按钮全部置灰；接入后会用同一套 OpenAI 兼容 /v1/audio/speech 接口。
          </div>
        ) : null}
        {unreachable ? (
          <div className="m-banner">
            <i className="dot bad" />
            <div>
              <strong>{source === "cloud" ? "云端服务不可达" : "局域网服务不可达"}</strong>
              <br />
              {roleStatus?.error?.message_zh ||
                `${primary?.base_url || "端点"} 连接超时。听写已暂停，不会自动切换。`}
            </div>
            <div className="m-btns">
              <button type="button" className="m-btn" onClick={() => void run(() => api.retryBackend(service === "llm" ? "llm" : "asr"), "正在重试")}>
                重试
              </button>
              <button type="button" className="m-btn is-primary" onClick={() => setDialog(true)}>
                切到本机兜底…
              </button>
            </div>
          </div>
        ) : null}
        {partials.length ? (
          <div className="m-banner is-note">
            <div>
              <strong>发现未完成下载</strong>
              <br />
              {partials.length} 个 .part 文件还在模型目录里。应用不会自动删除它们。
            </div>
            <div className="m-btns">
              <button
                type="button"
                className="m-btn"
                onClick={() => void run(() => api.clearPartialDownloads(), "已清理未完成下载")}
              >
                清理
              </button>
            </div>
          </div>
        ) : null}
        {service === "tts" || source === "local" ? (
          <>
            <div className="m-group">
              已下载 {catalogPending ? <small>…</small> : <small>{downloaded.length}</small>}
            </div>
            {catalogPending ? (
              <SkeletonGrid label="正在加载已下载模型" />
            ) : downloaded.length ? (
              <div className="m-grid">
                {downloaded.map((model) => (
                  <ModelCard
                    key={model.id}
                    model={model}
                    planned={service === "tts"}
                    onStart={() => void run(() => api.startModel(model.id), "正在启动")}
                    onStop={() => void run(() => api.stopModel(model.id), "已停止")}
                    onReload={() => void run(() => api.reloadModel(model.id), "正在重新加载")}
                    onDefault={() => void run(() => api.setDefaultModel(service, model.id), "已设为默认")}
                    onDownload={() => void run(() => api.downloadModel(model.id))}
                    onPause={() => void run(() => api.pauseDownload(model.id), "已暂停")}
                    onVerify={() => void run(() => api.verifyModel(model.id), model.verified ? "校验通过" : "已校验")}
                    onDelete={() => setPendingDelete({ kind: "model", id: model.id, name: model.display_name })}
                  />
                ))}
              </div>
            ) : (
              <div className="m-empty">还没有已下载的模型。</div>
            )}
            <div className="m-group">
              可下载 {catalogPending ? <small>…</small> : <small>{available.length}</small>}
            </div>
            {catalogPending ? (
              <SkeletonGrid label="正在加载可下载模型" />
            ) : (
              <div className="m-grid">
              {available.map((model) => (
                <ModelCard
                  key={model.id}
                  model={model}
                  planned={service === "tts" || model.planned}
                  onStart={() => void run(() => api.startModel(model.id))}
                  onStop={() => void run(() => api.stopModel(model.id))}
                  onReload={() => void run(() => api.reloadModel(model.id))}
                  onDefault={() => void run(() => api.setDefaultModel(service, model.id))}
                  onDownload={() => void run(() => api.downloadModel(model.id))}
                  onPause={() => void run(() => api.pauseDownload(model.id))}
                  onVerify={() => void run(() => api.verifyModel(model.id))}
                  onDelete={() => setPendingDelete({ kind: "model", id: model.id, name: model.display_name })}
                />
              ))}
            </div>
            )}
            {service === "llm" ? (
              <>
                <div className="m-group">
                  远程服务 <small>1</small>
                </div>
                <div className="m-grid">
                  <article className="m-card">
                    <div className="m-head">
                      <span className="m-name">远程 OpenAI 兼容</span>
                      <span className="m-var">局域网 / 云端</span>
                    </div>
                    <p className="m-meta">在「局域网 / 云端」中配置 · 任意兼容 /v1/chat/completions 的服务</p>
                    <div className="m-chips">
                      {["润色", "翻译", "指令模式"].map((chip) => (
                        <span key={chip} className="m-chip">
                          {chip}
                        </span>
                      ))}
                    </div>
                    <div className="m-act">
                      <button type="button" className="m-btn" onClick={() => chooseSource("lan")}>
                        + 添加端点
                      </button>
                    </div>
                  </article>
                </div>
              </>
            ) : null}
          </>
        ) : (
          <>
            <div className="m-group">
              主用端点 {endpointsPending ? <small>…</small> : <small>{serviceEndpoints.length}</small>}
            </div>
            {endpointsPending ? (
              <SkeletonGrid label="正在加载端点" />
            ) : serviceEndpoints.length ? (
              <div className="m-grid">
                {serviceEndpoints.map((endpoint) => (
                  <EndpointCard
                    key={endpoint.id}
                    endpoint={endpoint}
                    down={Boolean(unreachable && endpoint.primary && source === endpoint.kind)}
                    onTest={() => void run(() => api.testEndpoint(endpoint.id), "连接测试完成")}
                    onEdit={() => {
                      setSecretDraft("");
                      setEditor(endpoint);
                    }}
                    onPrimary={() => void run(() => api.upsertEndpoint({ ...endpoint, primary: true }), "已设为主用")}
                    onDelete={() => setPendingDelete({ kind: "endpoint", id: endpoint.id, name: endpoint.name })}
                  />
                ))}
              </div>
            ) : (
              <div className="m-empty">还没有{source === "cloud" ? "云端" : "局域网"}端点。</div>
            )}
            <div className="m-act" style={{ marginTop: 10 }}>
              <button
                type="button"
                className="m-btn"
                onClick={() => {
                  setSecretDraft("");
                  setEditor({
                    id: "",
                    service,
                    kind: source === "cloud" ? "cloud" : "lan",
                    name: "",
                    base_url: source === "cloud" ? "https://" : "http://",
                    auth: source === "cloud" ? "api_key" : "lan_token",
                    remote_model: "",
                    primary: serviceEndpoints.length === 0,
                  });
                }}
              >
                + 添加端点
              </button>
            </div>
            <div className="m-group">
              本机兜底 <small>{fallback ? 1 : 0}</small>
            </div>
            <div className="m-grid">
              {catalogPending ? (
                <div className="m-skel" aria-busy="true" aria-label="正在加载兜底模型">
                  <b />
                  <span />
                  <span />
                </div>
              ) : fallback ? (
                <ModelCard
                  model={{ ...fallback, running: false }}
                  planned={false}
                  onStart={() => void run(() => api.startModel(fallback.id))}
                  onStop={() => void run(() => api.stopModel(fallback.id))}
                  onReload={() => void run(() => api.reloadModel(fallback.id))}
                  onDefault={() => void run(() => api.setDefaultModel(service, fallback.id))}
                  onDownload={() => void run(() => api.downloadModel(fallback.id))}
                  onPause={() => void run(() => api.pauseDownload(fallback.id))}
                  onVerify={() => void run(() => api.verifyModel(fallback.id))}
                  onDelete={() => setPendingDelete({ kind: "model", id: fallback.id, name: fallback.display_name })}
                />
              ) : (
                <div className="m-empty">还没有本机兜底模型。</div>
              )}
              <article className="m-card">
                <div className="m-head">
                  <span className="m-name">兜底策略</span>
                </div>
                <p className="m-meta">主用端点不可达时：</p>
                <div className="m-seg" role="radiogroup" aria-label="兜底策略">
                  {(
                    [
                      ["ask", "先问我"],
                      ["always", "自动切换"],
                      ["never", "不切换"],
                    ] as const
                  ).map(([value, label]) => (
                    <button
                      key={value}
                      type="button"
                      role="radio"
                      className={settings.fallback_policy === value ? "is-on" : ""}
                      aria-checked={settings.fallback_policy === value}
                      onClick={() => void commit({ fallback_policy: value })}
                    >
                      {label}
                    </button>
                  ))}
                </div>
                <p className="m-meta">默认「先问我」。自动切换会直接用本机兜底，直到你切回主用端点。</p>
              </article>
            </div>
          </>
        )}
      </section>
      {dialog && service === "asr" ? (
        <div className="m-mask">
          <div className="m-dialog" role="dialog" aria-modal="true" aria-labelledby="fallback-title">
            <h3 id="fallback-title">切到本机兜底识别？</h3>
            <p>
              {source === "cloud" ? "云端" : "局域网"} ASR 服务（{hostOf(primary?.base_url)}）现在连不上。本次听写可以改用本机的{" "}
              <b>{fallback?.display_name || settings.fallback_model}</b>
              ，速度和准确率可能不如原来的 {primary?.remote_model || "远端模型"}。
            </p>
            <p className="m-meta">音频只在本机处理，不会上传。</p>
            <label className="m-check">
              <input
                type="checkbox"
                checked={rememberSession}
                onChange={(event) => setRememberSession(event.target.checked)}
              />
              本次会话不再询问
            </label>
            <div className="m-row">
              <button
                type="button"
                className="m-btn is-ghost"
                onClick={() => {
                  if (rememberSession) sessionStorage.setItem(SESSION_KEY, "retry");
                  setDialog(false);
                  void app.decideFallback("retry_later", false);
                }}
              >
                取消听写
              </button>
              <button
                type="button"
                className="m-btn"
                onClick={() => {
                  setDialog(false);
                  void run(() => api.retryBackend("asr"), "正在重试局域网");
                }}
              >
                重试局域网
              </button>
              <button
                type="button"
                className="m-btn is-primary"
                onClick={() => {
                  if (rememberSession) sessionStorage.setItem(SESSION_KEY, "local");
                  setDialog(false);
                  void app.decideFallback("local", false);
                }}
              >
                用本机兜底
              </button>
            </div>
          </div>
        </div>
      ) : null}
      {editor ? (
        <div className="m-mask">
          <div className="m-dialog" role="dialog" aria-modal="true" aria-labelledby="endpoint-title">
            <h3 id="endpoint-title">{editor.id ? "编辑端点" : "添加端点"}</h3>
            <div className="m-form">
              <label>
                名称
                <input value={editor.name} onChange={(event) => setEditor({ ...editor, name: event.target.value })} />
              </label>
              <label>
                地址
                <input
                  value={editor.base_url}
                  onChange={(event) => setEditor({ ...editor, base_url: event.target.value })}
                />
              </label>
              <label>
                远端模型
                <input
                  value={editor.remote_model}
                  onChange={(event) => setEditor({ ...editor, remote_model: event.target.value })}
                />
              </label>
              <label>
                类型
                <select
                  value={editor.kind}
                  onChange={(event) =>
                    setEditor({
                      ...editor,
                      kind: event.target.value,
                      auth: event.target.value === "cloud" ? "api_key" : "lan_token",
                    })
                  }
                >
                  <option value="lan">局域网</option>
                  <option value="cloud">云端</option>
                </select>
              </label>
              <label>
                {editor.kind === "cloud" ? "API Key" : "LAN Token"}
                <input
                  type="password"
                  value={secretDraft}
                  placeholder="留空则不修改。明文不会写进设置文件"
                  onChange={(event) => setSecretDraft(event.target.value)}
                />
              </label>
            </div>
            <div className="m-row">
              <button type="button" className="m-btn is-ghost" onClick={() => setEditor(null)}>
                取消
              </button>
              <button type="button" className="m-btn is-primary" onClick={() => void saveEndpoint()}>
                保存
              </button>
            </div>
          </div>
        </div>
      ) : null}
      {pendingDelete ? (
        <div className="m-mask">
          <div className="m-dialog" role="dialog" aria-modal="true">
            <h3>删除{pendingDelete.kind === "model" ? "模型" : "端点"}？</h3>
            <p>
              {pendingDelete.name} 会从{pendingDelete.kind === "model" ? "本机缓存" : "端点列表"}移除。钥匙串里的密钥会一并删除。
            </p>
            <div className="m-row">
              <button type="button" className="m-btn is-ghost" onClick={() => setPendingDelete(null)}>
                取消
              </button>
              <button
                type="button"
                className="m-btn is-primary"
                onClick={() => {
                  const target = pendingDelete;
                  setPendingDelete(null);
                  void run(
                    () => (target.kind === "model" ? api.deleteModel(target.id) : api.deleteEndpoint(target.id)),
                    "已删除",
                  );
                }}
              >
                删除
              </button>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
}

function ModelCard({
  model,
  planned,
  onStart,
  onStop,
  onReload,
  onDefault,
  onDownload,
  onPause,
  onVerify,
  onDelete,
}: {
  model: CatalogModel;
  planned: boolean;
  onStart: () => void;
  onStop: () => void;
  onReload: () => void;
  onDefault: () => void;
  onDownload: () => void;
  onPause: () => void;
  onVerify: () => void;
  onDelete: () => void;
}) {
  const downloading = model.download_state === "running" || model.download_state === "paused";
  const total = model.download_total || model.size_bytes || 0;
  const pct = total > 0 ? Math.min(100, Math.round((model.download_bytes / total) * 100)) : 0;
  const speed = model.download_bps > 0 ? `${(model.download_bps / 1024 / 1024).toFixed(1)} MB/s` : "";
  return (
    <article className={model.running ? "m-card is-run" : "m-card"}>
      <div className="m-head">
        <span className="m-name">{model.display_name}</span>
        {model.variant ? <span className="m-var">{model.variant}</span> : null}
        <span className="m-badges">
          {model.is_default ? <span className="m-badge is-def">默认</span> : null}
          {model.running ? (
            <span className="m-badge is-run">
              <i className="dot" />
              运行中
            </span>
          ) : null}
          {model.is_fallback ? <span className="m-badge is-fb">本地兜底</span> : null}
          {planned ? <span className="m-badge is-plan">规划中</span> : null}
          {model.custom ? <span className="m-badge is-plan">本地自定义</span> : null}
        </span>
      </div>
      <p className="m-meta">{metaLine(model) || "—"}</p>
      {model.capabilities.length ? (
        <div className="m-chips">
          {model.capabilities.map((chip) => (
            <span key={chip} className="m-chip">
              {chip}
            </span>
          ))}
        </div>
      ) : null}
      {model.present && model.folder_name ? <p className="m-note">目录 {model.folder_name}</p> : null}
      {model.direct_note ? <p className="m-note">{model.direct_note}</p> : null}
      <div className="m-act">
        {model.custom ? (
          <span className="m-meta">仅列出，未接入</span>
        ) : planned ? (
          <>
            <button type="button" className="m-btn" disabled>
              <IconDown /> 下载
            </button>
            <span className="m-meta">TTS 尚未接入产品</span>
          </>
        ) : model.engine === "ollama" ? (
          <>
            <button type="button" className="m-btn" onClick={onDownload}>安装说明</button>
            {model.running ? (
              <button type="button" className="m-btn" onClick={onStop}>停止</button>
            ) : (
              <button type="button" className="m-btn is-primary" onClick={onStart}>使用此模型</button>
            )}
          </>
        ) : downloading ? (
          <>
            <button type="button" className="m-btn is-ghost" onClick={onPause} disabled={model.download_state === "paused"}>
              暂停
            </button>
            <div className="m-prog" aria-hidden>
              <i style={{ width: `${pct}%` }} />
            </div>
            <span className="m-meta">
              {model.download_state === "paused" ? "已暂停 · " : ""}
              {pct}% · {formatBytes(model.download_bytes) || "0 MB"} / {formatBytes(total) || "—"}
              {speed ? ` · ${speed}` : ""}
            </span>
          </>
        ) : model.present || model.running ? (
          <>
            {model.running ? (
              <>
                <button type="button" className="m-btn" onClick={onReload}>
                  <IconPlay /> 重新加载
                </button>
                <button type="button" className="m-btn is-ghost" onClick={onStop}>
                  停止
                </button>
              </>
            ) : (
              <>
                <button type="button" className="m-btn is-primary" onClick={onStart}>
                  <IconPlay /> 启动
                </button>
                {model.is_default ? null : (
                  <button type="button" className="m-btn is-ghost" onClick={onDefault}>
                    设为默认
                  </button>
                )}
              </>
            )}
            <div className="m-icons">
              <button type="button" className="m-icon" aria-label="校验" onClick={onVerify}>
                <IconRefresh />
              </button>
              <button type="button" className="m-icon" aria-label="删除" onClick={onDelete}>
                <IconTrash />
              </button>
            </div>
          </>
        ) : (
          <button type="button" className="m-btn is-primary" onClick={onDownload}>
            <IconDown /> 下载
          </button>
        )}
      </div>
    </article>
  );
}

function EndpointCard({
  endpoint,
  down,
  onTest,
  onEdit,
  onPrimary,
  onDelete,
}: {
  endpoint: EndpointView;
  down: boolean;
  onTest: () => void;
  onEdit: () => void;
  onPrimary: () => void;
  onDelete: () => void;
}) {
  const latency = down || endpoint.latency_ms == null ? "—" : `${endpoint.latency_ms} ms`;
  return (
    <article className={!down && endpoint.primary ? "m-card is-run" : "m-card"}>
      <div className="m-head">
        <span className="m-name">{endpoint.name}</span>
        <span className="m-var">{endpoint.kind === "cloud" ? "云端" : "局域网"}端点</span>
        <span className="m-badges">
          {endpoint.primary ? (
            down ? (
              <span className="m-badge is-bad">
                <i className="dot bad" />
                不可达
              </span>
            ) : (
              <span className="m-badge is-run">
                <i className="dot" />
                已连接
              </span>
            )
          ) : (
            <span className="m-badge is-def">备用</span>
          )}
        </span>
      </div>
      <div className="m-ep">{endpoint.base_url}</div>
      <div className="m-stats">
        <div>
          认证<b>{secretCopy(endpoint)}</b>
        </div>
        <div>
          延迟<b>{latency}</b>
        </div>
        <div>
          模型<b>{endpoint.remote_model || "—"}</b>
        </div>
      </div>
      <p className="m-meta">
        {endpoint.secret_known === false
          ? "正在读取钥匙串"
          : endpoint.auth === "api_key"
            ? "API Key 存于钥匙串"
            : endpoint.auth === "none"
              ? "无鉴权"
              : "LAN Token 已设置"}
        {endpoint.last_check_text ? ` · 上次健康检查 ${endpoint.last_check_text}` : ""}
        {endpoint.last_error ? ` · ${endpoint.last_error}` : ""}
      </p>
      <div className="m-act">
        <button type="button" className={endpoint.primary ? "m-btn" : "m-btn is-primary"} onClick={onTest}>
          测试连接
        </button>
        <button type="button" className="m-btn is-ghost" onClick={onEdit}>
          编辑
        </button>
        {endpoint.primary ? null : (
          <button type="button" className="m-btn is-ghost" onClick={onPrimary}>
            设为主用
          </button>
        )}
        <div className="m-icons">
          <button type="button" className="m-icon" aria-label="删除端点" onClick={onDelete}>
            <IconTrash />
          </button>
        </div>
      </div>
    </article>
  );
}

function omniPhaseCopy(phase?: OmniStatus["phase"]) {
  switch (phase) {
    case "starting":
      return { label: "正在启动", tone: "warn" };
    case "ready":
      return { label: "就绪", tone: "" };
    case "failed":
      return { label: "启动失败", tone: "bad" };
    default:
      return { label: "已停止", tone: "off" };
  }
}

function omniSentence(omni: OmniStatus | null): string {
  if (!omni || omni.phase === "stopped") return "本机 sglang-omni 已停止。听写继续用 whisper。";
  if (omni.phase === "starting") return omni.message_zh || "正在启动本机 sglang-omni。";
  if (omni.phase === "failed") {
    return omni.message_zh || "本机 sglang-omni 启动失败。听写继续用 whisper。";
  }
  const url = omni.endpoint ? `接口 ${omni.endpoint}。` : "";
  return `本机 sglang-omni 已就绪。${url}整段转写仍走 whisper。`;
}

function statusCopy(service: ServiceId, source: SourceId, unreachable: boolean, running: boolean) {
  if (service === "tts") return { label: "未接入", tone: "warn" };
  if (source !== "local" && unreachable) {
    return { label: source === "cloud" ? "云端服务不可达" : "局域网服务不可达", tone: "bad" };
  }
  if (source === "local") {
    return running ? { label: "推理服务运行中", tone: "" } : { label: "未启动", tone: "off" };
  }
  return { label: source === "cloud" ? "已连接云端服务" : "已连接局域网服务", tone: "" };
}

function sentenceCopy(
  service: ServiceId,
  source: SourceId,
  unreachable: boolean,
  running: CatalogModel | undefined,
  primary: EndpointView | null,
  status: BackendStatus | null,
): string {
  if (service === "tts") return "语音合成还在规划中。下面的布局和模型仅作示例，暂不可下载。";
  if (source !== "local" && unreachable) {
    return status?.error?.message_zh || "远端连不上。听写会先暂停，需要你确认后才会切到本机兜底。";
  }
  if (source === "local") {
    if (running?.engine === "sherpa-onnx") return `${running.display_name} 使用本机 CPU 识别。`;
    if (!running) return "选择一个已下载的模型并启动。";
    return `${running.display_name} 正在本机运行，SmartVoice 和其他应用都可以通过本地接口调用。`;
  }
  const where = primary?.name || "远端服务";
  const latency = primary?.latency_ms != null ? `，延迟 ${primary.latency_ms} ms` : "";
  return `${service === "llm" ? "润色" : "语音识别"}当前由${where}提供${latency}。`;
}

function endpointNote(service: ServiceId, source: SourceId, omniActive = false, endpoint = ""): string {
  if (service === "tts") return "预留 /v1/audio/speech。当前没有进程在监听。";
  if (source === "local" && service === "llm") {
    return "只监听本机（127.0.0.1）。本机润色目前走 Ollama。";
  }
  if (source === "local" && omniActive) {
    return endpoint
      ? "只监听 127.0.0.1。端口由 sglang-omni 启动时分配，模型目录不会被移动或改名。"
      : "正在等待 sglang-omni 报告端口。模型文件留在原目录。";
  }
  if (source === "local") {
    return "只监听本机（127.0.0.1）。whisper.cpp 仍在进程内。打开「本机 sglang-omni」后，这里显示它的实际地址。";
  }
  if (source === "lan") return "局域网服务用 LAN Token 鉴权，Token 存在系统钥匙串里。";
  return "API Key 存在系统钥匙串里，不会写进配置文件。上传音频仍受「允许上传」开关控制。";
}

function engineLabel(engine: string): string {
  if (engine === "sglang-omni") return "sglang-omni (MLX)";
  if (engine === "whisper.cpp") return "whisper.cpp";
  return engine;
}

function accelLabel(host: HostInfo | null): string {
  if (!host) return "—";
  if (host.apple_silicon && host.accel === "Metal") return "Metal (MLX)";
  return host.accel || "CPU";
}

function hostOf(url?: string): string {
  if (!url) return "远端";
  try {
    return new URL(url).hostname;
  } catch {
    return url;
  }
}
