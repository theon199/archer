# Feature goal prompts

Feature work for Archer, split into prompts you can run one at a time (for example with `/goal`, pasting the prompt body). Ideas are drawn from the Hermes Agent feature list, with anything Hermes-specific removed.

Run them in order. Each one assumes the earlier ones have landed.

| # | Prompt | What it adds | Needs you? |
|---|--------|--------------|------------|
| 1 | [01-core-agent.md](01-core-agent.md) | File writing, terminal, approvals and safety rules, project context files, `@` references, todo and clarify tools, session search | No |
| 2 | [02-coding-workspace.md](02-coding-workspace.md) | Checkpoints and rollback, git awareness, code execution, embedded terminal pane, in-app preview | No |
| 3 | [03-agent-orchestration.md](03-agent-orchestration.md) | Subagents, scheduled tasks, skills, hooks, personas, provider fallback, conversation export | No |
| 4 | [04-browser-and-vision.md](04-browser-and-vision.md) | Local browser automation, image paste and vision, screenshots | Only a vision-capable local model to verify |
| 5 | [05-needs-owner-setup.md](05-needs-owner-setup.md) | Voice, wake word, X search, desktop control, coding harness mode with Docker, optional cloud presets, and a `make setup` walkthrough | Yes, checklist at the end |

## Left out on purpose

Hermes-specific or out of scope for a single-owner local app: Nous Portal and Nous gateway connections, Honcho user modeling, the agentskills.io hub and plugin catalog, Atropos RL trajectory pipelines, the Kanban multi-agent board, per-platform toolset profiles (`hermes-acp`, `hermes-gateway` and so on), multi-platform messaging gateways, Singularity, Modal, Daytona, Vercel Sandbox and Sprites backends, CLI skins, context-engine plugins, interactive UI tours, and "window below" inspection.

Also dropped by choice: image generation, Browserbase cloud browsers (needs an account for little gain), and an SSH execution backend.
