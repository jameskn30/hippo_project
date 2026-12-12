# Hippo’s knowledge graph

**Status:** Proposed design for the Rust core. The [graph component](../../core/src/hippo/graph/README.md) is still a placeholder.

## What a graph adds to note search

Imagine a Markdown note says, “Maya became the maintainer of Hippo on March 1.” Note search can find that sentence. A knowledge graph records its meaning as a relationship Hippo can look up from either direction.

```text
Maya ── maintains ──▶ Hippo
```

Maya and Hippo are **entities**, the things the graph knows about. `maintains` is the **relationship type**, which tells us what the arrow means. That whole statement is a **fact** in the data model. Here, a fact means a recorded claim. Its **evidence** shows where the claim came from. A fact can also have a plain value, such as a date, instead of a second entity.

Hippo can answer “Who maintains Hippo?” by finding incoming `maintains` links and showing the supporting note excerpts. It can answer “What does Maya maintain?” by following the outgoing links. Following one link is called a *one-hop lookup*.

## What Hippo would store

| Record | What it holds | Example |
| --- | --- | --- |
| Entity | A permanent Hippo ID and a display name | `person-1` for Maya |
| Fact | Its own ID, the subject, the relationship type, an entity or value as the object, when Hippo recorded it, and effective dates when known | `person-1` maintains `project-1`, effective March 1, recorded March 10 |
| Evidence | The fact ID, the source note ID and revision, and the supporting excerpt | The sentence from revision 3 of the project handoff note |

The date a fact starts to apply and the date Hippo learns it answer different questions. If a note provides no effective date, leave it unknown. A second note can support the same fact by adding another evidence record. A note edit creates a newer source revision. The saved excerpt shows what the earlier revision said, while the revision reference lets Hippo distinguish earlier evidence from the current note. [Graphiti’s temporal model and source links](https://arxiv.org/html/2501.13956#S2)

## How the first version would work

1. **Record.** Manually add a fact and attach a note excerpt. This keeps the first write path easy to verify.
2. **Save.** Put the entity, fact, and evidence records in a versioned JSON file using Serde, Rust’s serialization library. Keep the graph file separate from the SQLite note index. Markdown remains the source for note content. [Serde](https://serde.rs/)
3. **Look up.** Load the saved relationships into petgraph, a Rust library for working with graphs in memory. Find an entity, follow its direct links, and return facts with their evidence. Hippo IDs stay in the saved records. petgraph’s node indices are handles used inside the loaded graph. [petgraph graph API](https://docs.rs/petgraph/latest/petgraph/stable_graph/struct.StableGraph.html)

## Moving to Neo4j

If Hippo adopts Neo4j, import entities first, then facts and evidence using the saved Hippo IDs. Uniqueness constraints and `MERGE` let a repeated import match records already imported. A fact can be a Neo4j node connected to its subject, its object when that object is an entity, and each piece of evidence. The graph component would switch from petgraph lookups to Cypher queries while keeping the same record IDs and note references. This is a proposed migration path. [Neo4j `MERGE`](https://neo4j.com/docs/cypher-manual/current/clauses/merge/), [Neo4j uniqueness constraints](https://neo4j.com/docs/cypher-manual/current/schema/constraints/create-constraints/)

## Where the ideas came from

| Source | What Hippo borrows |
| --- | --- |
| [Graph-based Agent Memory survey](https://arxiv.org/pdf/2602.05665) | Treat storage, retrieval, extraction, and updates as separate jobs. Start with storage and retrieval. |
| [Graphiti guide by Saeed Hajebi](https://medium.com/@saeedhajebi/building-ai-agents-with-knowledge-graph-memory-a-comprehensive-guide-to-graphiti-3b77e6084dec) and [original Graphiti paper](https://arxiv.org/html/2501.13956) | Keep a link from a derived fact to its original evidence and distinguish effective time from recording time. The guide also shows how text search and graph traversal can work together. |
| [Neo4j Agent Memory](https://github.com/neo4j-labs/agent-memory) | Treat the long-term knowledge graph as its own capability. Conversation history and tool traces can be added separately if Hippo needs them. |
