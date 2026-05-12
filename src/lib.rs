//! Report generator: SQL queries → HTML/PDF, with an embedded HTTP control surface.
//!
//! See `CLAUDE.md` for the architecture overview and `spec.txt` for the canonical
//! Rust rulebook this crate follows. Crate-wide lint configuration lives in the
//! `[lints]` table of `Cargo.toml` so it applies uniformly to the library and the
//! binary entrypoint.

pub mod config;
pub mod db;
pub mod web;
