//! Shared edge utilities for Alma binaries (CLI, MCP server, Companion).
//!
//! Filesystem key custody and seed resolution live here so `alma-core` stays
//! storage- and transport-agnostic.

pub mod boot;
pub mod db_path;
pub mod keystore;
pub mod mcp_config;
pub mod mcp_smoke;
pub mod reset;
pub mod seed_env;
