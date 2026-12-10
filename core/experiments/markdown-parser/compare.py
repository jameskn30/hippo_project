"""Compare parser output and fresh-vault refresh time on a synthetic corpus."""

import argparse
import json
import sqlite3
import subprocess
from contextlib import closing
from dataclasses import asdict
from functools import cache
from pathlib import Path
from statistics import median
from tempfile import TemporaryDirectory
from time import perf_counter
from typing import TypedDict
from unittest.mock import patch

import yaml
from markdown_it import MarkdownIt

from hippo.vault import indexer, parser
from hippo.vault.models import ParsedNote
from hippo.vault.refresher import VaultRefresher
from hippo.vault.repository import VaultRepository

EXPERIMENT = Path(__file__).resolve().parent
ROOT = EXPERIMENT.parents[2]


class InputNote(TypedDict):
    content: str
    relative_path: str


@cache
def markdown_parser(preset: str) -> MarkdownIt:
    """Reuse the configured CommonMark parser across notes in the tuned variant."""
    return MarkdownIt(preset)


def parse_tuned(note: InputNote) -> ParsedNote:
    """Run the existing parser with LibYAML and cached CommonMark configuration."""
    with (
        patch.object(yaml, "SafeLoader", yaml.CSafeLoader),
        patch.object(parser, "MarkdownIt", markdown_parser),
    ):
        return parser.parse_note(**note)


def rust_parse(notes: list[InputNote]) -> tuple[float, list[dict[str, object]]]:
    """Run one release process and get its internally timed batch results."""
    binary = EXPERIMENT / "target/release/hippo-parser-experiment"
    process = subprocess.run(
        [str(binary)], input=json.dumps(notes), text=True, stdout=subprocess.PIPE, check=True
    )
    batch = json.loads(process.stdout)
    return batch["parse_seconds"], batch["notes"]


def canonical(result: dict[str, object]) -> dict[str, str]:
    """Compare the stored JSON values independently of serialization formatting."""
    fields = {}
    for field, value in result.items():
        if not isinstance(value, str):
            raise TypeError(f"Expected text in {field}")
        fields[field] = (
            json.dumps(json.loads(value), sort_keys=True) if field.endswith("_json") else value
        )
    return fields


def python_result(note: InputNote, *, tuned: bool) -> dict[str, object]:
    """Return the same success or error envelope as the Rust executable."""
    parse = parse_tuned if tuned else lambda item: parser.parse_note(**item)
    try:
        return {"Ok": asdict(parse(note))}
    except ValueError as error:
        return {"Err": str(error)}


def differences(expected: dict[str, object], actual: dict[str, object]) -> list[str]:
    """Return fields with different behavior, including parse failures."""
    if "Err" in expected or "Err" in actual:
        return [] if expected == actual else ["error"]
    expected_fields, actual_fields = expected["Ok"], actual["Ok"]
    if not isinstance(expected_fields, dict) or not isinstance(actual_fields, dict):
        raise TypeError("Expected an object for successful parse results")
    left, right = canonical(expected_fields), canonical(actual_fields)
    return sorted(key for key in left.keys() | right.keys() if left.get(key) != right.get(key))


def check_parity() -> None:
    fixtures = json.loads((EXPERIMENT / "fixtures.json").read_text(encoding="utf-8"))
    fixtures.extend(
        {"relative_path": f"seed/{path.name}", "content": path.read_text(encoding="utf-8")}
        for path in sorted((ROOT / "seed-md-data").glob("*.md"))
    )
    fixtures.extend(
        [
            {
                "relative_path": "bounded/yaml-too-deep.md",
                "content": "---\nvalue: " + "[" * 51 + "0" + "]" * 51 + "\n---\n# Body",
            },
            {
                "relative_path": "bounded/yaml-too-long.md",
                "content": "---\nvalue: " + "a" * (64 * 1024) + "\n---\n# Body",
            },
            {
                "relative_path": "bounded/note-too-long.md",
                "content": "あ" * (10 * 1024 * 1024 // 3 + 1),
            },
            synthetic_note(0),
        ]
    )
    _, rust_results = rust_parse(fixtures)
    mismatch_counts = {"tuned": 0, "rust": 0}
    for note, rust in zip(fixtures, rust_results, strict=True):
        baseline = python_result(note, tuned=False)
        for label, result in (("tuned", python_result(note, tuned=True)), ("rust", rust)):
            mismatch = differences(baseline, result)
            if mismatch:
                mismatch_counts[label] += 1
                print(f"{label} mismatch in {note['relative_path']}: {', '.join(mismatch)}")
    for label, mismatches in mismatch_counts.items():
        print(f"{label} parity: {len(fixtures) - mismatches}/{len(fixtures)}")


def synthetic_note(number: int) -> InputNote:
    note = (
        f"---\ntitle: Project note {number}\ntags: [hippo, research]\n"
        "created: 2026-10-10\n---\n# Project summary\n\n"
        "This project captures local Markdown notes for retrieval. "
        "See [another note](../note.md) for context.\n\n"
        "## Experiments\n\n"
        + ("A **formatted** paragraph with \x60code\x60 and notes about the project.\n\n" * 20)
    )
    return {"relative_path": f"folder-{number // 250}/note-{number}.md", "content": note}


def initialize_database(path: Path) -> None:
    """Prepare a fresh benchmark database from the existing up migrations."""
    migrations = sorted((ROOT / "database/migrations").glob("*.sql"))
    with closing(sqlite3.connect(path)) as connection, connection:
        connection.execute("CREATE TABLE schema_migrations (version TEXT PRIMARY KEY)")
        for migration in migrations:
            up = migration.read_text(encoding="utf-8").partition("-- migrate:down")[0]
            connection.executescript(up)
            connection.execute(
                "INSERT INTO schema_migrations VALUES (?)", (migration.name.split("_", 1)[0],)
            )


def time_refresh(db: Path, vault: Path, count: int, *, tuned: bool) -> tuple[float, float]:
    """Time the real scanner and indexer with the selected Python parser."""
    initialize_database(db)
    parse_seconds = 0.0

    def measure_parse(content: str, relative_path: str) -> ParsedNote:
        nonlocal parse_seconds
        start = perf_counter()
        result = parser.parse_note(content, relative_path)
        parse_seconds += perf_counter() - start
        return result

    loader = yaml.CSafeLoader if tuned else yaml.SafeLoader
    markdown = markdown_parser if tuned else MarkdownIt
    with (
        VaultRepository(db) as repository,
        patch.object(indexer, "parse_note", measure_parse),
        patch.object(yaml, "SafeLoader", loader),
        patch.object(parser, "MarkdownIt", markdown),
    ):
        registered = repository.create_vault(vault, "Parser benchmark")
        start = perf_counter()
        result = VaultRefresher(repository).refresh(registered.vault_id)
        refresh_seconds = perf_counter() - start
    if result.scan.created != count or result.index is None or result.index.indexed != count:
        raise RuntimeError(f"Expected a fresh scan and index of all {count} notes, got {result}")
    return refresh_seconds, parse_seconds


def benchmark(count: int, repeats: int) -> None:
    notes = [synthetic_note(i) for i in range(count)]
    baseline_refresh, baseline_parse = [], []
    tuned_refresh, tuned_parse, rust_parse_samples = [], [], []
    with TemporaryDirectory(prefix="hippo-parser-") as temp:
        directory = Path(temp).resolve()
        vault = directory / "vault"
        for note in notes:
            path = vault / note["relative_path"]
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(note["content"], encoding="utf-8")
        for run in range(repeats):
            for tuned in (bool(run % 2), not bool(run % 2)):
                refresh, parse = time_refresh(
                    directory / f"{run}-{tuned}.sqlite3", vault, count, tuned=tuned
                )
                (tuned_refresh if tuned else baseline_refresh).append(refresh)
                (tuned_parse if tuned else baseline_parse).append(parse)
            parse, results = rust_parse(notes)
            if len(results) != count or any("Ok" not in result for result in results):
                raise RuntimeError("Rust did not produce an index result for every generated note")
            rust_parse_samples.append(parse)
            print(
                f"run {run + 1}: Python refresh {baseline_refresh[-1]:.3f}s "
                f"(parse {baseline_parse[-1]:.3f}s), "
                f"tuned Python refresh {tuned_refresh[-1]:.3f}s "
                f"(parse {tuned_parse[-1]:.3f}s), Rust parse {parse:.3f}s",
                flush=True,
            )
    modeled = median(
        refresh - python + rust
        for refresh, python, rust in zip(
            baseline_refresh, baseline_parse, rust_parse_samples, strict=True
        )
    )
    print(f"median Python refresh {median(baseline_refresh):.3f}s")
    print(f"median tuned Python refresh {median(tuned_refresh):.3f}s")
    print(
        f"median parse seconds: Python {median(baseline_parse):.3f}, "
        f"tuned {median(tuned_parse):.3f}, Rust {median(rust_parse_samples):.3f}"
    )
    print(f"modeled Rust refresh {modeled:.3f}s (Python refresh less Python parse plus Rust parse)")


def main() -> None:
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--notes", type=int, default=9_000)
    cli.add_argument("--repeats", type=int, default=3)
    cli.add_argument("--parity-only", action="store_true")
    args = cli.parse_args()
    if not 1 <= args.notes <= 9_960 or args.repeats < 1:
        cli.error("Use 1..9960 notes and at least one repeat")
    check_parity()
    if not args.parity_only:
        benchmark(args.notes, args.repeats)


if __name__ == "__main__":
    main()
