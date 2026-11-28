#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")/.."
project_root="$PWD"
export PATH="$PATH:$HOME/.cargo/bin"
export SMARTVOICE_REQUIRE_WHISPER=1
mkdir -p target
log="$project_root/target/mac-terminal-tests.log"

verify() {
    cargo test --workspace --locked --offline --no-fail-fast -- --test-threads=1 || return
    cd "$project_root/apps/desktop" || return
    npm run build || return
    npm run test:omni-status || return
    # The StrictMode test needs Vite's development transform and a real browser.
    # Own the listener for this run so an existing dev server can stay open.
    node --input-type=module <<'JS'
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createServer } from "vite";

const server = await createServer({ server: { host: "127.0.0.1", port: 1421, strictPort: false } });
try {
  await server.listen();
  const port = server.httpServer.address().port;
  const child = spawn(process.execPath, ["scripts/event-subscriptions.test.mjs"], {
    stdio: "inherit",
    env: { ...process.env, TEST_URL: `http://127.0.0.1:${port}` },
  });
  const [code] = await once(child, "exit");
  process.exitCode = code ?? 1;
} finally {
  await server.close();
}
JS
}

echo "将在本机运行 Rust、Whisper WAV 和桌面前端测试。日志写入 $log"
verify 2>&1 | tee "$log"
echo "自动测试通过。打开文本编辑，按住右 Option 说一句话，松开后检查文字是否出现在光标处。"
