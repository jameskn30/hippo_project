"""Executable CLI contract for both the current Python core and its successor.

Set HIPPO_TEST_COMMAND to an alternate CLI command, using an absolute path for
its executable. Each test gets its own vault and database.
"""

import os
import shlex
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from contextlib import closing
from pathlib import Path
from urllib.parse import quote

ROOT = Path(__file__).resolve().parents[2]
MIGRATIONS = ROOT / "database/migrations"
DATABASE_ENV = "HIPPO_MIGRATION_DATABASE_URL"
SOURCE_ENV = "MIGRATION_SRC_PATH"
PROCESSOR = "markdown-v3"


def initialize_database(path: Path) -> None:
    """Apply the repository SQL and record the dbmate migration versions."""
    with closing(sqlite3.connect(path)) as connection, connection:
        connection.execute("CREATE TABLE schema_migrations (version VARCHAR(255) PRIMARY KEY)")
        for migration in sorted(MIGRATIONS.glob("*.sql")):
            up_sql = migration.read_text(encoding="utf-8").split("-- migrate:down", 1)[0]
            version = migration.name.split("_", 1)[0]
            connection.executescript(up_sql)
            connection.execute("INSERT INTO schema_migrations VALUES (?)", (version,))


class HippoCliContract(unittest.TestCase):
    def setUp(self) -> None:
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.vault = self.root / "My vault"
        self.vault.mkdir()
        self.database = self.root / "existing store.sqlite3"
        initialize_database(self.database)

    def cli(
        self, *arguments: str, expected: int = 0, env: dict[str, str] | None = None
    ) -> subprocess.CompletedProcess[bytes]:
        command = shlex.split(os.environ.get("HIPPO_TEST_COMMAND", ""))
        if not command:
            command = [sys.executable, "-m", "hippo"]
        environment = os.environ.copy()
        for name in (DATABASE_ENV, SOURCE_ENV, "FORCE_COLOR", "CLICOLOR_FORCE"):
            environment.pop(name, None)
        environment.update({"COLUMNS": "160", "NO_COLOR": "1"})
        environment.update(env or {})
        result = subprocess.run(
            [*command, *arguments],
            capture_output=True,
            cwd=self.root,
            env=environment,
            timeout=15,
            check=False,
        )
        self.assertEqual(
            result.returncode,
            expected,
            "\n".join([" ".join(arguments), result.stdout.decode(), result.stderr.decode()]),
        )
        return result

    def vault_cli(self, *arguments: str, expected: int = 0) -> str:
        return self.cli(
            "vault", "--database", str(self.database), *arguments, expected=expected
        ).stdout.decode()

    def note_rows(self) -> list[tuple]:
        with closing(sqlite3.connect(self.database)) as connection:
            return connection.execute(
                """SELECT note_id, relative_path, revision, processing_status, deleted_at
                FROM note ORDER BY note_id"""
            ).fetchall()

    def test_help_version_and_argument_errors(self) -> None:
        self.assertIn(b"vault", self.cli("--help").stdout)
        self.assertRegex(self.cli("--version").stdout, rb"^Hippo core \d+\.\d+\.\d+")
        self.assertIn(b"Usage", self.cli(expected=2).stdout)
        self.cli("vault", expected=2)
        self.cli("--unknown", expected=2)
        self.cli("vault", "missing-command", expected=2)
        self.cli("vault", "read", "0", expected=2)
        self.cli("vault", "notes", "1", "--limit", "101", expected=2)

    def test_registration_and_database_precedence(self) -> None:
        self.assertEqual(self.vault_cli("list"), "No vaults registered.\n")
        registration = f"Vault 1: {self.vault.name}\n  {self.vault}\n"
        self.assertEqual(self.vault_cli("add", str(self.vault)), registration)
        self.assertEqual(self.vault_cli("add", str(self.vault)), registration)
        nested = self.vault / "nested"
        nested.mkdir()
        self.vault_cli("add", str(nested), expected=1)

        alternate = self.root / "alternate.sqlite3"
        initialize_database(alternate)
        (self.root / ".env.migrations").write_text(
            f"{DATABASE_ENV}=sqlite:{quote(self.database.name)}\n"
            f"{SOURCE_ENV}=database/migrations\n",
            encoding="utf-8",
        )
        self.assertEqual(self.cli("vault", "list").stdout.decode(), registration)
        environment = {DATABASE_ENV: "sqlite:alternate.sqlite3"}
        self.assertEqual(
            self.cli("vault", "list", env=environment).stdout, b"No vaults registered.\n"
        )
        explicit = self.cli("vault", "--database", str(self.database), "list", env=environment)
        self.assertEqual(explicit.stdout.decode(), registration)
        self.cli("vault", "list", expected=1, env={DATABASE_ENV: "sqlite:$UNEXPANDED"})

    def test_unmigrated_and_newer_databases_are_rejected(self) -> None:
        empty = self.root / "unmigrated.sqlite3"
        with closing(sqlite3.connect(empty)) as connection:
            connection.execute("PRAGMA user_version = 1")
        unmigrated = self.cli("vault", "--database", str(empty), "list", expected=1)
        self.assertIn(b"migration", unmigrated.stderr.lower())
        with closing(sqlite3.connect(self.database)) as connection, connection:
            connection.execute("INSERT INTO schema_migrations VALUES ('29991231000000')")
        newer = self.cli("vault", "--database", str(self.database), "list", expected=1)
        self.assertIn(b"29991231000000", newer.stderr)

    def test_scan_index_and_ranked_search(self) -> None:
        initial = b"\xef\xbb\xbf# Cafe guide\r\n\r\nEspresso and pastries."
        guide = self.vault / "guide.md"
        guide.write_bytes(initial)
        (self.vault / "other.MD").write_text("# Menu\n\nCafe and tea", encoding="utf-8")
        self.vault_cli("add", str(self.vault))

        self.assertIn("Created: 2", self.vault_cli("scan", "1"))
        by_path = {path: note_id for note_id, path, *_ in self.note_rows()}
        guide_id = str(by_path["guide.md"])
        self.assertEqual(self.vault_cli("search", "1", "café"), "No matching notes.\n")
        read = self.cli("vault", "--database", str(self.database), "read", guide_id)
        self.assertEqual(read.stdout, initial)
        self.assertIn("pending", self.vault_cli("status", guide_id))

        first_id = min(by_path.values())
        first_page = self.vault_cli("notes", "1", "--limit", "1")
        second_page = self.vault_cli("notes", "1", "--after", str(first_id))
        for path, note_id in by_path.items():
            expected, other = (
                (first_page, second_page) if note_id == first_id else (second_page, first_page)
            )
            self.assertIn(path, expected)
            self.assertNotIn(path, other)

        self.assertIn("Indexed: 2", self.vault_cli("index", "1"))
        status = self.vault_cli("status", guide_id)
        self.assertIn("ready", status)
        self.assertIn(PROCESSOR, status)
        ranked = self.vault_cli("search", "1", "CAFÉ")
        self.assertLess(ranked.index("guide.md"), ranked.index("other.MD"))
        page = self.vault_cli("search", "1", "cafe", "--offset", "1", "--limit", "1")
        self.assertIn("other.MD", page)
        self.assertNotIn("guide.md", page)
        self.assertIn("Unchanged: 2", self.vault_cli("index", "1"))

        guide.write_text("# Tea guide\n\nOolong", encoding="utf-8")
        self.assertIn("guide.md", self.vault_cli("search", "1", "cafe"))
        self.assertIn("Updated: 1", self.vault_cli("scan", "1"))
        self.assertNotIn("guide.md", self.vault_cli("search", "1", "cafe"))
        self.assertIn("Indexed: 1", self.vault_cli("index", "1"))
        self.assertIn("guide.md", self.vault_cli("search", "1", "oolong"))
        stored = next(row for row in self.note_rows() if row[1] == "guide.md")
        self.assertEqual(stored, (int(guide_id), "guide.md", 2, "ready", None))

    def test_incomplete_refresh_keeps_captures_and_defers_deletion(self) -> None:
        note = self.vault / "note.md"
        note.write_text("# First\n\nOriginal body", encoding="utf-8")
        self.vault_cli("add", str(self.vault))
        self.assertIn("Index: Indexed: 1", self.vault_cli("refresh", "1"))
        before = self.note_rows()

        note.unlink()
        (self.vault / "other.md").write_text("# New", encoding="utf-8")
        invalid = self.vault / "invalid.txt"
        invalid.write_text("Non-Markdown file", encoding="utf-8")
        failed = self.cli("vault", "--database", str(self.database), "refresh", "1", expected=1)
        self.assertIn(b"Indexing was not run", failed.stderr)
        self.assertEqual(self.note_rows(), before)
        self.assertIn("Original body", self.vault_cli("read", "1"))

        invalid.unlink()
        refreshed = self.vault_cli("refresh", "1")
        self.assertIn("Created: 1", refreshed)
        self.assertIn("Deleted: 1", refreshed)
        self.assertIn("Index: Indexed: 1", refreshed)
        deleted, replacement = self.note_rows()
        self.assertEqual(deleted[:2], (1, "note.md"))
        self.assertIsNotNone(deleted[4])
        self.assertEqual(replacement, (2, "other.md", 1, "ready", None))
        self.vault_cli("read", "1", expected=1)
        self.assertEqual(self.vault_cli("search", "1", "original"), "No matching notes.\n")
