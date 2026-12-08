.PHONY: build test check

build:
	cargo build --release --locked

test:
	cargo test --locked

# What to run before calling work done.
check:
	cargo fmt --check
	cargo clippy --all-targets --locked -- -D warnings
	cargo test --locked
