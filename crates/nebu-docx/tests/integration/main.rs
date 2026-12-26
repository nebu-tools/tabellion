//! Consolidated integration test binary for `nebu-docx`.
//!
//! Keeping the standard integration tests in one crate compiles `support`
//! once and links a single binary instead of 24 separate ones.

#[path = "../support/mod.rs"]
mod support;

mod compare;
mod content;
mod convert;
mod edit;
mod fields_numbering;
mod handles;
mod hostile;
mod package;
mod packs_apply;
mod privacy;
mod props;
mod revise;
mod roundtrip;
mod schema;
mod session;
mod settle_props;
mod settle_word;
mod track;
mod views;
mod word;
mod write;
mod written;
mod xsd;
