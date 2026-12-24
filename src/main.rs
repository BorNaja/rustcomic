mod app;
mod download;
mod events;
mod scraper;
mod ui;

use anyhow::Result;
use app::App;
use clap::Parser;
use crossterm::{
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{backend::CrosstermBackend, Terminal};
use std::io;

/// A TUI-based CLI tool to search for and download comics from getcomics.org
#[derive(Parser, Debug, Clone)]
#[command(name = "getcomics-tui", version, about)]
pub struct Args {
    /// Search query for comics
    #[arg(short, long)]
    pub query: Option<String>,

    /// Filter comics newer than this year (YYYY)
    #[arg(short = 'd', long)]
    pub date: Option<u32>,

    /// Download directory
    #[arg(short, long, default_value = "~/Downloads/Comics")]
    pub output: String,

    /// Minimum issue number filter
    #[arg(long)]
    pub min: Option<u32>,

    /// Maximum issue number filter
    #[arg(long)]
    pub max: Option<u32>,

    /// Number of results to show per page
    #[arg(short, long, default_value_t = 15)]
    pub results: u32,

    /// Enable verbose/debug output
    #[arg(short, long)]
    pub verbose: bool,

    /// Use aria2c for downloads
    #[arg(short, long)]
    pub aria2c: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();

    // Setup terminal
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    // Create app and run
    let mut app = App::new(args);
    let result = app.run(&mut terminal).await;

    // Restore terminal
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    result
}
