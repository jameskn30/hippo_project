from asyncio import to_thread
from collections.abc import AsyncIterator
from contextlib import AsyncExitStack, asynccontextmanager
from dataclasses import dataclass
from datetime import UTC, datetime
from hashlib import sha256
from os import environ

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
from httpx import AsyncClient
from openai import AsyncOpenAI

from .models import Fact, Source

GO_URL = "https://opencode.ai/inference/go/openai/v1"
OLLAMA_EMBEDDING = "nomic-embed-text:v1.5"
GO_EMBEDDING = "text-embedding-3-small"
GO_DECISION = "jev-1.14"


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
        result = await self.graph.add_episode(
            name=name,
            episode_body=content,
            source_description=source.model_dump_json(),
            reference_time=datetime.now(UTC),
            source=EpisodeType.text,
            group_id=group_id,
        )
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
    config = LLMConfig(model=ollama_model, small_model=ollama_model, temperature=0)
    async with AsyncExitStack() as stack:
        local = await stack.enter_async_context(
            AsyncOpenAI(base_url=ollama_url, api_key="ollama", timeout=120)
        )
        generation = LLMTransport(
            OpenAIGenericClient(config=config, client=local)
        ).model(ollama_model)
        runtime = LLMRuntime(model=generation)
        embed_client = local
        embed_model, dimension = OLLAMA_EMBEDDING, 768
        if go_key:
            embed_client = await stack.enter_async_context(
                AsyncOpenAI(base_url=GO_URL, api_key=go_key, timeout=30)
            )
            http_client = await stack.enter_async_context(AsyncClient(timeout=30))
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
            runtime = LLMRuntime(
                model=generation,
                routes=PromptRoutes(
                    dedupe_nodes=PromptRoutes.DedupeNodes(nodes=decisions),
                    dedupe_edges=PromptRoutes.DedupeEdges(resolve_edge=decisions),
                ),
            )
            embed_model, dimension = GO_EMBEDDING, 1536

        # Graphiti 0.32 schedules index creation if the driver starts on the event loop.
        driver = await to_thread(Neo4jDriver, uri, None, None)
        graph = Graphiti(
            graph_driver=driver,
            llm_runtime=runtime,
            embedder=OpenAIEmbedder(
                config=OpenAIEmbedderConfig(
                    embedding_model=embed_model, embedding_dim=dimension
                ),
                client=embed_client,
            ),
            cross_encoder=OpenAIRerankerClient(config=config, client=local),
            max_coroutines=2,
        )
        stack.push_async_callback(graph.close)
        await graph.build_indices_and_constraints()
        yield GraphitiBackend(graph, provider, embed_model)
