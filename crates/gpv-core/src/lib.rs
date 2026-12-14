//! GP-V core: native chess game database engine.
//!
//! Slice S1.1 (spec v2.1, gate G1): exact position identity, FEN import,
//! SAN resolution and streaming PGN parsing. Slice S1.2: documentary
//! model, sources, observations, versions and transactional import.
//! Slice S1.3: typed metadata and partial dates.
//! Slice S1.4: primitives for external curation.
//! Slice S1.5: streaming readers (Zstandard dumps, SCID 4 and 5 bases).
//! Slice S2.1: durable base (segments, manifest, position index).

pub mod catalog;
pub mod curation;
pub mod date;
pub mod encoding;
pub use store::explorer;
pub mod facts;
pub mod fen;
pub mod meta;
pub mod pgn;
pub mod position;
pub mod san;
pub mod scid;
pub mod store;
pub mod vql;

/// Re-exported for tools that identify sources the way the base does.
pub use sha2;
pub mod zst;
