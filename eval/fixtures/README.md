# fixtures

`hello_smartvoice.wav` is a short English utterance generated locally with
`espeak-ng` (“Hello from Smart Voice”). It is a test fixture, not third-party
media. Used by the whisper.cpp integration test in CI. Keep this clip; the
larger term-accuracy set is synthesized offline with VoxCPM2 (`eval/tts`),
not checked in and not run on GitHub-hosted runners.

```bash
espeak-ng -w eval/fixtures/hello_smartvoice.wav -s 130 -v en "Hello from Smart Voice"
```
