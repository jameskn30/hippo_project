from asyncio import to_thread
from collections.abc import AsyncIterator
from contextlib import AsyncExitStack, asynccontextmanager
from contextvars import ContextVar
from dataclasses import dataclass, replace
from datetime import UTC, datetime
from hashlib import sha256
from uuid import uuid4

from graphiti_core import Graphiti
from graphiti_core.cross_encoder.openai_reranker_client import OpenAIRerankerClient
from graphiti_core.driver.neo4j_driver import Neo4jDriver
from graphiti_core.embedder.openai import OpenAIEmbedder, OpenAIEmbedderConfig
from graphiti_core.llm_client import (
    LLMConfig,
    LLMRuntime,
    LLMTransport,
    OpenAIDecisionsClient,
    PromptRoutes,
    openai_decisions_prompt_overrides,
)
from graphiti_core.llm_client.openai_generic_client import OpenAIGenericClient
from graphiti_core.nodes import EpisodeType
from graphiti_core.search.search_config_recipes import EDGE_HYBRID_SEARCH_RRF
from graphiti_core.search.search_filters import SearchFilters
from httpx import AsyncClient, Request
from neo4j import AsyncDriver
from openai import DEFAULT_CONNECTION_LIMITS, AsyncOpenAI, NotFoundError

from .config import Settings
from .ingest_timing import TimedModelClient
from .models import Fact, Source
from .opencode_extraction import OpenCodeExtractionClient, OpenCodeHttpClient

GO_URL = "https://opencode.ai/inference/go/openai/v1"
GO_EMBEDDING = "text-embedding-3-small"
GO_DECISION = "jev-1.14"
_go_session: ContextVar[str | None] = ContextVar("go_session", default=None)


async def _set_go_session(request: Request) -> None:
    session = _go_session.get()
    if session and request.url.path.endswith("/chat/completions"):
        request.headers["x-opencode-session"] = session


async def _ensure_ollama_model(client: AsyncOpenAI, model: str) -> None:
    try:
        await client.models.retrieve(model)
    except NotFoundError:
        native_url = str(client.base_url).rstrip("/").removesuffix("/v1")
        async with AsyncClient(timeout=600) as http_client:
            response = await http_client.post(
                f"{native_url}/api/pull", json={"model": model, "stream": False}
            )
            response.raise_for_status()


async def _open_opencode(
    stack: AsyncExitStack, key: str
) -> tuple[AsyncOpenAI, PromptRoutes]:
    http = OpenCodeHttpClient(
        "opencode_go", timeout=30, event_hooks={"request": [_set_go_session]}
    )
    client = await stack.enter_async_context(
        AsyncOpenAI(
            base_url=GO_URL,
            api_key=key,
            timeout=30,
            http_client=http,
            default_headers={"User-Agent": "hippo-knowledge-graph/0.1.0"},
        )
    )
    decisions = LLMTransport(
        OpenAIDecisionsClient(
            config=LLMConfig(api_key=key, model=GO_DECISION, base_url=GO_URL),
            http_client=http,
            timeout_seconds=30,
            max_retries=2,
        )
    ).model(GO_DECISION, prompt_overrides=openai_decisions_prompt_overrides())
    return client, PromptRoutes(
        dedupe_nodes=PromptRoutes.DedupeNodes(nodes=decisions),
        dedupe_edges=PromptRoutes.DedupeEdges(resolve_edge=decisions),
    )


@dataclass
class GraphitiBackend:
    graph: Graphiti
    neo4j: AsyncDriver
    provider: str
    embedding_model: str

    def group_id(self, vault_group: str) -> str:
        # Keep legacy captures and each embedding space independent.
        scope = f"{self.provider}/{self.embedding_model}/{vault_group}"
        return f"hippo-{sha256(scope.encode()).hexdigest()}"

    async def find_capture(self, group_id: str, name: str) -> str | None:
        result = await self.neo4j.execute_query(
            "MATCH (e:Episodic {group_id: $group_id, name: $name}) RETURN e.uuid AS uuid LIMIT 1",
            group_id=group_id,
            name=name,
            database_="neo4j",
        )
        return result.records[0]["uuid"] if result.records else None

    async def ingest(
        self, group_id: str, name: str, content: str, source: Source
    ) -> str:
        token = _go_session.set(f"ses_{uuid4().hex}")
        try:
            result = await self.graph.add_episode(
                name=name,
                episode_body=content,
                source_description=source.model_dump_json(),
                reference_time=datetime.now(UTC),
                source=EpisodeType.text,
                group_id=group_id,
            )
        finally:
            _go_session.reset(token)
        return result.episode.uuid

    async def search(
        self, group_ids: list[str], query: str, limit: int, note_prefix: str | None
    ) -> list[Fact]:
        filters = None
        if note_prefix is not None:
            candidates = await self.neo4j.execute_query(
                """
                MATCH (episode:Episodic)
                WHERE episode.group_id IN $group_ids AND episode.name STARTS WITH $note_prefix
                UNWIND episode.entity_edges AS edge_id
                MATCH ()-[edge:RELATES_TO {uuid: edge_id}]->()
                WHERE edge.group_id = episode.group_id AND episode.uuid IN edge.episodes
                RETURN DISTINCT edge_id
                """,
                group_ids=group_ids,
                note_prefix=note_prefix,
                database_="neo4j",
            )
            if not candidates.records:
                return []
            filters = SearchFilters(
                edge_uuids=[row["edge_id"] for row in candidates.records]
            )

        config = EDGE_HYBRID_SEARCH_RRF.model_copy(update={"limit": limit})
        results = await self.graph.search_(
            query, config=config, group_ids=group_ids, search_filter=filters
        )
        episode_ids = {
            episode_id for edge in results.edges for episode_id in edge.episodes
        }
        sources: dict[tuple[str, str], Source] = {}
        if episode_ids:
            episodes = await self.neo4j.execute_query(
                """
                MATCH (episode:Episodic)
                WHERE episode.uuid IN $episode_ids AND episode.group_id IN $group_ids
                  AND ($note_prefix IS NULL OR episode.name STARTS WITH $note_prefix)
                RETURN episode.group_id AS group_id, episode.uuid AS uuid,
                       episode.source_description AS source
                """,
                episode_ids=list(episode_ids),
                group_ids=group_ids,
                note_prefix=note_prefix,
                database_="neo4j",
            )
            sources = {
                (row["group_id"], row["uuid"]): Source.model_validate_json(
                    row["source"]
                )
                for row in episodes.records
            }
        return [
            Fact(
                text=edge.fact,
                valid_at=edge.valid_at,
                invalid_at=edge.invalid_at,
                sources=[
                    sources[edge.group_id, uuid]
                    for uuid in dict.fromkeys(edge.episodes)
                    if (edge.group_id, uuid) in sources
                ],
            )
            for edge in results.edges
        ]


@asynccontextmanager
async def open_graphiti(settings: Settings) -> AsyncIterator[GraphitiBackend]:
    go_key = settings.opencode_key
    go_model = settings.hippo_opencode_model if go_key else None
    generation_model = go_model or settings.hippo_ollama_model
    local_embeddings = settings.resolved_embedding_provider == "ollama"
    embed_model = (
        settings.hippo_ollama_embedding_model if local_embeddings else GO_EMBEDDING
    )
    async with AsyncExitStack() as stack:
        go_client: AsyncOpenAI | None = None
        routes = None
        if go_key:
            go_client, routes = await _open_opencode(stack, go_key)
        ollama_client: AsyncOpenAI | None = None
        if not go_model or local_embeddings:
            http = TimedModelClient(
                "ollama",
                timeout=settings.llm_inference_timeout,
                limits=DEFAULT_CONNECTION_LIMITS,
                follow_redirects=True,
            )
            ollama_client = await stack.enter_async_context(
                AsyncOpenAI(
                    base_url=settings.hippo_ollama_url,
                    api_key="ollama",
                    timeout=settings.llm_inference_timeout,
                    http_client=http,
                )
            )
            local_models = {embed_model} if local_embeddings else set()
            if not go_model:
                local_models.add(generation_model)
            for model in sorted(local_models):
                await _ensure_ollama_model(ollama_client, model)

        generation_client = go_client if go_model else ollama_client
        embed_client = ollama_client if local_embeddings else go_client
        assert generation_client is not None and embed_client is not None
        if go_model:
            generation_client = generation_client.with_options(
                timeout=settings.llm_inference_timeout, max_retries=1
            )
        dimension = 1536
        if local_embeddings:
            probe = await embed_client.embeddings.create(
                model=embed_model, input="Hippo"
            )
            dimension = len(probe.data[0].embedding)

        config = LLMConfig(
            model=generation_model, small_model=generation_model, temperature=0
        )
        generation = LLMTransport(
            OpenAIGenericClient(
                config=config,
                client=generation_client,
                structured_output_mode="json_object" if go_model else "json_schema",
            )
        ).model(generation_model)
        if go_model:
            extraction = LLMTransport(
                OpenCodeExtractionClient(
                    config,
                    generation_client,
                    thinking=settings.hippo_opencode_extraction_thinking,
                )
            ).model(go_model)
            routes = replace(
                routes or PromptRoutes(),
                extract_nodes=PromptRoutes.ExtractNodes(
                    extract_message=extraction,
                    extract_json=extraction,
                    extract_text=extraction,
                ),
                extract_edges=PromptRoutes.ExtractEdges(edge=extraction),
            )

        # Graphiti 0.32 schedules index creation if the driver starts on the event loop.
        driver = await to_thread(Neo4jDriver, settings.neo4j_uri, None, None)
        graph = Graphiti(
            graph_driver=driver,
            llm_runtime=LLMRuntime(model=generation, routes=routes),
            embedder=OpenAIEmbedder(
                config=OpenAIEmbedderConfig(
                    embedding_model=embed_model, embedding_dim=dimension
                ),
                client=embed_client,
            ),
            cross_encoder=OpenAIRerankerClient(config=config, client=generation_client),
            max_coroutines=2,
        )
        stack.push_async_callback(graph.close)
        await graph.build_indices_and_constraints()
        await driver.execute_query(
            "CREATE INDEX hippo_episode_group_name IF NOT EXISTS "
            "FOR (episode:Episodic) ON (episode.group_id, episode.name)"
        )
        await driver.execute_query("CALL db.awaitIndexes(30)")
        yield GraphitiBackend(
            graph, driver.client, settings.hippo_graph_provider, embed_model
        )
