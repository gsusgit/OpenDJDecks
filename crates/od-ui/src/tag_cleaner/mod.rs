//! Self-contained, pure-Rust automated tag cleaner, metadata source
//! catalogues, private credentials, optional AI provider disambiguation,
//! background worker, and preview/apply workflow.

pub(crate) mod catalog;
pub(crate) mod creds;
pub(crate) mod engine;
pub(crate) mod provider;
pub(crate) mod worker;
