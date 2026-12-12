from asyncio import Lock, to_thread
from contextlib import asynccontextmanager
from datetime import datetime
from hashlib import sha256
from os import environ
from typing import Annotated

from fastapi import FastAPI, Request
from neo4j import AsyncGraphDatabase
from pydantic import BaseModel, Field, StringConstraints

from . import store
from .entities import Mention, extract_graph, extract_mentions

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


@asynccontextmanager
async def lifespan(app: FastAPI):
    async with AsyncGraphDatabase.driver(environ["NEO4J_URI"]) as driver:
        await store.initialize(driver)
        app.state.driver = driver
        app.state.model_lock = Lock()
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

    async with request.app.state.model_lock:
        existing = await store.find_capture(driver, payload.group_id, name)
        if existing is not None:
            return EpisodeReceipt(episode_id=existing, already_ingested=True)

        entities, facts = await to_thread(extract_graph, payload.content)
        episode_id, already_ingested = await store.save_capture(
            driver,
            group_id=payload.group_id,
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
async def search(payload: Search, request: Request) -> list[Fact]:
    rows = await store.search_facts(
        request.app.state.driver, payload.group_id, payload.query, payload.limit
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
