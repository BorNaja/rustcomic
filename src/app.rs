use crate::archive::Extractor;
use crate::comicvine::{self, ComicVine};
use crate::config::{self, AppConfig, NotifyMode, PageFormat};
use crate::covers::{Covers, Placement};
use crate::download::{self, DownloadEvent, DownloadOptions, DownloadStatus, DownloadTask, Lookup, MirrorState, Outcome};
use crate::filter;
use crate::grid::{self, Step};
use crate::history::{History, Metadata};
use crate::info::{FolderPrompt, InfoPane, MatchPicker, VineAnswer, VineState};
use crate::input::edit_text;
use crate::komga;
use crate::naming;
use crate::notify::{self, Notice};
use crate::overrides::Overrides;
use crate::ownership::{Ledger, Library, Owned};
use crate::peek::{self, Peek};
use crate::rsync::{self, SyncState};
use crate::scraper::{self, Batch, ComicDetails, ComicResult, FeedSource, SourceType};
use crate::theme::Theme;
use crate::ui;
use crate::Args;
use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use crossterm::{execute, style::Print};
use futures_util::future::join_all;
use ratatui::{
    layout::{Position, Rect},
    widgets::ListState,
    DefaultTerminal,
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use unicode_width::UnicodeWidthChar;

/// How long quitting waits for a cancelled download to remove its partial file
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// Longest time between the two clicks of a double-click
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// Sent by background tasks to the main loop
pub(crate) enum Message {
    Details {
        url: String,
        result: Result<ComicDetails>,
    },
    /// The Komga library, or why it could not be listed
    Komga {
        id: u64,
        result: Result<Library, String>,
    },
    /// What ComicVine said about the comic of a page
    Vine {
        request: u64,
        url: String,
        result: Result<VineAnswer>,
    },
    Search {
        id: u64,
        load: Load,
        result: Result<Batch>,
    },
    Download {
        id: u64,
        event: DownloadEvent,
    },
    /// A file opened or a page decoded for Page Peek
    Peek {
        id: u64,
        answer: peek::Answer,
    },
    /// No desktop notifier showed this
    Unnotified(Notice),
    /// How the rsync of a download ended
    Synced {
        id: u64,
        result: Result<(), String>,
    },
    /// The series folder of each comic in the folder prompt
    Folders {
        id: u64,
        folders: Vec<Option<String>>,
    },
}

/// Why a feed is being fetched
#[derive(Debug, Clone)]
pub struct Load {
    pub feed: FeedSource,
    /// The page of results to show once it is there
    pub page: u32,
    /// From the start, replacing what was fetched before
    pub fresh: bool,
    /// Cursor and selection stay on their comics
    pub keep: bool,
}

/// Year, lowest and highest issue
pub type Filters = (Option<u32>, Option<u32>, Option<u32>);

/// A running download; those past the limit wait as `Pending`
struct ActiveDownload {
    id: u64,
    /// Dropping this cancels the download
    cancel: Option<oneshot::Sender<()>>,
    handle: JoinHandle<()>,
}

/// The top-level tabs, in the order of the header
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ActiveTab {
    Browse,
    Downloads,
    Options,
}

impl ActiveTab {
    pub const ALL: [ActiveTab; 3] = [Self::Browse, Self::Downloads, Self::Options];
}

/// A popup over the tab; it takes every key and click while open.
/// Errors are apart, as they may arrive over any of these.
pub enum Modal {
    Help { scroll: u16 },
    Info(InfoPane),
    Mirrors { scroll: u16 },
    Folder(FolderPrompt),
    Matches(MatchPicker),
    Peek(Box<Peek>),
}

/// Who gets the typed characters when no modal is open
pub enum InputFocus {
    Normal,
    BrowseSearch,
    OptionEdit(TextEdit),
}

/// How the results are shown
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewMode {
    List,
    Grid,
    /// The grid, with each next page added below as the cursor nears the end
    Scroll,
}

#[derive(Clone, Copy)]
pub struct Steps {
    min: usize,
    max: usize,
    step: usize,
}

impl Steps {
    /// The next multiple of the step up or down, within bounds
    fn next(self, count: usize, up: bool) -> usize {
        let next = if up {
            count.saturating_add(self.step) / self.step * self.step
        } else {
            count.saturating_sub(1) / self.step * self.step
        };
        next.clamp(self.min, self.max)
    }
}

/// A number setting of any width
pub trait Count {
    fn get(&self) -> usize;
    fn set(&mut self, value: usize);
}

macro_rules! count {
    ($($type:ty),*) => {$(
        impl Count for $type {
            fn get(&self) -> usize {
                *self as usize
            }
            // Always within the bounds of its steps, which fit
            fn set(&mut self, value: usize) {
                *self = value as $type;
            }
        }
    )*};
}
count!(usize, u32, u8);

/// A row of the Options screen
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OptionItem {
    Date,
    Min,
    Max,
    OutputDir,
    CleanFilenames,
    AutoUnzip,
    ConvertCbr,
    GroupBySeries,
    SeriesFolders,
    UseLocalStaging,
    StagingDir,
    ParallelDownloads,
    VerifyArchives,
    StripJunk,
    OptimizeImages,
    OptimizeFormat,
    MaxDimension,
    Quality,
    DefaultView,
    GridResults,
    ListResults,
    MaxColumns,
    Theme,
    ComicVine,
    ComicVineKey,
    EmbedComicInfo,
    KomgaUrl,
    KomgaKey,
    RsyncDestination,
    RsyncAutoSync,
    RsyncDeleteLocal,
    RsyncExtraArgs,
    Notifications,
    NotifyMode,
    NotifyTerminal,
}

impl OptionItem {
    /// In the order shown: the search filters, downloads and organization, then display, experiments, Komga, rsync and notifications
    pub const ALL: [OptionItem; 35] = [
        Self::Date,
        Self::Min,
        Self::Max,
        Self::OutputDir,
        Self::CleanFilenames,
        Self::AutoUnzip,
        Self::ConvertCbr,
        Self::GroupBySeries,
        Self::SeriesFolders,
        Self::UseLocalStaging,
        Self::StagingDir,
        Self::ParallelDownloads,
        Self::VerifyArchives,
        Self::StripJunk,
        Self::OptimizeImages,
        Self::OptimizeFormat,
        Self::MaxDimension,
        Self::Quality,
        Self::DefaultView,
        Self::GridResults,
        Self::ListResults,
        Self::MaxColumns,
        Self::Theme,
        Self::ComicVine,
        Self::ComicVineKey,
        Self::EmbedComicInfo,
        Self::KomgaUrl,
        Self::KomgaKey,
        Self::RsyncDestination,
        Self::RsyncAutoSync,
        Self::RsyncDeleteLocal,
        Self::RsyncExtraArgs,
        Self::Notifications,
        Self::NotifyMode,
        Self::NotifyTerminal,
    ];

    /// The setting behind a number changed in steps, with its bounds
    pub fn count(self, config: &mut AppConfig) -> Option<(&mut dyn Count, Steps)> {
        let results = Steps { min: config::MIN_RESULTS, max: config::MAX_RESULTS, step: config::RESULTS_STEP };
        let columns = Steps { min: config::MIN_COLUMNS, max: config::MAX_COLUMNS, step: 1 };
        let parallel = Steps { min: config::MIN_CONCURRENT, max: config::MAX_CONCURRENT, step: 1 };
        let dimension = Steps { min: config::MIN_DIMENSION as usize, max: config::MAX_DIMENSION as usize, step: 256 };
        let quality = Steps { min: config::MIN_QUALITY.into(), max: config::MAX_QUALITY.into(), step: 5 };
        match self {
            Self::MaxDimension => Some((&mut config.optimize_max_dimension, dimension)),
            Self::Quality => Some((&mut config.optimize_quality, quality)),
            Self::ParallelDownloads => Some((&mut config.max_concurrent_downloads, parallel)),
            Self::GridResults => Some((&mut config.grid_results, results)),
            Self::ListResults => Some((&mut config.list_results, results)),
            Self::MaxColumns => Some((&mut config.max_grid_columns, columns)),
            _ => None,
        }
    }

    /// The setting behind a checkbox
    pub fn flag(self, config: &mut AppConfig) -> Option<&mut bool> {
        match self {
            Self::CleanFilenames => Some(&mut config.clean_filenames),
            Self::AutoUnzip => Some(&mut config.auto_unzip),
            Self::ConvertCbr => Some(&mut config.convert_cbr),
            Self::GroupBySeries => Some(&mut config.group_by_series),
            Self::SeriesFolders => Some(&mut config.organize_series_folders),
            Self::UseLocalStaging => Some(&mut config.use_local_staging),
            Self::VerifyArchives => Some(&mut config.verify_archives),
            Self::StripJunk => Some(&mut config.strip_junk_files),
            Self::OptimizeImages => Some(&mut config.optimize_images),
            Self::ComicVine => Some(&mut config.comicvine_enabled),
            Self::EmbedComicInfo => Some(&mut config.embed_comicinfo_xml),
            Self::RsyncAutoSync => Some(&mut config.rsync_auto_sync),
            Self::RsyncDeleteLocal => Some(&mut config.rsync_delete_local),
            Self::Notifications => Some(&mut config.notifications),
            Self::NotifyTerminal => Some(&mut config.notify_terminal),
            _ => None,
        }
    }

    /// The setting behind a text field that may be unset
    pub fn optional(self, config: &mut AppConfig) -> Option<&mut Option<String>> {
        match self {
            Self::KomgaUrl => Some(&mut config.komga_url),
            Self::KomgaKey => Some(&mut config.komga_api_key),
            _ => None,
        }
    }

    /// The setting behind a text field
    pub fn text(self, config: &mut AppConfig) -> Option<&mut String> {
        match self {
            Self::OutputDir => Some(&mut config.output_dir),
            Self::StagingDir => Some(&mut config.staging_dir),
            Self::ComicVineKey => Some(&mut config.comicvine_api_key),
            Self::RsyncDestination => Some(&mut config.rsync_destination),
            Self::RsyncExtraArgs => Some(&mut config.rsync_extra_args),
            _ => None,
        }
    }
}

/// A text field being edited; the setting changes only when it is committed
pub struct TextEdit {
    pub item: OptionItem,
    pub text: String,
    pub cursor: usize,
    /// Why the last commit was refused
    pub error: Option<String>,
}

/// What a click on an area of the screen does
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// Same as pressing this key, so that buttons and shortcuts cannot differ
    Key(KeyCode),
    Tab(ActiveTab),
    Help,
    /// A tab of the feed strip
    Feed(usize),
    ClearSearch,
    /// The text inside the search box
    SearchText,
    Option(usize),
    /// The text field being edited
    FieldText,
    /// The folder typed in the Info pane
    FolderText,
    Result(usize),
    /// The selection indicator of a result
    ResultMark(usize),
    Download(usize),
    /// A candidate of the match picker
    Match(usize),
}

/// Where things were last drawn, to find out what the mouse points at
#[derive(Default)]
pub struct LayoutAreas {
    pub targets: Vec<(Rect, Target)>,
    /// The modal popup; a click outside of it closes it
    pub popup: Rect,
    /// Drawn last: a popup drawn over an image would leave holes in it, or be
    /// hidden by it, so each popup drops those it covers
    pub covers: Vec<Placement>,
    /// The popups drawn over the tab, bottom first; covers behind them lose those cells
    pub popups: Vec<Rect>,
    /// The results or downloads list, which the wheel scrolls
    pub viewport: Rect,
    /// Columns hidden to the left of the text input on screen
    pub text_scroll: u16,
}

impl LayoutAreas {
    pub fn add(&mut self, area: Rect, target: Target) {
        self.targets.push((area, target));
    }

    /// A cover over the popups drawn so far and under those drawn later
    pub fn cover(&mut self, area: Rect, clip: Rect, url: Option<String>) {
        self.covers.push(Placement { area, clip, url, layer: self.popups.len() });
    }

    /// The target drawn last, and so on top, at this position
    fn hit(&self, position: Position) -> Option<(Rect, Target)> {
        self.targets.iter().rev().find(|(area, _)| area.contains(position)).cloned()
    }
}

/// Application state
pub struct App {
    pub active_tab: ActiveTab,
    pub active_modal: Option<Modal>,
    pub input_focus: InputFocus,

    // Search state
    pub search_query: String,
    pub search_cursor: usize,

    // Results
    pub comics: Vec<ComicResult>,
    /// The feed that `comics` came from, or the one the app started with
    pub active_feed: FeedSource,
    /// The last feed asked for that is no search: where leaving a search goes
    pub last_browse_feed: FeedSource,
    pub selected_indices: Vec<usize>,
    /// The cursor of both views, and the scroll offset of the list
    pub results_state: ListState,
    /// The view the user switched to with `v`, over the one in the settings
    pub view_choice: Option<ViewMode>,
    /// The view and grid layout last drawn
    pub view_mode: ViewMode,
    pub grid_columns: usize,
    pub grid_scroll_row: usize,
    /// The pages in `comics`: only Scroll makes these differ
    pub first_page: u32,
    pub current_page: u32,
    /// All that was fetched of `active_feed`; `comics` is the part on screen
    buffer: Vec<ComicResult>,
    next_upstream: u32,
    /// The feed has nothing past `buffer`
    exhausted: bool,
    /// The page size of `comics`, and whether it is for the scroll view
    layout: (usize, bool),
    /// The filters `buffer` was fetched with
    pub filters: Filters,
    /// The feed on its way replaces the buffer
    loading_fresh: bool,
    pub is_loading: bool,
    /// The feed on its way
    pub loading_feed: Option<FeedSource>,
    pub status_message: String,

    // Options
    pub options_cursor: usize,
    /// The scroll position of the options list
    pub options_state: ListState,
    /// Feedback shown under the options
    pub notice: Option<String>,
    pub config: AppConfig,
    /// What the config file holds, or the defaults without one
    saved_config: AppConfig,
    config_path: Option<PathBuf>,
    /// The file could not be read, so saving keeps a copy of it
    broken_config: bool,
    pub extractor: Option<Extractor>,

    // Downloads
    pub downloads: Vec<DownloadTask>,
    pub downloads_state: ListState,
    history: History,
    /// Detail pages fetched in this session, by URL
    pub details: HashMap<String, ComicDetails>,
    pub(crate) fetching_details: HashSet<String>,
    pub vine: ComicVine,
    /// The finished downloads, and the Komga books once listed
    ledger: Ledger,
    library: Library,
    /// What `owned` found, by page URL
    owned: HashMap<String, Option<Owned>>,
    /// The URL and key of the last listing
    komga_asked: Option<(String, String)>,
    komga_task: Option<JoinHandle<()>>,
    komga_id: u64,
    /// Why there is no Komga listing
    pub komga_note: Option<String>,
    /// ComicVine matches, by page URL
    pub vine_states: HashMap<String, VineState>,

    // Error / status
    pub error_message: Option<String>,
    pub should_quit: bool,

    // Mouse
    pub areas: LayoutAreas,
    last_click: Option<(Instant, Target)>,

    pub covers: Covers,

    // Background tasks
    pub(crate) client: Client,
    pub(crate) messages: mpsc::UnboundedReceiver<Message>,
    pub(crate) sender: mpsc::UnboundedSender<Message>,
    search: Option<JoinHandle<()>>,
    active_downloads: Vec<ActiveDownload>,
    /// What became of the downloads since the queue was last empty
    batch: notify::Batch,
    /// Notifications to send, and escape codes to write between draws
    notices: Vec<Notice>,
    terminal_out: String,
    /// A job of Page Peek is running
    pub(crate) peek_busy: bool,
    /// The one rsync that is running; the others wait as `Queued`
    active_sync: Option<JoinHandle<()>>,
    /// Last id given to a search or download
    pub(crate) last_id: u64,
    search_id: u64,
}

impl App {
    /// Settings come from the file at `config_path`, then the command line
    pub fn new(args: Args, config_path: Option<PathBuf>) -> Result<Self> {
        let mut saved_config = AppConfig::default();
        let mut warning = None;
        if let Some(path) = &config_path {
            match config::load(path) {
                Ok(found) => saved_config = found.unwrap_or(saved_config),
                Err(e) => {
                    let why = format!("{e:#}");
                    let why = why.lines().next().unwrap_or_default();
                    warning = Some(format!("Using defaults, {} is broken: {why}", config::short(path)));
                }
            }
        }
        let broken_config = warning.is_some();
        let mut config = saved_config.clone();
        config.apply(&args);
        let search_query = args.query.clone().unwrap_or_default();
        let active_feed = if search_query.is_empty() { FeedSource::Latest } else { FeedSource::Search(search_query.clone()) };

        let (sender, messages) = mpsc::unbounded_channel();
        let client = download::http_client()?;

        Ok(Self {
            search_cursor: search_query.len(),
            search_query,
            comics: Vec::new(),
            active_feed,
            last_browse_feed: FeedSource::Latest,
            selected_indices: Vec::new(),
            results_state: ListState::default().with_selected(Some(0)),
            view_choice: None,
            view_mode: ViewMode::List,
            grid_columns: 1,
            grid_scroll_row: 0,
            first_page: 1,
            current_page: 1,
            buffer: Vec::new(),
            next_upstream: 1,
            exhausted: false,
            layout: (0, false),
            filters: (config.date, config.min, config.max),
            loading_fresh: false,
            is_loading: false,
            loading_feed: None,
            status_message: String::new(),
            options_cursor: 0,
            options_state: ListState::default(),
            notice: None,
            config,
            saved_config,
            config_path,
            broken_config,
            extractor: Extractor::find(),
            downloads: Vec::new(),
            history: History::default(),
            downloads_state: ListState::default().with_selected(Some(0)),
            details: HashMap::new(),
            fetching_details: HashSet::new(),
            vine: ComicVine::new(client.clone()),
            vine_states: HashMap::new(),
            ledger: Ledger::default(),
            library: Library::default(),
            owned: HashMap::new(),
            komga_asked: None,
            komga_task: None,
            komga_id: 0,
            komga_note: None,
            active_tab: ActiveTab::Browse,
            active_modal: None,
            input_focus: InputFocus::Normal,
            error_message: warning,
            should_quit: false,
            areas: LayoutAreas::default(),
            last_click: None,
            covers: Covers::new(client.clone()),
            client,
            messages,
            sender,
            search: None,
            active_downloads: Vec::new(),
            batch: notify::Batch::default(),
            notices: Vec::new(),
            terminal_out: String::new(),
            peek_busy: false,
            active_sync: None,
            last_id: 0,
            search_id: 0,
        })
    }

    /// Bring back the ComicVine volumes chosen earlier
    pub fn load_overrides(&mut self, path: PathBuf) {
        let (overrides, warning) = Overrides::load(path);
        self.vine.overrides = Arc::new(Mutex::new(overrides));
        self.error_message = warning.or(self.error_message.take());
    }

    /// Bring back the downloads of earlier sessions, and record this one's
    pub fn load_history(&mut self, path: PathBuf) {
        let (history, warning) = History::load(path);
        self.history = history;
        self.error_message = warning.or(self.error_message.take());
        let auto_sync = self.config.rsync_auto_sync && !self.config.rsync_destination.trim().is_empty();
        let mut tasks = Vec::new();
        for entry in &self.history.entries {
            self.last_id = self.last_id.max(entry.id);
            if entry.cleared_from_ui {
                continue;
            }
            let mut task = entry.task();
            let mut options = self.options_for(&task.url, entry.destination.clone(), entry.subfolder.clone());
            if let Some(lookup) = [&mut options.tag, &mut options.series].into_iter().flatten().next() {
                lookup.picked = task.meta.choice();
            }
            if task.status == DownloadStatus::Pending {
                options.resume = entry.resume();
                task.bytes_downloaded = options.resume.as_ref().and_then(|r| r.part.metadata().ok()).map_or(0, |m| m.len());
                task.error = None;
            }
            task.options = options;
            // What a sync was doing when the app quit is not known
            if matches!(task.sync, SyncState::Queued | SyncState::Syncing) {
                let there = entry.files.iter().any(|f| f.exists());
                task.sync = match (there, auto_sync) {
                    (false, _) => SyncState::Failed("The local files are gone".into()),
                    (true, true) => SyncState::Queued,
                    (true, false) => SyncState::Failed("Interrupted".into()),
                };
            }
            tasks.push(task);
        }
        self.downloads = tasks;
        self.record_history(&[]);
    }

    /// Called on every change of state, not of progress
    fn record_history(&mut self, cleared: &[u64]) {
        if let Err(e) = self.history.record(&self.downloads, cleared) {
            self.error_message = Some(format!("Cannot save the download history: {e}"));
        }
        self.ledger = Ledger::new(&self.history.entries);
        self.owned.clear();
    }

    /// Whether the comic of a post is already owned; Komga says before the history
    pub fn owned(&mut self, title: &str, url: &str) -> Option<Owned> {
        let find = || self.library.find(title).or_else(|| self.ledger.find(title, url));
        self.owned.entry(url.to_string()).or_insert_with(find).clone()
    }

    /// List the Komga library anew, in the background
    pub(crate) fn refresh_komga(&mut self) {
        if let Some(task) = self.komga_task.take() {
            task.abort();
        }
        self.komga_id += 1;
        let settings = self.config.komga();
        // A listing of another server, or of none, says nothing
        if settings != self.komga_asked {
            self.library = Library::default();
            self.owned.clear();
        }
        self.komga_asked = settings.clone();
        self.komga_note = None;
        let Some((url, key)) = settings else { return };
        let (id, sender) = (self.komga_id, self.sender.clone());
        self.komga_task = Some(tokio::spawn(async move {
            let result = komga::fetch(&url, &key).await;
            // Fails only when the app is quitting
            let _ = sender.send(Message::Komga { id, result });
        }));
    }

    fn show_komga(&mut self, id: u64, result: Result<Library, String>) {
        if id != self.komga_id {
            return;
        }
        self.komga_task = None;
        self.library = result.unwrap_or_else(|why| {
            self.komga_note = Some(format!("{why}; badges show the history only"));
            Library::default()
        });
        self.owned.clear();
    }

    pub async fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        // Sizes the first fetch for the view the first draw will pick
        if terminal.size()?.width >= ui::MIN_GRID_WIDTH {
            self.view_mode = ViewMode::Grid;
        }
        // Latest, or the query given on the command line
        self.load_feed(self.active_feed.clone());
        self.refresh_komga();

        let result = self.event_loop(terminal);
        self.shutdown().await;
        result
    }

    /// Never waits for the network: searches and downloads run in background
    /// tasks, and their messages are picked up here.
    fn event_loop(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        // Sixel and iTerm2 images are sent again by every draw, so an idle app must not draw
        let mut changed = true;
        let mut last_scene = None;
        while !self.should_quit {
            if changed {
                // What was drawn changes completely, and may include images
                let popup = self.active_modal.as_ref().map(std::mem::discriminant);
                // Each page of Page Peek is another image
                let page = match &self.active_modal {
                    Some(Modal::Peek(peek)) => Some((peek.file, peek.page)),
                    _ => None,
                };
                let scene = (self.active_tab, self.view_choice, popup, self.error_message.is_some(), page);
                if last_scene.as_ref() != Some(&scene) && self.covers.leaves_artifacts() {
                    terminal.clear()?;
                }
                last_scene = Some(scene);
                let before = self.areas.popup;
                terminal.draw(|f| ui::draw(f, self))?;
                // A popup that changed size may leave pieces of images behind
                if self.areas.popup != before && self.covers.leaves_artifacts() {
                    terminal.clear()?;
                    terminal.draw(|f| ui::draw(f, self))?;
                }
            }

            changed = event::poll(Duration::from_millis(100))? && self.handle_event(event::read()?);
            while let Ok(message) = self.messages.try_recv() {
                self.handle_message(message);
                changed = true;
            }
            changed |= self.covers.update();
            // Only after a draw is the view of an "Auto" setting known
            changed |= self.sync_page();
            self.update_downloads();
            changed |= self.update_syncs();
            self.pump_peek();
            self.settle_batch();
            self.send_notices();
        }
        Ok(())
    }

    /// Returns whether the screen may have to change
    fn handle_event(&mut self, event: Event) -> bool {
        match event {
            Event::Key(key) => self.handle_key(key),
            Event::Mouse(mouse) => return self.handle_mouse(mouse, Instant::now()),
            _ => {}
        }
        true
    }

    /// One chain, highest priority first: quit, error, modal, text input, shortcuts
    pub(crate) fn handle_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.should_quit = true;
            return;
        }
        // Any key dismisses an error, and does nothing else
        if self.error_message.take().is_some() {
            return;
        }
        if self.active_modal.is_some() {
            return self.handle_modal(key);
        }
        match self.input_focus {
            InputFocus::BrowseSearch => return self.handle_search(key),
            InputFocus::OptionEdit(_) => return self.handle_edit(key),
            InputFocus::Normal => {}
        }
        match key.code {
            KeyCode::Tab => self.cycle_tab(1),
            KeyCode::BackTab => self.cycle_tab(ActiveTab::ALL.len() - 1),
            KeyCode::Char('?') => self.active_modal = Some(Modal::Help { scroll: 0 }),
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Esc => match self.active_tab {
                ActiveTab::Browse if self.is_searching() => self.exit_search(),
                ActiveTab::Browse => {}
                ActiveTab::Downloads | ActiveTab::Options => self.switch_tab(ActiveTab::Browse),
            },
            code => match self.active_tab {
                ActiveTab::Browse => self.handle_browse(code),
                ActiveTab::Downloads => self.handle_downloads(code),
                ActiveTab::Options => self.handle_options(code),
            },
        }
    }

    fn handle_modal(&mut self, key: KeyEvent) {
        let code = key.code;
        match &mut self.active_modal {
            Some(Modal::Info(_)) => self.handle_info(code),
            Some(Modal::Folder(_)) => self.handle_folder(key),
            Some(Modal::Matches(_)) => self.handle_matches(code),
            Some(Modal::Peek(_)) => self.handle_peek(code),
            Some(Modal::Help { scroll } | Modal::Mirrors { scroll }) => match code {
                // The draw keeps this within the text
                KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => *scroll = scroll.saturating_add(1),
                KeyCode::Esc => self.close_modal(),
                KeyCode::Char('?') if matches!(self.active_modal, Some(Modal::Help { .. })) => self.close_modal(),
                KeyCode::Char('v') if matches!(self.active_modal, Some(Modal::Mirrors { .. })) => self.close_modal(),
                _ => {}
            },
            None => {}
        }
    }

    /// Close only the top popup: the folder prompt goes back to the Info pane it came from
    pub(crate) fn close_modal(&mut self) {
        self.active_modal = match self.active_modal.take() {
            Some(Modal::Folder(prompt)) => prompt.back.map(Modal::Info),
            Some(Modal::Matches(picker)) => Some(Modal::Info(picker.back)),
            _ => None,
        };
    }

    fn cycle_tab(&mut self, by: usize) {
        let index = ActiveTab::ALL.iter().position(|t| *t == self.active_tab).unwrap_or(0);
        self.switch_tab(ActiveTab::ALL[(index + by) % ActiveTab::ALL.len()]);
    }

    /// Leaves everything in the tabs, and a page on its way, as it is
    pub(crate) fn switch_tab(&mut self, tab: ActiveTab) {
        self.active_tab = tab;
    }

    /// The feed on its way, or the one shown
    pub fn current_feed(&self) -> &FeedSource {
        self.loading_feed.as_ref().unwrap_or(&self.active_feed)
    }

    pub fn is_searching(&self) -> bool {
        matches!(self.current_feed(), FeedSource::Search(_))
    }

    pub fn editing(&self) -> Option<&TextEdit> {
        match &self.input_focus {
            InputFocus::OptionEdit(edit) => Some(edit),
            _ => None,
        }
    }

    /// Load the first page of a feed, dropping the typed query
    fn open_feed(&mut self, feed: FeedSource) {
        self.search_query.clear();
        self.search_cursor = 0;
        self.load_feed(feed);
    }

    /// Back to the last feed. Results of it that are still shown stay as they are.
    fn exit_search(&mut self) {
        if self.active_feed == self.last_browse_feed && !self.comics.is_empty() {
            self.cancel_search();
            self.search_query.clear();
            self.search_cursor = 0;
        } else {
            self.open_feed(self.last_browse_feed.clone());
        }
    }

    /// Move `by` feeds on from the current one; from a search, from the last feed
    fn cycle_feed(&mut self, by: usize) {
        let current = if self.is_searching() { &self.last_browse_feed } else { self.current_feed() };
        let index = FeedSource::TABS.iter().position(|t| t == current).unwrap_or(0);
        self.open_feed(FeedSource::TABS[(index + by) % FeedSource::TABS.len()].clone());
    }

    fn focus_search(&mut self) {
        if let FeedSource::Search(term) = self.current_feed() {
            self.search_query = term.clone();
        }
        self.search_cursor = self.search_query.len();
        self.input_focus = InputFocus::BrowseSearch;
    }

    /// Give up typing: the bar shows the current search again, or nothing
    fn blur_search(&mut self) {
        if matches!(self.input_focus, InputFocus::BrowseSearch) {
            self.input_focus = InputFocus::Normal;
            self.search_query = match self.current_feed() {
                FeedSource::Search(term) => term.clone(),
                _ => String::new(),
            };
            self.search_cursor = self.search_query.len();
        }
    }

    pub fn has_popup(&self) -> bool {
        self.active_modal.is_some() || self.error_message.is_some()
    }

    /// Returns false for events that do nothing, such as plain movement
    pub(crate) fn handle_mouse(&mut self, mouse: MouseEvent, now: Instant) -> bool {
        let position = Position::new(mouse.column, mouse.row);
        let popup = self.has_popup();
        match mouse.kind {
            // A click dismisses an error, and nothing under it reacts
            MouseEventKind::Down(MouseButton::Left) if self.error_message.is_some() => self.error_message = None,
            // The buttons of a modal work; a click outside of it closes it
            MouseEventKind::Down(MouseButton::Left) if self.active_modal.is_some() => match self.areas.hit(position) {
                Some((area, target)) => self.click(area, target, mouse.column, now),
                None if !self.areas.popup.contains(position) => self.close_modal(),
                None => return false,
            },
            MouseEventKind::Down(MouseButton::Middle) if !popup => match self.areas.hit(position) {
                Some((_, Target::Result(index) | Target::ResultMark(index))) => {
                    self.blur_search();
                    self.open_info(index);
                }
                _ => return false,
            },
            MouseEventKind::ScrollUp if self.active_modal.is_some() && self.error_message.is_none() => {
                self.scroll(KeyCode::Up);
            }
            MouseEventKind::ScrollDown if self.active_modal.is_some() && self.error_message.is_none() => {
                self.scroll(KeyCode::Down);
            }
            MouseEventKind::Down(MouseButton::Left) => match self.areas.hit(position) {
                Some((area, target)) => self.click(area, target, mouse.column, now),
                None => return false,
            },
            MouseEventKind::ScrollUp if !popup && self.areas.viewport.contains(position) => {
                self.scroll(KeyCode::Up);
            }
            MouseEventKind::ScrollDown if !popup && self.areas.viewport.contains(position) => {
                self.scroll(KeyCode::Down);
            }
            _ => return false,
        }
        true
    }

    /// One wheel step moves the cursor like an arrow key; the view follows it
    fn scroll(&mut self, direction: KeyCode) {
        self.handle_key(KeyEvent::from(direction));
    }

    fn click(&mut self, area: Rect, target: Target, column: u16, now: Instant) {
        let previous = self.last_click.replace((now, target.clone()));
        let double = previous.is_some_and(|(at, t)| t == target && now.duration_since(at) <= DOUBLE_CLICK);

        // A click elsewhere ends an edit, dropping text that cannot be committed
        if self.editing().is_some() && !matches!(target, Target::Key(_) | Target::FieldText) && !self.commit_edit() {
            self.input_focus = InputFocus::Normal;
        }
        if !matches!(target, Target::Key(_) | Target::SearchText) {
            self.blur_search();
        }

        match target {
            Target::Key(code) => self.handle_key(KeyEvent::from(code)),
            Target::Tab(tab) => self.switch_tab(tab),
            Target::Help => self.active_modal = Some(Modal::Help { scroll: 0 }),
            Target::Feed(tab) => self.open_feed(FeedSource::TABS[tab].clone()),
            Target::ClearSearch => self.exit_search(),
            Target::SearchText => {
                if !matches!(self.input_focus, InputFocus::BrowseSearch) {
                    self.focus_search();
                }
                let column = column - area.x + self.areas.text_scroll;
                self.search_cursor = byte_at_column(&self.search_query, column.into());
            }
            Target::FieldText => {
                if let InputFocus::OptionEdit(edit) = &mut self.input_focus {
                    let column = column - area.x + self.areas.text_scroll;
                    edit.cursor = byte_at_column(&edit.text, column.into());
                }
            }
            Target::FolderText => {
                if let Some(Modal::Folder(prompt)) = &mut self.active_modal {
                    let column = column - area.x + self.areas.text_scroll;
                    prompt.cursor = byte_at_column(&prompt.text, column.into());
                }
            }
            Target::Option(index) => {
                self.options_cursor = index;
                self.notice = None;
                self.activate_option();
            }
            Target::Result(index) => {
                self.results_state.select(Some(index));
                if double {
                    self.toggle_selected(index);
                    // A third click starts over
                    self.last_click = None;
                }
            }
            Target::ResultMark(index) => {
                self.results_state.select(Some(index));
                self.toggle_selected(index);
            }
            Target::Download(index) => self.downloads_state.select(Some(index)),
            Target::Match(index) => {
                if let Some(Modal::Matches(picker)) = &mut self.active_modal {
                    picker.cursor = index;
                }
            }
        }
    }

    /// The view asked for; without one, the terminal width decides
    pub fn wanted_view(&self) -> Option<ViewMode> {
        self.view_choice.or(self.config.view)
    }

    fn toggle_selected(&mut self, index: usize) {
        if self.selected_indices.contains(&index) {
            self.selected_indices.retain(|&x| x != index);
        } else if index < self.comics.len() {
            self.selected_indices.push(index);
            self.selected_indices.sort();
        }
    }

    /// Keys of the focused search bar
    fn handle_search(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => self.blur_search(),
            KeyCode::Enter => {
                if self.search_query.is_empty() {
                    self.blur_search();
                } else {
                    self.input_focus = InputFocus::Normal;
                    self.load_feed(FeedSource::Search(self.search_query.clone()));
                }
            }
            _ => edit_text(&mut self.search_query, &mut self.search_cursor, key),
        }
    }

    fn handle_options(&mut self, code: KeyCode) {
        self.notice = None;
        let item = OptionItem::ALL[self.options_cursor];
        match code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.options_cursor = self.options_cursor.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.options_cursor = (self.options_cursor + 1).min(OptionItem::ALL.len() - 1);
            }
            KeyCode::Enter | KeyCode::Char(' ') => self.activate_option(),
            KeyCode::Left | KeyCode::Right if item == OptionItem::Theme => self.config.cycle_theme(code == KeyCode::Right),
            KeyCode::Char('s') => self.save_defaults(),
            KeyCode::Char('r') => {
                self.config = AppConfig::default();
                self.notice = Some("Defaults restored. Press s to save them.".into());
                if self.config.komga() != self.komga_asked {
                    self.refresh_komga();
                }
            }
            KeyCode::Char('d') if item == OptionItem::Date => {
                // Cycle date filter
                let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
                // In average years, which is off by hours at most
                let this_year = 1970 + (now.as_secs() / 31_556_952) as u32;
                self.config.date = match self.config.date {
                    None => Some(2024),
                    Some(y) if y < this_year => Some(y + 1),
                    _ => None,
                };
            }
            KeyCode::Char('+') | KeyCode::Char('=') => match item {
                OptionItem::Min => self.config.min = Some(self.config.min.map_or(1, |v| v.saturating_add(1))),
                OptionItem::Max => self.config.max = Some(self.config.max.map_or(999, |v| v.saturating_add(1))),
                _ => {
                    if let Some((count, steps)) = item.count(&mut self.config) {
                        count.set(steps.next(count.get(), true));
                    }
                }
            },
            KeyCode::Char('-') => {
                let less = |v: u32| (v > 1).then(|| v - 1);
                match item {
                    OptionItem::Min => self.config.min = self.config.min.and_then(less),
                    OptionItem::Max => self.config.max = self.config.max.and_then(less),
                    _ => {
                        if let Some((count, steps)) = item.count(&mut self.config) {
                            count.set(steps.next(count.get(), false));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// Flip the checkbox at the cursor, or start editing its text field
    fn activate_option(&mut self) {
        let item = OptionItem::ALL[self.options_cursor];
        if let Some((count, steps)) = item.count(&mut self.config) {
            // Up a step, and round to the lowest after the highest
            count.set(if count.get() >= steps.max { steps.min } else { steps.next(count.get(), true) });
        } else if item == OptionItem::Theme {
            self.config.cycle_theme(true);
        } else if item == OptionItem::NotifyMode {
            self.config.notify_mode = match self.config.notify_mode {
                NotifyMode::QueueComplete => NotifyMode::PerDownload,
                NotifyMode::PerDownload => NotifyMode::QueueComplete,
            };
        } else if item == OptionItem::OptimizeFormat {
            self.config.optimize_format = match self.config.optimize_format {
                PageFormat::Jpeg => PageFormat::Webp,
                PageFormat::Webp => PageFormat::Jpeg,
            };
        } else if item == OptionItem::DefaultView {
            self.config.view = match self.config.view {
                None => Some(ViewMode::List),
                Some(ViewMode::List) => Some(ViewMode::Grid),
                Some(ViewMode::Grid) => Some(ViewMode::Scroll),
                Some(ViewMode::Scroll) => None,
            };
            // The new setting shows right away, not the view last switched to
            self.view_choice = None;
        } else if let Some(flag) = item.flag(&mut self.config) {
            *flag = !*flag;
        } else if let Some(text) = match item.optional(&mut self.config) {
            Some(value) => Some(value.clone().unwrap_or_default()),
            None => item.text(&mut self.config).map(|t| t.clone()),
        } {
            self.input_focus = InputFocus::OptionEdit(TextEdit { item, cursor: text.len(), text, error: None });
        }
    }

    fn handle_edit(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Enter => {
                self.commit_edit();
            }
            KeyCode::Esc => self.input_focus = InputFocus::Normal,
            _ => {
                if let InputFocus::OptionEdit(edit) = &mut self.input_focus {
                    edit_text(&mut edit.text, &mut edit.cursor, key);
                    edit.error = None;
                }
            }
        }
    }

    /// Store the edited text. Returns false, and goes on editing, if it is no directory.
    fn commit_edit(&mut self) -> bool {
        let InputFocus::OptionEdit(edit) = &mut self.input_focus else { return true };
        if let Some(value) = edit.item.optional(&mut self.config) {
            let mut text = edit.text.trim();
            if edit.item == OptionItem::KomgaUrl {
                text = text.trim_end_matches('/');
            }
            *value = (!text.is_empty()).then(|| text.to_string());
        } else if let Some(value) = edit.item.text(&mut self.config) {
            // Untouched text stays as written, with its "~"
            use OptionItem::{ComicVineKey, RsyncDestination, RsyncExtraArgs};
            if matches!(edit.item, ComicVineKey | RsyncDestination | RsyncExtraArgs) {
                if edit.item == RsyncExtraArgs {
                    if let Err(why) = rsync::split_args(&edit.text) {
                        edit.error = Some(why);
                        return false;
                    }
                }
                *value = edit.text.trim().to_string();
            } else if *value != edit.text {
                match directory(&edit.text, edit.item == OptionItem::StagingDir) {
                    Ok(path) => *value = path,
                    Err(why) => {
                        edit.error = Some(why);
                        return false;
                    }
                }
            }
        }
        self.input_focus = InputFocus::Normal;
        if self.config.komga() != self.komga_asked {
            self.refresh_komga();
        }
        true
    }

    /// The colors of the chosen preset, saved or not
    pub fn theme(&self) -> Theme {
        Theme::named(&self.config.theme)
    }

    /// Whether the settings differ from the saved ones
    pub fn unsaved(&self) -> bool {
        self.config != self.saved_config
    }

    fn save_defaults(&mut self) {
        let Some(path) = &self.config_path else {
            self.error_message = Some("Cannot save: there is no home directory".into());
            return;
        };
        let backup = if self.broken_config { std::fs::copy(path, path.with_extension("toml.bak")).map(drop) } else { Ok(()) };
        match backup.map_err(Into::into).and_then(|()| config::save(path, &self.config)) {
            Ok(()) => {
                self.saved_config = self.config.clone();
                self.broken_config = false;
                self.notice = Some(format!("Saved to {}", config::short(path)));
            }
            Err(e) => self.error_message = Some(format!("Cannot save: {e:#}")),
        }
    }

    fn handle_browse(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('/') => self.focus_search(),
            KeyCode::Char(c @ '1'..='5') => self.open_feed(FeedSource::TABS[c as usize - '1' as usize].clone()),
            KeyCode::Char('[') => self.cycle_feed(FeedSource::TABS.len() - 1),
            KeyCode::Char(']') => self.cycle_feed(1),
            KeyCode::Up | KeyCode::Char('k') => self.step_results(Step::Up),
            KeyCode::Down | KeyCode::Char('j') => self.step_results(Step::Down),
            KeyCode::Left | KeyCode::Char('h') => self.step_results(Step::Left),
            KeyCode::Right | KeyCode::Char('l') => self.step_results(Step::Right),
            // The page is cut anew for the view once it is drawn
            KeyCode::Char('v') => {
                self.view_choice = Some(match self.view_mode {
                    ViewMode::List => ViewMode::Grid,
                    ViewMode::Grid => ViewMode::Scroll,
                    ViewMode::Scroll => ViewMode::List,
                });
            }
            KeyCode::Char(' ') => self.toggle_selected(selected(&self.results_state)),
            KeyCode::Char('a') => {
                // Select all, or nothing when all are
                self.selected_indices =
                    if self.selected_indices.len() == self.comics.len() { Vec::new() } else { (0..self.comics.len()).collect() };
            }
            KeyCode::Char('n') if self.view_mode != ViewMode::Scroll => self.next_page(),
            KeyCode::Char('p') if self.view_mode != ViewMode::Scroll => {
                if !self.is_loading && self.first_page > 1 {
                    self.turn_to(self.first_page - 1, false);
                }
            }
            KeyCode::Char('i') => self.open_info(selected(&self.results_state)),
            KeyCode::Char('R') => {
                if self.config.komga().is_none() {
                    self.komga_note = Some("Set the Komga URL and API key in Options".into());
                } else {
                    self.refresh_komga();
                }
            }
            KeyCode::Enter if !self.comics.is_empty() => {
                let comics = self.chosen_comics();
                self.selected_indices.clear();
                self.download(comics, self.config.output_dir.clone());
            }
            KeyCode::Char('D') if !self.comics.is_empty() => {
                let comics = self.chosen_comics();
                self.open_folder(comics, None);
            }
            _ => {}
        }
    }

    /// The selected results, or the one under the cursor without a selection
    fn chosen_comics(&self) -> Vec<ComicResult> {
        let indices =
            if self.selected_indices.is_empty() { vec![selected(&self.results_state)] } else { self.selected_indices.clone() };
        indices.iter().filter_map(|&i| self.comics.get(i).cloned()).collect()
    }

    /// Queue these comics into `output_dir`, and show the downloads
    pub(crate) fn download(&mut self, comics: Vec<ComicResult>, output_dir: String) {
        self.download_to(comics, output_dir, None);
    }

    /// Like `download`; a given `folder` is used instead of looking one up
    pub(crate) fn download_to(&mut self, comics: Vec<ComicResult>, output_dir: String, folder: Option<String>) {
        for comic in comics {
            self.queue(comic.title, comic.page_url, output_dir.clone(), folder.clone());
        }
        self.update_downloads();
        self.record_history(&[]);
        self.switch_tab(ActiveTab::Downloads);
    }

    /// Add a download. Later changes of the settings leave it alone.
    pub(crate) fn queue(&mut self, title: String, page_url: String, output_dir: String, folder: Option<String>) {
        self.last_id += 1;
        let mut task = DownloadTask::new(self.last_id, title, page_url);
        task.meta = Metadata::from_title(&task.title);
        let chosen = self.vine_client().and_then(|v| v.chosen(&comicvine::parse_title(&task.title)));
        if let Some(found) = chosen.filter(|_| !naming::is_weekly_pack(&task.title)) {
            task.meta.matched(&found);
            task.meta.picked = true;
        }
        task.options = self.options_for(&task.url, output_dir, folder);
        self.downloads.push(task);
    }

    fn options_for(&self, url: &str, output_dir: String, folder: Option<String>) -> DownloadOptions {
        let config = AppConfig { output_dir, ..self.config.clone() };
        let tag = self.lookup(url).filter(|_| config.embed_comicinfo_xml);
        // Only under the download root: a folder typed by the user is left as it is
        let at_root = folder.is_none() && config.output_path() == self.config.output_path();
        let series = self.lookup(url).filter(|_| at_root && config.organize_series_folders);
        DownloadOptions { config, extractor: self.extractor, tag, series, folder, ..DownloadOptions::default() }
    }

    /// How to look up the comic of a page, if ComicVine can be asked
    pub(crate) fn lookup(&self, url: &str) -> Option<Lookup> {
        self.vine_client().map(|vine| Lookup { vine, hint: comicvine::publisher_hint(url), picked: None })
    }

    /// A client with the current key, if ComicVine is enabled and there is a key
    pub(crate) fn vine_client(&self) -> Option<ComicVine> {
        let key = self.config.comicvine_key();
        (self.config.comicvine_enabled && !key.is_empty()).then(|| self.vine.with_key(key))
    }

    fn step_results(&mut self, step: Step) {
        let columns = match self.view_mode {
            ViewMode::List => 1,
            ViewMode::Grid | ViewMode::Scroll => self.grid_columns,
        };
        let forward = matches!(step, Step::Down | Step::Right);
        let cursor = grid::step(selected(&self.results_state), self.comics.len(), columns, step);
        self.results_state.select(Some(cursor));

        let near_end = cursor + 2 * columns >= self.comics.len();
        if self.view_mode == ViewMode::Scroll && forward && near_end {
            self.next_page();
        }
    }

    fn handle_downloads(&mut self, code: KeyCode) {
        match code {
            KeyCode::Up | KeyCode::Char('k') => {
                move_up(&mut self.downloads_state);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                move_down(&mut self.downloads_state, self.downloads.len());
            }
            KeyCode::Char('c') => {
                // Cancel selected download
                if let Some(task) = self.downloads.get_mut(selected(&self.downloads_state)) {
                    match task.status {
                        DownloadStatus::Pending => {
                            task.status = DownloadStatus::Cancelled;
                            discard_partial(task);
                        }
                        DownloadStatus::Downloading | DownloadStatus::Extracting => {
                            task.status = DownloadStatus::Cancelled;
                            if let Some(active) = self.active_downloads.iter_mut().find(|a| a.id == task.id) {
                                active.cancel = None;
                            }
                        }
                        _ => {}
                    }
                }
                self.record_history(&[]);
            }
            KeyCode::Char('d') => {
                // Remove completed/failed downloads
                use DownloadStatus::{Downloading, Extracting, Pending};
                // As they are now, before they leave the list
                self.record_history(&[]);
                // A cancelled one may still save its file, or leave a partial one to remove
                let running: Vec<u64> = self.active_downloads.iter().map(|a| a.id).collect();
                let mut cleared = Vec::new();
                self.downloads.retain_mut(|t| {
                    let keep = running.contains(&t.id)
                        || matches!(t.status, Pending | Downloading | Extracting)
                        || matches!(t.sync, SyncState::Queued | SyncState::Syncing);
                    if !keep {
                        cleared.push(t.id);
                        discard_partial(t);
                    }
                    keep
                });
                self.record_history(&cleared);
                let last = self.downloads.len().saturating_sub(1);
                self.downloads_state.select(Some(selected(&self.downloads_state).min(last)));
            }
            KeyCode::Char('s') => {
                let index = selected(&self.downloads_state);
                self.queue_syncs(index..index.saturating_add(1));
            }
            KeyCode::Char('S') => self.queue_syncs(0..self.downloads.len()),
            KeyCode::Char('p') => self.open_peek(selected(&self.downloads_state)),
            KeyCode::Char('v') => {
                // View the URLs of the selected download
                if selected(&self.downloads_state) < self.downloads.len() {
                    self.active_modal = Some(Modal::Mirrors { scroll: 0 });
                }
            }
            _ => {}
        }
    }

    /// The page size and kind the current view asks for
    fn page_layout(&self) -> (usize, bool) {
        let view = self.wanted_view().unwrap_or(self.view_mode);
        (self.config.page_size(view), view == ViewMode::Scroll)
    }

    /// The next page, or the rest of this one if it came up short
    fn next_page(&mut self) {
        if self.is_loading {
            return;
        }
        let short = !self.exhausted && self.buffer.len() < self.current_page as usize * self.layout.0;
        let page = self.current_page + u32::from(!short);
        let (size, scroll) = self.layout;
        if self.exhausted && self.buffer.len() <= self.current_page as usize * size {
            self.status_message = "No more results.".to_string();
            return;
        }
        self.turn_to(page, short || scroll);
    }

    /// Show a page of the buffer, fetching what it lacks. With `keep`, what there
    /// is of it shows meanwhile.
    fn turn_to(&mut self, page: u32, keep: bool) {
        let complete = self.exhausted || self.buffer.len() >= page as usize * self.page_layout().0;
        if complete || keep {
            self.display(page, keep);
        }
        if !complete {
            self.fetch(Load { feed: self.active_feed.clone(), page, fresh: false, keep });
        }
    }

    /// Cut the shown page again after the view or a result count changed.
    /// Returns whether it did.
    pub(crate) fn sync_page(&mut self) -> bool {
        let (size, scroll) = self.page_layout();
        // A new feed will be cut as asked when it arrives
        if (size, scroll) == self.layout || self.buffer.is_empty() || (self.is_loading && self.loading_fresh) {
            return false;
        }
        self.cancel_search();
        let start = self.shown_from();
        let at = start + selected(&self.results_state);
        // Scroll goes on showing all that was on screen
        let page = if scroll { (start + self.comics.len()).max(at + 1).div_ceil(size) } else { at / size + 1 };
        self.turn_to(page as u32, true);
        true
    }

    /// Where `comics` starts in the buffer
    fn shown_from(&self) -> usize {
        self.first_page.saturating_sub(1) as usize * self.layout.0
    }

    fn display(&mut self, page: u32, keep: bool) {
        let (size, scroll) = self.page_layout();
        let start = if scroll { 0 } else { (page as usize - 1) * size };
        let end = (page as usize * size).min(self.buffer.len());
        if start >= end && page > 1 {
            self.status_message = if self.exhausted { "No more results." } else { "No matches yet; n searches on." }.to_string();
            return;
        }
        let old_start = self.shown_from();
        let cursor = old_start + selected(&self.results_state);
        let marked: Vec<usize> = self.selected_indices.iter().map(|i| old_start + i).collect();

        self.comics = self.buffer[start.min(end)..end].to_vec();
        self.layout = (size, scroll);
        self.first_page = if scroll { 1 } else { page };
        self.current_page = page;
        if keep {
            let last = self.comics.len().saturating_sub(1);
            self.results_state.select(Some(cursor.saturating_sub(start).min(last)));
            self.selected_indices = marked.into_iter().filter(|i| (start..end).contains(i)).map(|i| i - start).collect();
        } else {
            self.covers.start_page();
            self.selected_indices.clear();
            self.results_state = ListState::default().with_selected(Some(0));
            self.grid_scroll_row = 0;
        }
        self.last_click = None;
        self.status_message = if scroll {
            format!("{} results", self.comics.len())
        } else {
            format!("Page {} - {} results", page, self.comics.len())
        };
    }

    /// Fetch a feed from its start. The shown results stay until it succeeds.
    fn load_feed(&mut self, feed: FeedSource) {
        self.fetch(Load { feed, page: 1, fresh: true, keep: false });
    }

    /// Fetch in the background what `load` needs
    fn fetch(&mut self, load: Load) {
        self.cancel_search();
        self.last_id += 1;
        self.search_id = self.last_id;
        self.is_loading = true;
        self.loading_fresh = load.fresh;
        self.status_message = format!("Loading {} (page {})...", load.feed.label(), load.page);
        self.loading_feed = Some(load.feed.clone());
        self.remember(&load.feed);

        let size = load.page as usize * self.page_layout().0;
        let (from, need, seen, filters) = if load.fresh {
            (1, size, HashSet::new(), (self.config.date, self.config.min, self.config.max))
        } else {
            let seen = self.buffer.iter().map(|c| c.page_url.clone()).collect();
            (self.next_upstream, size.saturating_sub(self.buffer.len()), seen, self.filters)
        };
        let (id, client, sender) = (self.search_id, self.client.clone(), self.sender.clone());
        self.search = Some(tokio::spawn(async move {
            let (date, min, max) = filters;
            let keep = |c: &ComicResult| filter::matches(&c.title, date, min, max);
            let (client, feed) = (&client, &load.feed);
            let result = scraper::gather(from, need, seen, keep, |page| scraper::fetch_feed(client, feed, page)).await;
            // Fails only when the app is quitting
            let _ = sender.send(Message::Search { id, load, result });
        }));
    }

    fn remember(&mut self, feed: &FeedSource) {
        if !matches!(feed, FeedSource::Search(_)) {
            self.last_browse_feed = feed.clone();
        }
    }

    fn cancel_search(&mut self) {
        if let Some(search) = self.search.take() {
            search.abort();
            // Its result may already be waiting in the channel
            self.search_id = 0;
            self.loading_feed = None;
            self.is_loading = false;
            self.status_message.clear();
        }
    }

    pub(crate) fn handle_message(&mut self, message: Message) {
        match message {
            Message::Peek { id, answer } => self.show_peek(id, answer),
            Message::Unnotified(notice) => self.terminal_out += &notify::terminal(&notice),
            Message::Search { id, load, result } => {
                if id == self.search_id {
                    self.search = None;
                    self.loading_feed = None;
                    self.is_loading = false;
                    self.show_page(load, result);
                }
            }
            Message::Download { id, event } => self.handle_download_event(id, event),
            Message::Synced { id, result } => self.finish_sync(id, result),
            Message::Details { url, result } => self.show_details(url, result),
            Message::Vine { url, request, result } => self.show_vine(url, request, result),
            Message::Folders { id, folders } => self.show_folders(id, folders),
            Message::Komga { id, result } => self.show_komga(id, result),
        }
    }

    pub(crate) fn show_page(&mut self, load: Load, result: Result<Batch>) {
        self.status_message.clear();
        let batch = match result {
            Ok(batch) => batch,
            Err(e) => {
                self.error_message = Some(format!("Loading failed: {:#}", e));
                return;
            }
        };
        if load.fresh {
            // A search for nothing leaves the shown results
            if batch.comics.is_empty() && batch.end {
                self.status_message = "No results found.".to_string();
                return;
            }
            self.remember(&load.feed);
            self.active_feed = load.feed;
            self.filters = (self.config.date, self.config.min, self.config.max);
            self.buffer = batch.comics;
        } else {
            self.buffer.extend(batch.comics);
        }
        self.next_upstream = batch.next;
        self.exhausted = batch.end;
        self.display(load.page, load.keep);
    }

    /// Start waiting downloads while fewer run than the settings allow. A lowered
    /// limit leaves the running ones alone.
    pub(crate) fn update_downloads(&mut self) {
        let limit = self.config.concurrent_downloads();
        let mut started = false;
        while self.active_downloads.len() < limit {
            let Some(task) = self.downloads.iter_mut().find(|t| t.status == DownloadStatus::Pending) else {
                break;
            };
            task.status = DownloadStatus::Downloading;

            let (id, page_url, title) = (task.id, task.url.clone(), task.title.clone());
            let (client, options, sender) = (self.client.clone(), task.options.clone(), self.sender.clone());
            let (cancel, cancelled) = oneshot::channel();
            let handle = tokio::spawn(async move {
                let report = |event| {
                    // Fails only when the app is quitting
                    let _ = sender.send(Message::Download { id, event });
                };
                let result = download::download_comic(&client, &page_url, &title, &options, cancelled, &report).await;
                report(DownloadEvent::Finished(result));
            });
            self.active_downloads.push(ActiveDownload { id, cancel: Some(cancel), handle });
            started = true;
        }
        if started {
            self.record_history(&[]);
        }
    }

    fn handle_download_event(&mut self, id: u64, event: DownloadEvent) {
        if matches!(event, DownloadEvent::Finished(_)) {
            self.active_downloads.retain(|a| a.id != id);
        }
        // A cancelled task may have been cleared from the list already
        let Some(task) = self.downloads.iter_mut().find(|t| t.id == id) else {
            return;
        };
        // Whether this event ends the download, and well
        let mut ended = None;
        match event {
            DownloadEvent::Mirrors(mirrors) => {
                task.mirrors = mirrors
                    .into_iter()
                    .map(|mirror| {
                        let state = match mirror.source_type {
                            SourceType::Direct => MirrorState::Untried,
                            SourceType::External => MirrorState::External,
                        };
                        (mirror, state)
                    })
                    .collect();
            }
            DownloadEvent::Mirror { index, state } => {
                if state == MirrorState::Trying {
                    // The zip of the mirror before could not be unpacked
                    if task.status == DownloadStatus::Extracting {
                        task.status = DownloadStatus::Downloading;
                    }
                    task.bytes_downloaded = 0;
                    task.total_bytes = 0;
                }
                if let MirrorState::Failed(reason) = &state {
                    let next = task.mirrors.iter().skip(index + 1).find(|(_, s)| *s == MirrorState::Untried);
                    if let (Some((failed, _)), Some((next, _))) = (task.mirrors.get(index), next) {
                        task.error = Some(format!("{} failed ({reason}), trying {}...", failed.label, next.label));
                    }
                }
                if let Some(mirror) = task.mirrors.get_mut(index) {
                    mirror.1 = state;
                }
            }
            DownloadEvent::Progress { downloaded, total } => {
                task.bytes_downloaded = downloaded;
                task.total_bytes = total;
                return;
            }
            DownloadEvent::Started { resume, offset } => {
                task.bytes_downloaded = offset;
                task.total_bytes = resume.total;
                task.options.resume = Some(resume);
            }
            DownloadEvent::Matched(found) => {
                let picked = task.meta.picked;
                task.meta = Metadata { picked, issue_id: found.issue_id.or(task.meta.issue_id), ..found };
            }
            DownloadEvent::Extracting { size } => {
                // It may have been cancelled while this was on its way
                if task.status == DownloadStatus::Downloading {
                    task.status = DownloadStatus::Extracting;
                }
                task.bytes_downloaded = size;
                task.total_bytes = size;
            }
            // Also when cancelled too late: the file is there, so say so
            DownloadEvent::Finished(Ok(Outcome::Saved(saved))) => {
                ended = Some(true);
                task.status = DownloadStatus::Completed;
                task.bytes_downloaded = saved.size;
                task.total_bytes = saved.size;
                task.error = saved.note.clone();
                task.saved = Some(saved);
                task.options.resume = None;
                if self.config.rsync_auto_sync && !self.config.rsync_destination.trim().is_empty() {
                    task.sync = SyncState::Queued;
                }
            }
            DownloadEvent::Finished(Ok(Outcome::LinksSaved(path))) => {
                // Nothing was downloaded
                ended = Some(false);
                task.status = DownloadStatus::LinksSaved;
                task.bytes_downloaded = 0;
                task.total_bytes = 0;
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                task.error = Some(format!("open the links in {name}"));
                task.links_file = Some(path);
                task.options.resume = None;
            }
            DownloadEvent::Finished(Ok(Outcome::Cancelled)) => {
                task.status = DownloadStatus::Cancelled;
                task.error = None;
                discard_partial(task);
            }
            DownloadEvent::Finished(Err(e)) => {
                if task.status != DownloadStatus::Cancelled {
                    ended = Some(false);
                    task.status = DownloadStatus::Failed;
                    task.error = Some(format!("{:#}", e));
                }
            }
        }
        if let Some(ok) = ended {
            let will_sync = ok && task.sync == SyncState::Queued;
            self.batch.downloaded(id, ok, will_sync);
            if !will_sync {
                self.notify_download(id, ok, None);
            }
        }
        self.record_history(&[]);
    }

    fn notify_download(&mut self, id: u64, ok: bool, synced: Option<bool>) {
        if !self.config.notifications || self.config.notify_mode != NotifyMode::PerDownload {
            return;
        }
        if let Some(task) = self.downloads.iter().find(|t| t.id == id) {
            self.notices.push(notify::item(&task.title, ok, synced));
        }
    }

    /// Sum up the downloads once none is running or waiting, and their
    /// automatic syncs have ended
    fn settle_batch(&mut self) {
        use DownloadStatus::{Downloading, Extracting, Pending};
        let busy = !self.active_downloads.is_empty()
            || self.batch.is_syncing()
            || self.downloads.iter().any(|t| matches!(t.status, Pending | Downloading | Extracting));
        if busy {
            return;
        }
        let summary = self.batch.take();
        if self.config.notifications && self.config.notify_mode == NotifyMode::QueueComplete {
            self.notices.extend(summary);
        }
    }

    /// Hand the notices to the desktop, or else to the terminal. Only for the
    /// event loop: it writes to the screen's terminal.
    fn send_notices(&mut self) {
        for notice in std::mem::take(&mut self.notices) {
            if self.config.notify_terminal {
                self.terminal_out += &notify::terminal(&notice);
                continue;
            }
            let sender = self.sender.clone();
            tokio::spawn(async move {
                if !notify::run(notify::desktop(&notice)).await {
                    // Fails only when the app is quitting
                    let _ = sender.send(Message::Unnotified(notice));
                }
            });
        }
        if !self.terminal_out.is_empty() {
            let out = std::mem::take(&mut self.terminal_out);
            // Nothing to do if the terminal is gone
            let _ = execute!(std::io::stdout(), Print(out));
        }
    }

    /// Queue the completed downloads in `range` that are neither synced nor on their way
    fn queue_syncs(&mut self, range: std::ops::Range<usize>) {
        if self.config.rsync_destination.trim().is_empty() {
            self.error_message = Some("Set an rsync destination in Options first".into());
            return;
        }
        for (index, task) in self.downloads.iter_mut().enumerate() {
            if range.contains(&index)
                && task.status == DownloadStatus::Completed
                && matches!(task.sync, SyncState::None | SyncState::Failed(_))
            {
                task.sync = SyncState::Queued;
            }
        }
        self.record_history(&[]);
    }

    /// Start the next queued rsync if none is running. Returns whether one started.
    pub(crate) fn update_syncs(&mut self) -> bool {
        if self.active_sync.is_some() {
            return false;
        }
        let Some(task) = self.downloads.iter_mut().find(|t| t.sync == SyncState::Queued) else {
            return false;
        };
        let Some(saved) = &task.saved else {
            return false;
        };
        task.sync = SyncState::Syncing;
        let (id, files, sender) = (task.id, saved.paths.clone(), self.sender.clone());
        let config = self.config.clone();
        let root = rsync::root(config.output_path(), task.options.config.output_path(), &files);
        self.active_sync = Some(tokio::spawn(async move {
            let result = rsync::sync(&config, &root, &files).await;
            // Fails only when the app is quitting
            let _ = sender.send(Message::Synced { id, result });
        }));
        self.record_history(&[]);
        true
    }

    fn finish_sync(&mut self, id: u64, result: Result<(), String>) {
        self.active_sync = None;
        let ok = result.is_ok();
        if self.batch.synced(id, ok) {
            self.notify_download(id, true, Some(ok));
        }
        if let Some(task) = self.downloads.iter_mut().find(|t| t.id == id) {
            task.sync = match result {
                Ok(()) => SyncState::Synced,
                Err(why) => SyncState::Failed(why),
            };
        }
        self.record_history(&[]);
        if self.downloads.iter().any(|t| t.id == id && t.sync == SyncState::Synced) {
            self.refresh_komga();
        }
    }

    /// Stop background tasks, giving downloads time to remove their partial files
    async fn shutdown(&mut self) {
        self.cancel_search();
        // Kills the rsync
        if let Some(sync) = self.active_sync.take() {
            sync.abort();
        }
        // All are told to stop before any is waited for
        let handles: Vec<_> = std::mem::take(&mut self.active_downloads)
            .into_iter()
            .map(|active| {
                // Not cancelled by the user: its partial file is resumed next time
                if let (Some(_), Some(task)) = (&active.cancel, self.downloads.iter().find(|t| t.id == active.id)) {
                    task.options.keep_partial.store(true, Ordering::Relaxed);
                }
                drop(active.cancel);
                active.handle
            })
            .collect();
        let _ = tokio::time::timeout(SHUTDOWN_TIMEOUT, join_all(handles)).await;
        self.record_last_messages();
    }

    /// Take in what background tasks reported since the event loop ended, such as
    /// a download that was saved while quitting
    fn record_last_messages(&mut self) {
        while let Ok(message) = self.messages.try_recv() {
            match message {
                // Stopped by quitting: it goes on from its partial file next time
                Message::Download { id, event: DownloadEvent::Finished(Ok(Outcome::Cancelled)) }
                    if self.downloads.iter().any(|t| t.id == id && t.status != DownloadStatus::Cancelled) => {}
                message @ (Message::Download { .. } | Message::Synced { .. }) => self.handle_message(message),
                _ => {}
            }
        }
    }
}

/// Remove the partial file of a download that will not go on
fn discard_partial(task: &mut DownloadTask) {
    if let Some(resume) = task.options.resume.take() {
        resume.discard(&task.options.config);
    }
}

/// The full path of a typed directory, or why it cannot be one
pub(crate) fn directory(text: &str, may_be_empty: bool) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return if may_be_empty { Ok(String::new()) } else { Err("A directory is needed".into()) };
    }
    if text.starts_with('~') && config::shellexpand(text) == std::path::Path::new(text) {
        return Err("Only ~ and ~/... are expanded".into());
    }
    let path = config::absolute(text);
    if path.exists() && !path.is_dir() {
        return Err(format!("Not a directory: {}", config::short(&path)));
    }
    Ok(path.to_string_lossy().into_owned())
}

/// Byte offset of the character shown at `column` of `text`, or its end
fn byte_at_column(text: &str, column: usize) -> usize {
    let mut end = 0;
    text.char_indices()
        .find(|(_, c)| {
            end += c.width().unwrap_or(0);
            end > column
        })
        .map_or(text.len(), |(i, _)| i)
}

/// Index of the highlighted row
fn selected(state: &ListState) -> usize {
    state.selected().unwrap_or(0)
}

fn move_up(state: &mut ListState) {
    state.select(Some(selected(state).saturating_sub(1)));
}

fn move_down(state: &mut ListState, len: usize) {
    state.select(Some((selected(state) + 1).min(len.saturating_sub(1))));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::Saved;
    use crate::scraper::DownloadMirror;
    use clap::Parser;

    fn q() -> FeedSource {
        FeedSource::Search("q".into())
    }

    fn app(args: &[&str]) -> App {
        App::new(Args::parse_from([&["x"], args].concat()), None).unwrap()
    }

    fn comics(titles: &[&str]) -> Vec<ComicResult> {
        titles
            .iter()
            .map(|t| ComicResult { title: t.to_string(), page_url: String::new(), thumbnail_url: None, ..ComicResult::default() })
            .collect()
    }

    /// Draw the app in a terminal of this size, as the event loop does before each event
    fn draw(app: &mut App, width: u16, height: u16) {
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| ui::draw(f, app)).unwrap();
    }

    /// Put these on page `page` of `feed`, as if the pages before had been fetched.
    /// There is more to fetch after them.
    fn show(a: &mut App, feed: FeedSource, page: u32, found: Vec<ComicResult>) {
        a.buffer = comics(&[]);
        let before = (page as usize - 1) * a.page_layout().0;
        let mut all = vec![comics(&["x"]).remove(0); before];
        all.extend(found);
        let load = Load { feed, page, fresh: true, keep: false };
        a.show_page(load, Ok(Batch { comics: all, next: page + 1, end: false }));
    }

    /// An app showing `count` results at this size
    fn results(count: usize, width: u16, height: u16) -> App {
        let mut a = app(&[]);
        // As `run` does before the first fetch
        if width >= ui::MIN_GRID_WIDTH {
            a.view_mode = ViewMode::Grid;
        }
        show(&mut a, q(), 1, comics(&vec!["T"; count]));
        draw(&mut a, width, height);
        a
    }

    fn mouse(app: &mut App, kind: MouseEventKind, (column, row): (u16, u16), now: Instant) -> bool {
        app.handle_mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE }, now)
    }

    fn click_at(app: &mut App, position: (u16, u16), now: Instant) {
        assert!(mouse(app, MouseEventKind::Down(MouseButton::Left), position, now), "nothing at {position:?}");
    }

    /// Bottom right corner of a target, where nothing is drawn on top of it
    fn place(app: &App, target: Target) -> (u16, u16) {
        let (area, _) = app.areas.targets.iter().find(|(_, t)| *t == target).expect("target is not on screen");
        (area.right() - 1, area.bottom() - 1)
    }

    fn click(app: &mut App, target: Target) {
        let position = place(app, target);
        click_at(app, position, Instant::now());
    }

    fn cursor(app: &App) -> usize {
        selected(&app.results_state)
    }

    #[test]
    fn view_follows_width_until_switched() {
        let mut a = results(9, 80, 40);
        assert_eq!((a.view_mode, a.grid_columns), (ViewMode::Grid, 3));
        draw(&mut a, 79, 40);
        assert_eq!(a.view_mode, ViewMode::List);
        a.handle_key(KeyEvent::from(KeyCode::Char('v')));
        draw(&mut a, 79, 40);
        assert_eq!(a.view_mode, ViewMode::Grid);
        click(&mut a, Target::Key(KeyCode::Char('v')));
        draw(&mut a, 200, 40);
        assert_eq!(a.view_mode, ViewMode::Scroll);
        click(&mut a, Target::Key(KeyCode::Char('v')));
        draw(&mut a, 200, 40);
        assert_eq!(a.view_mode, ViewMode::List);
    }

    #[test]
    fn default_view_comes_from_the_settings() {
        let mut a = results(9, 100, 40);
        a.handle_key(KeyEvent::from(KeyCode::Char('v')));
        a.switch_tab(ActiveTab::Options);
        a.options_cursor = index_of(OptionItem::DefaultView);
        // Auto, then List: it wins over the view switched to before
        a.handle_key(KeyEvent::from(KeyCode::Enter));
        a.switch_tab(ActiveTab::Browse);
        draw(&mut a, 100, 40);
        assert_eq!(a.view_mode, ViewMode::List);
    }

    /// Comics named by their place in the feed
    fn numbered(count: usize) -> Vec<ComicResult> {
        (0..count)
            .map(|i| ComicResult { title: i.to_string(), page_url: i.to_string(), thumbnail_url: None, ..ComicResult::default() })
            .collect()
    }

    fn shown(a: &App) -> (&str, usize) {
        (&a.comics[0].title, a.comics.len())
    }

    #[test]
    fn each_view_pages_by_its_own_count() {
        let mut a = app(&[]);
        a.view_choice = Some(ViewMode::Grid);
        let load = Load { feed: FeedSource::Latest, page: 1, fresh: true, keep: false };
        a.show_page(load, Ok(Batch { comics: numbered(50), next: 5, end: true }));
        assert_eq!(shown(&a), ("0", 12));
        keys(&mut a, &[KeyCode::Char('n'), KeyCode::Char('n'), KeyCode::Right, KeyCode::Char(' ')]);
        assert_eq!((shown(&a), a.current_page), (("24", 12), 3));

        // The list page holding the same comic, with the cursor and selection on it
        a.view_choice = Some(ViewMode::List);
        assert!(a.sync_page() && !a.sync_page());
        assert_eq!((shown(&a), a.current_page), (("24", 24), 2));
        assert_eq!((cursor(&a), a.selected_indices.clone()), (1, vec![1]));

        // Scroll starts from the first one, without fetching
        a.view_choice = Some(ViewMode::Scroll);
        a.sync_page();
        assert_eq!((shown(&a), a.first_page, cursor(&a)), (("0", 48), 1, 25));

        a.view_choice = Some(ViewMode::Grid);
        a.config.grid_results = 30;
        a.sync_page();
        assert_eq!((shown(&a), cursor(&a), a.selected_indices.clone()), (("0", 30), 25, vec![25]));
        // The last page is short, and there is nothing after it
        keys(&mut a, &[KeyCode::Char('n'), KeyCode::Char('n')]);
        assert_eq!((shown(&a), a.current_page), (("30", 20), 2));
        assert_eq!(a.status_message, "No more results.");
        assert!(!a.is_loading);
    }

    #[tokio::test]
    async fn a_short_page_is_filled_before_the_next() {
        let mut a = app(&[]);
        let load = Load { feed: FeedSource::Latest, page: 1, fresh: true, keep: false };
        a.show_page(load.clone(), Ok(Batch { comics: numbered(20), next: 3, end: false }));
        keys(&mut a, &[KeyCode::Down, KeyCode::Char('n')]);
        assert!(a.is_loading && a.status_message.contains("page 1") && cursor(&a) == 1);
        a.cancel_search();
        let rest = numbered(30).split_off(20);
        a.show_page(Load { fresh: false, keep: true, ..load }, Ok(Batch { comics: rest, next: 4, end: false }));
        assert_eq!((shown(&a), cursor(&a), a.current_page), (("0", 24), 1, 1));
    }

    #[tokio::test]
    async fn scroll_view_adds_pages_below() {
        // Three columns, so twelve cards are four rows
        let mut a = results(12, 80, 40);
        let v = KeyEvent::from(KeyCode::Char('v'));
        a.handle_key(v);
        draw(&mut a, 80, 40);
        a.sync_page();
        assert_eq!(a.view_mode, ViewMode::Scroll);

        a.handle_key(KeyEvent::from(KeyCode::Right));
        assert!(!a.is_loading);
        a.handle_key(KeyEvent::from(KeyCode::Char(' ')));
        a.handle_key(KeyEvent::from(KeyCode::Down));
        a.handle_key(KeyEvent::from(KeyCode::Down));
        assert!(a.is_loading && a.status_message.contains("page 2"));

        // The page arrives while another tab is up
        a.active_tab = ActiveTab::Downloads;
        a.cancel_search();
        let load = Load { feed: q(), page: 2, fresh: false, keep: true };
        a.show_page(load.clone(), Ok(Batch { comics: comics(&["U"; 3]), next: 3, end: true }));
        assert_eq!((a.comics.len(), a.first_page, a.current_page), (15, 1, 2));
        assert_eq!((cursor(&a), a.selected_indices.clone()), (7, vec![1]));
        assert_eq!(a.active_tab, ActiveTab::Downloads);

        // Past the last page, nothing more is asked for
        a.active_tab = ActiveTab::Browse;
        for _ in 0..6 {
            a.handle_key(KeyEvent::from(KeyCode::Down));
        }
        assert!(!a.is_loading);
    }

    #[tokio::test]
    async fn feed_tabs_follow_keys_and_clicks() {
        let mut a = results(9, 100, 40);
        let loading = |a: &App| a.loading_feed.clone().unwrap();
        keys(&mut a, &[KeyCode::Char('2')]);
        assert_eq!(loading(&a), FeedSource::Marvel);
        // The shown list stays until the new one is there
        assert_eq!(a.comics.len(), 9);
        keys(&mut a, &[KeyCode::Char(']')]);
        assert_eq!(loading(&a), FeedSource::DC);
        keys(&mut a, &[KeyCode::Char('['), KeyCode::Char('[')]);
        assert_eq!(loading(&a), FeedSource::Latest);
        keys(&mut a, &[KeyCode::Char('[')]);
        assert_eq!(loading(&a), FeedSource::Indie);
        draw(&mut a, 100, 40);
        click(&mut a, Target::Feed(3));
        assert_eq!(loading(&a), FeedSource::Image);
        keys(&mut a, &[KeyCode::Char('/'), KeyCode::Char('1'), KeyCode::Char('/')]);
        assert_eq!(a.search_query, "1/");
    }

    #[test]
    fn click_selects_and_double_click_toggles() {
        for width in [60, 100] {
            let mut a = results(9, width, 60);
            let (third, start) = (place(&a, Target::Result(3)), Instant::now());
            let after = |ms| start + Duration::from_millis(ms);

            click_at(&mut a, third, start);
            assert_eq!((cursor(&a), a.selected_indices.len()), (3, 0));
            // Too slow for a double-click
            click_at(&mut a, third, after(500));
            assert!(a.selected_indices.is_empty());
            click_at(&mut a, third, after(800));
            assert_eq!(a.selected_indices, [3]);
            // The third fast click is not a second double-click
            click_at(&mut a, third, after(900));
            assert_eq!(a.selected_indices, [3]);

            // Fast clicks on two items are not a double-click either
            let fourth = place(&a, Target::Result(4));
            click_at(&mut a, fourth, after(950));
            assert_eq!((cursor(&a), a.selected_indices.clone()), (4, vec![3]));

            // One click on the indicator is enough
            click(&mut a, Target::ResultMark(5));
            assert_eq!((cursor(&a), a.selected_indices.clone()), (5, vec![3, 5]));
            click(&mut a, Target::ResultMark(3));
            assert_eq!(a.selected_indices, [5]);
        }
    }

    #[test]
    fn resizing_changes_the_columns_and_what_follows_them() {
        let mut a = app(&[]);
        a.view_choice = Some(ViewMode::Grid);
        a.config.grid_results = 60;
        show(&mut a, q(), 1, comics(&["T"; 60]));
        // Cards on the first row, after checking that all of them are on screen
        let first_row = |a: &App, width: u16, height: u16| {
            let cards: Vec<Rect> =
                a.areas.targets.iter().filter(|(_, t)| matches!(t, Target::Result(_))).map(|(area, _)| *area).collect();
            assert!(cards.iter().all(|c| c.right() < width && c.bottom() < height && c.width >= 24));
            cards.iter().filter(|c| c.y == cards[0].y).count()
        };
        for (width, height, columns) in [(80, 24, 3), (242, 60, 8), (50, 30, 2), (80, 24, 3)] {
            draw(&mut a, width, height);
            assert_eq!((a.grid_columns, first_row(&a, width, height)), (columns, columns));
            // The cursor is on screen at the new size, and moves by the new rows
            place(&a, Target::Result(cursor(&a)));
            let from = cursor(&a);
            keys(&mut a, &[KeyCode::Char('j')]);
            assert_eq!(cursor(&a), from + columns);
            keys(&mut a, &[KeyCode::Char('l')]);
            assert_eq!(cursor(&a), from + columns + 1);
            keys(&mut a, &[KeyCode::Char('h')]);
            // A click on the card under the cursor finds it again
            draw(&mut a, width, height);
            let at = cursor(&a);
            a.results_state.select(Some(0));
            click(&mut a, Target::Result(at));
            assert_eq!(cursor(&a), from + columns);
        }
        // Shrinking with the cursor at the end scrolls it back into view
        a.results_state.select(Some(59));
        draw(&mut a, 242, 60);
        draw(&mut a, 80, 24);
        place(&a, Target::Result(59));
        assert_eq!(a.grid_scroll_row, 19);
        // The setting counts results, not columns
        assert_eq!(a.comics.len(), 60);

        // A cap of one's own, set in Options
        a.switch_tab(ActiveTab::Options);
        a.options_cursor = index_of(OptionItem::MaxColumns);
        keys(&mut a, &[KeyCode::Char('-'); 3]);
        assert_eq!(a.config.max_grid_columns, 5);
        a.switch_tab(ActiveTab::Browse);
        draw(&mut a, 242, 60);
        assert_eq!((a.grid_columns, first_row(&a, 242, 60)), (5, 5));
        a.switch_tab(ActiveTab::Options);
        keys(&mut a, &[KeyCode::Char('+'); 20]);
        assert_eq!(a.config.max_grid_columns, 16);
        keys(&mut a, &[KeyCode::Enter]);
        assert_eq!(a.config.max_grid_columns, 1);
    }

    #[test]
    fn wheel_scrolls_within_bounds() {
        // Four rows of three cards, the last with one card; then a short list
        for (count, width, height, down) in [(10, 80, 40, vec![3, 6, 9, 9, 9]), (9, 60, 14, vec![1, 2, 3, 4, 5, 6, 7, 8, 8])] {
            let mut a = results(count, width, height);
            let inside = (a.areas.viewport.x + 3, a.areas.viewport.y + 3);
            for expected in down {
                assert!(mouse(&mut a, MouseEventKind::ScrollDown, inside, Instant::now()));
                draw(&mut a, width, height);
                assert_eq!(cursor(&a), expected);
                // The cursor stays on screen
                place(&a, Target::Result(expected));
            }
            for _ in 0..10 {
                mouse(&mut a, MouseEventKind::ScrollUp, inside, Instant::now());
                draw(&mut a, width, height);
            }
            assert_eq!((cursor(&a), a.grid_scroll_row), (0, 0));
            // Outside of the results nothing scrolls
            assert!(!mouse(&mut a, MouseEventKind::ScrollDown, (0, 0), Instant::now()));
            assert_eq!(cursor(&a), 0);
        }
    }

    #[test]
    fn wheel_is_safe_without_items() {
        let mut a = app(&["--min", "5"]);
        show(&mut a, q(), 1, comics(&["A #1"]));
        a.comics.clear();
        for tab in [ActiveTab::Browse, ActiveTab::Downloads] {
            a.active_tab = tab;
            draw(&mut a, 100, 30);
            for kind in [MouseEventKind::ScrollDown, MouseEventKind::ScrollUp] {
                mouse(&mut a, kind, (5, 10), Instant::now());
            }
        }
        a.active_tab = ActiveTab::Browse;
        a.handle_key(KeyEvent::from(KeyCode::Char(' ')));
        assert!(a.selected_indices.is_empty() && cursor(&a) == 0);
    }

    #[tokio::test]
    async fn buttons_act_like_keys() {
        let mut a = results(9, 100, 40);
        click(&mut a, Target::Key(KeyCode::Char('n')));
        // Nine of twelve: the rest of the page comes first
        assert!(a.is_loading && a.status_message.contains("page 1"));
        click(&mut a, Target::Tab(ActiveTab::Options));
        // The page stays on its way
        assert!(a.is_loading && a.active_tab == ActiveTab::Options);

        draw(&mut a, 100, 40);
        click(&mut a, Target::Option(1));
        draw(&mut a, 100, 40);
        click(&mut a, Target::Key(KeyCode::Char('+')));
        assert_eq!(a.config.min, Some(1));
        click(&mut a, Target::Key(KeyCode::Esc));
        assert_eq!(a.active_tab, ActiveTab::Browse);

        draw(&mut a, 100, 40);
        click(&mut a, Target::Help);
        assert!(matches!(a.active_modal, Some(Modal::Help { .. })));
    }

    #[test]
    fn popup_takes_the_click() {
        let mut a = results(9, 100, 40);
        let third = place(&a, Target::Result(3));
        a.active_modal = Some(Modal::Help { scroll: 0 });
        // The wheel scrolls the help, not what is under it
        mouse(&mut a, MouseEventKind::ScrollDown, third, Instant::now());
        assert_eq!(cursor(&a), 0);
        draw(&mut a, 100, 40);
        click_at(&mut a, (0, 0), Instant::now());
        assert!(a.active_modal.is_none() && cursor(&a) == 0);
    }

    #[test]
    fn search_box_click_places_cursor() {
        let mut a = app(&["-q", "é漫画x"]);
        draw(&mut a, 60, 24);
        let (area, _) = a.areas.targets.iter().find(|(_, t)| *t == Target::SearchText).cloned().unwrap();
        // é is one column wide, 漫 and 画 are two
        for (column, expected) in [(0, 0), (1, 2), (2, 2), (3, 5), (5, 8), (6, 9), (30, 9)] {
            click_at(&mut a, (area.x + column, area.y), Instant::now());
            assert_eq!(a.search_cursor, expected, "column {column}");
        }
        // A long query is scrolled to its end
        a.input_focus = InputFocus::BrowseSearch;
        a.search_query = "x".repeat(100);
        a.search_cursor = 100;
        draw(&mut a, 60, 24);
        click_at(&mut a, (area.x, area.y), Instant::now());
        assert_eq!(a.search_cursor, 101 - usize::from(area.width));
    }

    #[test]
    fn search_box_handles_multibyte_input() {
        use KeyCode::{Backspace, Char, Left, Right};
        let mut a = app(&[]);
        keys(&mut a, &[KeyCode::Char('/')]);
        keys(&mut a, &"Astérix".chars().map(Char).collect::<Vec<_>>());
        keys(&mut a, &[Left, Left, Left, Backspace, Char('é'), Char('a'), Right, Right, Right, Right, Char('!')]);
        assert_eq!(a.search_query, "Astéarix!");
        keys(&mut a, &[Left; 20]);
        assert_eq!(a.search_cursor, 0);
        keys(&mut a, &[Backspace, Char('é')]);
        assert_eq!(a.search_query, "éAstéarix!");
    }

    #[test]
    fn query_flag_puts_cursor_at_end() {
        assert_eq!(app(&["-q", "Astérix"]).search_cursor, "Astérix".len());
    }

    #[tokio::test]
    async fn launches_into_browse_and_query_escapes_to_latest() {
        let a = app(&[]);
        assert!(a.active_tab == ActiveTab::Browse && a.active_feed == FeedSource::Latest);
        let mut a = app(&["-q", "saga"]);
        assert!(a.active_tab == ActiveTab::Browse && a.is_searching());
        assert_eq!(a.last_browse_feed, FeedSource::Latest);
        keys(&mut a, &[KeyCode::Esc]);
        assert_eq!(a.loading_feed, Some(FeedSource::Latest));
        assert!(!a.is_searching() && a.search_query.is_empty());
    }

    #[test]
    fn tabs_cycle_and_keep_browse_state() {
        let mut a = results(9, 100, 40);
        show(&mut a, FeedSource::Marvel, 3, comics(&["T"; 9]));
        keys(&mut a, &[KeyCode::Right, KeyCode::Char(' ')]);
        for expected in [ActiveTab::Downloads, ActiveTab::Options, ActiveTab::Browse] {
            keys(&mut a, &[KeyCode::Tab]);
            draw(&mut a, 100, 40);
            assert_eq!(a.active_tab, expected);
        }
        for expected in [ActiveTab::Options, ActiveTab::Downloads, ActiveTab::Browse] {
            keys(&mut a, &[KeyCode::BackTab]);
            assert_eq!(a.active_tab, expected);
        }
        assert_eq!((a.active_feed.clone(), a.current_page, a.comics.len()), (FeedSource::Marvel, 3, 9));
        assert_eq!((cursor(&a), a.selected_indices.clone()), (1, vec![1]));
        assert!(!a.is_loading);
    }

    #[tokio::test]
    async fn escape_unwinds_one_layer_at_a_time() {
        let mut a = results(9, 100, 40);
        // Modal, then what is under it
        keys(&mut a, &[KeyCode::Char('i'), KeyCode::Char('D'), KeyCode::Esc]);
        assert!(matches!(a.active_modal, Some(Modal::Info(_))));
        keys(&mut a, &[KeyCode::Esc]);
        assert!(a.active_modal.is_none() && a.is_searching());
        // Typing, without leaving the search
        keys(&mut a, &[KeyCode::Char('/'), KeyCode::Char('x'), KeyCode::Esc]);
        assert!(matches!(a.input_focus, InputFocus::Normal) && a.is_searching() && !a.is_loading);
        assert_eq!(a.search_query, "q");
        // Search results
        keys(&mut a, &[KeyCode::Esc]);
        assert_eq!(a.loading_feed, Some(FeedSource::Latest));
        // Other tabs
        for tab in [ActiveTab::Downloads, ActiveTab::Options] {
            a.active_tab = tab;
            keys(&mut a, &[KeyCode::Esc]);
            assert_eq!(a.active_tab, ActiveTab::Browse);
        }
        // Nothing left
        a.cancel_search();
        show(&mut a, FeedSource::Latest, 1, comics(&["T"; 3]));
        keys(&mut a, &[KeyCode::Esc]);
        assert!(!a.is_loading && !a.should_quit && a.active_tab == ActiveTab::Browse);
        keys(&mut a, &[KeyCode::Char('q')]);
        assert!(a.should_quit);
    }

    #[tokio::test]
    async fn every_way_out_of_a_search_reaches_its_feed() {
        let searching = || {
            let mut a = results(9, 100, 40);
            a.last_browse_feed = FeedSource::DC;
            a
        };
        let mut a = searching();
        click(&mut a, Target::ClearSearch);
        assert_eq!(a.loading_feed, Some(FeedSource::DC));
        let mut a = searching();
        click(&mut a, Target::Feed(1));
        assert_eq!(a.loading_feed, Some(FeedSource::Marvel));
        for (n, feed) in FeedSource::TABS.iter().enumerate() {
            let mut a = searching();
            keys(&mut a, &[KeyCode::Char(char::from(b'1' + n as u8))]);
            assert_eq!(a.loading_feed.as_ref(), Some(feed));
            assert!(a.search_query.is_empty() && !a.is_searching());
        }
        // Submitting searches and leaves the bar
        let mut a = searching();
        keys(&mut a, &[KeyCode::Char('/'), KeyCode::Char('z'), KeyCode::Enter]);
        assert!(matches!(a.input_focus, InputFocus::Normal));
        assert_eq!(a.loading_feed, Some(FeedSource::Search("qz".into())));
        assert_eq!(a.last_browse_feed, FeedSource::DC);
    }

    #[test]
    fn typing_never_fires_shortcuts() {
        use KeyCode::{BackTab, Char, Enter, Tab};
        let typed: Vec<KeyCode> = "q?123456jkhl/Dv".chars().map(Char).chain([Tab, BackTab]).collect();
        let mut a = app(&[]);
        keys(&mut a, &[Char('/')]);
        keys(&mut a, &typed);
        assert_eq!(a.search_query, "q?123456jkhl/Dv");
        assert!(a.active_tab == ActiveTab::Browse && a.active_modal.is_none() && !a.should_quit && !a.is_loading);

        let mut a = options(&[]);
        a.options_cursor = index_of(OptionItem::ComicVineKey);
        keys(&mut a, &[Enter]);
        keys(&mut a, &typed);
        assert_eq!(a.editing().unwrap().text, "q?123456jkhl/Dv");
        assert!(a.active_tab == ActiveTab::Options && a.active_modal.is_none() && !a.should_quit);
    }

    #[tokio::test]
    async fn folder_prompt_downloads_the_selection() {
        let dir = crate::download::tests::temp_dir();
        let mut a = results(3, 100, 40);
        a.config.output_dir = dir.to_str().unwrap().into();
        keys(&mut a, &[KeyCode::Char('a'), KeyCode::Char('a')]);
        assert!(a.selected_indices.is_empty());
        keys(&mut a, &[KeyCode::Char('a'), KeyCode::Char('D'), KeyCode::Enter]);
        assert_eq!((a.downloads.len(), a.active_tab), (3, ActiveTab::Downloads));
        assert!(a.selected_indices.is_empty() && a.active_modal.is_none());
        a.shutdown().await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn page_changes_only_on_success() {
        let mut a = app(&[]);
        show(&mut a, q(), 3, comics(&["A #2"]));
        assert_eq!((a.comics.len(), a.current_page), (1, 3));

        let load = |page, fresh| Load { feed: q(), page, fresh, keep: false };
        a.show_page(load(4, false), Ok(Batch { next: 4, end: true, ..Batch::default() }));
        assert_eq!((a.comics.len(), a.current_page), (1, 3));
        assert_eq!(a.status_message, "No more results.");

        // A search for nothing leaves them too
        a.show_page(load(1, true), Ok(Batch { end: true, ..Batch::default() }));
        assert_eq!((a.comics.len(), a.status_message.as_str()), (1, "No results found."));

        a.show_page(load(4, false), Err(anyhow::anyhow!("offline")));
        assert_eq!((a.comics.len(), a.current_page), (1, 3));
        assert!(a.error_message.unwrap().contains("offline"));
    }

    #[tokio::test]
    async fn stale_search_result_is_ignored() {
        let mut a = app(&[]);
        a.load_feed(q());
        let id = a.search_id;
        a.cancel_search();
        let load = Load { feed: q(), page: 1, fresh: true, keep: false };
        a.handle_message(Message::Search { id, load, result: Ok(Batch { comics: comics(&["A"]), next: 2, end: true }) });
        assert!(a.comics.is_empty() && !a.is_loading);
    }

    #[test]
    fn tracks_mirrors_and_shows_them() {
        let mirror = |label: &str, url: &str, source_type| DownloadMirror { label: label.into(), url: url.into(), source_type };
        let mut a = app(&[]);
        a.active_tab = ActiveTab::Downloads;
        a.downloads = vec![DownloadTask::new(1, "T".into(), "https://page/".into())];
        a.downloads[0].status = DownloadStatus::Downloading;
        a.handle_download_event(
            1,
            DownloadEvent::Mirrors(vec![
                mirror("Main Server", "https://one/", SourceType::Direct),
                mirror("Mirror", "https://two/", SourceType::Direct),
                mirror("Mega", "https://three/", SourceType::External),
            ]),
        );
        let trying = |index| DownloadEvent::Mirror { index, state: MirrorState::Trying };
        a.handle_download_event(1, trying(0));
        assert!(screen(&mut a).contains("[Downloading (Main Server 1/2)]"));
        a.handle_download_event(1, DownloadEvent::Mirror { index: 0, state: MirrorState::Failed("HTTP 403".into()) });
        a.handle_download_event(1, trying(1));
        assert!(screen(&mut a).contains("[Downloading (Mirror 2/2)]"));
        assert_eq!(a.downloads[0].error.as_deref(), Some("Main Server failed (HTTP 403), trying Mirror..."));
        a.handle_download_event(1, DownloadEvent::Finished(Ok(Outcome::LinksSaved("/d/T_links.txt".into()))));
        assert!(screen(&mut a).contains("[Saved Links]"));

        a.handle_downloads(KeyCode::Char('v'));
        let shown = screen(&mut a);
        for part in ["https://one/", "https://two/", "https://three/", "failed: HTTP 403", "/d/T_links.txt"] {
            assert!(shown.contains(part), "{part} is not shown");
        }
        a.handle_key(KeyEvent::from(KeyCode::Down));
        screen(&mut a);
        // Everything fits, so there is nothing to scroll
        assert!(matches!(a.active_modal, Some(Modal::Mirrors { scroll: 0 })));
        a.handle_key(KeyEvent::from(KeyCode::Char('c')));
        assert!(a.active_modal.is_some());
        a.handle_key(KeyEvent::from(KeyCode::Esc));
        assert!(a.active_modal.is_none());
    }

    #[tokio::test]
    async fn downloads_run_one_at_a_time_and_cancel() {
        let mut a = app(&[]);
        a.config.max_concurrent_downloads = 1;
        a.downloads = (1..=3).map(|id| DownloadTask::new(id, "T".into(), "http://127.0.0.1:1/".into())).collect();
        let status = |a: &App| a.downloads.iter().map(|t| t.status.clone()).collect::<Vec<_>>();
        use DownloadStatus::*;

        a.update_downloads();
        a.update_downloads();
        assert_eq!(status(&a), [Downloading, Pending, Pending]);

        a.handle_downloads(KeyCode::Char('c'));
        a.handle_downloads(KeyCode::Down);
        a.handle_downloads(KeyCode::Char('c'));
        assert_eq!(status(&a), [Cancelled, Cancelled, Pending]);

        // The next one starts once the cancelled one has cleaned up
        a.update_downloads();
        assert_eq!(status(&a), [Cancelled, Cancelled, Pending]);
        a.handle_download_event(1, DownloadEvent::Finished(Ok(Outcome::Cancelled)));
        a.update_downloads();
        assert_eq!(status(&a), [Cancelled, Cancelled, Downloading]);
        a.handle_download_event(3, DownloadEvent::Extracting { size: 5 });
        assert_eq!(status(&a), [Cancelled, Cancelled, Extracting]);
        a.handle_downloads(KeyCode::Char('d'));
        assert_eq!(status(&a), [Extracting]);
        a.active_tab = ActiveTab::Downloads;
        assert!(screen(&mut a).contains("[Processing...]"));
        let saved = Saved { size: 5, folder: "/d/Pack".into(), files: Some(5), note: None, paths: Vec::new() };
        a.handle_download_event(3, DownloadEvent::Finished(Ok(Outcome::Saved(saved))));
        assert_eq!(status(&a), [Completed]);
        let shown = screen(&mut a);
        assert!(shown.contains("[Completed (5 files)]") && shown.contains("/d/Pack"), "{shown}");
    }

    /// An app with `count` comics of this server queued into `dir`
    fn queued(dir: &std::path::Path, url: &str, limit: usize, count: usize) -> App {
        let mut a = app(&[]);
        a.config.use_local_staging = false;
        // The served files are not archives
        a.config.verify_archives = false;
        a.config.max_concurrent_downloads = limit;
        a.load_history(dir.join("history.json"));
        for n in 1..=count {
            a.queue(format!("Saga #{n}"), url.into(), dir.to_str().unwrap().into(), None);
        }
        a.record_history(&[]);
        a
    }

    fn statuses(a: &App) -> Vec<DownloadStatus> {
        a.downloads.iter().map(|t| t.status.clone()).collect()
    }

    /// Handle what downloads report until none waits or runs, never more than `limit` at once
    async fn drain(a: &mut App, limit: usize) {
        use DownloadStatus::{Downloading, Extracting};
        a.update_downloads();
        while !a.active_downloads.is_empty() {
            let message = tokio::time::timeout(Duration::from_secs(10), a.messages.recv()).await.unwrap();
            a.handle_message(message.unwrap());
            a.update_downloads();
            let running = statuses(a).iter().filter(|s| matches!(s, Downloading | Extracting)).count();
            assert!(a.active_downloads.len() <= limit && running <= limit, "{:?}", statuses(a));
        }
    }

    #[tokio::test]
    async fn downloads_run_up_to_the_limit() {
        use crate::download::tests::{gated_server, temp_dir, wait_for_parts};
        use DownloadStatus::{Completed, Downloading as D, Pending as P};
        let dir = temp_dir();
        let (url, gate) = gated_server("a.cbz", b"PK1234").await;
        let mut a = queued(&dir, &url, 2, 5);
        a.update_downloads();
        assert_eq!(statuses(&a), [D, D, P, P, P]);
        wait_for_parts(&dir, 2).await;

        // Raised, the next one starts; lowered, the running ones stay
        a.config.max_concurrent_downloads = 3;
        a.update_downloads();
        assert_eq!(statuses(&a), [D, D, D, P, P]);
        a.config.max_concurrent_downloads = 1;
        a.update_downloads();
        assert_eq!((statuses(&a), a.active_downloads.len()), (vec![D, D, D, P, P], 3));
        a.config.max_concurrent_downloads = 3;

        gate.send(true).unwrap();
        drain(&mut a, 3).await;
        assert!(statuses(&a).iter().all(|s| *s == Completed), "{:?}", statuses(&a));
        drop(a);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn cancelling_one_download_leaves_the_others() {
        use crate::download::tests::{gated_server, temp_dir, wait_for_parts};
        use crate::history::State::{Cancelled, Finished};
        let dir = temp_dir();
        let (url, gate) = gated_server("a.cbz", b"PK1234").await;
        let mut a = queued(&dir, &url, 3, 3);
        a.update_downloads();
        wait_for_parts(&dir, 3).await;

        a.downloads_state.select(Some(1));
        a.handle_downloads(KeyCode::Char('c'));
        // Its partial file goes, and only that one
        wait_for_parts(&dir, 2).await;
        gate.send(true).unwrap();
        drain(&mut a, 3).await;

        use DownloadStatus::Completed;
        assert_eq!(statuses(&a), [Completed, DownloadStatus::Cancelled, Completed]);
        wait_for_parts(&dir, 0).await;
        // No change of one was lost to another's
        drop(a);
        let (history, _) = History::load(dir.join("history.json"));
        assert_eq!(history.entries.iter().map(|e| e.state).collect::<Vec<_>>(), [Finished, Cancelled, Finished]);
        drop(history);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn recovered_downloads_respect_the_limit() {
        use DownloadStatus::{Downloading as D, Pending as P};
        let dir = crate::download::tests::temp_dir();
        drop(queued(&dir, "http://127.0.0.1:1/", 2, 5));
        let mut a = queued(&dir, "", 2, 0);
        assert_eq!(statuses(&a), vec![P; 5]);
        a.update_downloads();
        assert_eq!(statuses(&a), [D, D, P, P, P]);
        a.shutdown().await;
        assert!(a.active_downloads.is_empty());
        drop(a);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn what_ends_while_quitting_is_recorded() {
        let dir = crate::download::tests::temp_dir();
        let path = dir.join("history.json");
        let mut a = queued(&dir, "u", 1, 3);
        for task in &mut a.downloads {
            task.status = DownloadStatus::Downloading;
        }
        a.downloads[2].status = DownloadStatus::Completed;
        a.downloads[2].sync = SyncState::Syncing;
        let part = dir.join("b.part");
        std::fs::write(&part, "PK").unwrap();
        let resume = download::Resume { part: part.clone(), url: "m".into(), total: 9 };
        let ids: Vec<u64> = a.downloads.iter().map(|t| t.id).collect();
        let send = |id, event| a.sender.send(Message::Download { id, event }).ok().unwrap();
        send(ids[0], finished(true));
        send(ids[1], DownloadEvent::Started { resume, offset: 0 });
        send(ids[1], DownloadEvent::Finished(Ok(Outcome::Cancelled)));
        a.sender.send(Message::Synced { id: ids[2], result: Ok(()) }).ok().unwrap();
        a.shutdown().await;
        drop(a);

        let (history, _) = History::load(path);
        use crate::history::State::{Downloading, Finished};
        assert_eq!(history.entries.iter().map(|e| e.state).collect::<Vec<_>>(), [Finished, Downloading, Finished]);
        // Still there to go on with
        assert_eq!(history.entries[1].resume().unwrap().part, part);
        assert_eq!(history.entries[2].sync, SyncState::Synced);
        drop(history);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_cancelled_download_is_cleared_only_once_it_stopped() {
        let dir = crate::download::tests::temp_dir();
        let mut a = queued(&dir, "http://127.0.0.1:1/", 1, 1);
        let part = dir.join("b.part");
        std::fs::write(&part, "PK").unwrap();
        a.downloads[0].options.resume = Some(download::Resume { part: part.clone(), url: "m".into(), total: 9 });
        a.update_downloads();
        a.handle_downloads(KeyCode::Char('c'));
        a.handle_downloads(KeyCode::Char('d'));
        assert_eq!(statuses(&a), [DownloadStatus::Cancelled]);
        drain(&mut a, 1).await;
        assert!(!part.exists());
        a.handle_downloads(KeyCode::Char('d'));
        assert!(a.downloads.is_empty());
        drop(a);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn parallel_downloads_option_stays_in_bounds() {
        let mut a = options(&[]);
        a.options_cursor = index_of(OptionItem::ParallelDownloads);
        keys(&mut a, &[KeyCode::Char('+'); 9]);
        assert_eq!(a.config.max_concurrent_downloads, 5);
        keys(&mut a, &[KeyCode::Enter]);
        assert_eq!(a.config.max_concurrent_downloads, 1);
        keys(&mut a, &[KeyCode::Char('-')]);
        assert_eq!(a.config.max_concurrent_downloads, 1);
        assert!(screen(&mut a).contains("Parallel downloads 1"));
    }

    fn finished(ok: bool) -> DownloadEvent {
        DownloadEvent::Finished(match ok {
            true => {
                Ok(Outcome::Saved(download::Saved { size: 1, folder: "/d".into(), files: None, note: None, paths: Vec::new() }))
            }
            false => Err(anyhow::anyhow!("no mirror worked")),
        })
    }

    /// An app with `count` downloads waiting, and its ids
    fn batch(count: usize, mode: NotifyMode, auto_sync: bool) -> (App, Vec<u64>) {
        let mut a = app(&[]);
        a.config.notify_mode = mode;
        a.config.rsync_auto_sync = auto_sync;
        a.config.rsync_destination = "nas:/comics".into();
        for n in 1..=count {
            a.queue(format!("Saga #{n}"), "u".into(), "/d".into(), None);
        }
        let ids = a.downloads.iter().map(|t| t.id).collect();
        (a, ids)
    }

    /// The bodies of the notices since the last call
    fn notices(a: &mut App) -> Vec<String> {
        a.settle_batch();
        std::mem::take(&mut a.notices).into_iter().map(|n| n.body).collect()
    }

    #[test]
    fn one_summary_once_the_queue_and_syncs_drain() {
        let (mut a, ids) = batch(3, NotifyMode::QueueComplete, true);
        a.handle_download_event(ids[0], finished(true));
        a.handle_download_event(ids[1], finished(true));
        a.finish_sync(ids[0], Ok(()));
        assert!(notices(&mut a).is_empty(), "one still waits");
        a.handle_download_event(ids[2], finished(false));
        assert!(notices(&mut a).is_empty(), "a sync still waits");
        a.finish_sync(ids[1], Err("no route".into()));
        assert_eq!(notices(&mut a), ["2 finished, 1 failed (1 sync failed)"]);
        assert!(notices(&mut a).is_empty());

        // A retry of the sync by hand is no download
        a.finish_sync(ids[1], Ok(()));
        assert!(notices(&mut a).is_empty());

        // The counts start again
        a.queue("Saga #4".into(), "u".into(), "/d".into(), None);
        let id = a.downloads[3].id;
        a.handle_download_event(id, finished(true));
        a.finish_sync(id, Ok(()));
        assert_eq!(notices(&mut a), ["1 download finished & synced"]);

        let (mut a, ids) = batch(1, NotifyMode::QueueComplete, false);
        a.handle_download_event(ids[0], finished(true));
        assert_eq!(notices(&mut a), ["1 download finished"]);
    }

    #[test]
    fn cancelled_downloads_alone_say_nothing() {
        for mode in [NotifyMode::QueueComplete, NotifyMode::PerDownload] {
            let (mut a, ids) = batch(2, mode, false);
            a.active_tab = ActiveTab::Downloads;
            a.downloads[1].status = DownloadStatus::Downloading;
            for row in 0..2 {
                a.downloads_state.select(Some(row));
                a.handle_key(KeyEvent::from(KeyCode::Char('c')));
            }
            // What the running one reports once stopped
            a.handle_download_event(ids[1], finished(false));
            assert!(notices(&mut a).is_empty(), "{mode:?}");
        }
    }

    #[test]
    fn each_download_is_told_of_after_its_sync() {
        let (mut a, ids) = batch(3, NotifyMode::PerDownload, true);
        a.handle_download_event(ids[0], finished(true));
        assert!(notices(&mut a).is_empty(), "not synced yet");
        a.finish_sync(ids[0], Ok(()));
        a.handle_download_event(ids[1], finished(false));
        a.handle_download_event(ids[2], finished(true));
        a.finish_sync(ids[2], Err("no route".into()));
        a.settle_batch();
        let sent: Vec<(String, String)> = std::mem::take(&mut a.notices).into_iter().map(|n| (n.title, n.body)).collect();
        let sent: Vec<(&str, &str)> = sent.iter().map(|(t, b)| (t.as_str(), b.as_str())).collect();
        let expected = [
            ("Download finished & synced", "Saga #1"),
            ("Download failed", "Saga #2"),
            ("Download finished, sync failed", "Saga #3"),
        ];
        assert_eq!(sent, expected);

        for mode in [NotifyMode::QueueComplete, NotifyMode::PerDownload] {
            let (mut a, ids) = batch(1, mode, false);
            a.config.notifications = false;
            a.handle_download_event(ids[0], finished(true));
            assert!(notices(&mut a).is_empty(), "{mode:?}");
        }
    }

    #[tokio::test]
    async fn downloads_are_queued_for_rsync() {
        use DownloadStatus::Completed;
        let mut a = App::new(Args::parse_from(["x"]), None).unwrap();
        for id in 1..=2 {
            a.queue(format!("Comic {id}"), "u".into(), "/d".into(), None);
        }
        let ids: Vec<u64> = a.downloads.iter().map(|t| t.id).collect();
        let finish = |a: &mut App, id| {
            let paths = vec!["/d/Comic/c.cbz".into()];
            let saved = Saved { size: 1, folder: "/d/Comic".into(), files: None, note: None, paths };
            a.handle_download_event(id, DownloadEvent::Finished(Ok(Outcome::Saved(saved))));
        };
        let syncs = |a: &App| a.downloads.iter().map(|t| t.sync.clone()).collect::<Vec<_>>();
        a.active_tab = ActiveTab::Downloads;
        a.downloads_state.select(Some(0));
        let press = |a: &mut App, c| a.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));

        // Off without a destination, automatic or not
        a.config.rsync_auto_sync = true;
        finish(&mut a, ids[0]);
        press(&mut a, 's');
        assert!(a.error_message.take().is_some());
        assert_eq!(syncs(&a), [SyncState::None, SyncState::None]);

        a.config.rsync_destination = "host:/c".into();
        finish(&mut a, ids[1]);
        assert_eq!(syncs(&a), [SyncState::None, SyncState::Queued]);
        press(&mut a, 's');
        assert_eq!(syncs(&a), [SyncState::Queued, SyncState::Queued]);

        a.downloads[0].sync = SyncState::Synced;
        a.downloads[1].sync = SyncState::Failed("no route".into());
        assert!(a.downloads.iter().all(|t| t.status == Completed));
        assert!(screen(&mut a).contains("Sync failed: no route"));
        press(&mut a, 'S');
        assert_eq!(syncs(&a), [SyncState::Synced, SyncState::Queued]);
        // Clearing keeps what has yet to be synced
        press(&mut a, 'd');
        assert_eq!(syncs(&a), [SyncState::Queued]);
    }

    #[tokio::test]
    async fn history_is_recovered_on_the_next_start() {
        use DownloadStatus::*;
        let dir = crate::download::tests::temp_dir();
        let history = dir.join("history.json");
        let file = dir.join("a.cbz");
        std::fs::write(&file, "a").unwrap();
        let part = dir.join("b.part");
        std::fs::write(&part, "PK").unwrap();
        let start = |auto_sync: bool| {
            let mut a = App::new(Args::parse_from(["x", "--output", dir.to_str().unwrap()]), None).unwrap();
            a.config.rsync_destination = "host:/c".into();
            a.config.rsync_auto_sync = auto_sync;
            a.load_history(history.clone());
            a
        };
        let statuses = |a: &App| a.downloads.iter().map(|t| t.status.clone()).collect::<Vec<_>>();
        let syncs = |a: &App| a.downloads.iter().map(|t| t.sync.clone()).collect::<Vec<_>>();
        let interrupted = SyncState::Failed("Interrupted".into());
        let gone = SyncState::Failed("The local files are gone".into());

        let mut a = start(false);
        for n in 1..=6 {
            a.queue(format!("Saga #{n}"), "u".into(), dir.to_str().unwrap().into(), None);
        }
        let saved = |path: PathBuf| Saved { size: 1, folder: dir.clone(), files: None, note: None, paths: vec![path] };
        for (task, sync, path) in [
            (0, SyncState::Syncing, file.clone()),
            (1, SyncState::Queued, dir.join("missing.cbz")),
            // Removed by "delete local after sync"
            (2, SyncState::Synced, dir.join("sent.cbz")),
        ] {
            a.downloads[task].status = Completed;
            a.downloads[task].saved = Some(saved(path));
            a.downloads[task].sync = sync;
        }
        a.downloads[3].status = Downloading;
        a.downloads[3].options.resume = Some(download::Resume { part: part.clone(), url: "m".into(), total: 9 });
        a.downloads[5].status = Cancelled;
        a.record_history(&[]);
        drop(a);

        let a = start(false);
        assert_eq!(statuses(&a), [Completed, Completed, Completed, Pending, Pending, Cancelled]);
        assert_eq!(syncs(&a)[..3], [interrupted, gone.clone(), SyncState::Synced]);
        let resume = a.downloads[3].options.resume.as_ref().unwrap();
        assert_eq!((&resume.part, resume.total, a.downloads[3].bytes_downloaded), (&part, 9, 2));
        assert_eq!(a.last_id, 6);
        drop(a);

        // With automatic sync, what was interrupted is queued again
        let mut a = start(false);
        a.downloads[0].sync = SyncState::Syncing;
        a.record_history(&[]);
        drop(a);
        let mut a = start(true);
        assert_eq!(syncs(&a)[..3], [SyncState::Queued, gone, SyncState::Synced]);

        // A retry finds the files gone before anything is sent
        std::fs::remove_file(&file).unwrap();
        assert!(a.update_syncs());
        let message = a.messages.recv().await.unwrap();
        a.handle_message(message);
        assert_eq!(a.downloads[0].sync, SyncState::Failed("The local files are gone".into()));

        // Clearing hides what is over, and keeps the record of it
        a.handle_downloads(KeyCode::Char('d'));
        assert_eq!(statuses(&a), [Pending, Pending]);
        drop(a);
        let a = start(false);
        assert_eq!(a.downloads.len(), 2);
        assert_eq!(a.history.entries.len(), 6);
        let owned = |e: &&crate::history::Entry| e.state == crate::history::State::Finished && e.cleared_from_ui;
        assert_eq!(a.history.entries.iter().filter(owned).count(), 3);
        assert!(a.history.entries[2].synced_at.is_some());
        drop(a);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn screen(app: &mut App) -> String {
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        terminal.draw(|f| ui::draw(f, app)).unwrap();
        terminal.backend().buffer().content().iter().map(|c| c.symbol()).collect()
    }

    fn options(args: &[&str]) -> App {
        let mut a = app(args);
        a.active_tab = ActiveTab::Options;
        a
    }

    fn keys(app: &mut App, codes: &[KeyCode]) {
        for &code in codes {
            app.handle_key(KeyEvent::from(code));
        }
    }

    fn index_of(item: OptionItem) -> usize {
        OptionItem::ALL.iter().position(|i| *i == item).unwrap()
    }

    fn flag(app: &mut App, item: OptionItem) -> bool {
        *item.flag(&mut app.config).unwrap()
    }

    #[test]
    fn every_toggle_flips_by_key_and_click() {
        let toggles = OptionItem::ALL.into_iter().filter(|i| i.flag(&mut AppConfig::default()).is_some());
        assert_eq!(toggles.clone().count(), 15);
        for item in toggles {
            let mut a = options(&[]);
            let start = flag(&mut a, item);
            a.options_cursor = index_of(item);
            keys(&mut a, &[KeyCode::Char(' ')]);
            assert_eq!(flag(&mut a, item), !start, "{item:?}");
            keys(&mut a, &[KeyCode::Enter]);
            assert_eq!(flag(&mut a, item), start, "{item:?}");

            a.options_cursor = 0;
            draw(&mut a, 100, 60);
            click(&mut a, Target::Option(index_of(item)));
            assert_eq!((flag(&mut a, item), a.options_cursor), (!start, index_of(item)), "{item:?}");
            assert!(a.unsaved() && a.editing().is_none());
        }
    }

    #[test]
    fn a_theme_shows_at_once_and_is_kept_by_saving() {
        let dir = crate::download::tests::temp_dir();
        let path = dir.join("config.toml");
        let open = || {
            let mut a = App::new(Args::parse_from(["x"]), Some(path.clone())).unwrap();
            a.active_tab = ActiveTab::Options;
            a.options_cursor = index_of(OptionItem::Theme);
            a
        };
        let border = |a: &mut App| {
            let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 60)).unwrap();
            terminal.draw(|f| ui::draw(f, a)).unwrap();
            let at = a.areas.viewport;
            terminal.backend().buffer()[(at.x, at.y)].fg
        };
        let mut a = open();
        assert_eq!(border(&mut a), Theme::named("terminal").heading);
        for (key, theme) in [
            (KeyCode::Left, "newsprint"),
            (KeyCode::Right, "terminal"),
            (KeyCode::Right, "catppuccin"),
            (KeyCode::Char(' '), "gruvbox"),
            (KeyCode::Enter, "tokyo-night"),
        ] {
            keys(&mut a, &[key]);
            assert_eq!(border(&mut a), Theme::named(theme).heading);
            assert_eq!(a.config.theme, theme);
        }
        click(&mut a, Target::Option(index_of(OptionItem::Theme)));
        assert_eq!(a.config.theme, "nord");

        // Like any option it lasts for the session, and in the file only once saved
        keys(&mut a, &[KeyCode::Esc]);
        assert!(a.unsaved() && a.config.theme == "nord" && !path.exists());
        assert_eq!(open().config.theme, "terminal");
        a.active_tab = ActiveTab::Options;
        keys(&mut a, &[KeyCode::Char('s'), KeyCode::Char('r')]);
        assert_eq!(a.config.theme, "terminal");
        assert_eq!(open().config.theme, "nord");

        // The arrows are for the theme only
        a.options_cursor = 0;
        keys(&mut a, &[KeyCode::Right]);
        assert_eq!(a.config, AppConfig::default());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn small_terminal_scrolls_to_every_option() {
        let mut a = options(&[]);
        draw(&mut a, 40, 12);
        let inside = (a.areas.viewport.x + 1, a.areas.viewport.y);
        let last = OptionItem::ALL.len() - 1;
        for index in 1..=last {
            assert!(mouse(&mut a, MouseEventKind::ScrollDown, inside, Instant::now()));
            draw(&mut a, 40, 12);
            assert_eq!(a.options_cursor, index);
            place(&a, Target::Option(index));
        }
        keys(&mut a, &[KeyCode::Down, KeyCode::Char('j')]);
        assert_eq!(a.options_cursor, last);
        keys(&mut a, &[KeyCode::Char('k'); OptionItem::ALL.len()]);
        draw(&mut a, 40, 12);
        assert_eq!((a.options_cursor, a.options_state.offset()), (0, 0));
        place(&a, Target::Option(0));
        for (width, height) in [(1, 1), (10, 7), (30, 9), (200, 50)] {
            a.options_cursor = last;
            draw(&mut a, width, height);
        }
    }

    #[test]
    fn text_field_edits_utf8_and_reverts() {
        use KeyCode::{Backspace, Char, End, Enter, Esc, Home, Left, Right};
        let mut a = options(&[]);
        let before = a.config.clone();
        a.options_cursor = index_of(OptionItem::OutputDir);
        keys(&mut a, &[Enter, Home]);
        assert_eq!(a.editing().unwrap().cursor, 0);
        keys(&mut a, &[End, Char('/'), Char('é'), Char('漫'), Char('?'), Left, Left, Backspace, Right, Char(' ')]);
        assert_eq!(a.editing().unwrap().text, "~/Downloads/Comics/漫 ?");
        assert!(a.active_modal.is_none());
        assert!(screen(&mut a).contains("~/Downloads/Comics/漫"));
        keys(&mut a, &[Esc]);
        assert!(a.editing().is_none() && a.active_tab == ActiveTab::Options);
        assert_eq!(a.config, before);

        // Committing untouched text leaves it as written
        keys(&mut a, &[Enter, Enter]);
        assert_eq!(a.config, before);
    }

    #[test]
    fn committed_directories_are_expanded_and_checked() {
        use KeyCode::{Backspace, Char, Enter, Esc};
        let home = dirs::home_dir().unwrap();
        for item in [OptionItem::OutputDir, OptionItem::StagingDir] {
            let mut a = options(&[]);
            a.options_cursor = index_of(item);
            let retype = |a: &mut App, text: &str| {
                keys(a, &[Enter]);
                keys(a, &[Backspace; 100]);
                keys(a, &text.chars().map(Char).collect::<Vec<_>>());
                keys(a, &[Enter]);
            };
            retype(&mut a, "~/Bandes dessinées");
            let value = item.text(&mut a.config).unwrap().clone();
            assert_eq!(PathBuf::from(&value), home.join("Bandes dessinées"));
            assert!(a.editing().is_none());

            retype(&mut a, "~nobody/x");
            assert!(a.editing().unwrap().error.is_some());
            keys(&mut a, &[Esc]);
            assert_eq!(*item.text(&mut a.config).unwrap(), value);

            // Only the staging directory may be empty
            retype(&mut a, "");
            assert_eq!(a.editing().is_some(), item == OptionItem::OutputDir);
        }
    }

    #[test]
    fn click_places_the_cursor_and_ends_an_edit() {
        let mut a = options(&[]);
        draw(&mut a, 100, 30);
        click(&mut a, Target::Option(index_of(OptionItem::OutputDir)));
        draw(&mut a, 100, 30);
        let (area, _) = a.areas.targets.iter().find(|(_, t)| *t == Target::FieldText).cloned().unwrap();
        click_at(&mut a, (area.x + 2, area.y), Instant::now());
        assert_eq!(a.editing().unwrap().cursor, 2);
        keys(&mut a, &[KeyCode::Char('x')]);
        draw(&mut a, 100, 30);
        click(&mut a, Target::Option(0));
        assert!(a.editing().is_none() && a.options_cursor == 0);
        assert!(a.config.output_dir.ends_with("/xDownloads/Comics"), "{}", a.config.output_dir);
    }

    #[test]
    fn saves_and_resets_defaults() {
        let dir = crate::download::tests::temp_dir();
        let path = dir.join("rustcomic/config.toml");
        let open = |args: &[&str]| {
            let args = Args::parse_from([&["x"], args].concat());
            let mut a = App::new(args, Some(path.clone())).unwrap();
            a.active_tab = ActiveTab::Options;
            a
        };
        let mut a = open(&[]);
        assert!(!a.unsaved() && a.error_message.is_none());
        a.options_cursor = index_of(OptionItem::GroupBySeries);
        keys(&mut a, &[KeyCode::Char(' ')]);
        assert!(screen(&mut a).contains("(unsaved)"));
        draw(&mut a, 100, 30);
        click(&mut a, Target::Key(KeyCode::Char('s')));
        assert!(!a.unsaved() && a.notice.as_ref().unwrap().starts_with("Saved to "));
        assert!(screen(&mut a).contains("Saved to "));

        // A later session starts with them, and a flag still wins
        let a = open(&["--output", "/o"]);
        assert!(a.config.group_by_series && a.unsaved());
        assert_eq!(a.config.output_dir, "/o");

        let mut a = open(&[]);
        draw(&mut a, 100, 30);
        click(&mut a, Target::Key(KeyCode::Char('r')));
        assert_eq!(a.config, AppConfig::default());
        assert!(a.unsaved() && config::load(&path).unwrap().unwrap().group_by_series);

        // A broken file is reported, and kept when saving over it
        std::fs::write(&path, "oops = [").unwrap();
        let mut a = open(&[]);
        assert!(a.error_message.as_ref().unwrap().contains("is broken"));
        assert_eq!(a.config, AppConfig::default());
        keys(&mut a, &[KeyCode::Esc, KeyCode::Char('s')]);
        assert_eq!(std::fs::read_to_string(path.with_extension("toml.bak")).unwrap(), "oops = [");
        assert_eq!(config::load(&path).unwrap(), Some(AppConfig::default()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn queued_downloads_keep_their_settings() {
        let dir = crate::download::tests::temp_dir();
        let mut a = results(2, 100, 40);
        a.config.output_dir = dir.to_str().unwrap().into();
        a.handle_key(KeyEvent::from(KeyCode::Enter));
        a.config.auto_unzip = false;
        assert!(a.downloads[0].options.config.auto_unzip);
        a.shutdown().await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn screen_at(app: &mut App, width: u16) -> String {
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 30)).unwrap();
        terminal.draw(|f| ui::draw(f, app)).unwrap();
        terminal.backend().buffer().content().iter().map(|c| c.symbol()).collect()
    }

    #[tokio::test]
    async fn owned_comics_are_badged_in_every_view_and_the_key_is_masked() {
        let (url, _) = komga::tests::mock("200 OK").await;
        let mut app = App::new(Args::parse_from(["x"]), None).unwrap();
        app.config.komga_url = Some(url);
        app.config.komga_api_key = Some("secretkey1234".into());
        let comic = |title: &str, url: &str| ComicResult {
            title: title.into(),
            page_url: url.into(),
            thumbnail_url: None,
            ..ComicResult::default()
        };
        app.comics = vec![comic("Saga #60 (2022)", "a"), comic("Venom #1 (2018)", "b"), comic("Nova #1 (2020)", "c")];
        app.ledger = Ledger::new(&[crate::history::Entry {
            url: "b".into(),
            state: crate::history::State::Finished,
            ..Default::default()
        }]);
        app.selected_indices = vec![0, 1];
        app.refresh_komga();
        let answer = app.messages.recv().await.unwrap();
        app.handle_message(answer);

        for view in [ViewMode::List, ViewMode::Grid, ViewMode::Scroll] {
            app.view_choice = Some(view);
            let shown = screen_at(&mut app, 100);
            assert!(shown.contains("[Komga]") && shown.contains("[Local]"), "{view:?}: {shown}");
            let mark = if view == ViewMode::List { "[✓]" } else { "✓ SELECTED" };
            assert!(shown.contains(mark), "{view:?}");
        }
        app.open_info(0);
        assert!(screen_at(&mut app, 100).contains("Owned [Komga]: Saga (2012) #60"));
        app.close_modal();

        app.switch_tab(ActiveTab::Options);
        app.options_cursor = OptionItem::ALL.iter().position(|i| *i == OptionItem::KomgaKey).unwrap();
        let shown = screen_at(&mut app, 100);
        assert!(shown.contains("••••1234") && !shown.contains("secretkey"));
    }

    #[tokio::test]
    async fn a_refused_komga_leaves_the_history_badges() {
        let (url, _) = komga::tests::mock("401 No").await;
        let mut app = App::new(Args::parse_from(["x"]), None).unwrap();
        app.config.komga_url = Some(url);
        app.config.komga_api_key = Some("secretkey1234".into());
        app.refresh_komga();
        let answer = app.messages.recv().await.unwrap();
        app.handle_message(answer);
        assert!(app.error_message.is_none() && app.komga_note.as_ref().unwrap().contains("refused"));
        let shown = screen_at(&mut app, 100);
        assert!(shown.contains("refused") && !shown.contains("secretkey"));
    }
}
