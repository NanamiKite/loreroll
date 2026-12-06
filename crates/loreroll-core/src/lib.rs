//! Headless review engine for patch series archived on public-inbox.
//!
//! Everything a frontend needs is data. [`model::AnchoredThread`] carries a patch series
//! together with every review reply placed against the line it talks about. The crate never
//! touches a terminal and never runs a command, so a TUI, a `--json` CLI, an agent and an IDE
//! extension all consume the same values.
//!
//! Two numbers version what comes out. [`SCHEMA_VERSION`] changes when the JSON shape changes;
//! within one schema version only additive changes are made. [`ENGINE_REVISION`] changes when
//! parsing or anchoring starts producing different output for the same input, which is what
//! derived caches are keyed on.
//!
//! Optional values are always present in what the crate outputs; an absent one is JSON `null`.

pub const SCHEMA_VERSION: u16 = 1;
pub const ENGINE_REVISION: u32 = 1;

pub mod model;
