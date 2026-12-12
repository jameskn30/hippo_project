from functools import cache
from unicodedata import normalize

from pydantic import BaseModel

ENTITY_LABELS = {
    "person": "The name of a specific human, such as Maya Chen.",
    "project": "The name of a project or initiative, such as Hippo.",
    "component": "A named module, subsystem, or feature within a project, such as Vault Scanner.",
    "tool": "A named developer tool, library, framework, or database, such as Neo4j.",
}

# Map the model's relation labels to the phrases stored in the graph.
RELATIONS = {
    "maintainer_of": ("person", ("project", "component"), "maintains"),
    "uses_software": (("project", "component"), "tool", "uses"),
    "depends_on": (
        ("project", "component"),
        ("project", "component", "tool"),
        "depends on",
    ),
    "contains": ("project", "component", "contains"),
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


@cache
def graph_model():
    from gliner2.joint_ie import JointIE

    model = JointIE(entity_model())
    schema = model.create_schema().entities(ENTITY_LABELS)
    for name, (head, tail, _) in RELATIONS.items():
        schema.relation(name, head, tail, threshold=0.5, candidate_threshold=0.25)
    return model, schema


def extract_graph(content: str) -> tuple[list[dict[str, str]], list[dict[str, str]]]:
    if not content.strip():
        return [], []

    model, schema = graph_model()
    result = model.extract_long(content, schema)
    if not result.feasible:
        raise ValueError("GLiNER could not resolve the note's relationships")

    nodes = {
        entity.id: {
            "identity": f"{entity.type}:{normalize('NFKC', entity.text).casefold()}",
            "name": entity.text,
            "kind": entity.type,
        }
        for entity in result.entities
    }
    facts = []
    for relation in result.relations:
        head = nodes[relation.head]
        tail = nodes[relation.tail]
        if head["identity"] == tail["identity"]:
            continue
        predicate = RELATIONS[relation.type][2]
        facts.append(
            {
                "head": head["identity"],
                "tail": tail["identity"],
                "name": predicate.replace(" ", "_"),
                "text": f"{head['name']} {predicate} {tail['name']}",
            }
        )
    return list(nodes.values()), facts
