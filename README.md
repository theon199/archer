# Archer

A private, local-first assistant as a native desktop app for macOS, Windows and Linux. It talks to any OpenAI-compatible model server, such as SGLang, vLLM or Ollama on a DGX Spark.

## What it does

- **Chat** with streaming replies, Markdown and code blocks, saved history, Stop and Regenerate.
- **Tools** the model can use, each group switched on in Settings: read files in folders you approve, Markdown notes, web search (Tavily) and page fetching (public sites only), and any MCP server you add.
- **Memory** the model can suggest; nothing is used until you approve it.
- **Action journal** of every tool call, linked back to its chat.

Settings are stored in the app's config folder. API keys go in the OS keychain.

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
