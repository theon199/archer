# Goal 1: Core agent capabilities

Extend Archer, the Rust desktop app in this repo (`crates/archer-core` for the agent runtime, `apps/desktop` for the Tauri v2 shell and React UI), so the agent can actually do work on the owner's machine safely. Read README.md, AGENTS.md and docs/v1-todo.md first. Inspect and extend the existing code (`agent.rs`, `tools/mod.rs`, `tools/files.rs`, `store.rs`, `Settings.tsx`, `Journal.tsx`) rather than replacing it, and follow the existing tool-group and permission pattern.

## Build

1. **File editing tools** in the existing files group: `write_file` (create or overwrite), `patch` (exact find-and-replace, fails if the match is missing or not unique), and `search_files` (regex or substring search across approved folders, with a result cap). Writes are only allowed inside folders the owner approved as writable, which is a separate list from readable folders.
2. **Terminal tool**: `terminal` runs a shell command in a chosen approved folder with a timeout and output cap, returning exit code, stdout and stderr. Add `process` for background commands with `list`, `poll`, `log`, `wait`, `kill` and `write` (stdin). Background processes are killed when the app quits.
3. **Approvals and safety rules**: before any write, patch or terminal command runs, show an inline approval card in the chat (Approve once, Always allow this command prefix in this folder, Deny). Settings gets an allowlist of command prefixes, a deny list of patterns that are always refused (seed it with obviously destructive ones such as `rm -rf /`, `mkfs`, `dd of=/dev`), and the writable-folder list. Every decision lands in the action journal.
4. **Project context files**: when a chat has a working folder, load `ARCHER.md`, `AGENTS.md`, `CLAUDE.md` and `.cursorrules` from it (first found wins per name, size-capped) into the system prompt, and show which files were loaded in the chat header.
5. **Inline `@` references** in the composer: `@path/to/file`, `@folder/` (a tree listing, capped), `@diff` (the working folder's `git diff`) and `@https://...` (fetched with the existing web fetch tool). Autocomplete file paths from approved folders. Content is attached to the message, and the UI shows a removable chip per reference.
6. **Todo tool**: `todo` lets the model keep a short task list for the current chat (add, update status, clear). Render it as a small pinned checklist above the composer.
7. **Clarify tool**: `clarify` lets the model ask the owner a single-select, multi-select or free-text question; the UI renders it as a card and the answer goes back as the tool result.
8. **Session search**: an SQLite FTS5 index over past messages, a search box in the chat history sidebar, and a `session_search` tool so the model can look up earlier conversations. Backfill existing history on first run.
9. **Owner profile**: alongside approved memories, a single editable "About me" text in Settings that is always included in the system prompt.

## Rules

- Keep `cargo test --workspace` and `pnpm build` in `apps/desktop` passing. Add one focused test per piece of real logic (patch matching, deny-list matching, writable-root checks including `..` and symlink escapes, FTS search, `@` parsing).
- Never let a path escape an approved folder. Treat tool arguments from the model as untrusted.
- Keep verification proportional per AGENTS.md. No speculative production hardening.
- Never use em dashes in code comments, docs or UI copy.
- Update README.md and docs/v1-todo.md to reflect what was built. Commit on `main` when done.
