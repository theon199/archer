# Archer

A private, local-first assistant as a native desktop app for macOS, Windows and Linux. It talks to any OpenAI-compatible model server, such as SGLang, vLLM or Ollama on a DGX Spark.

## What it does

- **Chat** with streaming replies, Markdown and code blocks, saved history, Stop and Regenerate, and full-text search over past chats from the sidebar.
- **Working folder** per chat: its `ARCHER.md`, `AGENTS.md`, `CLAUDE.md` and `.cursorrules` (nearest copy of each, up to the approved folder, 32 KB cap) go into the system prompt, and the header shows which were loaded.
- **`@` references** in the message box: `@path/to/file`, `@folder/` (a tree listing), `@diff` (the working folder's `git diff HEAD`) and `@https://...`, with path autocomplete and a removable chip per reference. The content is attached to the message.
- **Tools** the model can use, each group switched on in Settings:
  - Files: list, read and search (`search_files`, substring or regex) in approved folders; `write_file` and `patch` (exact find-and-replace that must match once) only in writable folders.
  - Terminal: `terminal` runs a command in an approved folder with a timeout and output cap, or in the background; `process` lists, polls, reads, waits for, kills and writes to background commands. Background commands are killed when the app quits.
  - Notes, web search (Tavily) and page fetching (public sites only), session search over past chats, and any MCP server you add.
  - Always available: `todo` (a task list pinned above the message box) and `clarify` (the model asks you a single-choice, multi-choice or free-text question).
- **Approvals**: every write, patch and command shows a card in the chat (Approve once, Always allow this command prefix in this folder, Deny). Settings holds the allowed prefixes, a deny list that is always refused (seeded with `rm -rf /`, `mkfs*`, `dd *of=/dev/*` and similar) and the writable folders. Commands that chain or redirect never match an allowed prefix.
- **Memory** the model can suggest; nothing is used until you approve it. An "About me" text in Settings is always in the system prompt.
- **Action journal** of every tool call and every approval decision, linked back to its chat.

Settings are stored in the app's config folder. API keys go in the OS keychain.

The deny list is a guard rail against obvious accidents, not a sandbox: an approved command runs with your user's permissions. Read the approval card before approving.

## Layout

- `crates/archer-core`: the agent runtime (model client, agent loop, tools, MCP, SQLite store). No UI code, so a CLI or server could reuse it.
- `apps/desktop`: the Tauri v2 shell (`src-tauri`) and React UI (`src`).
- `.github/workflows/desktop.yml`: CI that tests and builds unsigned bundles for all three platforms.

## Develop

Needs Rust (stable), Node 22 and pnpm 10. On Linux, also the [Tauri system packages](https://v2.tauri.app/start/prerequisites/).

```bash
make dev    # run with hot reload
make test   # Rust tests
make build  # release bundle for this OS
```

To try the model client on its own:

```bash
ARCHER_BASE_URL=http://<host>:8080/v1 ARCHER_MODEL=<model> cargo run -p archer-core --example chat -- "Say hi"
```

For tool calling, the model server must have it enabled (for example SGLang's `--tool-call-parser`, or vLLM's `--enable-auto-tool-choice`).

## Background

- [Original architecture research](docs/system-architecture.md) and [V1/V2/V3 roadmap](archer%20v1%20deepresearchplan.md). Both describe the earlier FastAPI design; the desktop app replaced it.
- [Current scope](docs/v1-todo.md)
- [Unattended overnight coding on the DGX](docs/dgx-overnight.md)
