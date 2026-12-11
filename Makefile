.PHONY: test test-all fmt check run fake-provider

fmt:
	cargo fmt --all

check:
	cargo fmt --all -- --check
	cargo clippy --all-targets -- -D warnings

test:
	cargo test

test-all:
	TEST_DATABASE_URL=$${TEST_DATABASE_URL:-postgres://gateway:gateway@localhost:5432/gateway} \
	TEST_REDIS_URL=$${TEST_REDIS_URL:-redis://127.0.0.1:6379/} \
	cargo test

run:
	cargo run

fake-provider:
	cargo run --bin fake_provider
