# Hippo knowledge graph

The graph connects entities found in Markdown notes. For example, `Maya → maintains → Hippo` is a fact with a link to the note revision that supports it.

## Quick start

With Docker running, from the repository root:

```sh
docker compose up -d --build --wait --remove-orphans
just core-install
hippo graph status
hippo graph entities NOTE_ID
hippo graph ingest --vault VAULT_ID
hippo graph search VAULT_ID 'Who maintains Hippo?'
```

Use IDs from a vault that Hippo has scanned. Pass `hippo graph --database PATH` before the subcommand to use a different catalog. The first extraction downloads GLiNER and caches it in a Docker volume. Local inference needs no API key.

## Graphiti providers

Start [Ollama](https://ollama.com/download) on your host. Hippo pulls missing local models at startup.

```sh
HIPPO_GRAPH_PROVIDER=ollama docker compose up -d --build --wait
```

Docker Desktop connects to host Ollama at `http://host.docker.internal:11434/v1`. Set `HIPPO_OLLAMA_URL` for another address reachable from the container, or `HIPPO_OLLAMA_MODEL` to try a different local generation model. Run `hippo graph ingest --vault VAULT_ID` and then search as usual.

| `HIPPO_GRAPH_PROVIDER` | Entity and relationship extraction | Entity matching and search |
| --- | --- | --- |
| `gliner` (default) | GLiNER | Exact entity matching and keyword search |
| `ollama` | Graphiti with local Ollama | Ollama |
| `opencode-go` | Graphiti with local Ollama | OpenCode Go Decisions and Embeddings |

To enable Go, set `HIPPO_GRAPH_PROVIDER=opencode-go` and `OPENCODE_API_KEY` in your Git-ignored `.env`, then rerun Compose. By default, this mode sends entity and fact text, resolution context, and search queries to OpenCode Go. Go supports those graph workloads through its Decisions and Embeddings APIs. [OpenCode Go usage](https://opencode.ai/docs/console/go/#where-can-i-use-it)

Set `HIPPO_OPENCODE_MODEL=deepseek-v4.1-flash` to use Go for extraction too. This also sends the note text to OpenCode Go. [OpenCode Go models](https://opencode.ai/docs/console/go/#models)

Set `HIPPO_GRAPH_EMBEDDING_PROVIDER=ollama` to use local embeddings with Go extraction. The local default is `HIPPO_OLLAMA_EMBEDDING_MODEL=embeddinggemma-2:latest`. [Ollama model card](https://ollama.com/library/embeddinggemma-2)

Each provider and embedding model combination keeps its own vault graph. Re-ingest a vault after switching combinations, then repeat the same command to verify unchanged revisions are skipped. Graphiti uses ingestion time as the episode's reference time and returns facts with source revisions and effective dates when available.

## How it works

- `entities` previews mentions with labels, character offsets, confidence, and the source revision. [Label definitions](../../knowledge_graph/src/knowledge_graph/entities.py) cover people, projects, components, and tools.
- `ingest --vault VAULT_ID` imports every active captured note in the vault. Use `ingest NOTE_ID` for one note. Retrying a capture reuses its episode in Neo4j.
- `search` returns facts and source revisions for one vault in the selected catalog. Import edits explicitly. Previously imported evidence stays available after a note changes or is deleted.

In the default mode, the [Python sidecar](../../knowledge_graph/src/knowledge_graph/app.py) runs GLiNER on CPU and uses [Neo4j full-text search](https://neo4j.com/docs/cypher-manual/current/indexes/search-indexes/full-text-indexes/). It records the source revisions for extracted facts. Graphiti modes combine keyword and vector search. [Compose configuration](../../compose.yaml), [GLiNER2.5 model](https://huggingface.co/fastino/gliner2.5-small-v1)

Design references include [Graphiti’s temporal model and evidence links](https://arxiv.org/html/2501.13956#S2), [Hajebi’s Graphiti walkthrough](https://medium.com/@saeedhajebi/building-ai-agents-with-knowledge-graph-memory-a-comprehensive-guide-to-graphiti-3b77e6084dec), the [agent memory survey](https://arxiv.org/pdf/2602.05665), and [Neo4j Agent Memory](https://github.com/neo4j-labs/agent-memory).
