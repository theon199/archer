# Owner setup

## The short version

Run this in the repo and follow the prompts:

```bash
make setup
```

On Windows without `make`, run `scripts\setup.ps1` in PowerShell.

It builds a small setup tool (`crates/archer-setup`) and walks through each optional feature in order: model endpoint, web search, voice, wake word, X search, desktop control, coding mode and Docker, and the optional cloud presets, then checks for a Chromium-family browser. For each one it says what the feature does and needs, shows what is already configured, and lets you set it up, skip it or leave it for later.

- Keys are read with hidden input, checked with a cheap request where the service allows it, and stored in the OS keychain under the same names the app uses. They are never printed.
- Model files (whisper.cpp, Piper, openWakeWord) can be downloaded from known links. The tool shows the size and downloads only after you confirm.
- On macOS it opens the right Privacy & Security pane when you turn on a feature that needs Microphone, Accessibility or Screen Recording.
- It is safe to run again at any time and changes only what you change. It ends with a table of every feature (configured, skipped or needs attention). Restart Archer afterwards if it is running.

Everything here is optional. Archer works with just a model endpoint.

## Manual fallback

Everything the setup tool does can also be done in Archer's Settings.

| Feature | Where | What it needs |
| --- | --- | --- |
| Model endpoint | Settings, top | Base URL with `/v1`, model, optional key |
| Web search | Settings > Web search | Nothing: keyless engines work by default. Optional upgrades: your own SearXNG instance with JSON output on (most reliable, free), a Brave Search API key, or a Tavily key. Turn on the browser tools for the local browser fallback |
| Voice, speech to text | Settings > Voice | Local: a whisper.cpp model such as `ggml-base.en.bin` and `whisper-cli` (macOS: `brew install whisper-cpp`; elsewhere build https://github.com/ggml-org/whisper.cpp). API: an OpenAI-compatible endpoint with `/audio/transcriptions` and its key |
| Voice, spoken replies | Settings > Voice | Local: a Piper voice (`.onnx` with its `.onnx.json`) and `piper` (`python3 -m pip install piper-tts`). API: the same endpoint's `/audio/speech` |
| Wake word | Settings > Voice > Wake word | Python 3 with `python3 -m pip install openwakeword sounddevice`, and an openWakeWord model file. "Hey Archer" needs a custom model (see the training notes at https://github.com/dscripka/openWakeWord); a stock phrase such as "Hey Jarvis" works meanwhile |
| X search | Settings > xAI API key | A key from console.x.ai |
| Desktop control | Settings > Tools > Control the mouse, keyboard and apps | On macOS, allow Archer in System Settings > Privacy & Security > Accessibility and Screen Recording (Settings shows buttons for both) |
| Coding mode sandbox | Settings > Coding mode sandbox image | Docker Desktop (macOS, Windows) or Docker Engine (Linux), running. Without it, coding mode still works and commands ask first |
| Cloud presets | Settings > Fallback endpoints > + OpenRouter / + OpenAI / + Anthropic | Each provider's own key |

Known download links used by the setup tool:

- whisper.cpp: `ggml-base.en.bin` (148 MB), `ggml-tiny.en.bin` (78 MB), `ggml-small.en.bin` (488 MB) from https://huggingface.co/ggerganov/whisper.cpp
- Piper: `en_US-lessac-medium.onnx` (63 MB) and its `.onnx.json` from https://huggingface.co/rhasspy/piper-voices
- openWakeWord: `hey_jarvis_v0.1.onnx` (1.3 MB) from the openWakeWord v0.5.1 release

Files downloaded by the setup tool go to Archer's app data folder under `models/`.

## Notes

- Keyless search engines block automated requests now and then (from this machine, DuckDuckGo and Mojeek did while Bing answered). Archer moves on to the next backend and says which one answered. If they all block you, a self-hosted SearXNG is the sturdy fix: run it with Docker (`docker run -p 8888:8080 searxng/searxng`), add `json` under `search.formats` in its `settings.yml`, and put `http://localhost:8888` in Settings.

- The default coding image (`mcr.microsoft.com/devcontainers/universal:2`) has many toolchains but is several GB and is pulled on the first sandboxed command, which can take a while. Smaller images such as `rust:1`, `node:22` or `python:3.12` work too.
- The wake word listener downloads openWakeWord's small shared feature models once on first start.
- On Linux, desktop control cannot tell whether the focused field is a password field, so typing always shows an approval card there. Listing and focusing apps needs `wmctrl`.
