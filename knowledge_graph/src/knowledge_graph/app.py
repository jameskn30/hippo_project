from asyncio import Lock
from contextlib import asynccontextmanager
from hashlib import sha256
from time import perf_counter
from typing import Annotated

from fastapi import FastAPI, HTTPException, Request
from httpx import TimeoutException
from openai import APITimeoutError
from pydantic import BaseModel, Field, StringConstraints

from .config import Settings
from .graphiti_backend import GraphitiBackend, open_graphiti
from .ingest_timing import log_ingest
from .models import Fact, Source
from .opencode_extraction import InvalidExtractionResponse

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


@asynccontextmanager
async def lifespan(app: FastAPI):
    async with open_graphiti(Settings()) as graphiti:
        app.state.model_lock = Lock()
        app.state.graphiti = graphiti
        yield


app = FastAPI(lifespan=lifespan)


@app.get("/health")
async def health(request: Request):
    graphiti: GraphitiBackend = request.app.state.graphiti
    await graphiti.neo4j.verify_connectivity()
    return {"status": "ready"}


@app.post("/ingest")
async def ingest(payload: Ingest, request: Request) -> EpisodeReceipt:
    source = payload.source
    graphiti: GraphitiBackend = request.app.state.graphiti

    with log_ingest(source, graphiti.provider) as timing:
        with timing.measure("prepare"):
            digest = sha256(payload.content.encode()).hexdigest()
            name = f"note-{source.note_id}-revision-{source.revision}-{digest}"
            group_id = graphiti.group_id(payload.group_id)
        queued_at = perf_counter()
        async with request.app.state.model_lock:
            timing.record("queue", queued_at)
            with timing.measure("lookup"):
                existing = await graphiti.find_capture(group_id, name)
            if existing is not None:
                timing.outcome = "reused"
                return EpisodeReceipt(episode_id=existing, already_ingested=True)

            try:
                with timing.measure("graphiti"):
                    episode_id = await graphiti.ingest(
                        group_id, name, payload.content, source
                    )
            except (APITimeoutError, TimeoutException) as error:
                timing.outcome = "timeout"
                raise HTTPException(
                    status_code=504,
                    detail="The graph model timed out during ingestion.",
                ) from error
            except InvalidExtractionResponse as error:
                timing.outcome = "invalid_response"
                raise HTTPException(status_code=502, detail=str(error)) from error
            timing.outcome = "ingested"
            return EpisodeReceipt(episode_id=episode_id, already_ingested=False)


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
    graphiti: GraphitiBackend = request.app.state.graphiti
    return await graphiti.search(
        [graphiti.group_id(group_id) for group_id in group_ids],
        payload.query,
        payload.limit,
        note_prefix,
    )
