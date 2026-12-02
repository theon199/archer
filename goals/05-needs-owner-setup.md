# Goal 5: Features that need the owner's keys, installs or permissions

Build the Archer features that depend on outside accounts, downloads or OS permissions. Goals 1 to 4 should already be in place. Read README.md, AGENTS.md and docs/v1-todo.md, then extend the existing tool groups, Settings page and keychain storage.

Everything here must be **dormant until configured**: the feature is hidden or shows a short "set this up" note with a link to its Settings section, and nothing calls an outside service without a key the owner entered. Keys go in the OS keychain like the existing Tavily key. Build and test each piece against mocks or fakes, mark real checks as pending in docs/v1-todo.md, and never claim a mocked service as a verified integration. Do not create accounts, buy anything, or download large models yourself; leave those to the owner.

## Planned features at a glance

- Voice mode: push-to-talk and hands-free speech input
- Speech-to-text: local whisper.cpp or an OpenAI-compatible transcription endpoint
- Spoken replies: local Piper voice or an OpenAI-compatible speech endpoint
- `text_to_speech` tool that saves audio to a file
- "Hey Archer" wake word with openWakeWord, plus a listening indicator
- `image_generate` tool (text-to-image and image-to-image) via FAL.ai or an OpenAI-compatible images endpoint
- `x_search` tool for X (Twitter) posts via xAI
- Browserbase as an optional cloud backend for the browser tools
- `computer_use` desktop control: screenshot, click, drag, scroll, type, key, list and focus apps
- macOS permission detection for Accessibility and Screen Recording
- Docker sandbox backend for the terminal and `execute_code` tools
- SSH backend for running terminal commands on a saved host
- Cloud model presets for OpenRouter, OpenAI and Anthropic, plugged into the fallback list
- `docs/owner-setup.md` with setup steps for each feature

## Build

1. **Voice mode**: a microphone button for push-to-talk, and an optional hands-free mode. Speech-to-text through either a local whisper.cpp model file (path set in Settings) or an OpenAI-compatible `/audio/transcriptions` endpoint with a key. Spoken replies through either a local Piper voice file or an OpenAI-compatible `/audio/speech` endpoint. A `text_to_speech` tool that saves audio to a file.
2. **Wake word** ("Hey Archer"): runs only when enabled, listens locally with openWakeWord (a model file path set in Settings) and opens voice mode when triggered. Shows a clear indicator while listening.
3. **Image generation**: an `image_generate` tool (text-to-image and image-to-image) with two providers: FAL.ai, and any OpenAI-compatible `/images/generations` endpoint (OpenAI, or a local server). Generated images render in the chat and save to the app data folder.
4. **X search**: an opt-in `x_search` tool using the xAI API key.
5. **Cloud browser**: an optional Browserbase backend for the Goal 4 browser tools (API key plus project id), selectable in Settings instead of the local browser.
6. **Desktop control**: a `computer_use` tool group (screenshot, click, drag, scroll, type, key, list and focus apps) using native APIs (for example the `enigo` crate plus the existing screen capture). Off by default, every action behind an approval card unless the owner enables "allow for this chat", and refuses to type into password fields. On macOS, detect missing Accessibility or Screen Recording permission and show how to grant it.
7. **Docker sandbox**: an execution backend option for the terminal and `execute_code` tools that runs commands in a Docker container with only the working folder mounted. Detect whether Docker is installed and running, and explain what to install if not.
8. **SSH backend**: run terminal commands on a saved SSH host (host, user, key path from Settings, using the owner's existing `~/.ssh` keys and agent; never store a private key in the app).
9. **Cloud model presets**: one-click endpoint presets for OpenRouter, OpenAI and Anthropic's OpenAI-compatible endpoint, each needing its own key, plugged into the Goal 3 fallback list. Cloud endpoints stay off unless the owner turns them on.

## Rules

- Keep `cargo test --workspace` and `pnpm build` passing. Add focused tests for request building per provider (against a mock HTTP server), Docker and SSH command construction, and the "dormant until configured" behavior.
- Never use em dashes in code comments, docs or UI copy.
- Update README.md and docs/v1-todo.md, and write `docs/owner-setup.md` with the setup steps for each feature. Commit on `main` when done.
- Finish by printing the owner checklist below, ticking off anything already done and adding anything you discovered along the way.

## Owner checklist (what you need to do)

Keys (paste each into Archer's Settings; they are stored in the keychain):
- [ ] **Tavily API key** for web search (tavily.com), if not added yet
- [ ] **FAL.ai API key** for image generation (fal.ai), and/or an **OpenAI API key** if you want OpenAI images, speech or transcription
- [ ] **xAI API key** for X search (console.x.ai), only if you want it
- [ ] **Browserbase API key and project id** (browserbase.com), only if you want cloud browsers
- [ ] **OpenRouter / OpenAI / Anthropic keys**, only for the cloud model presets you plan to use

Downloads and installs:
- [ ] A **whisper.cpp model file** (for example `ggml-base.en.bin`) for local speech-to-text, then set its path in Settings
- [ ] A **Piper voice** (`.onnx` plus its `.json`) for local spoken replies, then set its path in Settings
- [ ] An **openWakeWord model** for "Hey Archer" (train a custom one or use a stock phrase), then set its path in Settings
- [ ] **Docker Desktop** (or Docker Engine on Linux), running, for the sandboxed backend
- [ ] A **Chromium-family browser** (Chrome, Brave, Edge or Chromium) for Goal 4, if none is installed
- [ ] A **vision-capable model** served on the DGX (or another endpoint) to verify image input and `vision_analyze`

Permissions and accounts:
- [ ] macOS: grant Archer **Microphone**, **Accessibility** and **Screen Recording** in System Settings > Privacy & Security when prompted
- [ ] An **SSH host** you want Archer to use, with your key already working via `ssh user@host`

Real-world checks (Archer can only test these against mocks):
- [ ] Streaming chat and tool calling against the DGX model
- [ ] Voice round trip: speak, get a transcript, hear the reply
- [ ] Wake word triggers reliably and does not fire on normal speech
- [ ] One generated image from each image provider you configured
- [ ] One browser task on a real site, and one desktop-control task in a real app
- [ ] One Docker-sandboxed command and one SSH command
