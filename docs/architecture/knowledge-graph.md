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

## How it works

- `entities` previews mentions with labels, character offsets, confidence, and the source revision. [Label definitions](../../knowledge_graph/src/knowledge_graph/entities.py) cover people, projects, components, and tools.
- `ingest --vault VAULT_ID` imports every active captured note in the vault. Use `ingest NOTE_ID` for one note. GLiNER extracts `maintains`, `uses`, `depends on`, and `contains` relationships. Retrying a capture reuses its episode in Neo4j.
- `search` uses keywords to find facts and source revisions for one vault in the selected catalog. Import edits explicitly. Previously imported evidence stays available after a note changes or is deleted.

The [Python sidecar](../../knowledge_graph/src/knowledge_graph/app.py) runs GLiNER on CPU and uses [Neo4j full-text search](https://neo4j.com/docs/cypher-manual/current/indexes/search-indexes/full-text-indexes/). New facts carry source revisions and leave effective dates unset. Existing Graphiti facts and their dates remain searchable. [Compose configuration](../../compose.yaml), [GLiNER2.5 model](https://huggingface.co/fastino/gliner2.5-small-v1)

Design references include [Graphiti’s temporal model and evidence links](https://arxiv.org/html/2501.13956#S2), [Hajebi’s Graphiti walkthrough](https://medium.com/@saeedhajebi/building-ai-agents-with-knowledge-graph-memory-a-comprehensive-guide-to-graphiti-3b77e6084dec), the [agent memory survey](https://arxiv.org/pdf/2602.05665), and [Neo4j Agent Memory](https://github.com/neo4j-labs/agent-memory).
