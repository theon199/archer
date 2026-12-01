.PHONY: help setup dev build test check

help:
	@echo "Archer desktop (Rust + Tauri v2):"
	@echo "  make setup  - Install UI dependencies (pnpm)"
	@echo "  make dev    - Run the desktop app with hot reload"
	@echo "  make build  - Build release bundles for this OS"
	@echo "  make test   - Run the Rust test suite"
	@echo "  make check  - Type-check the UI and compile the app"

setup:
	cd apps/desktop && pnpm install --frozen-lockfile

dev: setup
	cd apps/desktop && pnpm tauri dev

build: setup
	cd apps/desktop && pnpm tauri build

test:
	cargo test --workspace

check:
	cd apps/desktop && pnpm build
	cargo build -p archer-desktop
