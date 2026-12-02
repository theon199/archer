# Goal 5: Features that need the owner's keys, installs or permissions

Build the Archer features that depend on outside accounts, downloads or OS permissions, plus a guided setup script so the owner never has to hunt through files to configure them. Goals 1 to 4 should already be in place. Read README.md, AGENTS.md and docs/v1-todo.md, then extend the existing tool groups, Settings page, config code and keychain storage.

Everything here must be **dormant until configured**: the feature is hidden or shows a short "set this up" note (pointing at Settings or `make setup`), and nothing calls an outside service without a key the owner entered. Keys go in the OS keychain like the existing Tavily key. Build and test each piece against mocks or fakes, mark real checks as pending in docs/v1-todo.md, and never claim a mocked service as a verified integration. Do not create accounts, buy anything, or download large models yourself; leave those to the owner (the setup script may offer to download, but only after the owner confirms).

## Build

1. **Voice mode**: a microphone button for push-to-talk, and an optional hands-free mode. Speech-to-text through either a local whisper.cpp model file (path set in Settings) or an OpenAI-compatible `/audio/transcriptions` endpoint with a key. Spoken replies through either a local Piper voice file or an OpenAI-compatible `/audio/speech` endpoint. A `text_to_speech` tool that saves audio to a file.
2. **Wake word** ("Hey Archer"): runs only when enabled, listens locally with openWakeWord (a model file path set in Settings) and opens voice mode when triggered. Shows a clear indicator while listening.
3. **X search**: an opt-in `x_search` tool using the xAI API key.
4. **Desktop control**: a `computer_use` tool group (screenshot, click, drag, scroll, type, key, list and focus apps) using native APIs (for example the `enigo` crate plus the existing screen capture). Off by default, every action behind an approval card unless the owner enables "allow for this chat", and refuses to type into password fields. On macOS, detect missing Accessibility or Screen Recording permission and show how to grant it.
5. **Coding harness mode**: a dedicated mode, selectable per chat, that turns Archer into a focused coding agent in the style of lean terminal coding harnesses (pi-style: small system prompt, a tight toolset, minimal ceremony).
   - **Tools**: only read, write, patch, search, terminal and the git tools from Goals 1 and 2. No notes, memory suggestions, web or browser unless the owner adds them back for that chat.
   - **Direct editing**: inside the chat's project folder, file writes and patches apply immediately with no approval card. The Goal 2 checkpoints are the safety net, with a running "Files changed" panel and one-click rollback per turn.
   - **Docker isolation**: when Docker is installed and running, terminal commands run in a container with only the project folder mounted (image configurable, a sensible default with common toolchains), so commands can also run without approval. Without Docker, the mode still works but terminal commands keep their approval card. Detect Docker and explain what to install if it is missing.
   - **UI**: a compact coding layout (chat plus the changed-files panel and terminal pane), the project path and branch always visible, and a clear badge showing whether commands are sandboxed or running on the host.
   - Deny-list rules and writable-folder limits from Goal 1 still apply in this mode.
6. **Cloud model presets (optional extra)**: one-click endpoint presets for OpenRouter, OpenAI and Anthropic's OpenAI-compatible endpoint, each needing its own key, that can be added to the Goal 3 fallback list. Purely optional: Archer works fully without them, they are off unless the owner turns them on, and the setup script lets the owner skip them.
7. **Guided setup script**: `make setup` (wrapping `scripts/setup.sh` on macOS and Linux, and `scripts/setup.ps1` on Windows) runs an interactive walkthrough in the shell. Implement the logic as a small Rust binary in the workspace (for example `archer-setup`) so it reuses the app's own config and keychain code; the shell scripts only build and launch it.
   - Walk through each feature in order: model endpoint (base URL, model, optional key, with a connection test), Tavily web search, voice (local or API), wake word, X search, desktop control, coding harness and Docker, and optional cloud presets.
   - For each one, explain in one or two lines what it does and what it needs, then let the owner choose set up, skip or later. Show what is already configured and offer to keep it.
   - Read keys with hidden input, validate them with a cheap test request where the service allows it, and store them in the OS keychain under the same names the app uses. Write non-secret settings to the app's config file. Never print or log a key.
   - For model files (whisper.cpp, Piper, openWakeWord), offer known download links with file size, download only after the owner confirms, verify the file exists afterward, and save the path.
   - Check installs (Docker running, a Chromium-family browser for Goal 4) and print the exact install command or link when something is missing.
   - On macOS, open the right Privacy & Security pane for Microphone, Accessibility and Screen Recording when the owner enables a feature that needs it.
   - Safe to re-run at any time: it edits only what the owner changes. End with a summary table of every feature (configured, skipped, needs attention) and tell the owner to restart Archer if it is running.

## Rules

- Keep `cargo test --workspace` and `pnpm build` passing. Add focused tests for request building per provider (against a mock HTTP server), Docker command construction, coding-mode auto-approval staying inside the project folder, the "dormant until configured" behavior, and the setup binary's config read and merge logic (keychain calls can be behind a fake).
- Never use em dashes in code comments, docs or UI copy.
- Update README.md and docs/v1-todo.md, and write `docs/owner-setup.md` that mainly says "run `make setup`" plus manual steps as a fallback. Commit on `main` when done.
- Finish by printing the owner checklist below, ticking off anything already done and adding anything you discovered along the way.

## Owner checklist (what you need to do)

Start here:
- [ ] Run `make setup` in the repo and follow the prompts. It covers most of the items below.

Keys (entered through `make setup` or Settings; stored in the keychain):
- [ ] **Tavily API key** for web search (tavily.com), if not added yet
- [ ] **xAI API key** for X search (console.x.ai), only if you want it
- [ ] An **OpenAI-compatible speech key**, only if you prefer API voice over the local models
- [ ] Optional: **OpenRouter / OpenAI / Anthropic keys**, only for cloud presets you choose to use

Downloads and installs (the setup script offers links and downloads):
- [ ] A **whisper.cpp model file** (for example `ggml-base.en.bin`) for local speech-to-text
- [ ] A **Piper voice** (`.onnx` plus its `.json`) for local spoken replies
- [ ] An **openWakeWord model** for "Hey Archer" (train a custom one or use a stock phrase)
- [ ] **Docker Desktop** (or Docker Engine on Linux), running, for sandboxed coding mode
- [ ] A **Chromium-family browser** (Chrome, Brave, Edge or Chromium) for Goal 4, if none is installed
- [ ] A **vision-capable model** served on the DGX (or another endpoint) to verify image input and `vision_analyze`

Permissions:
- [ ] macOS: grant Archer **Microphone**, **Accessibility** and **Screen Recording** in System Settings > Privacy & Security (the setup script opens each pane)

Real-world checks (Archer can only test these against mocks):
- [ ] Streaming chat and tool calling against the DGX model
- [ ] Voice round trip: speak, get a transcript, hear the reply
- [ ] Wake word triggers reliably and does not fire on normal speech
- [ ] One desktop-control task in a real app
- [ ] One coding-mode task in a real project, with commands running in Docker, then a rollback
