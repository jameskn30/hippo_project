use std::sync::LazyLock;

use anyhow::{Result, ensure};
use regex::Regex;
use unicode_normalization::UnicodeNormalization;

static WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]+").expect("valid word pattern"));

pub(super) fn expression(query: &str) -> Result<String> {
    ensure!(
        query.chars().take(1025).count() <= 1024,
        "Search query must not exceed 1024 characters"
    );
    ensure!(
        !query.contains('\0'),
        "Search query must not contain NUL characters"
    );
    let normalized: String = query.nfc().collect();
    // Quote each word so FTS5 treats the input as search terms.
    let terms: Vec<_> = WORD
        .find_iter(&normalized)
        .take(33)
        .map(|word| format!("\"{}\"", word.as_str()))
        .collect();
    ensure!(
        !terms.is_empty(),
        "Search query must contain at least one word"
    );
    ensure!(terms.len() <= 32, "Search query must not exceed 32 words");
    Ok(terms.join(" AND "))
}
