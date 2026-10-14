#!/usr/bin/env bash
# Document Linux evdev access for global hotkeys. Does not write udev rules
# unless the user passes --print-udev (print only, no install).
set -euo pipefail

if [[ "${1:-}" == "--print-udev" ]]; then
  cat <<'EOF'
# Example only — review before installing. SmartVoice M1.
# KERNEL=="event*", SUBSYSTEM=="input", MODE="0660", GROUP="input"
# KERNEL=="uinput", SUBSYSTEM=="misc", MODE="0660", GROUP="input", OPTIONS+="static_node=uinput"
EOF
  exit 0
fi

echo "SmartVoice Linux input helper (documentation stub)"
echo
echo "Global hotkeys on Linux will read evdev (/dev/input)."
echo "Typical setup:"
echo "  1. Add your user to the 'input' group:  sudo usermod -aG input \"\$USER\""
echo "  2. Log out and back in."
echo "  3. Optionally install a udev rule (see: $0 --print-udev)"
echo
echo "This script does not modify your system."
