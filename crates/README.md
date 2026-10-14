# crates

Rust workspace members. Each crate is a clean-room module with a placeholder API.

| Crate | Responsibility | Milestone |
|---|---|---|
| `audio` | 16 kHz mono PCM capture, VAD | M1 |
| `hotkey` | Global hotkeys; Linux evdev; macOS CGEventTap | M1 |
| `asr` | Backend trait: whisper.cpp / SenseVoice / omni server | M1 / M5 |
| `llm` | Polish / translate / ask (OpenAI-compat, Ollama) | M2 / M3 |
| `kb` | Entity cards, matcher, two-phase retrieval, auto-learn | M2 |
| `storage` | SQLCipher + migrations | M0–M2 |
| `inject` | IBus / Fcitx5 / clipboard-paste / AX / SendInput | M1 / M4 |
| `context` | Opt-in per-app context | M4 |
| `sync` | E2E sync stub | M5 |
| `core` | Pipeline orchestration | M0+ |

See each crate's README for details.
