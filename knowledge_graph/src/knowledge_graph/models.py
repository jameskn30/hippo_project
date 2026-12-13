from datetime import datetime

from pydantic import BaseModel, Field


class Source(BaseModel):
    note_id: int = Field(gt=0)
    revision: int = Field(gt=0)
    path: str = Field(min_length=1)


class Fact(BaseModel):
    text: str
    valid_at: datetime | None
    invalid_at: datetime | None
    sources: list[Source]
