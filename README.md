# Hippo

Hippo is a local-first knowledge engine for Markdown vaults. The Python core CLI registers vaults, scans notes, builds a local search index, and searches indexed content. Markdown files remain the source of truth. The Obsidian project vault is the planning source for later specs.

The Tauri desktop app lives on the `ui-dev` branch.

## Project layout

- `core/` — Python package and CLI foundation for the local engine and shared knowledge behavior.
- `database/` — SQL migrations, reusable queries, and executable database utilities. See [database tools](database/README.md).
- `data/` — development Markdown vault data at `/Volumes/SSD/projects/hippo/data`, outside `core/src/hippo/`; runtime vault roots are selected separately.
- `workflows/` — human-editable Hippo workflow definitions.
- `skills/` — portable agent instructions, including the [Hippo database skill](skills/hippo-database/SKILL.md), shared with Codex and Claude Code through project discovery links.
- `plugins/claude-code/` and `plugins/codex/` — host-specific metadata and packaging.
- `scripts/` — reusable local setup and utility commands.
- `docs/specs/` — active implementation specs; future planning specs are in Obsidian.
- `.github/workflows/` — GitHub repository automation.
- `Justfile` — local command interface.

## macOS prerequisites

Install Git, `just`, and [uv](https://docs.astral.sh/uv/getting-started/installation/). The core targets Python 3.13, which uv can install. The [database migration commands](database/README.md#migrations) also require Node.js 20.12+ and npm.

## Setup, run, and build

```sh
git clone git@github.com:jameskn30/hippo_project.git
cd hippo_project
```

```sh
just core-setup # Install the core package and dependencies
just core-help  # Show CLI help
just core-build # Build the Python package
```

```sh
just         # List commands
just doctor  # Check development tools
just check   # Validate shell scripts and plugin manifests
```

See the [core README](core/README.md) and [spec 02](docs/specs/02-core-application-structure.md). For the optional Graphiti sidecar, see the [knowledge graph quick start](docs/architecture/knowledge-graph.md).

The [core infrastructure guide](docs/architecture/core.md) covers the current files, commands, local environment, build output, and planned component folders.

## Development conventions

- Keep shared knowledge behavior in `core/`.
- Follow the [core component structure convention](docs/architecture/component-structure.md): each component owns its package and Typer app module; the root CLI registers command groups. Vault commands live in `hippo.vault.vault_app`.
- Keep portable skill sources in `skills/` and host-specific packaging in `plugins/`.
- Keep local command recipes in `Justfile`, general reusable command implementations in `scripts/`, and database utilities in `database/scripts/`.
- Read the relevant numbered specification before changing project behavior.
