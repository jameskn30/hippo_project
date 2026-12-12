use std::{
    env, fs,
    path::{Path, PathBuf},
};

use adotenv::{Dialect, parse_with};
use anyhow::{Context, Result, bail, ensure};
use percent_encoding::percent_decode_str;
use rustix::fs::{Access, access};

const ENV_FILE: &str = ".env.migrations";
const DATABASE_URL: &str = "HIPPO_MIGRATION_DATABASE_URL";
const MIGRATIONS: &str = "MIGRATION_SRC_PATH";

/// Validate an explicit CLI override for the catalog path.
pub fn database_argument(value: &str) -> Result<PathBuf> {
    let path = Path::new(value);
    ensure!(path.is_file(), "Expected an existing database file");
    access(path, Access::READ_OK | Access::WRITE_OK)?;
    Ok(path.canonicalize()?)
}

/// Find the database using environment overrides and the nearest `.env.migrations`.
/// Resolve relative paths from that file's directory, or from the current directory.
pub fn database_path() -> Result<PathBuf> {
    let cwd = env::current_dir()?;
    let file = cwd
        .ancestors()
        .map(|dir| dir.join(ENV_FILE))
        .find(|path| path.is_file());
    let contents = file.as_ref().map(fs::read_to_string).transpose()?;
    let base = file.as_deref().and_then(Path::parent).unwrap_or(&cwd);
    let (settings, _) = parse_with(
        contents.as_deref().unwrap_or_default(),
        Dialect::PYTHON_DOTENV,
    );
    let database_url = setting(DATABASE_URL, settings.get(DATABASE_URL))?;
    let source = setting(MIGRATIONS, settings.get(MIGRATIONS))?;
    ensure!(
        !source.starts_with('~'),
        "{MIGRATIONS} must use a literal path without ~."
    );
    let path = base.join(parse_sqlite_url(&database_url)?);
    let resolved =
        soft_canonicalize::soft_canonicalize(path).context("Resolve configured database path")?;
    // Rebuild the path from its components to drop any trailing separator.
    Ok(resolved.components().collect())
}

fn setting(name: &str, fallback: Option<&str>) -> Result<String> {
    let value = match env::var(name) {
        Ok(value) => value,
        Err(env::VarError::NotPresent) => fallback.unwrap_or_default().to_owned(),
        Err(error) => return Err(error).with_context(|| format!("Read {name}")),
    };
    ensure!(
        !value.trim().is_empty(),
        "Set {name} in {ENV_FILE} or the environment."
    );
    ensure!(
        value.trim() == value && !value.chars().any(|c| c < ' ' || c == '\x7f' || c == '$'),
        "{name} must be a literal, single-line value."
    );
    Ok(value)
}

fn parse_sqlite_url(url: &str) -> Result<PathBuf> {
    const INVALID: &str = "HIPPO_MIGRATION_DATABASE_URL must be a local SQLite file URL, such as sqlite:/absolute/path/hippo.sqlite3, without a host, query, fragment, or memory target.";
    let (scheme, rest) = url.split_once(':').context(INVALID)?;
    ensure!(
        scheme.eq_ignore_ascii_case("sqlite") || scheme.eq_ignore_ascii_case("sqlite3"),
        "{INVALID}"
    );
    let path = rest.strip_prefix("//").unwrap_or(rest);
    if (rest.starts_with("//") && !path.starts_with('/')) || url.contains(['?', '#']) {
        bail!("{INVALID}");
    }
    let path = percent_decode_str(path).decode_utf8().context(INVALID)?;
    ensure!(
        !path.is_empty()
            && !path.ends_with('/')
            && path != ":memory:"
            && !path.starts_with("file:")
            && !path.starts_with('~')
            && !path.contains(['%', '?', '#'])
            && !path.chars().any(|c| c < ' ' || c == '\x7f'),
        "{INVALID}"
    );
    Ok(PathBuf::from(path.as_ref()))
}
