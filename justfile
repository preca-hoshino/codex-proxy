set shell := ["powershell", "-c"]

default:
    @just --list

# [dev] Run proxy + web console in dev mode
dev:
    cargo run -- serve

# [build] Build release binary
build:
    cargo build --release

# [check-format] Verify Rust formatting
check-format:
    cargo fmt --all -- --check

# [check-lint] Run strict Clippy checks
check-lint:
    cargo clippy --all-targets --all-features -- -D warnings

# [check-types] Run Rust typecheck
check-types:
    cargo check --all-targets --all-features

# [check-deps] Check unused Cargo dependencies (requires cargo-machete)
check-deps:
    cargo machete

# [check-test] Run all Rust unit & integration tests
check-test:
    cargo test --locked

# [check] Mandatory pre-commit / CI verification pipeline
check:
    @just check-format
    @just check-lint
    @just check-types
    @just check-deps
    @just check-test
