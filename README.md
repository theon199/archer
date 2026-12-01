# Archer

A local-first personal assistant for DGX Spark. V1 covers private chat, approved tools, notes, preference memory, and an action journal. The application is in development; the architecture documents define the target rather than certify that every feature already works.

- [Architecture and tooling research](docs/system-architecture.md)
- [V1/V2/V3 roadmap](archer%20v1%20deepresearchplan.md)
- [Current V1 to-do list and scope](docs/v1-todo.md) (single owner, private remote access)
- [DGX overnight setup and quota-aware continuation](docs/dgx-overnight.md)
- [Implementation assignment](docs/overnight-build-prompt.md)
- [Goal text](docs/dgx-goal.txt)

**Desktop rewrite (in progress):** a cross-platform Rust app (Tauri v2) lives in `crates/archer-core` (agent runtime, no UI deps) and `apps/desktop` (Tauri shell + React UI). Run `make desktop-dev`; CI builds macOS, Windows and Linux bundles. The Python `backend/` and `frontend/` stay until the desktop app reaches parity.

The existing backend uses uv and the frontend uses pnpm. See `Makefile` for development commands and `.env.example` for configuration. Review configuration and authentication before making services accessible outside the machine.

For scheduled overnight coding, read the DGX setup guide first. The included runner is a Linux systemd wrapper around Codex CLI, not the app's native Scheduled feature. It requires a current CLI, your own ChatGPT login, and readable account limits. It checks for a 15% usage reserve and resumes the saved session after eligibility returns; the default execution window is 12 hours.

Detailed verification receipts and screenshots referenced in some runbooks are retained locally under `docs/evidence/` and are not included in the public repository.
