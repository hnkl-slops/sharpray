# Sharpray development commands

default:
    @just --list

# Run Sharpray in debug mode with info logs
dev:
    RUST_LOG=sharpray=debug,info cargo run --bin sharpray

# Run Sharpray with release optimizations (recommended for 60fps streaming)
run:
    cargo run --release --bin sharpray

# Launch two local instances simultaneously to test Host + Client on one machine
pair:
    cargo build --bin sharpray
    ./target/debug/sharpray & ./target/debug/sharpray

# Force Japanese or English UI for testing i18n
dev-ja:
    SHARPRAY_LANG=ja cargo run --bin sharpray

dev-en:
    SHARPRAY_LANG=en cargo run --bin sharpray

# Fast type-check across all workspace crates
check:
    cargo check --workspace --all-targets

# Run all unit and integration tests
test:
    cargo test --workspace

# Run Clippy lints across the workspace
clippy:
    cargo clippy --workspace --all-targets

# Format all Rust source files
fmt:
    cargo fmt --all

# Check formatting without modifying files
fmt-check:
    cargo fmt --all -- --check

# Build optimized release binary
build-release:
    cargo build --release --bin sharpray

# Build macOS Sharpray.app bundle (and dist/Sharpray.dmg)
bundle-macos:
    cargo build --release --bin sharpray
    bash scripts/bundle-macos.sh target/release/sharpray target/release/Sharpray.dmg target/release

# Remove build artifacts
clean:
    cargo clean
