// Fetch once on the build machine. No network request is made by a dictation session.
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { closeSync, createReadStream, existsSync, mkdtempSync, openSync, renameSync, rmSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const directory = fileURLToPath(new URL("../apps/desktop/src-tauri/resources/punctuation/", import.meta.url));
const file = "model.int8.onnx";
const destination = join(directory, file);
const modelHash = "65a3fb9f5ad7bfb96bf69e0dc4481df97f6ee60513c1d94ce981ba6effd524b1";
const archiveHash = "c0d5aa5f8eeb686032345e180bedf39319dc2e0556781c6264bcadba8328a6e1";
const name = "sherpa-onnx-punct-ct-transformer-zh-en-vocab272727-2024-04-12-int8";

async function digest(path) {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(path)) hash.update(chunk);
  return hash.digest("hex");
}

if (!existsSync(destination) || await digest(destination) !== modelHash) {
  const stage = mkdtempSync(join(directory, ".download-"));
  try {
    const archive = join(stage, "model.tar.bz2");
    const url = `https://github.com/k2-fsa/sherpa-onnx/releases/download/punctuation-models/${name}.tar.bz2`;
    execFileSync("curl", ["--fail", "--location", "--retry", "2", "--max-time", "600", "-o", archive, url], { stdio: "inherit" });
    if (await digest(archive) !== archiveHash) throw new Error("Invalid punctuation archive checksum");
    const candidate = join(stage, file);
    const fd = openSync(candidate, "wx");
    try {
      execFileSync("tar", ["-xOjf", archive, `${name}/${file}`], { stdio: ["ignore", fd, "inherit"] });
    } finally {
      closeSync(fd);
    }
    if (await digest(candidate) !== modelHash) throw new Error("Invalid punctuation model checksum");
    renameSync(candidate, destination);
  } finally {
    rmSync(stage, { recursive: true, force: true });
  }
}
