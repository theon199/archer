.PHONY: help setup deps dev build test check

help:
	@echo "Archer desktop (Rust + Tauri v2):"
	@echo "  make setup  - Guided setup: model, keys, voice, Docker, permissions"
	@echo "  make deps   - Install UI dependencies (pnpm)"
	@echo "  make dev    - Run the desktop app with hot reload"
	@echo "  make build  - Build release bundles for this OS"
	@echo "  make test   - Run the Rust test suite"
	@echo "  make check  - Type-check the UI and compile the app"

setup:
	sh scripts/setup.sh

deps:
	cd apps/desktop && pnpm install --frozen-lockfile

dev: deps
	cd apps/desktop && pnpm tauri dev

build: deps
	cd apps/desktop && pnpm tauri build

test:
	cargo test --workspace

check:
	cd apps/desktop && pnpm build
	cargo build -p archer-desktop
