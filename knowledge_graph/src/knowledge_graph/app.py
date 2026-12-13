from asyncio import Lock, to_thread
from contextlib import AsyncExitStack, asynccontextmanager
from hashlib import sha256
from typing import Annotated

from fastapi import FastAPI, HTTPException, Request
from httpx import TimeoutException
from neo4j import AsyncGraphDatabase
from openai import APITimeoutError
from pydantic import BaseModel, Field, StringConstraints

from . import store
from .config import Settings
from .entities import Mention, extract_graph, extract_mentions
from .graphiti_backend import open_graphiti
from .models import Fact, Source

GroupId = Annotated[str, StringConstraints(pattern=r"^hippo-[0-9a-f]{64}$")]


class Ingest(BaseModel):
    group_id: GroupId
    source: Source
    content: str


class EpisodeReceipt(BaseModel):
    episode_id: str
    already_ingested: bool


class SearchQuery(BaseModel):
    query: Annotated[str, StringConstraints(strip_whitespace=True, min_length=1)]
    limit: int = Field(ge=1, le=100)


class VaultSearch(SearchQuery):
    group_id: GroupId


class ScopedSearch(SearchQuery):
    group_ids: list[GroupId] = Field(min_length=1)
    note_id: int | None = Field(default=None, gt=0)


class EntityInput(BaseModel):
    content: str


@asynccontextmanager
async def lifespan(app: FastAPI):
    settings = Settings()
    async with AsyncExitStack() as stack:
        graphiti = None
        if settings.hippo_graph_provider == "gliner":
            driver = await stack.enter_async_context(
                AsyncGraphDatabase.driver(settings.neo4j_uri)
            )
            await store.initialize(driver)
        else:
            graphiti = await stack.enter_async_context(open_graphiti(settings))
            driver = graphiti.neo4j
        app.state.driver = driver
        app.state.model_lock = Lock()
        app.state.graphiti = graphiti
        yield


app = FastAPI(lifespan=lifespan)


@app.get("/health")
async def health(request: Request):
    await request.app.state.driver.verify_connectivity()
    return {"status": "ready"}


@app.post("/ingest")
async def ingest(payload: Ingest, request: Request) -> EpisodeReceipt:
    driver = request.app.state.driver
    source = payload.source
    digest = sha256(payload.content.encode()).hexdigest()
    name = f"note-{source.note_id}-revision-{source.revision}-{digest}"
    graphiti = request.app.state.graphiti
    group_id = graphiti.group_id(payload.group_id) if graphiti else payload.group_id

    async with request.app.state.model_lock:
        existing = await store.find_capture(driver, group_id, name)
        if existing is not None:
            return EpisodeReceipt(episode_id=existing, already_ingested=True)

        if graphiti:
            try:
                episode_id = await graphiti.ingest(
                    group_id, name, payload.content, source
                )
            except (APITimeoutError, TimeoutException) as error:
                raise HTTPException(
                    status_code=504,
                    detail="The graph model timed out during ingestion.",
                ) from error
            return EpisodeReceipt(episode_id=episode_id, already_ingested=False)

        entities, facts = await to_thread(extract_graph, payload.content)
        episode_id, already_ingested = await store.save_capture(
            driver,
            group_id=group_id,
            name=name,
            content=payload.content,
            source=source.model_dump_json(),
            entities=entities,
            facts=facts,
        )
        return EpisodeReceipt(episode_id=episode_id, already_ingested=already_ingested)


@app.post("/entities")
async def extract_entities(payload: EntityInput, request: Request) -> list[Mention]:
    async with request.app.state.model_lock:
        return await to_thread(extract_mentions, payload.content)


@app.post("/search")
async def search(payload: VaultSearch | ScopedSearch, request: Request) -> list[Fact]:
    if isinstance(payload, VaultSearch):
        group_ids = [payload.group_id]
        note_prefix = None
    else:
        group_ids = payload.group_ids
        note_prefix = (
            f"note-{payload.note_id}-revision-" if payload.note_id is not None else None
        )
    graphiti = request.app.state.graphiti
    if graphiti:
        return await graphiti.search(
            [graphiti.group_id(group_id) for group_id in group_ids],
            payload.query,
            payload.limit,
            note_prefix,
        )

    rows = await store.search_facts(
        request.app.state.driver, group_ids, payload.query, payload.limit, note_prefix
    )
    return [
        Fact(
            text=row["text"],
            valid_at=row["valid_at"],
            invalid_at=row["invalid_at"],
            sources=[Source.model_validate_json(source) for source in row["sources"]],
        )
        for row in rows
    ]
