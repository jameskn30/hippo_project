from typing import Literal, Self

from pydantic import Field, PositiveInt, SecretStr, model_validator
from pydantic_settings import BaseSettings, SettingsConfigDict

EmbeddingProvider = Literal["ollama", "opencode-go"]


class Settings(BaseSettings):
    model_config = SettingsConfigDict(
        env_file=".env",
        env_ignore_empty=True,
        extra="ignore",
        str_strip_whitespace=True,
        hide_input_in_errors=True,
    )

    neo4j_uri: str = Field(default="", min_length=1, validation_alias="NEO4J_URI")
    hippo_graph_provider: Literal["ollama", "opencode-go"] = "ollama"
    hippo_graph_embedding_provider: EmbeddingProvider | None = None
    hippo_ollama_url: str = "http://127.0.0.1:11434/v1"
    hippo_ollama_model: str = "qwen3:4b-instruct-2507-q4_K_M"
    hippo_ollama_embedding_model: str = "embeddinggemma-2:latest"
    hippo_opencode_model: str | None = None
    hippo_opencode_extraction_thinking: bool = False
    opencode_api_key: SecretStr | None = None
    llm_inference_timeout: PositiveInt = 120

    @property
    def resolved_embedding_provider(self) -> EmbeddingProvider:
        return self.hippo_graph_embedding_provider or (
            "opencode-go" if self.hippo_graph_provider == "opencode-go" else "ollama"
        )

    @property
    def opencode_key(self) -> str:
        if self.hippo_graph_provider == "opencode-go" and self.opencode_api_key:
            return self.opencode_api_key.get_secret_value().strip()
        return ""

    @model_validator(mode="after")
    def validate_provider(self) -> Self:
        if self.hippo_graph_provider == "opencode-go" and not self.opencode_key:
            raise ValueError(
                "OPENCODE_API_KEY is required for the opencode-go graph provider"
            )
        if (
            self.hippo_graph_provider == "ollama"
            and self.hippo_graph_embedding_provider == "opencode-go"
        ):
            raise ValueError(
                "OpenCode Go embeddings require the opencode-go graph provider"
            )
        return self
