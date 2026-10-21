#!/usr/bin/env bash
# Download a ggml model from models/manifest.toml and verify SHA-1.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="${SMARTVOICE_MODELS_DIR:-$HOME/.cache/smartvoice/models}"
MANIFEST="$ROOT/models/manifest.toml"
ID="${1:-whisper-base}"

mkdir -p "$DEST"

python3 - "$MANIFEST" "$ID" "$DEST" <<'PY'
import hashlib, os, sys, urllib.request

try:
    import tomllib
except ImportError:
    import tomli as tomllib  # type: ignore

manifest_path, model_id, dest_dir = sys.argv[1:]
with open(manifest_path, "rb") as fh:
    data = tomllib.load(fh)

spec = next((m for m in data["models"] if m["id"] == model_id), None)
if not spec:
    sys.exit(f"unknown model id: {model_id}")
url = spec.get("url")
filename = spec.get("filename") or f"{model_id}.bin"
folder_name = (spec.get("dir") or model_id).strip() or model_id
sha1 = (spec.get("sha1") or "").strip()
if not url:
    sys.exit(f"{model_id} has no download url")

folder = os.path.join(dest_dir, folder_name)
dest = os.path.join(folder, filename)
flat = os.path.join(dest_dir, filename)
if os.path.isfile(flat) and not os.path.isfile(dest):
    print(f"ignored loose file at the models root: {flat}")
os.makedirs(folder, exist_ok=True)
if os.path.isfile(dest) and sha1:
    h = hashlib.sha1()
    with open(dest, "rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 16), b""):
            h.update(chunk)
    if h.hexdigest().lower() == sha1.lower():
        print(f"already present and verified: {dest}")
        sys.exit(0)

print(f"downloading {model_id}\n  {url}\n  -> {dest}")
tmp = dest + ".part"
req = urllib.request.Request(url, headers={"User-Agent": "SmartVoice/0.1"})
with urllib.request.urlopen(req, timeout=600) as resp, open(tmp, "wb") as out:
    while True:
        chunk = resp.read(1 << 16)
        if not chunk:
            break
        out.write(chunk)

if sha1:
    h = hashlib.sha1()
    with open(tmp, "rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 16), b""):
            h.update(chunk)
    got = h.hexdigest()
    if got.lower() != sha1.lower():
        os.remove(tmp)
        sys.exit(f"hash mismatch: expected {sha1}, got {got}")

os.replace(tmp, dest)
print(f"ok {dest}")
PY
