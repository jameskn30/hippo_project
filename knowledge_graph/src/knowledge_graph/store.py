import re
from uuid import uuid4

from neo4j import AsyncDriver, Record


async def initialize(driver: AsyncDriver) -> None:
    await driver.verify_connectivity()
    for query in (
        """CREATE CONSTRAINT hippo_capture IF NOT EXISTS FOR (n:HippoCapture)
        REQUIRE (n.group_id, n.name) IS UNIQUE""",
        """CREATE CONSTRAINT hippo_entity IF NOT EXISTS FOR (n:Entity)
        REQUIRE (n.group_id, n.identity) IS UNIQUE""",
        # Reuse the existing fact index so captures made before the switch are still searchable.
        """CREATE FULLTEXT INDEX edge_name_and_fact IF NOT EXISTS
        FOR ()-[edge:RELATES_TO]-() ON EACH [edge.name, edge.fact, edge.group_id]""",
    ):
        await driver.execute_query(query, database_="neo4j")
    await driver.execute_query(
        "CALL db.awaitIndex('edge_name_and_fact', 30)", database_="neo4j"
    )


async def find_capture(driver: AsyncDriver, group_id: str, name: str) -> str | None:
    result = await driver.execute_query(
        "MATCH (e:Episodic {group_id: $group_id, name: $name}) RETURN e.uuid AS uuid LIMIT 1",
        group_id=group_id,
        name=name,
        database_="neo4j",
    )
    return result.records[0]["uuid"] if result.records else None


async def save_capture(
    driver: AsyncDriver,
    *,
    group_id: str,
    name: str,
    content: str,
    source: str,
    entities: list[dict[str, str]],
    facts: list[dict[str, str]],
) -> tuple[str, bool]:
    episode_id = str(uuid4())
    result = await driver.execute_query(
        """
        MERGE (episode:Episodic:HippoCapture {group_id: $group_id, name: $name})
        ON CREATE SET episode.uuid = $episode_id, episode.content = $content,
                      episode.source_description = $source, episode.created_at = datetime()
        WITH episode, episode.uuid = $episode_id AS inserted
        CALL (episode, inserted) {
            WITH episode, inserted WHERE inserted
            UNWIND $entities AS item
            MERGE (entity:Entity {group_id: $group_id, identity: item.identity})
            ON CREATE SET entity.uuid = randomUUID(), entity.name = item.name,
                          entity.kind = item.kind, entity.created_at = datetime()
            MERGE (episode)-[:MENTIONS]->(entity)
        }
        CALL (episode, inserted) {
            WITH episode, inserted WHERE inserted
            UNWIND $facts AS item
            MATCH (head:Entity {group_id: $group_id, identity: item.head})
            MATCH (tail:Entity {group_id: $group_id, identity: item.tail})
            MERGE (head)-[edge:RELATES_TO {group_id: $group_id, name: item.name}]->(tail)
            ON CREATE SET edge.uuid = randomUUID(), edge.fact = item.text,
                          edge.created_at = datetime(), edge.episodes = []
            WITH episode, edge WHERE NOT episode.uuid IN edge.episodes
            SET edge.episodes = edge.episodes + episode.uuid
        }
        RETURN episode.uuid AS uuid, inserted
        """,
        group_id=group_id,
        name=name,
        episode_id=episode_id,
        content=content,
        source=source,
        entities=entities,
        facts=facts,
        database_="neo4j",
    )
    row = result.records[0]
    return row["uuid"], not row["inserted"]


async def search_facts(
    driver: AsyncDriver,
    group_ids: list[str],
    query: str,
    limit: int,
    note_prefix: str | None,
) -> list[Record]:
    terms = {term.casefold() for term in re.findall(r"\w+", query)}
    if not terms:
        return []
    words = " OR ".join(f'fact:"{word}"' for word in sorted(terms))
    groups = " OR ".join(f'"{group_id}"' for group_id in group_ids)
    result = await driver.execute_query(
        """
        OPTIONAL MATCH (note:Episodic)
        WHERE $note_prefix IS NOT NULL
          AND note.group_id IN $group_ids AND note.name STARTS WITH $note_prefix
        WITH collect(note.uuid) AS note_episodes
        CALL db.index.fulltext.queryRelationships('edge_name_and_fact', $query)
        YIELD relationship AS edge, score
        WHERE edge.group_id IN $group_ids
          AND ($note_prefix IS NULL OR any(uuid IN edge.episodes WHERE uuid IN note_episodes))
        WITH edge, score ORDER BY score DESC, edge.uuid LIMIT $limit
        OPTIONAL MATCH (episode:Episodic {group_id: edge.group_id})
        WHERE episode.uuid IN edge.episodes
          AND ($note_prefix IS NULL OR episode.name STARTS WITH $note_prefix)
        WITH edge, score, collect(episode.source_description) AS sources
        RETURN edge.fact AS text, toString(edge.valid_at) AS valid_at,
               toString(edge.invalid_at) AS invalid_at, sources
        ORDER BY score DESC, edge.uuid
        """,
        query=f"group_id:({groups}) AND ({words})",
        group_ids=group_ids,
        limit=limit,
        note_prefix=note_prefix,
        database_="neo4j",
    )
    return result.records
