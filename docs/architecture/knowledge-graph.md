# Hippo knowledge graph

The graph connects entities found in Markdown notes. For example, `Maya → maintains → Hippo` is a fact with a link to the note revision that supports it.

## Quick start

With Docker and [Ollama](https://ollama.com/download) running, from the repository root:

```sh
docker compose up -d --build --wait --remove-orphans
just core-install
hippo graph status
hippo graph ingest --vault VAULT_ID
hippo graph search --vault VAULT_ID 'Who maintains Hippo?'
```

Use IDs from a vault that Hippo has scanned. Pass `hippo graph --database PATH` before the subcommand to use a different catalog. Local inference needs no API key.

## Graphiti providers

Hippo pulls missing local models at startup. Docker Desktop connects to host Ollama at `http://host.docker.internal:11434/v1`. Set `HIPPO_OLLAMA_URL` for another address reachable from the container, or `HIPPO_OLLAMA_MODEL` to select a local generation model.

| `HIPPO_GRAPH_PROVIDER` | Entity and relationship extraction | Entity matching and search |
| --- | --- | --- |
| `ollama` (default) | Graphiti with local Ollama | Ollama |
| `opencode-go` | Graphiti with local Ollama | OpenCode Go Decisions and Embeddings |

To enable Go, set `HIPPO_GRAPH_PROVIDER=opencode-go` and `OPENCODE_API_KEY` in your Git-ignored `.env`, then rerun Compose. By default, this mode sends entity and fact text, resolution context, and search queries to OpenCode Go. Go supports those graph workloads through its Decisions and Embeddings APIs. [OpenCode Go usage](https://opencode.ai/docs/console/go/#where-can-i-use-it)

Set `HIPPO_OPENCODE_MODEL=deepseek-v4.1-flash` to extract entities and relationships with OpenCode Go. This sends the note text to OpenCode Go. DeepSeek extraction skips reasoning by default. Set `HIPPO_OPENCODE_EXTRACTION_THINKING=true` to enable it. [OpenCode Go models](https://opencode.ai/docs/console/go/#models)

Set `HIPPO_GRAPH_EMBEDDING_PROVIDER=ollama` to use local embeddings with Go extraction. The local default is `HIPPO_OLLAMA_EMBEDDING_MODEL=embeddinggemma-2:latest`. [Ollama model card](https://ollama.com/library/embeddinggemma-2)

Each provider and embedding model combination keeps its own vault graph. Re-ingest a vault after switching combinations, then repeat the same command to verify unchanged revisions are skipped. Graphiti uses ingestion time as the episode's reference time and returns facts with source revisions and effective dates when available.

## How it works

- `ingest` defaults to all registered vaults. Use `--note NOTE_ID` or `--vault VAULT_ID` to limit the scope. Retrying a capture reuses its episode in Neo4j.
- `search` accepts the same selectors and combines keyword and vector search. Import edits explicitly. Previously imported evidence stays available after a note changes or is deleted.

Run `docker compose logs -f knowledge-graph` to see one timing summary per note.

## Sandbox verification

The December 12, 2026 run reused all 11 captured revisions in 0.15 seconds. The active Graphiti scope contained 11 episodes, 63 entities, and 69 facts with citations. Three entities connected facts from multiple notes. The sandbox's 12 legacy GLiNER episodes belong to a separate scope.

A disposable two-note fixture produced four cited facts across a shared Neo4j entity. First ingest took 11.59 seconds and the repeat took 40 ms. OpenCode Go completions totaled 8.70 seconds across the two notes. Ollama embedding requests totaled 1.10 seconds.

### Search improvements to evaluate

- **Allow empty results for unrelated queries.** The unrelated query returned four weak matches. Its best vector score was 0.814, while the best relevant scores for the four in-domain queries ranged from 0.913 to 0.931. Calibrate a relevance cutoff on a larger fixture and check both keyword and vector results.
- **Rank answers above source descriptions.** A Gutenberg query ranked a source-page description above the printing fact. Measure where the first direct answer appears and use bibliographic metadata as citation context.
- **Make cross-note links easier to inspect.** Surface entities shared across notes and add a vault-scoped graph view, so it is easier to distinguish active relationships from older provider data.

Design references include [Graphiti’s temporal model and evidence links](https://arxiv.org/html/2501.13956#S2), [Hajebi’s Graphiti walkthrough](https://medium.com/@saeedhajebi/building-ai-agents-with-knowledge-graph-memory-a-comprehensive-guide-to-graphiti-3b77e6084dec), the [agent memory survey](https://arxiv.org/pdf/2602.05665), and [Neo4j Agent Memory](https://github.com/neo4j-labs/agent-memory).
