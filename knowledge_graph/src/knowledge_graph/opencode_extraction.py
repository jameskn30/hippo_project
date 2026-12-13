import json
import logging
from contextvars import ContextVar
from typing import Any

from graphiti_core.llm_client.config import LLMConfig, ModelSize
from graphiti_core.llm_client.openai_generic_client import OpenAIGenericClient
from graphiti_core.prompts.models import Message
from httpx import Request, Response
from openai import AsyncOpenAI
from pydantic import BaseModel, ValidationError

from .ingest_timing import TimedModelClient

logger = logging.getLogger("uvicorn.error.hippo.extraction")
_without_thinking: ContextVar[bool] = ContextVar("without_thinking", default=False)


class InvalidExtractionResponse(RuntimeError):
    pass


class OpenCodeHttpClient(TimedModelClient):
    async def send(self, request: Request, **kwargs: Any) -> Response:
        if _without_thinking.get() and request.url.path.endswith("/chat/completions"):
            body = json.loads(request.content)
            body["thinking"] = {"type": "disabled"}
            headers = request.headers.copy()
            headers.pop("content-length", None)
            request = Request(
                request.method,
                request.url,
                headers=headers,
                json=body,
                extensions=request.extensions,
            )
        return await super().send(request, **kwargs)


class OpenCodeExtractionClient(OpenAIGenericClient):
    def __init__(self, config: LLMConfig, client: AsyncOpenAI, *, thinking: bool):
        super().__init__(
            config=config, client=client, structured_output_mode="json_object"
        )
        self.disable_thinking = not thinking and (config.model or "").startswith(
            "deepseek-"
        )

    async def generate_response(
        self,
        messages: list[Message],
        response_model: type[BaseModel] | None = None,
        max_tokens: int | None = None,
        model_size: ModelSize = ModelSize.medium,
        group_id: str | None = None,
        prompt_name: str | None = None,
        *,
        attribute_extraction: bool = False,
        model: str | None = None,
    ) -> dict[str, Any]:
        generate = super().generate_response

        async def complete(prompt: list[Message]) -> dict[str, Any]:
            result = await generate(
                prompt,
                response_model=response_model,
                max_tokens=max_tokens,
                model_size=model_size,
                group_id=group_id,
                prompt_name=prompt_name,
                attribute_extraction=attribute_extraction,
                model=model,
            )
            if response_model is not None:
                response_model.model_validate(result)
            return result

        token = _without_thinking.set(self.disable_thinking)
        try:
            try:
                return await complete([message.model_copy() for message in messages])
            except ValidationError:
                logger.warning("graph_extraction_schema_retry prompt=%s", prompt_name)

            retry = [message.model_copy() for message in messages]
            retry[-1].content += (
                "\n\nThe previous response failed validation. "
                "Return an object with every required field in the schema."
            )
            try:
                return await complete(retry)
            except ValidationError:
                raise InvalidExtractionResponse(
                    "Invalid extraction response after retry"
                ) from None
        finally:
            _without_thinking.reset(token)
