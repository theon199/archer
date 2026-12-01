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

## To verify with real services

- [ ] Streaming chat and tool calling against the DGX model
- [ ] Web search with a real Tavily key
- [ ] A real MCP server (for example `uvx mcp-server-time`)
- [ ] Keychain storage on each platform

## Later

Peak UI pass (design system, motion, command palette), code signing and auto-update, importing data from the old service. Voice, devices and multi-user remain future scope.
