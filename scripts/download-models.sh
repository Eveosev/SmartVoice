#!/usr/bin/env bash
# Download (or print) model weights listed in models/manifest.toml.
# Weights stay in $SMARTVOICE_MODELS_DIR (default: ~/.cache/smartvoice/models).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="${SMARTVOICE_MODELS_DIR:-$HOME/.cache/smartvoice/models}"
MANIFEST="$ROOT/models/manifest.toml"

echo "SmartVoice model download stub"
echo "  manifest: $MANIFEST"
echo "  dest:     $DEST"
echo
echo "This skeleton does not fetch binaries."
echo "Implement hashed downloads in M1 (Hugging Face or a mirror; offline import too)."
mkdir -p "$DEST"
echo "Created $DEST"
