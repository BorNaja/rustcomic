use crate::download::{self, DownloadTask};
use crate::scraper::{self, ComicResult};
use crate::Args;
use crate::ui;
use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::{backend::CrosstermBackend, Terminal};
use std::io;
use std::path::PathBuf;
use std::time::Duration;

/// Which screen/panel the user is currently on
#[derive(Debug, Clone, PartialEq)]
pub enum Screen {
    MainMenu,
    Search,
    Options,
    Results,
    Downloads,
}

/// Application state
pub struct App {
    pub args: Args,
    pub screen: Screen,
    pub previous_screen: Screen,

    // Search state
    pub search_query: String,
    pub search_cursor: usize,

    // Results
    pub comics: Vec<ComicResult>,
    pub selected_indices: Vec<usize>,
    pub results_cursor: usize,
    pub current_page: u32,
    pub is_loading: bool,
    pub status_message: String,

    // Options
    pub options_cursor: usize,
    pub date_filter: Option<u32>,
    pub download_path: PathBuf,
    pub min_issue: Option<u32>,
    pub max_issue: Option<u32>,
    pub num_results: u32,
    pub verbose: bool,
    pub use_aria2c: bool,

    // Downloads
    pub downloads: Vec<DownloadTask>,
    pub downloads_cursor: usize,

    // Main menu
    pub menu_cursor: usize,

    // Error / status
    pub error_message: Option<String>,
    pub show_help: bool,
}

impl App {
    pub fn new(args: Args) -> Self {
        let download_path = shellexpand(&args.output);

        Self {
            search_query: args.query.clone().unwrap_or_default(),
            search_cursor: 0,
            comics: Vec::new(),
            selected_indices: Vec::new(),
            results_cursor: 0,
            current_page: 1,
            is_loading: false,
            status_message: String::new(),
            options_cursor: 0,
            date_filter: args.date,
            download_path,
            min_issue: args.min,
            max_issue: args.max,
            num_results: args.results,
            verbose: args.verbose,
            use_aria2c: args.aria2c,
            downloads: Vec::new(),
            downloads_cursor: 0,
            menu_cursor: 0,
            screen: if args.query.is_some() {
                Screen::Search
            } else {
                Screen::MainMenu
            },
            previous_screen: Screen::MainMenu,
            error_message: None,
            show_help: false,
            args,
        }
    }

    pub async fn run(&mut self, terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> Result<()> {
        loop {
            // Draw UI
            terminal.draw(|f| ui::draw(f, self))?;

            // Handle events
            if event::poll(Duration::from_millis(100))? {
                if let Event::Key(key) = event::read()? {
                    // Global quit
                    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                        return Ok(());
                    }

                    // Toggle help
                    if key.code == KeyCode::Char('?') {
                        self.show_help = !self.show_help;
                        continue;
                    }

                    if self.show_help {
                        if key.code == KeyCode::Esc || key.code == KeyCode::Char('?') {
                            self.show_help = false;
                        }
                        continue;
                    }

                    // Dismiss error popup on any key
                    if self.error_message.is_some() {
                        self.error_message = None;
                        continue;
                    }

                    match self.screen {
                        Screen::MainMenu => self.handle_main_menu(key).await?,
                        Screen::Search => self.handle_search(key).await?,
                        Screen::Options => self.handle_options(key),
                        Screen::Results => self.handle_results(key).await?,
                        Screen::Downloads => self.handle_downloads(key),
                    }
                }
            }

            // Update download progress
            self.update_downloads().await;
        }
    }

    async fn handle_main_menu(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if self.menu_cursor > 0 {
                    self.menu_cursor -= 1;
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.menu_cursor < 3 {
                    self.menu_cursor += 1;
                }
            }
            KeyCode::Enter => {
                match self.menu_cursor {
                    0 => {
                        // Search
                        self.previous_screen = Screen::MainMenu;
                        self.screen = Screen::Search;
                        self.search_cursor = self.search_query.len();
                    }
                    1 => {
                        // Options
                        self.previous_screen = Screen::MainMenu;
                        self.screen = Screen::Options;
                        self.options_cursor = 0;
                    }
                    2 => {
                        // Downloads
                        self.previous_screen = Screen::MainMenu;
                        self.screen = Screen::Downloads;
                        self.downloads_cursor = 0;
                    }
                    3 => {
                        // Quit
                        return Ok(());
                    }
                    _ => {}
                }
            }
            KeyCode::Char('q') => {
                return Ok(());
            }
            _ => {}
        }
        Ok(())
    }

    async fn handle_search(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Esc => {
                self.screen = self.previous_screen.clone();
            }
            KeyCode::Enter => {
                if !self.search_query.is_empty() {
                    self.is_loading = true;
                    self.status_message = "Searching...".to_string();
                    self.current_page = 1;
                    self.comics.clear();
                    self.selected_indices.clear();
                    self.results_cursor = 0;

                    let query = if let Some(min) = self.min_issue {
                        format!("{} {}", self.search_query, min)
                    } else {
                        self.search_query.clone()
                    };

                    match scraper::search_comics(&query, self.current_page, self.num_results).await {
                        Ok(comics) => {
                            self.comics = comics;
                            self.is_loading = false;
                            if self.comics.is_empty() {
                                self.status_message = "No results found.".to_string();
                            } else {
                                self.status_message = format!("Found {} results", self.comics.len());
                                self.screen = Screen::Results;
                            }
                        }
                        Err(e) => {
                            self.is_loading = false;
                            self.error_message = Some(format!("Search failed: {}", e));
                        }
                    }
                }
            }
            KeyCode::Backspace => {
                if self.search_cursor > 0 {
                    self.search_query.remove(self.search_cursor - 1);
                    self.search_cursor -= 1;
                }
            }
            KeyCode::Left => {
                if self.search_cursor > 0 {
                    self.search_cursor -= 1;
                }
            }
            KeyCode::Right => {
                if self.search_cursor < self.search_query.len() {
                    self.search_cursor += 1;
                }
            }
            KeyCode::Char(c) => {
                self.search_query.insert(self.search_cursor, c);
                self.search_cursor += 1;
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_options(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('b') => {
                self.screen = self.previous_screen.clone();
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if self.options_cursor > 0 {
                    self.options_cursor -= 1;
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.options_cursor < 6 {
                    self.options_cursor += 1;
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                // Toggle or edit option based on cursor
                match self.options_cursor {
                    5 => self.verbose = !self.verbose,
                    6 => self.use_aria2c = !self.use_aria2c,
                    _ => {}
                }
            }
            KeyCode::Char('d') if self.options_cursor == 0 => {
                // Cycle date filter
                self.date_filter = match self.date_filter {
                    None => Some(2024),
                    Some(y) if y < 2026 => Some(y + 1),
                    _ => None,
                };
            }
            KeyCode::Char('+') | KeyCode::Char('=') => {
                match self.options_cursor {
                    2 => {
                        self.min_issue = Some(self.min_issue.map_or(1, |v| v + 1));
                    }
                    3 => {
                        self.max_issue = Some(self.max_issue.map_or(999, |v| v + 1));
                    }
                    4 => self.num_results += 5,
                    _ => {}
                }
            }
            KeyCode::Char('-') => {
                match self.options_cursor {
                    2 => {
                        self.min_issue = self.min_issue.and_then(|v| if v > 1 { Some(v - 1) } else { None });
                    }
                    3 => {
                        self.max_issue = self.max_issue.and_then(|v| if v > 1 { Some(v - 1) } else { None });
                    }
                    4 => {
                        if self.num_results > 5 {
                            self.num_results -= 5;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    async fn handle_results(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Esc => {
                self.screen = Screen::Search;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if self.results_cursor > 0 {
                    self.results_cursor -= 1;
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.results_cursor < self.comics.len().saturating_sub(1) {
                    self.results_cursor += 1;
                }
            }
            KeyCode::Char(' ') => {
                // Toggle selection
                if self.selected_indices.contains(&self.results_cursor) {
                    self.selected_indices.retain(|&x| x != self.results_cursor);
                } else {
                    self.selected_indices.push(self.results_cursor);
                    self.selected_indices.sort();
                }
            }
            KeyCode::Char('a') => {
                // Select all
                self.selected_indices = (0..self.comics.len()).collect();
            }
            KeyCode::Char('n') => {
                // Next page
                self.current_page += 1;
                self.is_loading = true;
                self.status_message = "Loading next page...".to_string();
                self.comics.clear();
                self.selected_indices.clear();
                self.results_cursor = 0;

                let query = if let Some(min) = self.min_issue {
                    format!("{} {}", self.search_query, min)
                } else {
                    self.search_query.clone()
                };

                match scraper::search_comics(&query, self.current_page, self.num_results).await {
                    Ok(comics) => {
                        self.comics = comics;
                        self.is_loading = false;
                        if self.comics.is_empty() {
                            self.status_message = "No more results.".to_string();
                            self.current_page -= 1;
                        } else {
                            self.status_message = format!("Page {} - {} results", self.current_page, self.comics.len());
                        }
                    }
                    Err(e) => {
                        self.is_loading = false;
                        self.error_message = Some(format!("Failed to load page: {}", e));
                        self.current_page -= 1;
                    }
                }
            }
            KeyCode::Char('p') => {
                // Previous page
                if self.current_page > 1 {
                    self.current_page -= 1;
                    self.is_loading = true;
                    self.status_message = "Loading previous page...".to_string();
                    self.comics.clear();
                    self.selected_indices.clear();
                    self.results_cursor = 0;

                    let query = if let Some(min) = self.min_issue {
                        format!("{} {}", self.search_query, min)
                    } else {
                        self.search_query.clone()
                    };

                    match scraper::search_comics(&query, self.current_page, self.num_results).await {
                        Ok(comics) => {
                            self.comics = comics;
                            self.is_loading = false;
                            self.status_message = format!("Page {} - {} results", self.current_page, self.comics.len());
                        }
                        Err(e) => {
                            self.is_loading = false;
                            self.error_message = Some(format!("Failed to load page: {}", e));
                            self.current_page += 1;
                        }
                    }
                }
            }
            KeyCode::Enter => {
                // Start downloads for selected (or current if none selected)
                let indices: Vec<usize> = if self.selected_indices.is_empty() {
                    vec![self.results_cursor]
                } else {
                    self.selected_indices.clone()
                };

                for idx in indices {
                    if let Some(comic) = self.comics.get(idx) {
                        let source_type = match comic.source_type {
                            crate::scraper::SourceType::Direct => download::SourceType::Direct,
                            crate::scraper::SourceType::Mediafire => download::SourceType::Mediafire,
                            crate::scraper::SourceType::Unknown => download::SourceType::Unknown,
                        };
                        let task = DownloadTask::new(
                            comic.title.clone(),
                            comic.download_url.clone(),
                            self.download_path.clone(),
                            source_type,
                        );
                        self.downloads.push(task);
                    }
                }

                // Start downloads
                self.start_downloads().await;
                self.selected_indices.clear();
                self.screen = Screen::Downloads;
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_downloads(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.screen = Screen::MainMenu;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if self.downloads_cursor > 0 {
                    self.downloads_cursor -= 1;
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.downloads_cursor < self.downloads.len().saturating_sub(1) {
                    self.downloads_cursor += 1;
                }
            }
            KeyCode::Char('c') => {
                // Cancel selected download
                if let Some(task) = self.downloads.get_mut(self.downloads_cursor) {
                    task.cancelled = true;
                }
            }
            KeyCode::Char('d') => {
                // Remove completed/failed downloads
                self.downloads.retain(|t| t.status == download::DownloadStatus::Downloading || t.status == download::DownloadStatus::Pending);
                if self.downloads_cursor >= self.downloads.len() && !self.downloads.is_empty() {
                    self.downloads_cursor = self.downloads.len() - 1;
                }
            }
            KeyCode::Char('v') => {
                // View URL for selected download
                if let Some(task) = self.downloads.get(self.downloads_cursor) {
                    self.status_message = format!("URL: {}", task.url);
                }
            }
            _ => {}
        }
    }

    async fn start_downloads(&mut self) {
        let use_aria2c = self.use_aria2c && download::is_aria2c_available();

        for task in &mut self.downloads {
            if task.status == download::DownloadStatus::Pending {
                // Handle Mediafire links - save URL to text file for manual download
                if task.is_mediafire() {
                    let link_content = format!(
                        "Title: {}\nDownload URL: {}\n\nPlease open this URL in your browser to download the comic.",
                        task.title, task.url
                    );
                    match tokio::fs::write(&task.file_path, link_content).await {
                        Ok(_) => {
                            task.status = download::DownloadStatus::Completed;
                            task.error = Some("Mediafire link saved - open in browser".to_string());
                        }
                        Err(e) => {
                            task.status = download::DownloadStatus::Failed;
                            task.error = Some(format!("Failed to save link: {}", e));
                        }
                    }
                    continue;
                }

                task.status = download::DownloadStatus::Downloading;
                let url = task.url.clone();
                let path = task.file_path.clone();
                let title = task.title.clone();

                // Try aria2c first if enabled
                let result = if use_aria2c {
                    match download::download_with_aria2c(&url, &path, &title).await {
                        Ok(result) => Ok(result),
                        Err(_) => {
                            // Fall back to reqwest if aria2c fails
                            download::download_file(&url, &path, &title).await
                        }
                    }
                } else {
                    download::download_file(&url, &path, &title).await
                };

                match result {
                    Ok((size, actual_path)) => {
                        task.status = download::DownloadStatus::Completed;
                        task.bytes_downloaded = size;
                        task.total_bytes = size;
                        task.file_path = actual_path;
                    }
                    Err(e) => {
                        task.status = download::DownloadStatus::Failed;
                        task.error = Some(format!("{}", e));
                    }
                }
            }
        }
    }

    async fn update_downloads(&mut self) {
        // Future: implement background download progress tracking
        // For now, downloads are handled synchronously in start_downloads
    }
}

/// Simple shell expansion for ~ in paths
fn shellexpand(path: &str) -> PathBuf {
    if path.starts_with("~/") || path == "~" {
        if let Some(home) = dirs::home_dir() {
            return home.join(&path[2..]);
        }
    }
    PathBuf::from(path)
}
