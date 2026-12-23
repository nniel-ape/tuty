.PHONY: help build app up test-interactive fmt fmt-check check test lint verify

help:
	@printf '%s\n' \
		'make build      Build the workspace in debug mode' \
		'make app        Build and package Tuty.app in release mode' \
		'make up         Build and restart the Tuty GUI, keeping terminals alive' \
		'make test-interactive  Run optimized terminal input checks with the UI driver' \
		'make fmt        Format Rust code' \
		'make fmt-check  Check formatting' \
		'make check      Check all workspace targets' \
		'make test       Run workspace tests' \
		'make lint       Run Clippy with warnings denied' \
		'make verify     Run formatting, compilation, tests and Clippy'

build:
	cargo build --workspace --locked

app:
	scripts/build-app.sh

up: app
	python3 scripts/restart-app.py

# The driver and its reflection macros require assertions even with optimization.
test-interactive:
	cargo build --locked --release --workspace --features tuty-app/ui-driver --config 'profile.release.package.gpui-kit.debug-assertions=true' --config 'profile.release.package.tuty-app.debug-assertions=true' --config 'profile.release.package.gpui-pre-macros.debug-assertions=true'
	python3 -B scripts/terminal_interactive.py --optimized

fmt:
	cargo fmt --all

fmt-check:
	cargo fmt --all -- --check

check:
	cargo check --workspace --all-targets --locked

test:
	cargo test --workspace --locked

lint:
	cargo clippy --workspace --all-targets --locked -- -D warnings

verify: fmt-check check test lint
