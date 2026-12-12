set shell := ["bash", "-euo", "pipefail", "-c"]

# Run these examples from the repository root:
# cd /Volumes/SSD/projects/hippo

# Example: just
# List available commands.
default:
    @just --list

# Example: just doctor
# Check which tools are available for local development.
doctor:
    ./scripts/doctor.sh

# Example: just check
# Check shell scripts and plugin manifests without running application tests.
check:
    ./scripts/check-scaffold.sh

# Example: just lint
# Check Rust core formatting and lint rules without editing source files.
lint:
    cargo fmt --manifest-path core/Cargo.toml --check
    cargo clippy --manifest-path core/Cargo.toml --locked --all-targets -- -D warnings

# Example: just format
# Format Rust core source and tests.
format:
    cargo fmt --manifest-path core/Cargo.toml

# Example: just core-test
# Run the Rust core tests.
core-test:
    cargo test --manifest-path core/Cargo.toml --locked

# Example: just setup
# Report the development tools needed for the current scaffold.
setup:
    ./scripts/setup.sh

# Example: just sandbox-init
# Initialize the sandbox database and copy missing seed Markdown into its vault.
sandbox-init:
    ./scripts/sandbox-init.sh

# Example: just seed sandbox/vault
# Validate a Markdown folder recursively, then seed its vault and missing notes.
[positional-arguments]
seed path:
    cargo run --manifest-path core/Cargo.toml --locked --quiet -- seed "$@"

# Example: just core-setup
# Fetch the locked Rust core dependencies.
core-setup:
    cargo fetch --manifest-path core/Cargo.toml --locked

# Example: just core-help
# Show the Hippo core command-line help.
core-help:
    cargo run --manifest-path core/Cargo.toml --locked --quiet -- --help

# Example: just core-build
# Build the release executable at core/target/release/hippo.
core-build:
    cargo build --manifest-path core/Cargo.toml --release --locked

# Example: just core-install
# Build and install hippo in Cargo's binary directory.
core-install:
    cargo install --path core --locked --bin hippo

# Start Neo4j and open Neo4j Browser on macOS.
graph-browser:
    docker compose up --wait neo4j
    open http://127.0.0.1:7474/browser/

# Examples:
#   just data-migrate install
#   just data-migrate check --env-file .env.migrations
#   just data-migrate run --env-file .env.migrations
#   just data-migrate report --env-file .env.migrations
# Install, check, run, or report SQL migrations using the standalone Node script.
[positional-arguments]
data-migrate action *args:
    node database/scripts/migrate.mjs "$@"
