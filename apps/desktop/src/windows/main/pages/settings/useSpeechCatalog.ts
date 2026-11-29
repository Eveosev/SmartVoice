import { useCallback, useEffect, useState } from "react";
import { api, listenModelDownload, type CatalogModel, type DownloadSnap } from "../../../../api";
import { bindAsyncUnlisten } from "../../../../bindAsyncUnlisten";

export function useSpeechCatalog() {
  const [catalog, setCatalog] = useState<CatalogModel[] | null>(null);
  const [progress, setProgress] = useState<Record<string, DownloadSnap>>({});
  const [revision, setRevision] = useState(0);
  const refresh = useCallback(() => setRevision((n) => n + 1), []);

  useEffect(() => {
    let active = true;
    void api.modelCatalog().then((rows) => {
      if (active) setCatalog(rows.filter((row) => row.service === "asr" && !row.custom));
    });
    return () => { active = false; };
  }, [revision]);

  useEffect(() => {
    // A publisher download may finish outside SmartVoice.
    window.addEventListener("focus", refresh);
    const stop = bindAsyncUnlisten(() => listenModelDownload((snap) => {
      setProgress((prev) => ({ ...prev, [snap.id]: snap }));
      if (snap.state !== "running") refresh();
    }));
    return () => {
      stop();
      window.removeEventListener("focus", refresh);
    };
  }, [refresh]);

  const models = catalog?.map((model) => {
    const snap = progress[model.id];
    return snap ? { ...model, download_state: snap.state, download_error: snap.error,
      download_bytes: snap.bytes, download_total: snap.total, download_bps: snap.bps } : model;
  }) ?? null;
  return { models, refresh };
}
