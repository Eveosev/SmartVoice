import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
// The project supports Node 20, which cannot import a TypeScript file directly.
const listenerSource = readFileSync(join(root, "src/bindAsyncUnlisten.ts"), "utf8");
const { outputText } = ts.transpileModule(listenerSource, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const { bindAsyncUnlisten } = await import(
  `data:text/javascript;base64,${Buffer.from(outputText).toString("base64")}`
);

const page = readFileSync(join(root, "src/windows/main/pages/settings/ModelBackend.tsx"), "utf8");
const api = readFileSync(join(root, "src/api.ts"), "utf8");
const tauri = readFileSync(join(root, "src-tauri/src/lib.rs"), "utf8");

assert.match(api, /listen<unknown>\("omni-status"/);
assert.match(tauri, /emit\("omni-status"/);
assert.match(page, /bindAsyncUnlisten\(\(\) =>\s*listenOmniStatus\(/);

const intervalAt = page.indexOf("window.setInterval");
assert.ok(intervalAt > 0, "model page must keep polling omni status");
const effectAt = page.lastIndexOf("useEffect", intervalAt);
const effect = page.slice(effectAt, intervalAt + 500);
assert.match(
  effect,
  /if \(!omniActive\) return/,
  "poll while the local omni switch is on, including after Ready",
);
assert.doesNotMatch(
  effect,
  /phase === ["']starting["']/,
  "polling only while phase is starting leaves a stale Ready card",
);

const late = deferredUnlisten();
const cancelLate = bindAsyncUnlisten(() => late.promise);
cancelLate();
late.resolve();
await tick();
assert.equal(late.calls, 1, "unmount before listen resolves must still unsubscribe");

const live = deferredUnlisten();
const cancelLive = bindAsyncUnlisten(() => live.promise);
live.resolve();
await tick();
assert.equal(live.calls, 0);
cancelLive();
assert.equal(live.calls, 1, "a listener that settled stays until unmount");

function deferredUnlisten() {
  const state = { calls: 0, resolve() {}, promise: Promise.resolve(() => {}) };
  let resolveListen = () => {};
  state.promise = new Promise((resolve) => {
    resolveListen = () =>
      resolve(() => {
        state.calls += 1;
      });
  });
  state.resolve = () => resolveListen();
  return state;
}

function tick() {
  return new Promise((resolve) => setTimeout(resolve, 0));
}
