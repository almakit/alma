set shell := ["bash", "-euo", "pipefail", "-c"]

coverage_min := env_var_or_default("COVERAGE_MIN", "80")

[private]
default:
    @just --list

# Format all workspace crates in place.
[group('quality')]
fmt:
    cargo fmt --all

# Fail if any crate is not rustfmt-clean.
[group('quality')]
fmt-check:
    cargo fmt --all -- --check

# Workspace clippy with warnings denied.
[group('quality')]
lint:
    cargo clippy --all-targets -- -D warnings

# Run unit and integration tests.
[group('quality')]
test:
    cargo test

# Enforce minimum line coverage across the workspace.
[group('quality')]
coverage:
    cargo llvm-cov --workspace --summary-only --fail-under-lines {{coverage_min}}

# Write an HTML report under target/llvm-cov/html.
[group('quality')]
coverage-html:
    cargo llvm-cov --workspace --html

# Open the HTML coverage report in a browser.
[group('quality')]
coverage-open:
    cargo llvm-cov --workspace --open

# Required gate before any PR: fmt + clippy + conformance + test + coverage.
[group('quality')]
check: fmt-check lint conformance test coverage

# Run implementation-neutral Alma conformance vectors.
[group('quality')]
conformance:
    cargo test -p alma-server --test conformance

# Regenerate implementation-neutral JSON Schemas for wire artifacts.
[group('quality')]
schemas:
    cargo run -p alma-schema-gen --bin gen-schemas

# Release build (alma-server, alma CLI, alma-companion).
[group('workspace')]
build:
    cargo build --release
