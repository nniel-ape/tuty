.PHONY: help build app up install test-interactive fmt fmt-check check test lint verify verify-ui verify-integration verify-load verify-all verify-driver

help:
	@printf '%s\n' \
		'make build      Build the workspace in debug mode' \
		'make app        Build and package Tuty.app in release mode' \
		'make up         Build and restart the Tuty GUI, keeping terminals alive' \
		'make install    Build and install /Applications/Tuty.app, then restart its GUI' \
		'make test-interactive  Run optimized terminal input checks with the UI driver' \
		'make fmt        Format Rust code' \
		'make fmt-check  Check formatting' \
		'make check      Check all workspace targets' \
		'make test       Run workspace tests' \
		'make lint       Run Clippy with warnings denied' \
		'make verify     Run formatting, compilation, tests and Clippy' \
		'make verify-ui  Run hidden macOS workspace and terminal scenarios' \
		'make verify-integration  Run PTY recovery, automation and local Codex scenarios' \
		'make verify-load  Run interactive and background PTY workloads' \
		'make verify-all  Run verify and all three native suites in order'

build:
	cargo build --workspace --locked

app:
	scripts/build-app.sh

up: app
	python3 scripts/restart-app.py

install: app
	python3 scripts/restart-app.py --install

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

verify-driver:
	cargo build --workspace --locked --features tuty-app/ui-driver

verify-ui verify-integration verify-load: verify-driver
	sh scripts/check_terminal.sh $@

# Finish workspace tests before building the instrumented binaries. Share one
# driver build and keep timing-sensitive suites serial even under make -j.
verify-all: verify
	$(MAKE) -j1 verify-ui verify-integration verify-load
