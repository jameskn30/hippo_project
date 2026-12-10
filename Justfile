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
# Check Python core lint, formatting, and types without editing source files.
lint:
    cd core && uv run --locked ruff check src
    cd core && uv run --locked ruff format --check src
    cd core && uv run --locked pyright --project ../pyrightconfig.json --warnings

# Example: just format
# Format Python core source files.
format:
    cd core && uv run --locked ruff format src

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
    uv run --project core --locked python scripts/seed.py "$@"

# Example: just core-setup
# Install the Python core and synchronize its dependencies.
core-setup:
    cd core && uv sync

# Example: just core-help
# Show the Hippo core command-line help.
core-help:
    cd core && uv run hippo --help

# Example: just core-build
# Build the Python core source archive and wheel into core/dist/.
core-build:
    cd core && uv build

# Examples:
#   just data-migrate install
#   just data-migrate check --env-file .env.migrations
#   just data-migrate run --env-file .env.migrations
#   just data-migrate report --env-file .env.migrations
# Install, check, run, or report SQL migrations using the standalone Node script.
[positional-arguments]
data-migrate action *args:
    node database/scripts/migrate.mjs "$@"
