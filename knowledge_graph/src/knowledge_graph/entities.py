from functools import cache

from pydantic import BaseModel

ENTITY_LABELS = {
    "person": "The name of a specific human, such as Maya Chen.",
    "project": "The name of a project or initiative, such as Hippo.",
    "component": "A named module, subsystem, or feature within a project, such as Vault Scanner.",
    "tool": "A named developer tool, library, framework, or database, such as Neo4j.",
}


class Mention(BaseModel):
    label: str
    text: str
    start: int
    end: int
    confidence: float


@cache
def entity_model():
    from gliner2 import AutoExtractor

    return AutoExtractor.from_pretrained(
        "fastino/gliner2.5-small-v1",
        revision="b5d42bf7dc7d01c40304ae4ed43c2f13c325a75b",
        map_location="cpu",
    )


def extract_mentions(content: str) -> list[Mention]:
    if not content.strip():
        return []

    result = entity_model().extract_entities_long(
        content,
        ENTITY_LABELS,
        include_spans=True,
        include_confidence=True,
    )
    mentions = [
        Mention(label=label, **span)
        for label, spans in result["entities"].items()
        for span in spans
    ]
    return sorted(
        mentions, key=lambda mention: (mention.start, mention.end, mention.label)
    )
