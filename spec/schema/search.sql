-- ===========================================================================
-- AKR record search cache — .akr/cache/search.sqlite
--
-- What `akr search` and `akr start` rank: full text over live revisions, and
-- nothing else. A cache (D-019): never authoritative, never committed, always
-- rebuildable, read by nothing outside akr-core's store module.
--
-- Separate from index.sqlite on purpose. Every row here is a function of the
-- parsed ledger alone, so it can be rebuilt without git, freshness or the
-- resolved model; the full index needs all three. While the full-text table
-- lived in index.sqlite, the first search after a ledger write rebuilt all of
-- it: 21 s on SaveYourSkin, almost none of it for the table search reads.
--
-- Search RANKS; it never authorises (docs/09-context-assembly.md §1). Nothing
-- enters a context bundle because it matched a query.
-- ===========================================================================

-- Current when every row matches the reader's: schema_version, tool_version,
-- grammar_version, vocabulary_version and source_graph_hash (bare, no
-- `sha256:`). Any disagreement means drop everything and rebuild.
CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;

-- Populated from live revisions in (key, rev) order, which is also the rowid
-- order ties fall back on. `state` is unindexed and carried so that a result
-- needs no join; unindexed columns hold no tokens, so BM25 scores are those
-- of the four text columns alone.
CREATE VIRTUAL TABLE records_fts USING fts5 (
    key       UNINDEXED,
    rev       UNINDEXED,
    kind      UNINDEXED,
    state     UNINDEXED,
    title,
    body,                 -- the kind's prose slot, then every trace entry (D-047)
    claims,               -- concatenated claim text
    aliases,              -- term aliases, so a synonym finds the term
    tokenize = 'unicode61 remove_diacritics 2'
);
