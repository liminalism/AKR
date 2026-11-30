//! The one way a schema change could go wrong quietly.
//!
//! `meta.schema_version` drives invalidation: a cache whose recorded version differs from
//! the tool's is dropped and rebuilt. That works only if the version actually moves when
//! the schema does. Nothing in the compiler enforces that — the DDL is a string — so this
//! pins the DDL's hash and fails when it changes, which is the moment to decide whether
//! the version needs bumping.
//!
//! **When this fails**: read the diff to `spec/schema/index.sql`, bump
//! [`akr_core::store::SCHEMA_VERSION`] if the shape changed at all, and paste the new hash
//! below. A comment-only edit needs the hash updated and the version left alone.

use akr_core::store::{SCHEMA_SQL, SCHEMA_VERSION};

/// SHA-256 of `spec/schema/index.sql`, as `akr_core::hash::sha256` renders it.
const DDL_HASH: &str = "a19d7c2a3100bcdfad2b48c8c9d467617ce9b29f1a7faa86dd59bc4241771fd6";

#[test]
fn the_ddl_has_not_changed_without_a_decision_about_the_schema_version() {
    let actual = akr_core::hash::sha256(SCHEMA_SQL.as_bytes()).to_hex();
    assert_eq!(
        actual, DDL_HASH,
        "spec/schema/index.sql changed. Decide whether SCHEMA_VERSION (currently \
         {SCHEMA_VERSION}) needs a bump, then update DDL_HASH in this test to {actual}"
    );
}

/// SHA-256 of `spec/schema/search.sql`. The same pin for the search cache: bump
/// [`akr_core::store::SEARCH_SCHEMA_VERSION`] when its shape changes.
#[cfg(feature = "fts5")]
const SEARCH_DDL_HASH: &str = "84f7533126b1a7795f5e4f867abba6b09101d433411a11ef8023dd4b730b0bda";

#[cfg(feature = "fts5")]
#[test]
fn the_search_ddl_has_not_changed_without_a_decision_about_its_version() {
    use akr_core::store::{SEARCH_SCHEMA_VERSION, SEARCH_SQL};
    let actual = akr_core::hash::sha256(SEARCH_SQL.as_bytes()).to_hex();
    assert_eq!(
        actual, SEARCH_DDL_HASH,
        "spec/schema/search.sql changed. Decide whether SEARCH_SCHEMA_VERSION (currently \
         {SEARCH_SCHEMA_VERSION}) needs a bump, then update SEARCH_DDL_HASH in this test to \
         {actual}"
    );
}
