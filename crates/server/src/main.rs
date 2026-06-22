//! Alma MCP server binary: a thin entry point over [`alma_server::server`].
//!
//! All tool wiring, rendering, and boot logic live in the library module so the
//! binary stays a minimal transport shell.

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    alma_server::server::run().await
}
