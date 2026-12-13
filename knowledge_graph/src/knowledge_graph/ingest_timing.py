import logging
from collections import Counter
from collections.abc import Iterator
from contextlib import contextmanager
from contextvars import ContextVar
from dataclasses import dataclass, field
from time import perf_counter
from typing import Any

from httpx import AsyncClient, Request, Response

from .models import Source

logger = logging.getLogger("uvicorn.error.hippo.ingest")


@dataclass
class IngestTiming:
    started_at: float = field(default_factory=perf_counter)
    outcome: str = "error"
    elapsed_ms: dict[str, float] = field(default_factory=dict)
    calls: Counter[str] = field(default_factory=Counter)
    failures: Counter[str] = field(default_factory=Counter)

    def record(self, stage: str, started_at: float) -> None:
        self.elapsed_ms[stage] = (
            self.elapsed_ms.get(stage, 0) + (perf_counter() - started_at) * 1000
        )

    @contextmanager
    def measure(self, stage: str) -> Iterator[None]:
        started_at = perf_counter()
        try:
            yield
        finally:
            self.record(stage, started_at)


_current_ingest: ContextVar[IngestTiming | None] = ContextVar(
    "current_ingest", default=None
)


@contextmanager
def log_ingest(source: Source, provider: str) -> Iterator[IngestTiming]:
    timing = IngestTiming()
    token = _current_ingest.set(timing)
    error_type = "-"
    try:
        yield timing
    except BaseException as error:
        error_type = type(error.__cause__ or error).__name__
        raise
    finally:
        _current_ingest.reset(token)
        details = " ".join(
            [
                f"{stage}_ms={elapsed:.1f}"
                for stage, elapsed in timing.elapsed_ms.items()
            ]
            + [f"{stage}_calls={count}" for stage, count in timing.calls.items()]
            + [f"{stage}_failures={count}" for stage, count in timing.failures.items()]
        )
        logger.info(
            "graph_ingest note_id=%d revision=%d provider=%s outcome=%s error_type=%s total_ms=%.1f %s",
            source.note_id,
            source.revision,
            provider,
            timing.outcome,
            error_type,
            (perf_counter() - timing.started_at) * 1000,
            details,
        )


class TimedModelClient(AsyncClient):
    def __init__(self, provider: str, **kwargs: Any) -> None:
        super().__init__(**kwargs)
        self.provider = provider

    async def send(self, request: Request, **kwargs: Any) -> Response:
        timing = _current_ingest.get()
        operation = request.url.path.rsplit("/", 1)[-1]
        if timing is None or operation not in {
            "completions",
            "decisions",
            "embeddings",
        }:
            return await super().send(request, **kwargs)

        # Parallel requests can make these cumulative HTTP times exceed ingest wall time.
        stage = f"{self.provider}_{operation}_http"
        timing.calls[stage] += 1
        try:
            with timing.measure(stage):
                response = await super().send(request, **kwargs)
        except Exception:
            timing.failures[stage] += 1
            raise
        if response.is_error:
            timing.failures[stage] += 1
        return response
