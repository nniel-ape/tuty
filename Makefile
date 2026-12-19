.PHONY: help build app fmt fmt-check check test lint verify

help:
	@printf '%s\n' \
		'make build      Build the workspace in debug mode' \
		'make app        Build and package Tuty.app' \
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
