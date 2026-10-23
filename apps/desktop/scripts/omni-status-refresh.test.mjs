import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const page = readFileSync(join(root, "src/windows/main/pages/settings/ModelBackend.tsx"), "utf8");
const api = readFileSync(join(root, "src/api.ts"), "utf8");
const tauri = readFileSync(join(root, "src-tauri/src/lib.rs"), "utf8");

assert.match(api, /listen<unknown>\("omni-status"/);
assert.match(tauri, /emit\("omni-status"/);
assert.match(page, /listenOmniStatus\(/);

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
