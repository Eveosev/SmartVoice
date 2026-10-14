# fixtures

`hello_smartvoice.wav` is a short English utterance generated locally with
`espeak-ng` (“Hello from Smart Voice”). It is a test fixture, not third-party
media. Used by the whisper.cpp integration test.

```bash
espeak-ng -w eval/fixtures/hello_smartvoice.wav -s 130 -v en "Hello from Smart Voice"
```
