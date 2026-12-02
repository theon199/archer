.PHONY: help setup deps dev build test check release

help:
	@echo "Archer desktop (Rust + Tauri v2):"
	@echo "  make setup  - Guided setup: model, keys, voice, Docker, permissions"
	@echo "  make deps   - Install UI dependencies (pnpm)"
	@echo "  make dev    - Run the desktop app with hot reload"
	@echo "  make build  - Build release bundles for this OS"
	@echo "  make test   - Run the Rust test suite"
	@echo "  make check  - Type-check the UI and compile the app"
	@echo "  make release V=x.y.z - Bump version, tag and push; CI publishes and apps auto-update"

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

release:
	@test -n "$(V)" || (echo "usage: make release V=0.3.0" && exit 1)
	@git diff --quiet && git diff --cached --quiet || (echo "commit your changes first" && exit 1)
	sed -i.bak -E '1,/^version = /s/^version = ".*"/version = "$(V)"/' Cargo.toml && rm Cargo.toml.bak
	cargo metadata --format-version 1 >/dev/null
	git commit -am "release: v$(V)"
	git tag v$(V)
	git push origin HEAD v$(V)
