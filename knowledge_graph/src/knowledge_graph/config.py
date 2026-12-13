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
    graph_provider: Literal["gliner", "ollama", "opencode-go"] = Field(
        default="gliner", validation_alias="HIPPO_GRAPH_PROVIDER"
    )
    embedding_provider: EmbeddingProvider | None = Field(
        default=None, validation_alias="HIPPO_GRAPH_EMBEDDING_PROVIDER"
    )
    ollama_url: str = Field(
        default="http://127.0.0.1:11434/v1", validation_alias="HIPPO_OLLAMA_URL"
    )
    ollama_model: str = Field(
        default="qwen3:4b-instruct-2507-q4_K_M", validation_alias="HIPPO_OLLAMA_MODEL"
    )
    ollama_embedding_model: str = Field(
        default="embeddinggemma-2:latest",
        validation_alias="HIPPO_OLLAMA_EMBEDDING_MODEL",
    )
    opencode_model: str | None = Field(
        default=None, validation_alias="HIPPO_OPENCODE_MODEL"
    )
    opencode_api_key: SecretStr | None = Field(
        default=None, validation_alias="OPENCODE_API_KEY"
    )
    llm_inference_timeout: PositiveInt = 120

    @property
    def resolved_embedding_provider(self) -> EmbeddingProvider:
        return self.embedding_provider or (
            "opencode-go" if self.graph_provider == "opencode-go" else "ollama"
        )

    @model_validator(mode="after")
    def validate_provider(self) -> Self:
        if self.graph_provider == "opencode-go":
            if (
                self.opencode_api_key is None
                or not self.opencode_api_key.get_secret_value().strip()
            ):
                raise ValueError(
                    "OPENCODE_API_KEY is required for the opencode-go graph provider"
                )
        elif (
            self.graph_provider == "ollama" and self.embedding_provider == "opencode-go"
        ):
            raise ValueError(
                "OpenCode Go embeddings require the opencode-go graph provider"
            )
        return self
