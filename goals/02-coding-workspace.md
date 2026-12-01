# Goal 2: Coding workspace

Make Archer good at working inside a code project. This builds on Goal 1 (file writing, terminal, approvals, `@` references), which must already be in place. Read README.md, AGENTS.md and docs/v1-todo.md, then inspect `crates/archer-core` and `apps/desktop` and extend what is there.

## Build

1. **Checkpoints and rollback**: before the first file change in each agent turn, snapshot every file the turn is about to touch (store the original bytes in the app data folder, keyed by chat and turn, not in the user's git repo). Each assistant turn that changed files shows a "Files changed" summary with a per-file diff view and a **Roll back this turn** button. Add a `/rollback` composer command that rolls back the latest turn. Rolling back restores contents and deletes files the turn created. Prune checkpoints older than 30 days.
2. **Git awareness**: when the working folder is a git repo, show branch and dirty-file count in the chat header, and give the model read-only git tools (`git_status`, `git_diff` with optional path, `git_log` with a limit). Commits, pushes and branch changes still go through the terminal tool and its approval card.
3. **Code execution**: `execute_code` runs a Python (or Node, if Python is missing) script in a temp folder with a timeout, output cap and no inherited secrets from the environment. The script gets a tiny helper module that can call Archer's own read-only tools over a local channel, so the model can loop over files or filter large outputs before they reach the context. Uses the same approval card as the terminal.
4. **Embedded terminal pane**: a collapsible terminal panel in the app (xterm.js front end, a PTY in Rust) that the owner can type into. The model gets `read_terminal` to read the last N lines of a pane, and background processes started by the `process` tool appear as their own tabs. Closing a tab does not kill its process unless the owner chooses to.
5. **In-app preview**: a side pane that opens a localhost URL or a local HTML file in a webview. The model gets `preview_open`, `preview_close` and `preview_read` (page text) so it can start a dev server with the terminal tool and check the result.
6. **Slash commands** in the composer for the common actions: `/rollback`, `/diff`, `/clear`, `/new`, `/model`, with an autocomplete menu.

## Rules

- Keep `cargo test --workspace` and `pnpm build` passing. Add focused tests for checkpoint save and restore (including created and deleted files), git output parsing, and execute_code timeout and env scrubbing.
- Prefer crates and packages already in the workspace. Add a dependency only when it replaces a lot of code (a PTY crate and xterm.js are fine).
- Never use em dashes in code comments, docs or UI copy.
- Update README.md and docs/v1-todo.md. Commit on `main` when done.
