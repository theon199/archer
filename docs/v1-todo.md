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

## To verify with real services

- [ ] Streaming chat and tool calling against the DGX model
- [ ] Web search with a real Tavily key
- [ ] A real MCP server (for example `uvx mcp-server-time`)
- [ ] Keychain storage on each platform
- [ ] Terminal and process tools on Windows (`cmd /C` and `taskkill /T` are untested)

## Later

Peak UI pass (design system, motion, command palette), code signing and auto-update, importing data from the old service. Voice, devices and multi-user remain future scope.
