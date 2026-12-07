//! `akr search` — BM25 over `records_fts`, with key as the tiebreak.
//!
//! # Ranking only
//!
//! `docs/09-context-assembly.md` §10: nothing enters a context bundle because it matched a
//! query, and no ranking signal raises a record's authority. This module is reachable from
//! the search command and from nothing else, which is the structural form of that promise
//! — the context assembler cannot call it because it does not know it exists.
//!
//! # Why the order is stable
//!
//! BM25 alone is not a total order: two revisions can score identically, and SQLite is
//! free to return ties in any order it likes. The key tiebreak makes the order total, so
//! the same query returns the same sequence twice (P7 exit criterion 1) rather than
//! usually-the-same.

use super::populate::{drop_everything, search_rows};
use super::{IndexError, codes, has_meta, open_configured, stored_full_text};
use crate::model::Ledger;
use rusqlite::params;
use std::path::{Path, PathBuf};

/// The search cache's DDL, verbatim from the spec.
pub const SEARCH_SQL: &str = include_str!("../../../../spec/schema/search.sql");

/// `meta.schema_version` of the search cache. Bumped by hand when [`SEARCH_SQL`] changes;
/// `tests/store_schema.rs` pins the DDL's hash so a forgotten bump fails loudly.
pub const SEARCH_SCHEMA_VERSION: i64 = 1;

/// The search cache beneath an `.akr` directory.
#[must_use]
pub fn search_cache_path(akr_dir: &Path) -> PathBuf {
    akr_dir.join("cache").join("search.sqlite")
}

/// Everything the search cache is current against. The rows are a function of the parsed
/// ledger, so these are the versions of what parsed it and the hash of what it parsed —
/// no commit, no date, no git fact.
#[derive(Debug, Clone, Copy)]
pub struct SearchStamp<'a> {
    /// The binary's version.
    pub tool: &'a str,
    /// The record grammar's version.
    pub grammar: &'a str,
    /// The vocabulary's version.
    pub vocabulary: &'a str,
    /// The source-graph hash of the loaded ledger, with or without `sha256:`.
    pub source_graph: &'a str,
}

impl SearchStamp<'_> {
    fn rows(&self) -> [(&'static str, String); 5] {
        let graph = self.source_graph;
        [
            ("schema_version", SEARCH_SCHEMA_VERSION.to_string()),
            ("tool_version", self.tool.to_owned()),
            ("grammar_version", self.grammar.to_owned()),
            ("vocabulary_version", self.vocabulary.to_owned()),
            (
                "source_graph_hash",
                graph.strip_prefix("sha256:").unwrap_or(graph).to_owned(),
            ),
        ]
    }
}

/// What [`sync`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SearchStats {
    /// Rows in `records_fts`.
    pub indexed: usize,
    /// Whether the cache was rebuilt rather than found current.
    pub rebuilt: bool,
}

/// Whether the search cache at `path` was built from exactly this ledger by this tool.
///
/// `false` for a missing, unreadable or foreign file, and for one with no full-text table:
/// each of those is one rebuild away from answering.
#[must_use]
pub fn search_cache_current(path: &Path, stamp: &SearchStamp) -> bool {
    if !path.exists() {
        return false;
    }
    let Ok(connection) = open_configured(path) else {
        return false;
    };
    is_current(&connection, stamp)
}

fn is_current(connection: &rusqlite::Connection, stamp: &SearchStamp) -> bool {
    has_meta(connection)
        && stored_full_text(connection)
        && stamp.rows().iter().all(|(key, value)| {
            connection
                .query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
                    row.get::<_, String>(0)
                })
                .is_ok_and(|found| &found == value)
        })
}

/// Rebuilds the search cache at `path` from `ledger`, unless it is already current.
///
/// One transaction: a reader in another session sees the old rows or the new ones, never
/// half of each. Building it takes no git and no resolved model — on SaveYourSkin's 2 700
/// records it is about a tenth of a second, against twenty for the full index this table
/// used to live in.
///
/// # Errors
/// `AKR-I003` when the cache directory cannot be created, `AKR-I001` when the file cannot
/// be opened, `AKR-I004` when it is some other SQLite database, `AKR-I002` when a write
/// fails and `AKR-I021` when the full-text table cannot be built.
pub fn sync(path: &Path, ledger: &Ledger, stamp: &SearchStamp) -> Result<SearchStats, IndexError> {
    if let Some(parent) = path.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        return Err(IndexError::new(
            codes::I003,
            format!(
                "search cache directory {} is not writable: {error}",
                parent.display()
            ),
        ));
    }
    let existed = path.exists();
    let mut connection = open_configured(path).map_err(|error| {
        IndexError::new(
            codes::I001,
            format!("cannot read search cache at {}: {error}", path.display()),
        )
    })?;
    if existed && !has_meta(&connection) && has_tables(&connection) {
        return Err(IndexError::new(
            codes::I004,
            format!(
                "{} is a SQLite database but has no AKR meta table",
                path.display()
            ),
        ));
    }
    if is_current(&connection, stamp) {
        let indexed = connection
            .query_row("SELECT count(*) FROM records_fts", [], |row| {
                row.get::<_, i64>(0)
            })
            .ok()
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0);
        return Ok(SearchStats {
            indexed,
            rebuilt: false,
        });
    }

    drop_everything(&connection)?;
    connection
        .execute_batch(SEARCH_SQL)
        .map_err(|error| fts_failed(&error))?;
    let transaction = connection
        .transaction()
        .map_err(|error| write_failed("cannot open the search transaction", &error))?;
    for (key, value) in stamp.rows() {
        transaction
            .execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)",
                params![key, value],
            )
            .map_err(|error| write_failed("cannot write meta", &error))?;
    }
    let rows = search_rows(ledger);
    {
        let mut insert = transaction
            .prepare(
                "INSERT INTO records_fts (key, rev, kind, state, title, body, claims, aliases) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )
            .map_err(|error| fts_failed(&error))?;
        for row in &rows {
            insert
                .execute(params![
                    row.key,
                    i64::from(row.rev),
                    row.kind,
                    row.state,
                    row.title,
                    row.body,
                    row.claims,
                    row.aliases,
                ])
                .map_err(|error| fts_failed(&error))?;
        }
    }
    transaction
        .commit()
        .map_err(|error| write_failed("cannot commit the search transaction", &error))?;
    Ok(SearchStats {
        indexed: rows.len(),
        rebuilt: true,
    })
}

fn has_tables(connection: &rusqlite::Connection) -> bool {
    connection
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .is_ok_and(|count| count > 0)
}

fn write_failed(what: &str, error: &rusqlite::Error) -> IndexError {
    IndexError::new(codes::I002, format!("{what}: {error}"))
}

fn fts_failed(error: &rusqlite::Error) -> IndexError {
    IndexError::new(codes::I021, format!("cannot build records_fts: {error}"))
}

/// One search result, in the order `akr search` prints them.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    /// The record's key.
    pub key: String,
    /// The live revision that matched.
    pub rev: u32,
    /// Its kind.
    pub kind: String,
    /// Its state.
    pub state: String,
    /// Its title.
    pub title: String,
    /// The BM25 score, sign-flipped so that larger is better.
    pub score: f64,
}

/// A search request. Filters are applied before ranking (`docs/07-cli.md` §6).
#[derive(Debug, Clone, Default)]
pub struct Request {
    /// What to look for.
    ///
    /// Ordinary words unless [`Self::raw_fts`] is set. Punctuation is escaped into
    /// terms rather than handed to the engine as operators.
    pub query: String,
    /// Treat [`Self::query`] as a raw FTS5 expression.
    ///
    /// Off by default, and that default is the fix for a real friction: an agent asked
    /// for `HDR slice 6 non-default feature` and got `no such column: default`, asked
    /// for a query containing a comma and got `fts5: syntax error near ","`, and gave up
    /// and grepped `.akr/records` — which is the one thing the whole surface exists to
    /// make unnecessary. Operators are worth having; they are not worth being the
    /// default spelling of "find me these words".
    pub raw_fts: bool,
    /// Restrict to these kinds. Empty means every kind.
    pub kinds: Vec<String>,
    /// Restrict to these states. Empty means every state.
    pub states: Vec<String>,
    /// Maximum results. `None` is the documented default of 20; `Some(0)` means unbounded.
    pub limit: Option<usize>,
}

/// One page of search hits together with the total matching row count before `LIMIT`.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchPage {
    /// Ranked hits returned for this request.
    pub hits: Vec<Hit>,
    /// Total matching rows across the query (may exceed `hits.len()` when limited).
    pub total: usize,
}

/// Runs a query against the cache at `path`, returning both the bounded hits and the
/// total number of matching rows.
///
/// # Errors
/// `AKR-I022` when the cache carries no full-text table, `AKR-X031` when the engine
/// rejects the query, and `AKR-I001` when the cache cannot be read at all.
pub fn search_page(path: &Path, request: &Request) -> Result<SearchPage, IndexError> {
    if !path.exists() {
        return Err(IndexError::new(
            codes::I031,
            "index is stale and rebuilding is disabled",
        ));
    }
    let connection = open_configured(path).map_err(|error| {
        IndexError::new(
            codes::I001,
            format!("cannot read index cache at {}: {error}", path.display()),
        )
    })?;

    // The honest question is whether the table is there, not what a previous build
    // believed about itself.
    if !stored_full_text(&connection) {
        return Err(IndexError::new(
            codes::I022,
            "search requires a full-text index; this cache was built without FTS5",
        ));
    }

    let limit = match request.limit {
        None => Some(20usize),
        Some(0) => None,
        Some(n) => Some(n),
    };
    let expression = if request.raw_fts {
        request.query.clone()
    } else {
        escape_query(&request.query)
    };
    let listing = request.query.trim().is_empty() && !request.raw_fts;
    if expression.trim().is_empty() && !listing {
        return Ok(SearchPage {
            hits: Vec::new(),
            total: 0,
        });
    }
    let mut where_clause = if listing {
        String::from("WHERE 1 = 1")
    } else {
        String::from("WHERE records_fts MATCH ?1")
    };
    let first_parameter = if listing { 1 } else { 2 };
    if !request.kinds.is_empty() {
        where_clause.push_str(&format!(
            " AND kind IN ({})",
            placeholders(request.kinds.len(), first_parameter)
        ));
    }
    if !request.states.is_empty() {
        where_clause.push_str(&format!(
            " AND state IN ({})",
            placeholders(request.states.len(), first_parameter + request.kinds.len())
        ));
    }

    let mut bound: Vec<&dyn rusqlite::ToSql> = if listing {
        Vec::new()
    } else {
        vec![&expression]
    };
    for kind in &request.kinds {
        bound.push(kind);
    }
    for state in &request.states {
        bound.push(state);
    }

    let count_sql = format!("SELECT count(*) FROM records_fts {where_clause}");
    let total: usize = connection
        .query_row(&count_sql, bound.as_slice(), |row| row.get::<_, i64>(0))
        .map_err(|error| query_error(&error))?
        .try_into()
        .unwrap_or(0);

    let mut sql = if listing {
        format!("SELECT key, rev, kind, state, title, 0.0 AS score FROM records_fts {where_clause}")
    } else {
        format!(
            "SELECT key, rev, kind, state, title, bm25(records_fts) AS score \
             FROM records_fts {where_clause}"
        )
    };
    // Ascending, because FTS5's bm25 is more negative the better the match. The key
    // tiebreak is what makes this a total order.
    sql.push_str(" ORDER BY score ASC, key ASC");
    if let Some(max) = limit {
        sql.push_str(" LIMIT ");
        sql.push_str(&max.to_string());
    }

    let mut statement = connection
        .prepare(&sql)
        .map_err(|error| query_error(&error))?;
    let rows = statement
        .query_map(bound.as_slice(), |row| {
            Ok(Hit {
                key: row.get(0)?,
                rev: row.get::<_, i64>(1)?.try_into().unwrap_or(0),
                kind: row.get(2)?,
                state: row.get(3)?,
                title: row.get(4)?,
                score: -row.get::<_, f64>(5)?,
            })
        })
        .map_err(|error| query_error(&error))?;

    let mut hits = Vec::new();
    for row in rows {
        hits.push(row.map_err(|error| query_error(&error))?);
    }
    Ok(SearchPage { hits, total })
}

/// Runs a query against the cache at `path`.
///
/// # Errors
/// `AKR-I022` when the cache carries no full-text table, `AKR-X031` when the engine
/// rejects the query, and `AKR-I001` when the cache cannot be read at all.
pub fn search(path: &Path, request: &Request) -> Result<Vec<Hit>, IndexError> {
    search_page(path, request).map(|page| page.hits)
}

/// A query the engine would not take is the caller's fault, not the cache's.
///
/// With escaping on by default this is now reachable only through `--fts`, which is the
/// right place for it: somebody who asked for operators wants to hear that the operators
/// were wrong.
fn query_error(error: &rusqlite::Error) -> IndexError {
    IndexError::new(
        codes::X031,
        format!(
            "search query: {error}\nhelp: this is a raw FTS5 expression; drop --fts to \
             search for the words themselves"
        ),
    )
}

/// Turns a caller's words into an FTS5 expression that cannot be a syntax error.
///
/// Each whitespace-separated term becomes one quoted phrase with its punctuation turned
/// into token boundaries, matching what the tokeniser stored, and the phrases are joined
/// with OR. Natural-language orientation queries routinely contain words no one record
/// repeats; requiring every word made a multi-word task silently return zero even when
/// several strong single-word matches existed. BM25 still ranks records matching more of
/// the query first. `DecodeRequest::default()` becomes the phrase
/// `"DecodeRequest default"`; a bare comma disappears; `non-default` stops being read as
/// a column name.
#[must_use]
pub fn escape_query(query: &str) -> String {
    query
        .split_whitespace()
        .map(|term| {
            term.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|term| !term.is_empty())
        .map(|term| format!("\"{term}\""))
        .collect::<Vec<_>>()
        .join(" OR ")
}

fn placeholders(count: usize, first: usize) -> String {
    (first..first + count)
        .map(|n| format!("?{n}"))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::escape_query;

    #[test]
    fn the_three_queries_that_failed_in_the_field_now_parse() {
        // Every one of these came back as an FTS5 error from a real session
        // (`raw-autotune.papercut.knowledge-search-and-knowledge-start-via-the`).
        assert_eq!(escape_query("budget, tokens"), "\"budget\" OR \"tokens\"");
        assert_eq!(
            escape_query("HDR slice 6 non-default feature"),
            "\"HDR\" OR \"slice\" OR \"6\" OR \"non default\" OR \"feature\""
        );
        assert_eq!(
            escape_query("DecodeRequest::default()"),
            "\"DecodeRequest default\""
        );
    }

    #[test]
    fn an_all_punctuation_query_escapes_to_nothing() {
        // Which the caller reads as "no matches" rather than as a parse error.
        assert_eq!(escape_query(",,, ;;"), "");
        assert_eq!(escape_query("   "), "");
    }

    #[test]
    fn ordinary_words_are_unchanged_but_quoted() {
        assert_eq!(
            escape_query("decoder optimisation"),
            "\"decoder\" OR \"optimisation\""
        );
    }
}
