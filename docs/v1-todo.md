# V1 scope

Archer V1 is a single-owner desktop app. The earlier FastAPI service and browser UI were replaced by the Rust desktop app in December 2026; their verification records no longer apply.

## Built

- [x] OpenAI-compatible client: custom base URL, optional key, model choice, streaming
- [x] Settings with Test Connection; keys in the OS keychain
- [x] Chat with saved history, Markdown, Stop, Regenerate
- [x] Agent loop with file, note, web fetch and web search tools, per-group permissions
- [x] Memory suggestions that need approval, and an action journal
- [x] MCP servers over stdio
- [x] CI builds for macOS, Windows and Linux
- [x] File editing (`write_file`, `patch`, `search_files`) limited to writable folders
- [x] Terminal and background processes, killed on quit
- [x] Inline approvals with an allowlist, a deny list and every decision in the journal
- [x] Working folder per chat with project context files
- [x] `@` references with path autocomplete
- [x] `todo` and `clarify` tools
- [x] Full-text session search (sidebar and `session_search` tool), backfilled on upgrade
- [x] "About me" owner profile in the system prompt
- [x] Per-turn checkpoints with "Files changed" diffs, Roll back this turn and `/rollback`; pruned after 30 days
- [x] Git branch and dirty count in the chat header; `git_status`, `git_diff`, `git_log` tools
- [x] `execute_code` (Python or Node) with timeout, output cap, scrubbed environment and a read-only tool helper
- [x] Terminal pane (xterm.js on a PTY) with process tabs and `read_terminal`
- [x] Preview pane (child webview) with `preview_open`, `preview_close`, `preview_read`
- [x] Slash commands `/rollback`, `/diff`, `/clear`, `/new`, `/model` with autocomplete
- [x] Subagents (`delegate_task`): isolated child chats, up to 3 at once, same approval path, cards with live status
- [x] Scheduled tasks: Schedules page, `schedule` tool, cron and phrase parsing, one catch-up run after downtime, per-task pre-approvals, optional notification
- [x] Skills: `SKILL.md` folders, names in the system prompt, `skill_view`, approval-gated `skill_manage`, Skills page
- [x] Lifecycle hooks (`session_start`, `before_tool` can block, `after_tool`, `turn_end`) with timeouts
- [x] Personas: presets, default, per-chat switcher, `/persona`, `PERSONA.md`
- [x] Provider fallback across endpoints in priority order, API key rotation on 429, notice of which endpoint answered
- [x] Export one or all chats as Markdown or JSONL
- [x] Browser tool group over CDP: browser discovery on macOS, Windows and Linux, launch with an Archer profile or attach by DevTools URL, open, navigate, read, click, type, scroll, screenshot, eval (approval) and dialogs
- [x] Browser safety: http(s) only, no typing into password fields, approval for submit or purchase-looking clicks, every action journaled with its URL
- [x] Image input: paste, drop and screen capture in the composer, thumbnails, OpenAI image content parts, "Model accepts images" toggle
- [x] `vision_analyze` (main model or a separate vision endpoint) and the approval-gated `screenshot` tool
- [x] Coding mode per chat: tight toolset, direct edits inside the project folder with checkpoints and a Files changed panel, Docker sandbox for commands when Docker runs, sandbox badge, per-chat extra tool groups
- [x] Voice: push-to-talk mic, hands-free mode, spoken replies, whisper.cpp or API transcription, Piper or API speech, `text_to_speech` tool
- [x] Wake word listener (openWakeWord through a bundled Python script) with a sidebar indicator
- [x] `x_search` through xAI's Responses API
- [x] Desktop control tool group with approvals, "Allow for this chat", password-field refusal and macOS permission checks
- [x] Cloud presets (OpenRouter, OpenAI, Anthropic) for the fallback list
- [x] `make setup` guided walkthrough (`crates/archer-setup`), see docs/owner-setup.md
- [x] Web search cascade with no key needed (Bing, DuckDuckGo, Mojeek, optional SearXNG, Brave and Tavily, local browser fallback), configurable order; `web_fetch` returns main-content Markdown and renders JavaScript pages in the local browser

## To verify with real services

- [x] Streaming chat and tool calling against the DGX model (December 2026, against qwen4-35b-a3b on the DGX: streaming with reasoning and tok/s, Stop, Regenerate, `write_file` and `terminal` approval cards, file verified on disk)
- [ ] Web search with a real Tavily key, Brave key or SearXNG instance (the keyless cascade ran live once: DuckDuckGo and Mojeek refused this machine, Bing answered)
- [x] `web_fetch` rendering a JavaScript-only page through the local browser in the running app (quotes.toscrape.com/js/ rendered and returned all quotes)
- [x] A real MCP server (`uvx mcp-server-time`: added in Settings, the model called it and answered the correct time)
- [ ] Keychain storage on each platform
- [ ] Terminal and process tools on Windows (`cmd /C` and `taskkill /T` are untested)
- [x] Terminal pane, preview pane and slash commands clicked through in the running app (terminal typing, preview serving a local HTML file, `/diff`, `/clear`, `/model` all working)
- [x] Subagents, a scheduled run and a fallback endpoint against the real DGX model (`delegate_task` child chat finished with the right answer; an every-minute schedule fired real runs; a fallback endpoint answered with the "Answered by …" notice when the main endpoint was pointed at a dead port)
- [ ] OS notification for a finished scheduled run on each platform (unsigned dev builds may not show them on macOS)

- [x] Images against a real vision model: pasted images go to qwen4-35b-a3b on the DGX as content parts and it describes them correctly; the composer paste path and Capture button are verified in the running app
- [ ] `vision_analyze` driven explicitly by the model, and a separate vision endpoint answering it (mock-server tested only)
- [x] Browser tools driven by the real model in the running app on macOS Chrome (`browser_open`/`browser_read` returned the correct page title). Still open: Chromium, Brave, Edge, Windows and Linux discovery (unit tests only), and attaching by DevTools URL (untested)
- [x] Screen capture from the app on macOS (the Capture button captured the screen and the model described it). Windows and Linux capture are untested
- [x] Paste, drop and Capture clicked through in the running Tauri app (paste and Capture verified; a drop regression where Tauri intercepted file drops was found and fixed)

Goal 5 features below were built and tested against mock servers and fakes only. None is a verified integration yet.

- [ ] Voice round trip in the running app: speak, get a transcript, hear the reply (whisper.cpp, Piper and the speech API are mock-tested; the WAV recorder and mic permission are untested in the Tauri webview)
- [ ] Wake word triggers reliably and does not fire on normal speech (the Python listener has not run against a real model or microphone)
- [ ] `x_search` against the real xAI API with a real key (request shape follows xAI's docs; mock-tested only)
- [ ] One desktop-control task in a real app on macOS (enigo input, the AXSecureTextField check and the permission checks are untested on real hardware; Windows and Linux paths are untested)
- [ ] One coding-mode task with commands running in Docker (Docker argument building is unit-tested; no container has been run from the app — the Docker daemon was not running during the December 2026 pass). The rest of the loop is verified: a real coding-mode task ran host commands behind approval cards, wrote and ran a script, showed the Files changed checkpoint panel and rolled the turn back cleanly
- [ ] Cloud presets answering as fallbacks with real keys
- [ ] `make setup` run by the owner end to end with real keys and downloads (the walkthrough ran with every step skipped; key checks are mock-tested)

## Later

Peak UI pass (design system, motion, command palette), code signing and auto-update, importing data from the old service. Devices and multi-user remain future scope.
