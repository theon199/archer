# Goal 3: Agent orchestration and automation

Give Archer ways to split up work, run things on a schedule, reuse procedures and stay up when a model server fails. Goals 1 and 2 must already be in place. Read README.md, AGENTS.md and docs/v1-todo.md, then extend the existing agent loop in `crates/archer-core/src/agent.rs` rather than writing a second one.

## Build

1. **Subagents**: a `delegate_task` tool that starts an isolated child agent with its own conversation, a task brief, an optional subset of tool groups and an optional working folder. Support `start`, `status`, `message` (steer it), `stop` and `result`. Run up to 3 at once. Children inherit the parent's approvals and safety rules and cannot spawn grandchildren. The UI shows each subagent as a collapsible card in the parent chat with live status, and it can be opened as its own chat.
2. **Scheduled tasks**: a Schedules page plus a `schedule` tool to create, list, update, pause, resume, run now and delete tasks. A task is a prompt (or a skill, see below) plus a schedule given as a cron expression or plain phrases such as "every weekday at 8am" (parse a small, documented set of phrases; do not call the model to parse). Runs happen while the app is open, each in its own chat marked as scheduled, using only tools that do not need approval unless the owner pre-approved them for that task. Missed runs while the app was closed run once on next launch. Optional OS notification on completion.
3. **Skills**: a skill is a folder in the app data `skills/` directory with a `SKILL.md` (name, description, instructions in frontmatter plus body) and optional scripts or templates. Skill names and descriptions go in the system prompt; the model loads the full body with `skill_view`. A `skill_manage` tool lets the model create or update a skill after finishing a task worth repeating, always shown to the owner as an approval card with the full text. A Skills page lists, edits, enables and disables them.
4. **Lifecycle hooks**: owner-defined shell commands that run on `session_start`, `before_tool` (can block by exiting non-zero, with the reason shown), `after_tool` and `turn_end`. Each gets a JSON payload on stdin. Configure them in Settings with a timeout each.
5. **Personas**: named persona presets (a name plus a system prompt block, for example "concise engineer" or "teacher"), a default persona in Settings, a per-chat switcher, and a `/persona` command. Also load a `PERSONA.md` from the app config folder if present.
6. **Provider fallback**: Settings can hold more than one model endpoint, in priority order. If the active endpoint refuses connections, times out, or returns 5xx or 429, retry the turn on the next one and show a small notice saying which endpoint answered. An endpoint may have more than one API key; on 429 rotate to the next key before falling back.
7. **Conversation export**: export a chat, or all chats, as Markdown and as JSONL (one message per line with role, content, tool calls and tool results) from the history sidebar.

## Rules

- Keep `cargo test --workspace` and `pnpm build` passing. Add focused tests for cron and phrase parsing, missed-run catch-up, fallback ordering and key rotation (against a mock server), skill frontmatter parsing, and a hook that blocks a tool call.
- Subagents and scheduled runs must go through the same tool permission and approval code path as normal chats. Do not add a bypass.
- Never use em dashes in code comments, docs or UI copy.
- Update README.md and docs/v1-todo.md. Commit on `main` when done.
