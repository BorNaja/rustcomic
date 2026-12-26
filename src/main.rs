mod app;
mod archive;
mod cbz;
mod cli;
mod comicinfo;
mod comicvine;
mod config;
mod container;
mod covers;
mod diskcache;
mod download;
mod filter;
mod grid;
mod history;
mod info;
mod input;
mod kitty;
mod komga;
mod naming;
mod notify;
mod overrides;
mod ownership;
mod peek;
mod postprocess;
mod rsync;
mod scraper;
mod theme;
mod ui;

use anyhow::Result;
use app::App;
use clap::Parser;
use crossterm::{
    event::{DisableMouseCapture, EnableMouseCapture},
    execute,
};
use ratatui_image::picker::Picker;
use std::io::stdout;

/// A TUI-based CLI tool to search for and download comics from getcomics.org
#[derive(Parser, Debug, Clone)]
#[command(version, about, args_conflicts_with_subcommands = true)]
pub struct Args {
    /// Without one, the terminal UI opens
    #[command(subcommand)]
    pub command: Option<cli::Command>,

    /// Search query for comics
    #[arg(short, long)]
    pub query: Option<String>,

    /// Only show comics from this year (YYYY) or later
    #[arg(short = 'd', long)]
    pub date: Option<u32>,

    /// Download directory [default: the saved one, or ~/Downloads/Comics]
    #[arg(short, long)]
    pub output: Option<String>,

    /// Only show issues with this number or higher
    #[arg(long)]
    pub min: Option<u32>,

    /// Only show issues with this number or lower
    #[arg(long)]
    pub max: Option<u32>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = Args::parse();
    if let Some(command) = args.command.take() {
        return cli::run(command).await;
    }

    let mut app = App::new(args, config::path())?;
    if let Some(path) = history::path() {
        app.load_overrides(path.with_file_name("comicvine_overrides.json"));
        app.load_history(path);
    }

    if let Some(dir) = config::cache_dir("covers") {
        let max = app.config.max_cover_cache_mb.saturating_mul(1024 * 1024);
        app.covers.use_disk(diskcache::DiskCache { dir, extension: "img" }, max);
    }

    app.vine.cache = config::cache_dir("comicvine").map(|dir| diskcache::DiskCache { dir, extension: "json" });

    // Also shown in the app; this copy stays in the terminal after it quits
    if let Some(warning) = &app.error_message {
        eprintln!("{warning}");
    }

    // `init` also installs a panic hook that restores the terminal.
    let mut terminal = ratatui::init();
    release_mouse_on_panic();

    // Asks the terminal over stdin, so it must come before reading events
    app.covers.picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());

    let result = match execute!(stdout(), EnableMouseCapture) {
        Ok(()) => app.run(&mut terminal).await,
        Err(e) => Err(e.into()),
    };
    let _ = execute!(stdout(), DisableMouseCapture);
    ratatui::restore();

    result
}

/// Release the mouse before the hook from `ratatui::init` restores the terminal
fn release_mouse_on_panic() {
    let restore = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // The app draws on the main thread. tokio catches panics in background
        // tasks, so the TUI goes on and must keep its terminal.
        if std::thread::current().name() == Some("main") {
            let _ = execute!(stdout(), DisableMouseCapture);
            restore(info);
        }
    }));
}
