//! `gotenberg-rs`: a Gotenberg 9 compatible document-to-PDF engine.
//!
//! The HTTP surface, its form contract and its error model live in [`api`]; the binary in
//! `main.rs` only parses the configuration and owns the process.

pub mod api;
pub mod config;
pub mod engines;
pub mod error;
pub mod server;
