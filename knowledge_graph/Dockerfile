FROM python:3.12-slim
COPY --from=ghcr.io/astral-sh/uv:0.13.13 /uv /usr/local/bin/uv

WORKDIR /app
ENV PATH="/app/.venv/bin:${PATH}"
COPY pyproject.toml uv.lock ./
RUN uv sync --locked --no-dev --no-install-project --no-cache
COPY src ./src
RUN uv sync --locked --no-dev --no-editable

CMD ["uvicorn", "knowledge_graph.app:app", "--host", "0.0.0.0", "--port", "8000"]
