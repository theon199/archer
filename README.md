# Archer

A private, local-first assistant as a native desktop app for macOS, Windows and Linux. It talks to any OpenAI-compatible model server, such as SGLang, vLLM or Ollama on a DGX Spark.

## What it does

- **Chat** with streaming replies, Markdown and code blocks, saved history, Stop and Regenerate, and full-text search over past chats from the sidebar.
- **Working folder** per chat: its `ARCHER.md`, `AGENTS.md`, `CLAUDE.md` and `.cursorrules` (nearest copy of each, up to the approved folder, 32 KB cap) go into the system prompt, and the header shows which were loaded.
- **Images in the composer**: paste (clipboard included), drag in, or use the **Capture** button (Shift-click to pick a window) to attach images, shown as thumbnails before sending and in the chat. They are sent as OpenAI-style `image_url` content parts. Turn on "Model accepts images" in Settings when the model can see them; if it is off and no vision endpoint is set, Archer says so instead of sending. With only a vision endpoint, the images are saved and the main model is told to use `vision_analyze` on them. Images over 20 MB are refused. Screen capture uses `screencapture` on macOS (allow Screen Recording for Archer), PowerShell on Windows (whole screen only) and grim, gnome-screenshot, spectacle or scrot on Linux.
- **`@` references** in the message box: `@path/to/file`, `@folder/` (a tree listing), `@diff` (the working folder's `git diff HEAD`) and `@https://...`, with path autocomplete and a removable chip per reference. The content is attached to the message.
- **Tools** the model can use, each group switched on in Settings:
  - Files: list, read and search (`search_files`, substring or regex) in approved folders; `write_file` and `patch` (exact find-and-replace that must match once) only in writable folders. Read-only git: `git_status`, `git_diff` (optionally one path) and `git_log` (with a limit). Commits, pushes and branch changes go through `terminal` and its approval card.
  - Terminal: `terminal` runs a command in an approved folder with a timeout and output cap, or in the background; `process` lists, polls, reads, waits for, kills and writes to background commands. Background commands are killed when the app quits.
  - Code: `execute_code` runs a Python script (Node if Python is missing) in a fresh temp folder with a timeout, an output cap and a scrubbed environment (only `PATH` and a few OS variables survive, so no API keys). The script can `import archer` and call the read-only file and git tools over a token-guarded local socket, to loop over files or filter big output before it reaches the model. Each run shows the script on an approval card.
  - Panes: `read_terminal` reads the last lines of a terminal pane tab; `preview_open`, `preview_close` and `preview_read` drive the preview pane (localhost URLs and local HTML files only).
  - Browser: drives a local Chrome, Chromium, Brave or Edge over the DevTools protocol. Archer finds the installed browser and launches it with its own profile folder (in the app data folder) and a debugging port on 127.0.0.1, or attaches to a DevTools URL set in Settings; no browser is bundled. Tools: `browser_open`, `browser_navigate`, `browser_read` (page text plus a numbered list of interactive elements), `browser_click` (by element number or x,y), `browser_type`, `browser_scroll`, `browser_screenshot`, `browser_eval` (JavaScript, always behind an approval card) and `browser_dialog` (accept or dismiss alerts, confirms and prompts). Only http and https pages can be opened, typing into password fields is refused, a click on a submit button or a button labelled like a purchase (buy, checkout, pay, place order, subscribe, add to cart and similar) waits for approval, and every browser action is written to the journal with the page URL. A launched browser closes when the app quits; an attached one is left running.
  - Vision: `vision_analyze` sends one image (a path in an approved folder, a path from `browser_screenshot` or `screenshot`, or `attachment:N` for the Nth image pasted in the chat) and a question to the vision model: the main model when "Model accepts images" is on, or a separate vision endpoint from Settings. `screenshot` captures the screen or a window you click, behind an approval card, and returns the PNG path (tool results are text, so the model looks at it with `vision_analyze`).
  - Web search as a cascade that needs no key: `web_search` tries backends in the order set in Settings until one returns results, and says which answered and which failed. Keyless engines (Bing, DuckDuckGo, Mojeek) work out of the box but sometimes show bot checks; your own SearXNG instance, a Brave Search API key or a Tavily key make it sturdier, and the local browser renders a search page as the last resort when the browser tools are on.
  - `web_fetch` (public sites only) returns a page's main content as Markdown (the `<article>` or `<main>` part, without navigation, scripts and footers). Pages that need JavaScript are rendered in the local browser when the browser tools are on, and refused if they end up on a private address.
  - Notes, session search over past chats, and any MCP server you add.
  - Always available: `todo` (a task list pinned above the message box), `clarify` (the model asks you a single-choice, multi-choice or free-text question), `skill_view` and `skill_manage`, and in chats you start, `delegate_task` and `schedule`.
- **Approvals**: every write, patch and command shows a card in the chat (Approve once, Always allow this command prefix in this folder, Deny). Settings holds the allowed prefixes, a deny list that is always refused (seeded with `rm -rf /`, `mkfs*`, `dd *of=/dev/*` and similar) and the writable folders. Commands that chain or redirect never match an allowed prefix.
- **Checkpoints**: before a turn first changes a file with `write_file` or `patch`, its original bytes are saved in the app data folder (`checkpoints/<chat>/<turn>/`, never in your repo). Each turn that changed files shows "Files changed" with a diff per file and a **Roll back this turn** button; `/rollback` undoes the latest one. Rollback restores contents and deletes files the turn created. Checkpoints older than 30 days are pruned at startup. Files changed by shell commands or scripts are not captured.
- **Git header**: when the working folder is in a git repo, the chat header shows the branch and the number of changed files.
- **Terminal pane** (sidebar button or Ctrl+`; macOS keeps Cmd+` for switching windows): real shells on a PTY that you type into, plus a read-only tab for each background process the model starts. Closing a tab hides it (reopen from "Hidden"); Kill is a separate choice. Shells close when the app quits.
- **Preview pane**: a side webview for a localhost dev server or a local HTML file, opened by you (address bar) or by the model. Local files are served from `127.0.0.1` under a random path; preview pages never get access to the app's commands.
- **Slash commands** in the message box, with an autocomplete menu: `/rollback`, `/diff` (uncommitted changes in the working folder), `/clear` (fresh chat in the same folder), `/new`, `/model <name>` (lists the server's models), `/persona <name>` (or `default`).
- **Memory** the model can suggest; nothing is used until you approve it. An "About me" text in Settings is always in the system prompt. The Memory panel has two halves: the right brain holds the approved memories, and once there are 10 of them the left brain "dreams" between 1 and 6am while the app is open (or on **Dream now**), when new memories have come in since its last dream. It sends only the approved memories and its past dreams to the model and gets back project ideas, things you might like, and guesses about you. Ideas and interests can be kept or dismissed; a guess you confirm becomes a memory, and one you reject is never guessed again. Dreams are never put in the system prompt.
- **Action journal** of every tool call and every approval decision, linked back to its chat.
- **Subagents**: the `delegate_task` tool hands a brief to an isolated child agent with its own chat, an optional subset of tool groups and an optional working folder (`start`, `status`, `message` to steer it, `stop`, `result`). Up to 3 run at once. Children use the same approvals, allowlist and deny list as any chat, their approval cards show in the parent chat, and they cannot start subagents of their own. Each shows as a collapsible card with live status and opens as its own chat.
- **Schedules** page and a `schedule` tool: a prompt or a skill on a cron expression or a phrase (`every 15 minutes`, `every 2 hours`, `every day at 8am`, `every weekday at 8am`, `every weekend at 10am`, `every mon, wed and fri at noon`, `every month on the 1st at 9am`, `hourly`, `daily`, `weekly`, `monthly`). Runs happen while the app is open, each in its own chat marked as scheduled, using only tools that need no approval unless you pre-approve commands, scripts, writes or edits for that task on the Schedules page. A run missed while the app was closed runs once at the next launch. Optional OS notification when a run finishes. The model needs your approval to create or change a task.
- **Skills**: folders in the app data `skills/` directory, each with a `SKILL.md` (`name` and `description` in frontmatter, instructions below) and any scripts or templates. Enabled skills' names and descriptions go in the system prompt; `skill_view` loads the rest. `skill_manage` lets the model save a new or improved skill, always behind an approval card showing the full text. The Skills page lists, edits, enables and disables them.
- **Hooks** (Settings): shell commands run on `session_start`, `before_tool`, `after_tool` and `turn_end` with a JSON payload on stdin and a timeout each. A `before_tool` hook that exits non-zero or times out blocks the call and its output is shown as the reason.
- **Personas**: named system prompt blocks (two are seeded), a default in Settings, a switcher in each chat's header and `/persona <name>`. A `PERSONA.md` in the app config folder is added to every chat. Both come after Archer's built-in prompt (reply style, what Markdown the app renders, and advice for only the tools the chat has, in `crates/archer-core/src/prompt.rs`) and take precedence over it.
- **Provider fallback**: extra endpoints in Settings, tried in order when the main one refuses the connection, does not answer within 120 seconds, or returns 5xx or 429. The chat shows which endpoint answered. Any endpoint's key field takes several comma-separated keys; on a 429 the next key is tried first, and the rate-limited key stays skipped on later turns.
- **Export** (sidebar): the open chat or all chats as Markdown, or as JSONL with one message per line (role, content, tool calls, tool call id).
- **Coding mode** (the Chat / Coding mode switch in a chat's header): a focused coding agent with a small system prompt and only read, write, patch, search, terminal and git tools (add other groups back per chat from the Tools chip). Inside the chat's project folder, writes and patches apply at once with no card; each turn's checkpoint is the safety net, listed in a running "Files changed" panel with one-click roll back. When Docker is running, terminal commands in the project run in a throwaway container with only the project folder mounted (image in Settings, default `mcr.microsoft.com/devcontainers/universal:2`), so they need no approval; without Docker they keep their approval card. The header shows the project, branch and a badge saying whether commands are sandboxed or on the host. The deny list and writable folders still apply.
- **Voice** (optional, off until set up): a mic button in the composer for push-to-talk, an optional hands-free mode that stops when you pause and listens again after a spoken reply, and spoken replies. Speech to text runs locally with a whisper.cpp model file or through an OpenAI-compatible `/audio/transcriptions` endpoint; replies are spoken by a local Piper voice or `/audio/speech`. A `text_to_speech` tool saves audio files (the "voice" group).
- **Wake word** (optional): while on, a bundled Python listener using openWakeWord and a model file you choose listens locally and opens voice mode when it hears the phrase. The sidebar shows when it is listening. "Hey Archer" needs a custom-trained model; a stock phrase works meanwhile.
- **X search** (optional): an `x_search` tool through xAI's Responses API, offered only when an xAI key is saved.
- **Desktop control** (optional, off by default): `computer_screenshot`, `computer_click`, `computer_drag`, `computer_scroll`, `computer_type`, `computer_key`, `computer_list_apps` and `computer_focus_app`, using enigo for input. Every action shows a card unless you choose "Allow for this chat", and typing or pasting into a password field is refused (checked on macOS and Windows; on Linux Archer cannot tell, so typing always shows the card). Settings shows whether macOS has granted Accessibility and Screen Recording, with buttons to open those panes.
- **Cloud presets** (optional): one-click OpenRouter, OpenAI and Anthropic entries for the fallback list, each with its own key. Archer works fully without them.

Settings are stored in the app's config folder. API keys go in the OS keychain.

**Setup:** run `make setup` (or `scripts/setup.ps1` on Windows) for a guided walkthrough of the model endpoint, keys, voice, wake word, X search, desktop control, Docker and cloud presets. See [docs/owner-setup.md](docs/owner-setup.md).

The deny list is a guard rail against obvious accidents, not a sandbox: an approved command runs with your user's permissions. Read the approval card before approving.

## Layout

- `crates/archer-core`: the agent runtime (model client, agent loop, tools, MCP, SQLite store). No UI code, so a CLI or server could reuse it.
- `crates/archer-setup`: the `make setup` walkthrough, reusing archer-core's settings and keychain code.
- `apps/desktop`: the Tauri v2 shell (`src-tauri`) and React UI (`src`).
- `.github/workflows/desktop.yml`: CI that tests and builds unsigned bundles for all three platforms.

## Develop

Needs Rust (stable), Node 22 and pnpm 10. On Linux, also the [Tauri system packages](https://v2.tauri.app/start/prerequisites/).

```bash
make setup  # guided setup of keys, models and permissions
make dev    # run with hot reload
make test   # Rust tests
make build  # release bundle for this OS
```

To try the model client on its own:

```bash
ARCHER_BASE_URL=http://<host>:8080/v1 ARCHER_MODEL=<model> cargo run -p archer-core --example chat -- "Say hi"
```

For tool calling, the model server must have it enabled (for example SGLang's `--tool-call-parser`, or vLLM's `--enable-auto-tool-choice`).

### iPhone and iPad

A stripped-down iOS build shares the same code. It keeps chat, memory, notes, skills, schedules, web search and fetch, vision on attached photos, URL-based MCP servers and speech through an `/audio` endpoint. It leaves out what iOS cannot run: files and folders, the terminal and background processes, scripts, coding mode, the browser and desktop tools, screen capture, local whisper.cpp and Piper, the wake word and stdio MCP servers. The layout follows the window, so a narrow screen (a phone, the iPhone Duo folded) gets a sidebar drawer and full-screen sheets, and a wide one (the Duo unfolded, landscape, iPad) keeps the docked sidebar. The model server must be reachable from the phone, for example over Tailscale.

Needs Xcode with the iOS platform, CocoaPods (`brew install cocoapods`) and `rustup target add aarch64-apple-ios aarch64-apple-ios-sim`.

```bash
cd apps/desktop
pnpm tauri ios dev                                   # run in a simulator with hot reload
pnpm tauri ios build --debug --target aarch64-sim    # simulator build
pnpm tauri ios build                                 # device build (set bundle > iOS > developmentTeam first)
```

## Background

- [Original architecture research](docs/system-architecture.md) and [V1/V2/V3 roadmap](archer%20v1%20deepresearchplan.md). Both describe the earlier FastAPI design; the desktop app replaced it.
- [Current scope](docs/v1-todo.md)
- [Unattended overnight coding on the DGX](docs/dgx-overnight.md)
