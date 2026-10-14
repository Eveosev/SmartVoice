import { useEffect, useState } from "react";
import { api, listenState, phaseLabel, type Phase } from "../../api";

export function Overlay() {
  const [phase, setPhase] = useState<Phase>({ kind: "idle" });
  const [hint, setHint] = useState("按住热键或点主窗口按钮");

  useEffect(() => {
    let stop: () => void = () => {};
    void api.phase().then((s) => {
      setPhase(s.phase);
      setHint(s.hotkey_ok ? "按住热键说话" : "用主窗口按钮录音");
    });
    void listenState((s) => {
      setPhase(s.phase);
      if (s.last_text) setHint(s.last_text);
      if (s.error) setHint(s.error);
    }).then((unlisten) => {
      stop = unlisten;
    });
    return () => stop();
  }, []);

  return (
    <div className="overlay-bar">
      <span className={`dot ${phase.kind}`} aria-hidden />
      <strong>{phaseLabel(phase)}</strong>
      <span className="muted">{hint}</span>
    </div>
  );
}
