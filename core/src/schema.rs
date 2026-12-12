use std::collections::BTreeSet;

use anyhow::{Result, bail, ensure};
use rusqlite::Connection;

// Keep in sync with database/migrations.
const EXPECTED: [&str; 8] = [
    "20261017000100",
    "20261114000100",
    "20261114000200",
    "20261114000300",
    "20261114000400",
    "20261114000500",
    "20261114000600",
    "20261114000700",
];

pub(crate) fn validate(db: &Connection) -> Result<()> {
    let mut statement = match db.prepare("SELECT CAST(version AS TEXT) FROM schema_migrations") {
        Ok(statement) => statement,
        Err(rusqlite::Error::SqliteFailure(_, Some(message)))
            if matches!(
                message.as_str(),
                "no such table: schema_migrations" | "no such column: version"
            ) =>
        {
            bail!(
                "Database migration history is missing or invalid. Initialize or migrate the selected database with dbmate before use."
            )
        }
        Err(error) => return Err(error.into()),
    };
    let applied: BTreeSet<String> = statement
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let applied: BTreeSet<&str> = applied.iter().map(String::as_str).collect();
    let expected = BTreeSet::from(EXPECTED);
    let unsupported = applied.difference(&expected).copied().collect::<Vec<_>>();
    ensure!(
        unsupported.is_empty(),
        "Unsupported database migrations: {}. Use a Hippo version compatible with this database.",
        unsupported.join(", ")
    );
    let missing = expected.difference(&applied).copied().collect::<Vec<_>>();
    ensure!(
        missing.is_empty(),
        "Database is missing migrations: {}. Apply Hippo migrations to the selected database before use.",
        missing.join(", ")
    );
    Ok(())
}
