use std::{
    env, fs, io,
    path::{Component, Path, PathBuf},
    sync::LazyLock,
};

use anyhow::{Context, Result, bail, ensure};
use percent_encoding::percent_decode_str;
use regex::Regex;

const ENV_FILE: &str = ".env.migrations";
const DATABASE_URL: &str = "HIPPO_MIGRATION_DATABASE_URL";
const MIGRATIONS: &str = "MIGRATION_SRC_PATH";

// Capture one dotenv binding at a time, including quoted values spanning lines.
// Interpolation is deliberately absent. Malformed bindings are skipped.
static BINDING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?xs) \A [^\S\n]* (?: export [^\S\n]+ )? "#,
        r#"(?: '([^']+)' | ([^=\#\s]+) ) [^\S\n]* "#,
        r#"(?: (= [^\S\n]*) (?: '((?:\\.|[^'\\])*)' | "((?:\\.|[^"\\])*)" | ([^'"\s][^\n]*|) ) )? "#,
        r#"[^\S\n]* (?: \#[^\n]* )? (?: \n | \z )"#
    )).expect("valid dotenv pattern")
});
static INLINE_COMMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+#").expect("valid dotenv comment pattern"));

pub fn database_path() -> Result<PathBuf> {
    let cwd = env::current_dir()?;
    let file = cwd
        .ancestors()
        .map(|dir| dir.join(ENV_FILE))
        .find(|path| path.is_file());
    let contents = file.as_ref().map(fs::read_to_string).transpose()?;
    let base = file.as_deref().and_then(Path::parent).unwrap_or(&cwd);
    let settings = contents.as_deref().map(read_bindings).unwrap_or_default();
    let database_url = setting(DATABASE_URL, settings[0].as_deref())?;
    let source = setting(MIGRATIONS, settings[1].as_deref())?;
    ensure!(
        !source.starts_with('~'),
        "{MIGRATIONS} must use a literal path without ~."
    );
    let path = base.join(parse_sqlite_url(&database_url)?);
    // Resolve symlinks before processing parent components. A missing
    // intermediate component can still be canceled by a later "..".
    if !path.components().any(|part| part == Component::ParentDir) {
        return Ok(path);
    }
    let mut resolved = PathBuf::new();
    for part in path.components() {
        if part == Component::ParentDir {
            resolved.pop();
            continue;
        }
        resolved.push(part);
        match resolved.canonicalize() {
            Ok(actual) => resolved = actual,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) => {}
            Err(error) => return Err(error).context("Resolve configured database path"),
        }
    }
    Ok(resolved)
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

fn read_bindings(contents: &str) -> [Option<String>; 2] {
    let contents = contents
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut rest = contents.as_str();
    let mut result = [None, None];
    while !rest.is_empty() {
        let Some(binding) = BINDING.captures(rest) else {
            rest = rest.split_once('\n').map(|(_, rest)| rest).unwrap_or("");
            continue;
        };
        let matched = binding.get(0).expect("whole binding");
        let key = binding
            .get(1)
            .or_else(|| binding.get(2))
            .map(|value| value.as_str());
        let target = match key {
            Some(DATABASE_URL) => Some(&mut result[0]),
            Some(MIGRATIONS) => Some(&mut result[1]),
            _ => None,
        };
        if let Some(target) = target {
            *target = if let Some(value) = binding.get(4) {
                Some(unescape(value.as_str(), false))
            } else if let Some(value) = binding.get(5) {
                Some(unescape(value.as_str(), true))
            } else if let Some(equal_sign) = binding.get(3) {
                let value = binding
                    .get(6)
                    .map(|value| value.as_str())
                    .unwrap_or_default();
                let value = if equal_sign.len() > 1 && value.starts_with('#') {
                    ""
                } else {
                    INLINE_COMMENT
                        .find(value)
                        .map_or(value, |comment| &value[..comment.start()])
                };
                Some(value.trim_end().to_owned())
            } else {
                None
            };
        }
        rest = &rest[matched.end()..];
    }
    result
}

fn unescape(value: &str, double_quoted: bool) -> String {
    let mut decoded = String::new();
    let mut chars = value.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '\\' {
            let escaped = match chars.peek() {
                Some('\\' | '\'') => chars.peek().copied(),
                Some('"') if double_quoted => Some('"'),
                Some('a') if double_quoted => Some('\x07'),
                Some('b') if double_quoted => Some('\x08'),
                Some('f') if double_quoted => Some('\x0c'),
                Some('n') if double_quoted => Some('\n'),
                Some('r') if double_quoted => Some('\r'),
                Some('t') if double_quoted => Some('\t'),
                Some('v') if double_quoted => Some('\x0b'),
                _ => None,
            };
            if let Some(escaped) = escaped {
                chars.next();
                decoded.push(escaped);
                continue;
            }
        }
        decoded.push(character);
    }
    decoded
}
