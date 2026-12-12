use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use rusqlite::Connection;
use tempfile::TempDir;

const DATABASE_ENV: &str = "HIPPO_MIGRATION_DATABASE_URL";
const SOURCE_ENV: &str = "MIGRATION_SRC_PATH";

fn initialize_database(path: &Path) {
    let db = Connection::open(path).unwrap();
    db.execute_batch("CREATE TABLE schema_migrations (version VARCHAR(255) PRIMARY KEY);")
        .unwrap();
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../database/migrations");
    let mut paths: Vec<_> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "sql"))
        .collect();
    paths.sort_unstable();
    for path in paths {
        let sql = fs::read_to_string(&path).unwrap();
        let (up, _) = sql.split_once("-- migrate:down").unwrap();
        let version = path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .split('_')
            .next()
            .unwrap();
        db.execute_batch(up).unwrap();
        db.execute("INSERT INTO schema_migrations VALUES (?)", [version])
            .unwrap();
    }
}

struct Fixture {
    _directory: TempDir,
    root: PathBuf,
    vault: PathBuf,
    database: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let vault = root.join("My vault");
        fs::create_dir(&vault).unwrap();
        let database = root.join("existing store.sqlite3");
        initialize_database(&database);
        Self {
            _directory: directory,
            root,
            vault,
            database,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_hippo"));
        command
            .current_dir(&self.root)
            .env_remove(DATABASE_ENV)
            .env_remove(SOURCE_ENV)
            .env("NO_COLOR", "1");
        command
    }

    fn cli(&self, args: &[&str], exit: i32) -> Output {
        checked(self.command().args(args), exit)
    }

    fn vault(&self, args: &[&str], exit: i32) -> Output {
        checked(
            self.command()
                .arg("vault")
                .arg("--database")
                .arg(&self.database)
                .args(args),
            exit,
        )
    }

    fn register(&self) -> String {
        stdout(self.vault(&["add", self.vault.to_str().unwrap()], 0))
    }

    fn set_dotenv(&self) {
        fs::write(self.root.join(".env.migrations"), format!(
            "\u{feff}export {DATABASE_ENV}='sqlite:missing/../existing%20store.sqlite3'\n{DATABASE_ENV}= 'ignored broken quote\n{SOURCE_ENV}=database/migrations # literal\n"
        )).unwrap();
    }

    fn connect(&self) -> Connection {
        Connection::open(&self.database).unwrap()
    }

    fn notes(&self) -> Vec<NoteRow> {
        let db = self.connect();
        let mut query = db.prepare(
            "SELECT note_id, relative_path, revision, processing_status, deleted_at FROM note ORDER BY note_id",
        ).unwrap();
        query
            .query_map([], |row| {
                Ok(NoteRow {
                    id: row.get(0)?,
                    path: row.get(1)?,
                    revision: row.get(2)?,
                    state: row.get(3)?,
                    deleted_at: row.get(4)?,
                })
            })
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }
}

#[derive(Debug, PartialEq, Eq)]
struct NoteRow {
    id: i64,
    path: String,
    revision: i64,
    state: String,
    deleted_at: Option<String>,
}

fn checked(command: &mut Command, exit: i32) -> Output {
    let result = command.output().unwrap();
    assert_eq!(
        result.status.code(),
        Some(exit),
        "{command:?}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    result
}

fn stdout(output: Output) -> String {
    String::from_utf8(output.stdout).unwrap()
}

fn stderr(output: Output) -> String {
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn help_version_and_argument_errors() {
    let f = Fixture::new();
    assert!(stdout(f.cli(&["--help"], 0)).contains("vault"));
    assert_eq!(
        stdout(f.cli(&["--version"], 0)),
        concat!(
            "v",
            env!("CARGO_PKG_VERSION"),
            "-",
            env!("HIPPO_BUILD_COMMIT"),
            "\n"
        )
    );
    assert!(stdout(f.cli(&[], 2)).contains("Usage"));
    f.cli(&["vault"], 2);
    f.cli(&["--unknown"], 2);
    f.cli(&["vault", "missing-command"], 2);
    f.cli(&["vault", "read", "0"], 2);
    f.cli(&["vault", "notes", "1", "--limit", "101"], 2);
}

#[test]
fn registration_and_database_precedence() {
    let f = Fixture::new();
    assert_eq!(stdout(f.vault(&["list"], 0)), "No vaults registered.\n");
    let registration = format!("Vault 1: My vault\n  {}\n", f.vault.display());
    assert_eq!(f.register(), registration);
    assert_eq!(f.register(), registration);
    let nested = f.vault.join("nested");
    fs::create_dir(&nested).unwrap();
    f.vault(&["add", nested.to_str().unwrap()], 1);
    #[cfg(unix)]
    {
        let alias = f.root.join("vault alias");
        std::os::unix::fs::symlink(&f.vault, &alias).unwrap();
        assert_eq!(
            stdout(f.vault(&["add", alias.to_str().unwrap()], 0)),
            registration
        );
    }

    initialize_database(&f.root.join("alternate.sqlite3"));
    f.set_dotenv();
    assert_eq!(stdout(f.cli(&["vault", "list"], 0)), registration);
    let mut alternate = f.command();
    alternate.env(DATABASE_ENV, "sqlite:alternate.sqlite3");
    assert_eq!(
        stdout(checked(alternate.args(["vault", "list"]), 0)),
        "No vaults registered.\n"
    );
    assert_eq!(
        stdout(checked(
            f.command()
                .env(DATABASE_ENV, "sqlite:alternate.sqlite3")
                .args(["vault", "--database", f.database.to_str().unwrap(), "list"]),
            0
        )),
        registration
    );
    checked(
        f.command()
            .env(DATABASE_ENV, "sqlite:$UNEXPANDED")
            .args(["vault", "list"]),
        1,
    );
}

#[test]
fn incompatible_databases_are_rejected_without_creating_files() {
    let f = Fixture::new();
    let missing = f.root.join("missing.sqlite3");
    f.cli(
        &["vault", "--database", missing.to_str().unwrap(), "list"],
        2,
    );
    checked(
        f.command()
            .env(DATABASE_ENV, "sqlite:missing.sqlite3")
            .env(SOURCE_ENV, "database/migrations")
            .args(["vault", "list"]),
        1,
    );
    assert!(!missing.exists());

    let empty = f.root.join("unmigrated.sqlite3");
    Connection::open(&empty)
        .unwrap()
        .execute_batch("PRAGMA user_version = 1")
        .unwrap();
    assert!(
        stderr(f.cli(&["vault", "--database", empty.to_str().unwrap(), "list"], 1))
            .contains("migration")
    );

    f.connect()
        .execute(
            "INSERT INTO schema_migrations VALUES ('29991231000000')",
            [],
        )
        .unwrap();
    assert!(stderr(f.vault(&["list"], 1)).contains("29991231000000"));
}

#[test]
fn scan_index_and_ranked_search() {
    let f = Fixture::new();
    let initial = b"\xef\xbb\xbf# Cafe guide\r\n\r\nEspresso and pastries.";
    let guide = f.vault.join("guide.md");
    fs::write(&guide, initial).unwrap();
    fs::write(f.vault.join("other.MD"), "# Menu\n\nCafe and tea").unwrap();
    f.register();

    assert!(stdout(f.vault(&["scan", "1"], 0)).contains("Created: 2"));
    let rows = f.notes();
    let guide_id = rows
        .iter()
        .find(|row| row.path == "guide.md")
        .unwrap()
        .id
        .to_string();
    assert_eq!(
        stdout(f.vault(&["search", "1", "café"], 0)),
        "No matching notes.\n"
    );
    assert_eq!(f.vault(&["read", &guide_id], 0).stdout, initial);
    assert!(stdout(f.vault(&["status", &guide_id], 0)).contains("pending"));

    let first = stdout(f.vault(&["notes", "1", "--limit", "1"], 0));
    let second = stdout(f.vault(&["notes", "1", "--after", &rows[0].id.to_string()], 0));
    assert!(first.contains(&rows[0].path) && !first.contains(&rows[1].path));
    assert!(second.contains(&rows[1].path) && !second.contains(&rows[0].path));

    assert!(stdout(f.vault(&["index", "1"], 0)).contains("Indexed: 2"));
    let status = stdout(f.vault(&["status", &guide_id], 0));
    assert!(status.contains("ready") && status.contains("markdown-v3"));
    let ranked = stdout(f.vault(&["search", "1", "CAFÉ"], 0));
    assert!(ranked.find("guide.md").unwrap() < ranked.find("other.MD").unwrap());
    let page = stdout(f.vault(&["search", "1", "cafe", "--offset", "1", "--limit", "1"], 0));
    assert!(page.contains("other.MD") && !page.contains("guide.md"));
    assert!(stdout(f.vault(&["index", "1"], 0)).contains("Unchanged: 2"));

    fs::write(guide, "# Tea guide\n\nOolong").unwrap();
    assert!(stdout(f.vault(&["search", "1", "cafe"], 0)).contains("guide.md"));
    assert!(stdout(f.vault(&["scan", "1"], 0)).contains("Updated: 1"));
    assert!(!stdout(f.vault(&["search", "1", "cafe"], 0)).contains("guide.md"));
    assert!(stdout(f.vault(&["index", "1"], 0)).contains("Indexed: 1"));
    assert!(stdout(f.vault(&["search", "1", "oolong"], 0)).contains("guide.md"));
    let updated = f
        .notes()
        .into_iter()
        .find(|row| row.path == "guide.md")
        .unwrap();
    assert_eq!(
        (
            updated.id.to_string(),
            updated.revision,
            updated.state.as_str(),
            updated.deleted_at
        ),
        (guide_id, 2, "ready", None)
    );
}

#[test]
fn incomplete_refresh_keeps_captures_and_defers_deletion() {
    let f = Fixture::new();
    let note = f.vault.join("note.md");
    fs::write(&note, "# First\n\nOriginal body").unwrap();
    f.register();
    assert!(stdout(f.vault(&["refresh", "1"], 0)).contains("Index: Indexed: 1"));
    let before = f.notes();

    fs::remove_file(note).unwrap();
    fs::write(f.vault.join("other.md"), "# New").unwrap();
    let invalid = f.vault.join("invalid.md");
    fs::write(&invalid, b"\xff").unwrap();
    let error = stderr(f.vault(&["refresh", "1"], 1));
    assert!(error.contains("Source note must contain valid UTF-8"));
    assert!(error.contains("Indexing was not run"));
    assert_eq!(f.notes(), before);
    assert!(stdout(f.vault(&["read", "1"], 0)).contains("Original body"));

    fs::remove_file(invalid).unwrap();
    let refreshed = stdout(f.vault(&["refresh", "1"], 0));
    assert!(
        refreshed.contains("Created: 1")
            && refreshed.contains("Deleted: 1")
            && refreshed.contains("Index: Indexed: 1")
    );
    let after = f.notes();
    assert_eq!((after[0].id, after[0].path.as_str()), (1, "note.md"));
    assert!(after[0].deleted_at.is_some());
    assert_eq!(
        (
            after[1].id,
            after[1].path.as_str(),
            after[1].revision,
            after[1].state.as_str()
        ),
        (2, "other.md", 1, "ready")
    );
    assert!(after[1].deleted_at.is_none());
    f.vault(&["read", "1"], 1);
    assert_eq!(
        stdout(f.vault(&["search", "1", "original"], 0)),
        "No matching notes.\n"
    );
}

#[test]
fn seed_validates_before_writing_and_preserves_existing_captures() {
    let f = Fixture::new();
    f.set_dotenv();
    fs::write(f.vault.join("first.md"), "# Original").unwrap();
    let invalid = f.vault.join("invalid.txt");
    fs::write(&invalid, "invalid").unwrap();
    let path = f.vault.to_str().unwrap();
    f.cli(&["seed", path], 1);
    assert_eq!(stdout(f.vault(&["list"], 0)), "No vaults registered.\n");
    fs::remove_file(invalid).unwrap();
    assert!(stdout(f.cli(&["seed", path], 0)).contains("Notes inserted: 1"));
    fs::write(f.vault.join("first.md"), "# Updated").unwrap();
    assert!(stdout(f.cli(&["seed", path], 0)).contains("existing active notes skipped: 1"));
    assert_eq!(stdout(f.vault(&["read", "1"], 0)), "# Original");
}

#[test]
fn indexing_retains_yaml_types_and_markdown_links() {
    let f = Fixture::new();
    f.register();
    fs::write(f.vault.join("post.md"), concat!(
        "---\ntitle: Café\ntags: ['#a', a, b]\ncreated: 2026-10-10\nactive: yes\nsize: 1:30\n---\n",
        "# Heading\n\n[Été](café.md) and ![alt](cat.png)\n"
    )).unwrap();
    assert!(stdout(f.vault(&["refresh", "1"], 0)).contains("Index: Indexed: 1"));
    let (metadata, tags, headings, links): (String, String, String, String) = f
        .connect()
        .query_row(
            "SELECT frontmatter_json, tags_json, headings_json, links_json FROM note_index",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    let decode = |json: &str| serde_json::from_str::<serde_json::Value>(json).unwrap();
    assert_eq!(
        decode(&metadata),
        serde_json::json!({"title":"Café", "tags":["#a","a","b"], "created":"2026-10-10", "active":true, "size":90})
    );
    assert_eq!(decode(&tags), serde_json::json!(["a", "b"]));
    assert_eq!(
        decode(&headings),
        serde_json::json!([{"level":1,"text":"Heading"}])
    );
    assert_eq!(
        decode(&links),
        serde_json::json!([{"kind":"link","label":"Été","target":"caf%C3%A9.md"},{"kind":"image","label":"alt","target":"cat.png"}])
    );
}

#[test]
fn database_parent_follows_a_dangling_symlink_target() {
    let f = Fixture::new();
    let other = f.root.join("other");
    fs::create_dir(&other).unwrap();
    let name = f.database.file_name().unwrap();
    initialize_database(&other.join(name));
    std::os::unix::fs::symlink("other/missing", f.root.join("alias")).unwrap();
    f.register();
    let command = &mut f.command();
    command
        .env(DATABASE_ENV, "sqlite:alias/../existing%20store.sqlite3")
        .env(SOURCE_ENV, "migrations")
        .args(["vault", "list"]);
    assert_eq!(stdout(checked(command, 0)), "No vaults registered.\n");
}
