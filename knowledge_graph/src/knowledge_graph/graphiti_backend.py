from asyncio import to_thread
from collections.abc import AsyncIterator
from contextlib import AsyncExitStack, asynccontextmanager
from contextvars import ContextVar
from dataclasses import dataclass
from datetime import UTC, datetime
from hashlib import sha256
from os import environ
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
from graphiti_core.nodes import EpisodeType, EpisodicNode
from graphiti_core.search.search_config_recipes import EDGE_HYBRID_SEARCH_RRF
from httpx import AsyncClient, Request
from openai import AsyncOpenAI, NotFoundError

from .models import Fact, Source

GO_URL = "https://opencode.ai/inference/go/openai/v1"
OLLAMA_EMBEDDING = "embeddinggemma-2:latest"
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


@dataclass
class GraphitiBackend:
    graph: Graphiti
    provider: str
    embedding_model: str

    def group_id(self, vault_group: str) -> str:
        # Keep legacy captures and each embedding space independent.
        scope = f"{self.provider}/{self.embedding_model}/{vault_group}"
        return f"hippo-{sha256(scope.encode()).hexdigest()}"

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

    async def search(self, group_id: str, query: str, limit: int) -> list[Fact]:
        config = EDGE_HYBRID_SEARCH_RRF.model_copy(update={"limit": limit})
        results = await self.graph.search_(query, config=config, group_ids=[group_id])
        episode_ids = {
            episode_id for edge in results.edges for episode_id in edge.episodes
        }
        episodes = await EpisodicNode.get_by_uuids(
            self.graph.driver, sorted(episode_ids), group_id=group_id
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
                    sources[uuid]
                    for uuid in dict.fromkeys(edge.episodes)
                    if uuid in sources
                ],
            )
            for edge in results.edges
        ]


@asynccontextmanager
async def open_graphiti(uri: str, provider: str) -> AsyncIterator[GraphitiBackend]:
    go_key = (
        environ.get("OPENCODE_API_KEY", "").strip() if provider == "opencode-go" else ""
    )
    if provider == "opencode-go" and not go_key:
        raise ValueError(
            "OPENCODE_API_KEY is required for the opencode-go graph provider"
        )

    ollama_url = environ.get("HIPPO_OLLAMA_URL", "http://127.0.0.1:11434/v1")
    ollama_model = environ.get("HIPPO_OLLAMA_MODEL", "qwen3:4b-instruct-2507-q4_K_M")
    go_model = environ.get("HIPPO_OPENCODE_MODEL", "").strip() if go_key else ""
    generation_model = go_model or ollama_model
    embedding_provider = environ.get("HIPPO_GRAPH_EMBEDDING_PROVIDER", "").strip() or (
        "opencode-go" if go_key else "ollama"
    )
    if embedding_provider not in {"ollama", "opencode-go"}:
        raise ValueError("HIPPO_GRAPH_EMBEDDING_PROVIDER must be ollama or opencode-go")
    if embedding_provider == "opencode-go" and not go_key:
        raise ValueError(
            "OpenCode Go embeddings require the opencode-go graph provider"
        )
    local_embeddings = embedding_provider == "ollama"
    embed_model = (
        environ.get("HIPPO_OLLAMA_EMBEDDING_MODEL", OLLAMA_EMBEDDING)
        if local_embeddings
        else GO_EMBEDDING
    )
    async with AsyncExitStack() as stack:
        go_client: AsyncOpenAI | None = None
        routes = None
        if go_key:
            http_client = AsyncClient(
                timeout=30, event_hooks={"request": [_set_go_session]}
            )
            go_client = await stack.enter_async_context(
                AsyncOpenAI(
                    base_url=GO_URL,
                    api_key=go_key,
                    timeout=30,
                    http_client=http_client,
                    default_headers={"User-Agent": "hippo-knowledge-graph/0.1.0"},
                )
            )
            decisions = LLMTransport(
                OpenAIDecisionsClient(
                    config=LLMConfig(
                        api_key=go_key, model=GO_DECISION, base_url=GO_URL
                    ),
                    http_client=http_client,
                    timeout_seconds=30,
                    max_retries=2,
                )
            ).model(GO_DECISION, prompt_overrides=openai_decisions_prompt_overrides())
            routes = PromptRoutes(
                dedupe_nodes=PromptRoutes.DedupeNodes(nodes=decisions),
                dedupe_edges=PromptRoutes.DedupeEdges(resolve_edge=decisions),
            )
        ollama_client: AsyncOpenAI | None = None
        if not go_model or local_embeddings:
            ollama_client = await stack.enter_async_context(
                AsyncOpenAI(base_url=ollama_url, api_key="ollama", timeout=120)
            )
            local_models = {embed_model} if local_embeddings else set()
            if not go_model:
                local_models.add(generation_model)
            for model in sorted(local_models):
                await _ensure_ollama_model(ollama_client, model)

        generation_client = go_client if go_model else ollama_client
        embed_client = ollama_client if local_embeddings else go_client
        assert generation_client is not None and embed_client is not None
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

        # Graphiti 0.32 schedules index creation if the driver starts on the event loop.
        driver = await to_thread(Neo4jDriver, uri, None, None)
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
        yield GraphitiBackend(graph, provider, embed_model)
