from asyncio import Lock, to_thread
from contextlib import asynccontextmanager
from datetime import UTC, datetime
from hashlib import sha256
from os import environ
from typing import Annotated

from fastapi import FastAPI, HTTPException, Request
from graphiti_core import Graphiti
from graphiti_core.cross_encoder.openai_reranker_client import OpenAIRerankerClient
from graphiti_core.embedder.openai import OpenAIEmbedder, OpenAIEmbedderConfig
from graphiti_core.llm_client import LLMConfig
from graphiti_core.llm_client.openai_generic_client import OpenAIGenericClient
from graphiti_core.nodes import EpisodeType, EpisodicNode
from graphiti_core.search.search_config_recipes import EDGE_HYBRID_SEARCH_RRF
from pydantic import BaseModel, Field, StringConstraints

from .entities import Mention, extract_mentions

GroupId = Annotated[str, StringConstraints(pattern=r"^hippo-[0-9a-f]{64}$")]


class Source(BaseModel):
    note_id: int = Field(gt=0)
    revision: int = Field(gt=0)
    path: str = Field(min_length=1)


class Ingest(BaseModel):
    group_id: GroupId
    source: Source
    content: str


class EpisodeReceipt(BaseModel):
    episode_id: str
    already_ingested: bool


class Search(BaseModel):
    group_id: GroupId
    query: Annotated[str, StringConstraints(strip_whitespace=True, min_length=1)]
    limit: int = Field(ge=1, le=100)


class EntityInput(BaseModel):
    content: str


class Fact(BaseModel):
    text: str
    valid_at: datetime | None
    invalid_at: datetime | None
    sources: list[Source]


def create_graph() -> Graphiti:
    url = environ["OLLAMA_URL"]
    model = environ["OLLAMA_CHAT_MODEL"]
    # The OpenAI-compatible client expects a key argument. Local Ollama ignores it.
    llm = LLMConfig(
        api_key="ollama", base_url=url, model=model, small_model=model, temperature=0
    )
    embeddings = OpenAIEmbedderConfig(
        api_key="ollama",
        base_url=url,
        embedding_model=environ["OLLAMA_EMBED_MODEL"],
        embedding_dim=768,
    )
    return Graphiti(
        environ["NEO4J_URI"],
        llm_client=OpenAIGenericClient(llm),
        embedder=OpenAIEmbedder(embeddings),
        cross_encoder=OpenAIRerankerClient(llm),
    )


@asynccontextmanager
async def lifespan(app: FastAPI):
    # The Neo4j driver schedules index creation if built on a running event loop.
    graph = await to_thread(create_graph)
    try:
        await graph.build_indices_and_constraints()
        app.state.graph = graph
        # Keep the lookup and write together in this single-worker sidecar.
        app.state.ingest_lock = Lock()
        app.state.entity_lock = Lock()
        yield
    finally:
        await graph.close()


app = FastAPI(lifespan=lifespan)


@app.get("/health")
async def health(request: Request):
    graph = request.app.state.graph
    await graph.driver.execute_query("RETURN 1")
    client = graph.llm_client.client.with_options(timeout=2, max_retries=0)
    models = await client.models.list()
    required = {environ["OLLAMA_CHAT_MODEL"], environ["OLLAMA_EMBED_MODEL"]}
    if not required.issubset(model.id for model in models.data):
        raise HTTPException(status_code=503, detail="Ollama models are missing")
    return {"status": "ready"}


@app.post("/ingest")
async def ingest(payload: Ingest, request: Request) -> EpisodeReceipt:
    graph: Graphiti = request.app.state.graph
    source = payload.source
    digest = sha256(payload.content.encode()).hexdigest()
    name = f"note-{source.note_id}-revision-{source.revision}-{digest}"

    async with request.app.state.ingest_lock:
        existing = await graph.driver.execute_query(
            """
            MATCH (episode:Episodic {group_id: $group_id, name: $name})
            RETURN episode.uuid AS uuid LIMIT 1
            """,
            params={"group_id": payload.group_id, "name": name},
        )
        if existing.records:
            return EpisodeReceipt(
                episode_id=existing.records[0]["uuid"], already_ingested=True
            )

        result = await graph.add_episode(
            name=name,
            episode_body=payload.content,
            source_description=source.model_dump_json(),
            reference_time=datetime.now(UTC),
            source=EpisodeType.text,
            group_id=payload.group_id,
        )
        return EpisodeReceipt(episode_id=result.episode.uuid, already_ingested=False)


@app.post("/entities")
async def extract_entities(payload: EntityInput, request: Request) -> list[Mention]:
    async with request.app.state.entity_lock:
        return await to_thread(extract_mentions, payload.content)


@app.post("/search")
async def search(payload: Search, request: Request) -> list[Fact]:
    graph: Graphiti = request.app.state.graph
    config = EDGE_HYBRID_SEARCH_RRF.model_copy(update={"limit": payload.limit})
    result = await graph.search_(
        payload.query, config=config, group_ids=[payload.group_id]
    )
    edges = result.edges
    episode_ids = {episode_id for edge in edges for episode_id in edge.episodes}
    episodes = (
        await EpisodicNode.get_by_uuids(
            graph.driver, list(episode_ids), group_id=payload.group_id
        )
        if episode_ids
        else []
    )
    sources = {
        episode.uuid: Source.model_validate_json(episode.source_description)
        for episode in episodes
    }
    return [
        Fact(
            text=edge.fact,
            valid_at=edge.valid_at,
            invalid_at=edge.invalid_at,
            sources=[
                sources[episode_id]
                for episode_id in edge.episodes
                if episode_id in sources
            ],
        )
        for edge in edges
    ]
