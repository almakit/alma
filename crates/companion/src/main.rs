//! Alma Companion: a local-first TUI to create, review and share your self model.
//!
//! It opens the same SQLite store as `alma-server`/`alma` (via `ALMA_DB`), so the
//! self you curate here is exactly the one agents read over MCP. Every change is
//! an append-only event through `alma-core`; nothing is overwritten.

use alma_core::Store;
use alma_support::boot;
use alma_support::db_path::{db_path, ensure_db_parent};
use anyhow::Result;
use crossterm::event::{self, Event, KeyEventKind};

mod app;
mod reading;
mod ui;

use app::App;

fn main() -> Result<()> {
    let db_path = db_path();
    ensure_db_parent(&db_path)?;
    {
        let store = Store::open(&db_path)?;
        boot::bootstrap_store(&store, None)?;
    }

    let mut app = App::open(&db_path)?;
    let terminal = ratatui::init();
    let result = run(terminal, &mut app);
    ratatui::restore();
    result
}

/// Draw/handle loop. Only `KeyEventKind::Press` is acted on so a key is not
/// processed twice on terminals that emit press+release.
fn run(mut terminal: ratatui::DefaultTerminal, app: &mut App) -> Result<()> {
    while !app.should_quit {
        terminal.draw(|frame| ui::draw(frame, app))?;
        if let Event::Key(key) = event::read()? {
            if key.kind == KeyEventKind::Press {
                app.handle_key(key)?;
            }
        }
    }
    Ok(())
}
