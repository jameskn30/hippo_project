# Hippo knowledge graph

The graph connects entities found in Markdown notes. For example, `Maya → maintains → Hippo` is a fact with a link to the note revision that supports it.

## Quick start

With Docker running, from the repository root:

```sh
docker compose up -d --build --wait
just core-install
hippo graph status
hippo graph entities NOTE_ID
hippo graph ingest NOTE_ID
hippo graph search VAULT_ID 'Who maintains Hippo?'
```

Use IDs from a vault that Hippo has scanned. Pass `hippo graph --database PATH` before the subcommand to use a different catalog. The first run downloads the Ollama models. The first entity preview downloads the GLiNER model. Both caches persist in Docker volumes. Local inference needs no API key.

## How it works

- `entities` previews mentions with labels, character offsets, confidence, and the source revision. [Label definitions](../../knowledge_graph/src/knowledge_graph/entities.py) cover people, projects, components, and tools.
- `ingest` sends one captured revision to Graphiti for extraction into Neo4j. Import edits explicitly. Retrying the same capture reuses its episode.
- `search` returns facts and evidence for one vault in the selected catalog. Previously imported evidence remains available after a note changes or is deleted.

The [Python sidecar](../../knowledge_graph/src/knowledge_graph/app.py) uses GLiNER on CPU for previews and Ollama for Graphiti. Try another local chat model with `HIPPO_OLLAMA_CHAT_MODEL=gemma4:e2b docker compose up -d --wait`. [Compose configuration](../../compose.yaml), [GLiNER2.5 model](https://huggingface.co/fastino/gliner2.5-small-v1)

Design references include [Graphiti’s temporal model and evidence links](https://arxiv.org/html/2501.13956#S2), [Hajebi’s Graphiti walkthrough](https://medium.com/@saeedhajebi/building-ai-agents-with-knowledge-graph-memory-a-comprehensive-guide-to-graphiti-3b77e6084dec), the [agent memory survey](https://arxiv.org/pdf/2602.05665), and [Neo4j Agent Memory](https://github.com/neo4j-labs/agent-memory).
