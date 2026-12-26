use crate::archive::{self, Extractor, Rules};
use crate::comicinfo;
use crate::comicvine::{self, ComicVine, ComicVineMatch, Confidence, ParsedTitle};
use crate::config::{self, AppConfig};
use crate::container;
use crate::history::Metadata;
use crate::naming::{self, has_extension, safe_filename};
use crate::postprocess;
use crate::rsync::SyncState;
use crate::scraper::{self, DownloadGroup, DownloadMirror, SourceType};
use anyhow::{Context, Result};
use futures_util::StreamExt;
use reqwest::{
    header::{CONTENT_DISPOSITION, CONTENT_RANGE, CONTENT_TYPE, RANGE, REFERER},
    Client, Response, StatusCode, Url,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

const USER_AGENT: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Longest wait for the next piece of data
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const SITE_REFERER: &str = "https://getcomics.org/";
const COMIC_EXTENSIONS: [&str; 6] = ["cb7", "cbr", "cbz", "pdf", "zip", "rar"];
/// How many leading bytes are kept to detect HTML
const SNIFF_LEN: usize = 512;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq)]
pub enum DownloadStatus {
    Pending,
    /// The page has several books, and none was chosen yet
    Choosing,
    Downloading,
    /// Unpacking, verifying or optimizing
    Extracting,
    Completed,
    /// No mirror could be downloaded, but links for a browser were saved
    LinksSaved,
    Failed,
    Cancelled,
}

impl std::fmt::Display for DownloadStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DownloadStatus::Pending => write!(f, "Pending"),
            DownloadStatus::Choosing => write!(f, "Choose Books"),
            DownloadStatus::Downloading => write!(f, "Downloading"),
            DownloadStatus::Extracting => write!(f, "Processing..."),
            DownloadStatus::Completed => write!(f, "Completed"),
            DownloadStatus::LinksSaved => write!(f, "Saved Links"),
            DownloadStatus::Failed => write!(f, "Failed"),
            DownloadStatus::Cancelled => write!(f, "Cancelled"),
        }
    }
}

/// The settings a download was queued with; later changes do not reach it
#[derive(Debug, Clone, Default)]
pub struct DownloadOptions {
    pub config: AppConfig,
    pub extractor: Option<Extractor>,
    /// Set when `ComicInfo.xml` is to be added
    pub tag: Option<Lookup>,
    /// Set when the series folder is to be looked up
    pub series: Option<Lookup>,
    /// The folder under the output directory, over the default; empty is that
    /// directory itself
    pub folder: Option<String>,
    /// The title of the [`DownloadGroup`] to download, on a page with several
    pub book: Option<String>,
    /// The partial file of the download, to go on with
    pub resume: Option<Resume>,
    /// Set when the app quits: a cancelled download then leaves its partial file
    pub keep_partial: Arc<AtomicBool>,
}

impl DownloadOptions {
    /// For the comic at `url`, to be saved under `output_dir`; a given `folder` is
    /// used instead of looking one up
    pub fn new(
        settings: &AppConfig,
        vine: Option<ComicVine>,
        extractor: Option<Extractor>,
        url: &str,
        output_dir: String,
        folder: Option<String>,
    ) -> Self {
        let config = AppConfig { output_dir, ..settings.clone() };
        let lookup = vine.map(|vine| Lookup::new(vine, url));
        let tag = lookup.clone().filter(|_| config.embed_comicinfo_xml);
        // Only under the download root: a folder typed by the user is left as it is
        let at_root = folder.is_none() && config.output_path() == settings.output_path();
        let series = lookup.filter(|_| at_root && config.organize_series_folders);
        Self { config, extractor, tag, series, folder, ..Self::default() }
    }
}

/// A partial file and where its bytes came from
#[derive(Debug, Clone, PartialEq)]
pub struct Resume {
    pub part: PathBuf,
    pub url: String,
    /// The size of the whole file, 0 if the server did not say
    pub total: u64,
}

impl Resume {
    /// Whether `part` is in a staging directory, or None if it is nowhere this
    /// app would have put it: the path is from a file, and gets deleted
    fn staged(&self, config: &AppConfig) -> Option<bool> {
        let dir = self.part.parent()?;
        if self.part.extension()? != "part" {
            None
        } else if dir == config.output_path() {
            // Loose there, as earlier versions left it without local staging
            Some(false)
        } else {
            let own = dir.file_name()?.to_str()?.starts_with("rustcomic-");
            let root = dir.parent()?;
            (own && (root == config.staging_root() || root == config.output_path())).then_some(true)
        }
    }

    /// Remove the partial file, and its staging directory
    pub fn discard(&self, config: &AppConfig) {
        let _ = match (self.staged(config), self.part.parent()) {
            (Some(true), Some(dir)) => std::fs::remove_dir_all(dir),
            (Some(false), _) => std::fs::remove_file(&self.part),
            _ => Ok(()),
        };
    }
}

/// How to look a download up on ComicVine
#[derive(Debug, Clone)]
pub struct Lookup {
    pub vine: ComicVine,
    /// The publisher the comic's page is filed under
    pub hint: Option<&'static str>,
    /// The match chosen when the download was queued, kept in the history
    pub picked: Option<ComicVineMatch>,
}

/// Longest a download waits to learn its series folder
const FOLDER_TIMEOUT: Duration = Duration::from_secs(5);

impl Lookup {
    pub fn new(vine: ComicVine, url: &str) -> Self {
        Self { vine, hint: comicvine::publisher_hint(url), picked: None }
    }

    /// The user's choice, or else the best match, unless that one is doubtful
    async fn find(&self, parsed: &ParsedTitle) -> Result<Option<ComicVineMatch>> {
        if let Some(found) = self.vine.chosen(parsed).or_else(|| self.picked.clone()) {
            return Ok(Some(found));
        }
        let best = self.vine.search(parsed, self.hint).await?.into_iter().next();
        Ok(best.filter(|m| m.confidence() != Confidence::Low))
    }

    /// The `ComicInfo.xml` of a comic, adding what was found to `known`
    async fn xml(&self, title: &str, known: &mut Metadata) -> Result<String> {
        let parsed = comicvine::parse_title(title);
        let found = self.find(&parsed).await?.context("no confident ComicVine match")?;
        let meta = self.vine.metadata(&parsed, &found).await?;
        known.matched(&found);
        known.issue_id = meta.issue_id;
        Ok(comicinfo::xml(&meta))
    }

    /// `Volume name (start year)`, the same for every issue of a series. None
    /// for a weekly pack, or if ComicVine has no answer in time.
    pub async fn folder(&self, title: &str) -> Option<String> {
        self.series(title).await.map(|(folder, _)| folder)
    }

    /// The folder, and the match it was named after
    async fn series(&self, title: &str) -> Option<(String, ComicVineMatch)> {
        if naming::is_weekly_pack(title) {
            return None;
        }
        let parsed = comicvine::parse_title(title);
        // One at a time, so that waiting for the others does not use up the timeout
        let _turn = self.vine.turn.lock().await;
        let deadline = tokio::time::Instant::now() + FOLDER_TIMEOUT;
        let found = tokio::time::timeout_at(deadline, self.find(&parsed)).await.ok()?.ok()??;
        let mut year = found.start_year;
        if year.is_none() {
            let meta = tokio::time::timeout_at(deadline, self.vine.metadata(&parsed, &found)).await;
            let date = meta.ok().and_then(Result::ok).and_then(|m| m.date);
            year = date.and_then(|d| d.get(..4)?.parse().ok()).or(parsed.year);
        }
        let folder = naming::series_folder(&found.name, year)?;
        Some((folder, ComicVineMatch { start_year: year, ..found }))
    }
}

#[derive(Debug, Clone)]
pub struct DownloadTask {
    pub id: u64,
    pub title: String,
    /// The comic's page
    pub url: String,
    /// What there is to choose from while `Choosing`
    pub groups: Vec<DownloadGroup>,
    /// The mirrors of the book, and what became of each
    pub mirrors: Vec<(DownloadMirror, MirrorState)>,
    /// The text file with links to open in a browser
    pub links_file: Option<PathBuf>,
    /// Where the finished download ended up
    pub saved: Option<Saved>,
    pub status: DownloadStatus,
    pub bytes_downloaded: u64,
    pub total_bytes: u64,
    pub error: Option<String>,
    pub sync: SyncState,
    pub options: DownloadOptions,
    pub meta: Metadata,
}

impl DownloadTask {
    pub fn new(id: u64, title: String, page_url: String) -> Self {
        Self {
            id,
            title,
            url: page_url,
            groups: Vec::new(),
            mirrors: Vec::new(),
            links_file: None,
            saved: None,
            status: DownloadStatus::Pending,
            bytes_downloaded: 0,
            total_bytes: 0,
            error: None,
            sync: SyncState::None,
            options: DownloadOptions::default(),
            meta: Metadata::default(),
        }
    }

    /// A new download, with what the title and the user's own match say about it
    pub fn queued(id: u64, title: String, page_url: String, options: DownloadOptions, vine: Option<&ComicVine>) -> Self {
        let mut task = Self { options, ..Self::new(id, title, page_url) };
        task.meta = Metadata::from_title(&task.title);
        let chosen = vine.and_then(|v| v.chosen(&comicvine::parse_title(&task.title)));
        if let Some(found) = chosen.filter(|_| !naming::is_weekly_pack(&task.title)) {
            task.meta.matched(&found);
            task.meta.picked = true;
        }
        task
    }

    /// Take in what the running download reports. Returns whether it went well, once
    /// it ended by itself.
    pub fn apply(&mut self, event: DownloadEvent) -> Option<bool> {
        let mut ended = None;
        match event {
            DownloadEvent::Mirrors(mirrors) => {
                self.mirrors = mirrors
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
                    if self.status == DownloadStatus::Extracting {
                        self.status = DownloadStatus::Downloading;
                    }
                    self.bytes_downloaded = 0;
                    self.total_bytes = 0;
                }
                if let MirrorState::Failed(reason) = &state {
                    let next = self.mirrors.iter().skip(index + 1).find(|(_, s)| *s == MirrorState::Untried);
                    if let (Some((failed, _)), Some((next, _))) = (self.mirrors.get(index), next) {
                        self.error = Some(format!("{} failed ({reason}), trying {}...", failed.label, next.label));
                    }
                }
                if let Some(mirror) = self.mirrors.get_mut(index) {
                    mirror.1 = state;
                }
            }
            DownloadEvent::Progress { downloaded, total } => {
                self.bytes_downloaded = downloaded;
                self.total_bytes = total;
            }
            DownloadEvent::Started { resume, offset } => {
                self.bytes_downloaded = offset;
                self.total_bytes = resume.total;
                self.options.resume = Some(resume);
            }
            DownloadEvent::Matched(found) => {
                let picked = self.meta.picked;
                self.meta = Metadata { picked, issue_id: found.issue_id.or(self.meta.issue_id), ..found };
            }
            DownloadEvent::Extracting { size } => {
                // It may have been cancelled while this was on its way
                if self.status == DownloadStatus::Downloading {
                    self.status = DownloadStatus::Extracting;
                }
                self.bytes_downloaded = size;
                self.total_bytes = size;
            }
            // Also when cancelled too late: the file is there, so say so
            DownloadEvent::Finished(Ok(Outcome::Saved(saved))) => {
                ended = Some(true);
                self.status = DownloadStatus::Completed;
                self.bytes_downloaded = saved.size;
                self.total_bytes = saved.size;
                self.error = saved.note.clone();
                self.saved = Some(saved);
                self.options.resume = None;
            }
            DownloadEvent::Finished(Ok(Outcome::LinksSaved(path))) => {
                // Nothing was downloaded
                ended = Some(false);
                self.status = DownloadStatus::LinksSaved;
                self.bytes_downloaded = 0;
                self.total_bytes = 0;
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.error = Some(format!("open the links in {name}"));
                self.links_file = Some(path);
                self.options.resume = None;
            }
            DownloadEvent::Finished(Ok(Outcome::Choose(groups))) => {
                // A partial file is of a book nobody chose
                self.discard_partial();
                if self.status != DownloadStatus::Cancelled {
                    self.status = DownloadStatus::Choosing;
                    self.error = Some(format!("{} books on this page", groups.len()));
                    self.groups = groups;
                }
            }
            DownloadEvent::Finished(Ok(Outcome::Cancelled)) => {
                self.status = DownloadStatus::Cancelled;
                self.error = None;
                self.discard_partial();
            }
            DownloadEvent::Finished(Err(e)) => {
                if self.status != DownloadStatus::Cancelled {
                    ended = Some(false);
                    self.status = DownloadStatus::Failed;
                    self.error = Some(format!("{:#}", e));
                }
            }
        }
        ended
    }

    /// Remove the partial file of a download that will not go on
    pub fn discard_partial(&mut self) {
        if let Some(resume) = self.options.resume.take() {
            resume.discard(&self.options.config);
        }
    }

    pub fn progress_percent(&self) -> f64 {
        if self.total_bytes == 0 {
            return 0.0;
        }
        (self.bytes_downloaded as f64 / self.total_bytes as f64) * 100.0
    }

    /// The mirror being tried and its place among the direct ones, as "Mirror 2/3"
    pub fn active_mirror(&self) -> Option<String> {
        let direct = self.mirrors.iter().filter(|(m, _)| m.source_type == SourceType::Direct);
        let total = direct.clone().count();
        direct
            .enumerate()
            .find(|(_, (_, state))| *state == MirrorState::Trying)
            .map(|(i, (m, _))| format!("{} {}/{total}", m.label, i + 1))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum MirrorState {
    Untried,
    Trying,
    Succeeded,
    /// Why, in a few words
    Failed(String),
    /// Needs a browser
    External,
}

/// What a running download reports back to the app
pub enum DownloadEvent {
    /// The mirrors of the book on the comic's page
    Mirrors(Vec<DownloadMirror>),
    /// What happened to the mirror at this index
    Mirror {
        index: usize,
        state: MirrorState,
    },
    Progress {
        downloaded: u64,
        total: u64,
    },
    /// A file is being written: where to, from where, and how much of it is there
    Started {
        resume: Resume,
        offset: u64,
    },
    /// What ComicVine knows of the comic
    Matched(Metadata),
    /// A download of this many bytes is about to be unpacked or checked
    Extracting {
        size: u64,
    },
    Finished(Result<Outcome>),
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Saved(Saved),
    /// Only links for a browser could be saved, to this file
    LinksSaved(PathBuf),
    /// Nothing was downloaded: the page has these books, and none was asked for
    Choose(Vec<DownloadGroup>),
    Cancelled,
}

/// A download in its own folder
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    /// Bytes downloaded
    pub size: u64,
    pub folder: PathBuf,
    /// How many files a zip pack was unpacked into
    pub files: Option<usize>,
    /// Why a comic has another name, or a `.cbr` was not converted
    pub note: Option<String>,
    /// The files of this download, for syncing
    pub paths: Vec<PathBuf>,
}

/// How one attempt on a mirror ended
enum Attempt {
    Saved(Saved),
    Cancelled,
    Failed(Failure),
}

/// A mirror that did not work; the next one may
struct Failure {
    reason: String,
    /// A page that may still work in a browser
    browser_url: Option<Url>,
}

/// HTTP client shared by searches and downloads
pub fn http_client() -> Result<Client> {
    // No total timeout: large files may take long as long as data keeps flowing.
    Ok(Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        // Keeps our own Referer across redirects
        .referer(false)
        .build()?)
}

/// Download a comic from its page into the output directory, trying each mirror of
/// it in turn, and never those of another book there.
/// Stops and removes the partial file when `cancel` is sent to or dropped.
pub async fn download_comic(
    client: &Client,
    page_url: &str,
    title: &str,
    options: &DownloadOptions,
    mut cancel: oneshot::Receiver<()>,
    report: &(impl Fn(DownloadEvent) + Sync),
) -> Result<Outcome> {
    // Fail before downloading what could not be stored
    let dir = options.config.output_path();
    tokio::fs::create_dir_all(&dir).await.context("Failed to create download directory")?;
    let groups = tokio::select! {
        biased;
        _ = &mut cancel => return Ok(Outcome::Cancelled),
        groups = scraper::get_download_groups(client, page_url) => groups?,
    };
    let found = match &options.book {
        None if groups.len() > 1 => return Ok(Outcome::Choose(groups)),
        None => groups.into_iter().next(),
        Some(book) => groups.into_iter().find(|g| g.title == *book),
    };
    let mirrors = found.context("The page no longer lists this book")?.mirrors;
    report(DownloadEvent::Mirrors(mirrors.clone()));
    let mut options = options.clone();
    if let Some(series) = &options.series {
        let found = tokio::select! {
            biased;
            _ = &mut cancel => return Ok(Outcome::Cancelled),
            found = series.series(title) => found,
        };
        options.folder = found.map(|(folder, found)| {
            let mut known = Metadata::from_title(title);
            known.matched(&found);
            report(DownloadEvent::Matched(known));
            folder
        });
    }
    download_from_mirrors(client, &mirrors, title, &options, cancel, report).await
}

/// Try the mirrors, and leave no partial file unless the app quits
async fn download_from_mirrors(
    client: &Client,
    mirrors: &[DownloadMirror],
    title: &str,
    options: &DownloadOptions,
    cancel: oneshot::Receiver<()>,
    report: &(impl Fn(DownloadEvent) + Sync),
) -> Result<Outcome> {
    let mut resume = options.resume.clone().filter(|r| r.staged(&options.config).is_some() && r.part.is_file());
    let result = try_mirrors(client, mirrors, title, options, &mut resume, cancel, report).await;
    let quit = matches!(result, Ok(Outcome::Cancelled)) && options.keep_partial.load(Ordering::Relaxed);
    if let Some(resume) = resume.filter(|_| !quit) {
        resume.discard(&options.config);
    }
    result
}

/// Try the direct mirrors in order, then save the links that need a browser.
/// `resume` is the partial file that the next one may go on from.
async fn try_mirrors(
    client: &Client,
    mirrors: &[DownloadMirror],
    title: &str,
    options: &DownloadOptions,
    resume: &mut Option<Resume>,
    mut cancel: oneshot::Receiver<()>,
    report: &(impl Fn(DownloadEvent) + Sync),
) -> Result<Outcome> {
    let mut failures = Vec::new();
    let mut links: Vec<(&str, String)> =
        mirrors.iter().filter(|m| m.source_type == SourceType::External).map(|m| (m.label.as_str(), m.url.clone())).collect();

    let mut direct: Vec<_> = mirrors.iter().enumerate().filter(|(_, m)| m.source_type == SourceType::Direct).collect();
    // The mirror the partial file came from goes first
    if let Some(resume) = &*resume {
        direct.sort_by_key(|(_, m)| m.url != resume.url);
    }
    for (index, mirror) in direct {
        if is_cancelled(&mut cancel) {
            return Ok(Outcome::Cancelled);
        }
        let update = |state| report(DownloadEvent::Mirror { index, state });
        update(MirrorState::Trying);
        match try_mirror(client, &mirror.url, title, options, resume, &mut cancel, report).await? {
            Attempt::Saved(saved) => {
                update(MirrorState::Succeeded);
                return Ok(Outcome::Saved(saved));
            }
            Attempt::Cancelled => return Ok(Outcome::Cancelled),
            Attempt::Failed(Failure { reason, browser_url }) => {
                failures.push(format!("{}: {reason}", mirror.label));
                update(MirrorState::Failed(reason));
                if let Some(url) = browser_url.map(String::from) {
                    if links.iter().all(|(_, known)| *known != url) {
                        links.push((&mirror.label, url));
                    }
                }
            }
        }
    }
    if is_cancelled(&mut cancel) {
        return Ok(Outcome::Cancelled);
    }

    if links.is_empty() {
        let count = match failures.len() {
            1 => "1 mirror".to_string(),
            n => format!("All {n} mirrors"),
        };
        anyhow::bail!("{count} failed ({})", failures.join("; "));
    }
    let dir = options.config.output_path().join(options.folder.as_deref().unwrap_or(""));
    save_links(&dir, title, &links, &failures).await.map(Outcome::LinksSaved)
}

fn is_cancelled(cancel: &mut oneshot::Receiver<()>) -> bool {
    !matches!(cancel.try_recv(), Err(oneshot::error::TryRecvError::Empty))
}

/// Write the links to open in a browser to `<title>_links.txt`
async fn save_links(dir: &Path, title: &str, links: &[(&str, String)], failures: &[String]) -> Result<PathBuf> {
    let mut content = format!("Title: {title}\n\nOpen one of these links in a browser to download the comic:\n\n");
    for (label, url) in links {
        content += &format!("{label}: {url}\n");
    }
    if !failures.is_empty() {
        content += "\nDirect mirrors that failed:\n";
        for failure in failures {
            content += &format!("- {failure}\n");
        }
    }
    tokio::fs::create_dir_all(dir).await.context("Failed to create download directory")?;
    let path = dir.join(format!("{}_links.txt", safe_filename(title)));
    tokio::fs::write(&path, content).await.context("Failed to save links")?;
    Ok(path)
}

/// A directory of one attempt's own to work in, removed with what is left in it
struct Staging {
    path: PathBuf,
    keep: bool,
    /// The partial file, usually in here. Free while the finished download is worked
    /// on, until the original is moved back to it.
    part: PathBuf,
    /// [`DownloadOptions::keep_partial`]
    keep_partial: Arc<AtomicBool>,
}

impl Staging {
    /// Make a new directory for one under `root`
    fn create(root: &Path) -> std::io::Result<PathBuf> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(root)?;
        let mut builder = std::fs::DirBuilder::new();
        // The temp directory is shared with other users
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = root.join(format!("rustcomic-{}-{n}", std::process::id()));
            match builder.create(&path) {
                Ok(()) => return Ok(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
    }

    /// The download was cancelled. If the app is quitting, its bytes stay at `part`,
    /// moved there from `file` unless they are there already. Only renames, as not
    /// every file system has hard links.
    fn cancelled(&mut self, file: &Path) {
        if !self.keep_partial.load(Ordering::Relaxed) {
            let _ = std::fs::remove_file(&self.part);
        } else if self.part.is_file() || config::replace(file, &self.part).is_ok() {
            self.keep_part();
        }
        if self.keep {
            // Else the next run would find its own half-done files here
            for entry in std::fs::read_dir(&self.path).into_iter().flatten().flatten().filter(|e| e.path() != self.part) {
                let _ = match entry.file_type() {
                    Ok(kind) if kind.is_dir() => std::fs::remove_dir_all(entry.path()),
                    _ => std::fs::remove_file(entry.path()),
                };
            }
        }
    }

    /// Outlive this attempt, unless a loose partial file is not in here
    fn keep_part(&mut self) {
        self.keep = self.part.starts_with(&self.path);
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

/// Download one mirror. An error is a local one, which no other mirror would fix.
async fn try_mirror(
    client: &Client,
    url: &str,
    title: &str,
    options: &DownloadOptions,
    resume: &mut Option<Resume>,
    cancel: &mut oneshot::Receiver<()>,
    report: &(impl Fn(DownloadEvent) + Sync),
) -> Result<Attempt> {
    // How much is there, and the size the whole must still have
    let partial = resume.as_ref().and_then(|r| {
        let len = std::fs::metadata(&r.part).ok()?.len();
        // Without a size to compare, only the same link is sure to be the same file
        (len > 0 && (r.total > 0 || r.url == url)).then_some((len, r.total))
    });
    let opened = tokio::select! {
        biased;
        _ = &mut *cancel => return Ok(Attempt::Cancelled),
        opened = open_download(client, url, partial) => opened,
    };
    let (response, browser_url, offset) = match opened {
        Ok(opened) => opened,
        // Nothing was written, so a partial file is still good for the next mirror
        Err(failure) => return Ok(Attempt::Failed(failure)),
    };

    // After redirects, the final URL usually carries the real filename
    let disposition = response.headers().get(CONTENT_DISPOSITION).and_then(|v| std::str::from_utf8(v.as_bytes()).ok());
    let config = &options.config;
    // A partial file stays where it is, even if it is started over
    let resumed = resume.take();
    let dir = match resumed.as_ref().map(|r| (r.part.parent(), r.staged(config))) {
        Some((Some(dir), Some(true))) => dir.to_path_buf(),
        // Its own even without local staging, so that downloads of one name stay
        // apart. A loose partial file of an earlier version is in the output directory.
        found => {
            let local = found.is_none() && config.use_local_staging;
            let root = if local { config.staging_root() } else { config.output_path() };
            Staging::create(&root).context("Failed to create staging directory")?
        }
    };
    let given = comic_filename(response.url(), disposition);
    let nameless = given.is_none();
    // Already whole: this answer may not name it, but its partial file was named after it
    let whole = response.status() == StatusCode::RANGE_NOT_SATISFIABLE;
    let known = resumed.as_ref().filter(|_| whole).and_then(|r| r.part.file_stem()?.to_str());
    let mut name = given.unwrap_or_else(|| format!("{}.cbz", known.map_or_else(|| safe_filename(title), String::from)));
    if config.clean_filenames {
        name = naming::clean_name(&name);
    }
    let dest = dir.join(name);

    // Download to a temp file, so that a finished name means a finished file
    let temp_path = resumed.map_or_else(|| dest.with_extension("part"), |r| r.part);
    let mut staging = Staging { path: dir, keep: false, part: temp_path.clone(), keep_partial: options.keep_partial.clone() };
    let total = if whole { offset } else { response.content_length().map_or(0, |length| offset + length) };
    let from = Resume { part: temp_path.clone(), url: url.into(), total };
    report(DownloadEvent::Started { resume: from.clone(), offset });
    let written = match write_body(response, &temp_path, offset, cancel, report).await {
        Ok(Some(size)) => tokio::fs::rename(&temp_path, &dest).await.map(|()| Some(size)).context("Failed to finalize download"),
        stopped => stopped,
    };
    match &written {
        Ok(Some(_)) => {}
        Ok(None) => staging.cancelled(&temp_path),
        // The connection broke, but what came through is good: the next mirror may go on
        Err(e) if e.downcast_ref::<reqwest::Error>().is_some() => {
            staging.keep_part();
            *resume = Some(from);
        }
        Err(_) => {
            let _ = tokio::fs::remove_file(&temp_path).await;
        }
    }
    match written {
        Ok(Some(size)) => {
            // Only a guess called it a comic
            let dest = if nameless && archive::is_pack(&dest) {
                let pack = dest.with_extension("zip");
                tokio::fs::rename(&dest, &pack).await.context("Failed to finalize download")?;
                pack
            } else {
                dest
            };
            // As it will be named, which its contents decide
            let named = container::proper_name(&dest);
            let is_cbr = has_extension(&named, &["cbr"]);
            let will_be_cbz = has_extension(&named, &["cbz"])
                || (config.auto_unzip && archive::is_zip(&dest))
                || (config.convert_cbr && is_cbr);
            // A failed lookup costs the tags, never the download
            let mut xml = None;
            let mut warning = None;
            let mut known = Metadata::from_title(title);
            if let Some(tag) = options.tag.as_ref().filter(|_| will_be_cbz) {
                tokio::select! {
                    biased;
                    // The download is dropped with its staging directory, unless the app quits
                    _ = &mut *cancel => {
                        staging.cancelled(&dest);
                        return Ok(Attempt::Cancelled);
                    }
                    found = tag.xml(title, &mut known) => match found {
                        Ok(found) => xml = Some(found),
                        Err(e) => warning = Some(format!("no ComicInfo.xml: {e:#}")),
                    },
                }
            }
            if known.volume_id.is_some() {
                report(DownloadEvent::Matched(known));
            }
            let checked = will_be_cbz && (config.verify_archives || config.optimize_images);
            if checked || (config.auto_unzip && archive::is_zip(&dest)) || (config.convert_cbr && is_cbr) {
                report(DownloadEvent::Extracting { size });
            }
            match place(dest, title, options, staging, xml, cancel).await? {
                Ok(archive::Placed { folder, extracted, note, files, .. }) => {
                    let paths = files.iter().map(|f| folder.join(f)).collect();
                    let note = note.or(warning);
                    Ok(Attempt::Saved(Saved { size, folder, files: extracted, note, paths }))
                }
                Err(archive::Failure::Cancelled) => Ok(Attempt::Cancelled),
                Err(archive::Failure::Invalid(reason)) => Ok(Attempt::Failed(Failure { reason, browser_url })),
                Err(archive::Failure::Local(e)) => Err(e),
            }
        }
        Ok(None) => Ok(Attempt::Cancelled),
        // Disk trouble
        Err(e) if e.downcast_ref::<std::io::Error>().is_some() => Err(e),
        Err(e) => {
            let reason = match e.downcast_ref::<reqwest::Error>() {
                Some(e) => network_reason(e).to_string(),
                None => e.to_string(),
            };
            Ok(Attempt::Failed(Failure { reason, browser_url }))
        }
    }
}

/// Move a finished download into its folder, unpacking and converting it off the
/// async threads. The outer error is a crash there.
async fn place(
    file: PathBuf,
    title: &str,
    options: &DownloadOptions,
    staging: Staging,
    xml: Option<String>,
    cancel: &mut oneshot::Receiver<()>,
) -> Result<Result<archive::Placed, archive::Failure>> {
    let config = &options.config;
    let rules = Rules {
        unzip: config.auto_unzip,
        convert_cbr: config.convert_cbr,
        extractor: options.extractor,
        clean: config.clean_filenames,
        verify: config.verify_archives,
        spare: None,
    };
    let stem = folder_name(&file);
    let series = config.group_by_series.then(|| naming::series_name(title)).flatten();
    let folder = options.folder.clone().or(series).unwrap_or_else(|| stem.clone());
    let config = config.clone();
    let cancelled = Arc::new(AtomicBool::new(is_cancelled(cancel)));
    let flag = cancelled.clone();
    let mut task = tokio::task::spawn_blocking(move || {
        let is_cancelled = || flag.load(Ordering::Relaxed);
        put_away(&file, &config, (&folder, &stem), rules, staging, xml.as_deref(), is_cancelled)
    });
    // Once cancelled, `cancel` must not be polled again
    let placed = if cancelled.load(Ordering::Relaxed) {
        task.await
    } else {
        tokio::select! {
            biased;
            _ = &mut *cancel => {
                cancelled.store(true, Ordering::Relaxed);
                task.await
            }
            placed = &mut task => placed,
        }
    };
    Ok(match placed.context("Unpacking crashed")? {
        // A zip cut short by the cancel is not the mirror's fault
        Err(archive::Failure::Invalid(_)) if cancelled.load(Ordering::Relaxed) => Err(archive::Failure::Cancelled),
        placed => placed,
    })
}

/// Place `file` into the folder of that name in the output directory, or into
/// the output directory itself if `folder` is empty, by way of `staging`. A
/// download that cannot be placed is kept, and the error says where. The original
/// stays whole until all is done, for when the app quits meanwhile.
fn put_away(
    file: &Path,
    config: &AppConfig,
    (folder, stem): (&str, &str),
    rules: Rules,
    mut staging: Staging,
    xml: Option<&str>,
    cancelled: impl Fn() -> bool,
) -> Result<archive::Placed, archive::Failure> {
    let output = config.output_path();
    let target = if folder.is_empty() { output.clone() } else { output.join(folder) };
    // In staging always a folder of its own: the staging directory itself is private
    let inner = if folder.is_empty() { stem } else { folder };
    let part = staging.part.clone();
    let mut placed = archive::place(file, &staging.path.join(inner), stem, Rules { spare: Some(&part), ..rules }, &cancelled);
    // Checked and tagged while still in staging, which is removed if a check fails
    placed = placed.and_then(|mut placed| {
        for name in &placed.files {
            if has_extension(name, &["cbz"]) {
                let book = placed.folder.join(name);
                // That of a pack or a converted `.cbr` is at `part` already
                let spare = Some(part.as_path()).filter(|part| placed.book.is_some() && !part.exists());
                let note = postprocess::process(&book, config, spare, &cancelled).inspect_err(|_| {
                    if spare.is_some_and(|spare| !spare.exists()) {
                        let _ = config::replace(&book, &part);
                    }
                })?;
                placed.note = placed.note.take().or(note);
            }
        }
        Ok(placed)
    });
    if let Err(archive::Failure::Cancelled) = placed {
        staging.cancelled(file);
    } else {
        // Broken, or no longer needed
        let _ = std::fs::remove_file(&part);
    }
    if let (Ok(placed), Some(xml)) = (&mut placed, xml) {
        let book = placed.book.as_ref().map(|name| placed.folder.join(name));
        if let Some(book) = book.filter(|b| has_extension(b, &["cbz"])) {
            if let Err(e) = comicinfo::inject(&book, xml) {
                placed.note = Some(format!("no ComicInfo.xml: {e:#}"));
            }
        }
    }
    let kept = |path: &Path| format!("Kept {}", path.display());
    match placed {
        Ok(placed) => match archive::merge(&placed.folder, &target) {
            Ok(files) => Ok(archive::Placed { folder: target, files, ..placed }),
            Err(e) => {
                staging.keep = true;
                let e = anyhow::Error::new(e).context(kept(&placed.folder));
                Err(archive::Failure::Local(e))
            }
        },
        Err(archive::Failure::Local(e)) => {
            // Out of staging, to where it can be found
            let out = output.join(file.file_name().unwrap_or_default());
            let at = archive::move_unique(file, &out).unwrap_or_else(|_| {
                staging.keep = true;
                file.to_path_buf()
            });
            Err(archive::Failure::Local(e.context(kept(&at))))
        }
        Err(other) => Err(other),
    }
}

/// The folder for a downloaded file: its name without the extension
fn folder_name(file: &Path) -> String {
    let stem = safe_filename(&file.file_stem().unwrap_or_default().to_string_lossy());
    if stem == "." || stem == ".." {
        "download".to_string()
    } else {
        stem
    }
}

fn network_reason(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timed out"
    } else if error.is_connect() {
        "connection failed"
    } else {
        "network error"
    }
}

/// Request the file, rejecting error responses and web pages. A Pixeldrain file
/// page is swapped for its API URL, whether it is the link or a redirect leads there.
/// Also returns the page to open in a browser if the body turns out to be unusable,
/// and where in the file the body starts: `partial` is how much is already there
/// and the size of the whole, and a server that cannot go on from there sends 0.
/// If all of it is there already, the response is a 416 without any of the file.
async fn open_download(
    client: &Client,
    url: &str,
    mut partial: Option<(u64, u64)>,
) -> Result<(Response, Option<Url>, u64), Failure> {
    let mut url = Url::parse(url).map_err(|_| Failure { reason: "invalid link".into(), browser_url: None })?;
    let requested_host = url.host_str().map(String::from);
    let mut viewer: Option<Url> = None;
    let response = loop {
        if let Some(api) = scraper::pixeldrain_api_url(&url) {
            viewer = Some(std::mem::replace(&mut url, api));
        }
        let mut request = client.get(url.clone()).header(REFERER, SITE_REFERER);
        if let Some((len, _)) = partial {
            request = request.header(RANGE, format!("bytes={len}-"));
        }
        let sent = request.send().await;
        let response = sent.map_err(|e| Failure {
            reason: network_reason(&e).into(),
            browser_url: viewer.clone().or_else(|| e.url().filter(|u| scraper::needs_browser(u)).cloned()),
        })?;
        if viewer.is_none() && scraper::pixeldrain_api_url(response.url()).is_some() {
            url = response.url().clone();
            continue;
        }
        if let Some((len, total)) = partial {
            let status = response.status();
            let fits = match status {
                StatusCode::PARTIAL_CONTENT => continues(&response, len, total),
                StatusCode::RANGE_NOT_SATISFIABLE => is_whole(&response, len, total),
                _ => true,
            };
            if !fits {
                partial = None;
                continue;
            }
        }
        break response;
    };

    let is_html =
        response.headers().get(CONTENT_TYPE).is_some_and(|v| v.as_bytes().to_ascii_lowercase().starts_with(b"text/html"));
    // A redirect to a web page on another host is likely a file host we do not know
    let landing_page =
        is_html && response.url().host_str() != requested_host.as_deref() && !scraper::is_file_server(response.url());
    let browser_url = viewer.or_else(|| Some(response.url().clone()).filter(|u| landing_page || scraper::needs_browser(u)));
    if let Some((len, _)) = partial.filter(|_| response.status() == StatusCode::RANGE_NOT_SATISFIABLE) {
        return Ok((response, browser_url, len));
    }
    let reason = if !response.status().is_success() {
        format!("HTTP {}", response.status().as_u16())
    } else if is_html {
        "web page instead of a comic".to_string()
    } else {
        let partly = response.status() == StatusCode::PARTIAL_CONTENT;
        let offset = partial.filter(|_| partly).map_or(0, |(len, _)| len);
        return Ok((response, browser_url, offset));
    };
    Err(Failure { reason, browser_url })
}

/// Whether a 206 answer is the rest of a file of `total` bytes, from `len` on
fn continues(response: &Response, len: u64, total: u64) -> bool {
    let range = response.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok());
    let Some((range, size)) = range.and_then(|r| r.strip_prefix("bytes ")?.split_once('/')) else { return false };
    range.starts_with(&format!("{len}-")) && (total == 0 || size.parse() == Ok(total))
}

/// Whether a 416 answer says that the `len` bytes there are the whole file, which
/// was to have `total`
fn is_whole(response: &Response, len: u64, total: u64) -> bool {
    let range = response.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok());
    let size = range.and_then(|r| r.strip_prefix("bytes */")?.parse().ok());
    size == Some(len) && (total == 0 || total == len)
}

/// Stream the response body to `path` from `offset`, returning its size, or None if cancelled
async fn write_body(
    response: Response,
    path: &Path,
    offset: u64,
    cancel: &mut oneshot::Receiver<()>,
    report: &(impl Fn(DownloadEvent) + Sync),
) -> Result<Option<u64>> {
    let total = response.content_length().map_or(0, |length| offset + length);
    let mut head = Vec::new();
    let mut file = if offset == 0 {
        tokio::fs::File::create(path).await.context("Failed to create temp file")?
    } else {
        let start = tokio::fs::File::open(path).await.context("Failed to read temp file")?;
        start.take(SNIFF_LEN as u64).read_to_end(&mut head).await.context("Failed to read temp file")?;
        let mut append = tokio::fs::OpenOptions::new();
        append.append(true).open(path).await.context("Failed to open temp file")?
    };
    let mut downloaded = offset;
    let mut last_report = Instant::now();
    let whole = response.status() == StatusCode::RANGE_NOT_SATISFIABLE;
    let mut stream = response.bytes_stream();

    loop {
        // The body of a 416 is no part of the file, which is all there
        if whole {
            break;
        }
        // Only the wait for data is cancellable, so no file write is cut short
        let chunk = tokio::select! {
            chunk = stream.next() => chunk,
            _ = &mut *cancel => {
                file.flush().await?;
                return Ok(None);
            }
        };
        let Some(chunk) = chunk else { break };
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(e) => {
                // The next mirror may go on from this file, so all writes must have ended
                file.flush().await?;
                if looks_like_html(&head) {
                    break;
                }
                return Err(e).context("Error while downloading chunk");
            }
        };
        file.write_all(&chunk).await.context("Failed to write chunk to file")?;
        downloaded += chunk.len() as u64;
        head.extend(chunk.iter().take(SNIFF_LEN - head.len()));

        if last_report.elapsed() >= PROGRESS_INTERVAL {
            last_report = Instant::now();
            report(DownloadEvent::Progress { downloaded, total });
        }
    }
    file.flush().await?;

    if looks_like_html(&head) {
        anyhow::bail!("web page instead of a comic");
    }
    if downloaded == 0 {
        anyhow::bail!("empty file");
    }
    Ok(Some(downloaded))
}

/// Whether a file's first bytes are the start of an HTML document
fn looks_like_html(head: &[u8]) -> bool {
    let head = head.strip_prefix(b"\xef\xbb\xbf").unwrap_or(head);
    let head = head.trim_ascii_start().to_ascii_lowercase();
    head.starts_with(b"<!doctype") || head.starts_with(b"<html")
}

/// The parameters of a `Content-Disposition` header, by their name in lower case
fn parameters(header: &str) -> Vec<(String, String)> {
    let mut parts = vec![String::new()];
    let (mut quoted, mut escaped) = (false, false);
    for c in header.chars() {
        match c {
            '\\' if quoted && !escaped => {
                escaped = true;
                continue;
            }
            '"' if !escaped => quoted = !quoted,
            ';' if !quoted => parts.push(String::new()),
            c => parts.last_mut().unwrap().push(c),
        }
        escaped = false;
    }
    let pairs = parts.iter().filter_map(|part| part.split_once('='));
    pairs.map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string())).collect()
}

/// The value of a parameter such as `filename*`: `UTF-8'en'Saga%201.cbz` (RFC 5987)
fn extended(value: &str) -> Option<String> {
    let (charset, rest) = value.split_once('\'')?;
    let (_language, encoded) = rest.split_once('\'')?;
    let decoded = urlencoding::decode(encoded).ok()?;
    charset.eq_ignore_ascii_case("utf-8").then(|| decoded.into_owned())
}

/// Filename from the URL or the server's header, if it names a comic file. Both
/// are chosen by the server, so only a plain filename is taken from them.
fn comic_filename(url: &Url, disposition: Option<&str>) -> Option<String> {
    let comic_name = |raw: &str| {
        // `file_name` drops directories and rejects "." and ".."
        let name = safe_filename(Path::new(raw).file_name()?.to_str()?);
        let extension = Path::new(&name).extension()?.to_str()?.to_lowercase();
        COMIC_EXTENSIONS.contains(&extension.as_str()).then_some(name)
    };
    let from_url = || {
        let segment = url.path_segments()?.next_back()?;
        comic_name(&urlencoding::decode(segment).ok()?)
    };
    let from_header = || {
        let params = parameters(disposition?);
        let value = |name: &str| params.iter().find(|(n, _)| n == name).map(|(_, value)| value.as_str());
        let full = value("filename*").and_then(extended).and_then(|name| comic_name(&name));
        full.or_else(|| comic_name(value("filename")?))
    };
    from_url().or_else(from_header)
}

/// Format bytes into human-readable string
pub fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;

    if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.2} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.2} KB", bytes as f64 / KB as f64)
    } else {
        format!("{} B", bytes)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::archive::tests::{files_in, zip_of};
    use std::net::SocketAddr;
    use std::sync::atomic::AtomicU32;
    use std::sync::Mutex;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;
    use tokio::sync::watch;

    #[test]
    fn filename_comes_from_url() {
        let name = |path: &str| comic_filename(&Url::parse(&format!("https://h/{path}")).unwrap(), None);
        assert_eq!(name("dir/Batman%20%2316.cbr?token=a/b").as_deref(), Some("Batman #16.cbr"));
        assert_eq!(name("dls/no-extension"), None);
        assert_eq!(name(".cbz"), None);
    }

    #[test]
    fn filename_cannot_leave_directory() {
        for path in [
            "..%2F..%2F.config%2Fevil.cbz",
            "%2Fetc%2Fevil.cbz",
            "..%5C..%5Cevil.cbz",
            "%252E%252E%252Fevil.cbz",
            "%2E%2E",
            "..%2F..",
            "%2F",
            "",
        ] {
            let Some(name) = comic_filename(&Url::parse(&format!("https://h/{path}")).unwrap(), None) else { continue };
            assert_eq!(Path::new(&name).components().count(), 1, "{path} gave {name}");
            assert!(!name.contains(['/', '\\']) && name.ends_with(".cbz"), "{path} gave {name}");
        }
        let url = Url::parse("https://h/..%2F..%2F.config%2Fevil.cbz").unwrap();
        assert_eq!(comic_filename(&url, None).as_deref(), Some("evil.cbz"));
    }

    #[test]
    fn filename_comes_from_header_without_one_in_url() {
        let url = Url::parse("https://h/api/file/abc?download").unwrap();
        for (header, expected) in [
            (r#"attachment; filename="Saga 1.cbr""#, Some("Saga 1.cbr")),
            (r#"attachment; filename="../../evil.cbz""#, Some("evil.cbz")),
            (r#"attachment; filename="run.sh""#, None),
            ("attachment", None),
            ("attachment;FileName=Saga.cbz ; size=3", Some("Saga.cbz")),
            (r#"attachment; filename="Saga; Book One.zip"; size=3"#, Some("Saga; Book One.zip")),
            (r#"attachment; filename="The \"Saga\"; 1.cbz""#, Some("The Saga; 1.cbz")),
            // The full name wins, wherever it is, if it can be read
            (r#"attachment; filename="Saga_.pdf"; filename*=UTF-8''Saga%20%E2%80%93%201.pdf"#, Some("Saga – 1.pdf")),
            ("attachment; filename*=utf-8'en'a%3B%20b.cbz; filename=c.cbz", Some("a; b.cbz")),
            ("attachment; filename*=UTF-8''..%2F..%2Fevil.cbz", Some("evil.cbz")),
            (r#"attachment; filename*=UTF-8''%FF.cbz; filename="Saga.cbz""#, Some("Saga.cbz")),
            ("attachment; filename*=Saga.cbz", None),
        ] {
            assert_eq!(comic_filename(&url, Some(header)).as_deref(), expected, "{header}");
        }
    }

    /// Two books that the server gives the same file name, the first with a dead mirror
    /// if `broken`
    pub async fn two_books(broken: bool) -> String {
        let page = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n<h1>Saga</h1><ul>\
            <li>Saga Book 1 (2014) (841 MB) : <a href='{base}/getcomics.org/dls/1'>Mirror</a></li>\
            <li>Saga Book 3 (2019) (761 MB) : <a href='{base}/getcomics.org/dls/3'>Main Server</a></li></ul>";
        let first = if broken { response("404 Not Found", "", "").into_bytes() } else { attachment("Saga.cbz", b"one") };
        let third = attachment("Saga.cbz", b"three");
        let routes = [("/", page.as_bytes()), ("/getcomics.org/dls/1", &first), ("/getcomics.org/dls/3", &third)];
        serve_routes(&routes, None).await.0
    }

    #[tokio::test]
    async fn only_the_chosen_book_is_downloaded() {
        let get = async |base: &str, dir: &Path, book: Option<&str>| {
            let options = DownloadOptions { book: book.map(String::from), ..into_dir(dir) };
            let (_cancel, cancelled) = oneshot::channel();
            download_comic(&http_client().unwrap(), base, "Saga", &options, cancelled, &|_| {}).await
        };
        let dir = temp_dir();
        let base = two_books(false).await;
        let Outcome::Choose(groups) = get(&base, &dir, None).await.unwrap() else { panic!("took one") };
        assert_eq!(groups.len(), 2);
        assert_eq!(files_in(&dir), []);
        for group in &groups {
            assert!(matches!(get(&base, &dir, Some(&group.title)).await, Ok(Outcome::Saved(_))));
        }
        // Neither replaced the other
        let mut contents: Vec<_> = files_in(&dir).into_iter().map(|(_, content)| content).collect();
        contents.sort();
        assert_eq!(contents, [b"one".to_vec(), b"three".to_vec()]);
        assert!(get(&base, &dir, Some("Saga Book 2")).await.unwrap_err().to_string().contains("no longer lists"));
        std::fs::remove_dir_all(&dir).unwrap();

        // The mirror of another book is no way out
        let failed = get(&two_books(true).await, &dir, Some(&groups[0].title)).await;
        assert!(failed.unwrap_err().to_string().contains("HTTP 404"));
        assert_eq!(files_in(&dir), []);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_file_without_a_name_is_told_by_its_contents() {
        let page = detail_page(&[("Download now", "{base}/getcomics.org/dls/x")]);
        let pack = zip_of(&[("cover.jpg", b"0"), ("One.pdf", b"%PDF-1"), ("Two.pdf", b"%PDF-2")]);
        let one = zip_of(&[("1.jpg", b"1"), ("site.url", b"2")]);
        for (body, unzip, expected) in [
            (b"%PDF-1.4".to_vec(), true, vec!["T/T.pdf"]),
            (pack.clone(), true, vec!["T/One.pdf", "T/Two.pdf", "T/cover.jpg"]),
            (pack, false, vec!["T/T.zip"]),
            (one, true, vec!["T/T.cbz"]),
        ] {
            let mut file = format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
            file.extend(body);
            let routes = [("/", page.as_bytes()), ("/getcomics.org/dls/x", file.as_slice())];
            let (base, _) = serve_routes(&routes, None).await;
            let dir = temp_dir();
            let mut options = into_dir(&dir);
            options.config.auto_unzip = unzip;
            let (_cancel, cancelled) = oneshot::channel();
            download_comic(&http_client().unwrap(), &base, "T", &options, cancelled, &|_| {}).await.unwrap();
            let names: Vec<String> = files_in(&dir).into_iter().map(|(name, _)| name).collect();
            assert_eq!(names, expected);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn detects_html() {
        assert!(looks_like_html(b"<!DOCTYPE html>"));
        assert!(looks_like_html(b" \r\n\t<HtMl lang=en>"));
        assert!(looks_like_html(b"\xef\xbb\xbf<!doctype html>"));
        assert!(!looks_like_html(b"PK\x03\x04"));
        assert!(!looks_like_html(b""));
    }

    type Requests = Arc<Mutex<Vec<String>>>;

    /// Serves each response at its path, with `{base}` replaced by the server's
    /// address, and records the requests. The connection for `stall` stays open.
    pub async fn serve_routes<R: AsRef<[u8]>>(routes: &[(&str, R)], stall: Option<&str>) -> (String, Requests) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let routes: Vec<(String, Vec<u8>)> = routes
            .iter()
            .map(|(path, response)| {
                let response = response.as_ref();
                // Binary responses have no `{base}` in them
                let text = std::str::from_utf8(response).map(|t| t.replace("{base}", &base).into_bytes());
                (path.to_string(), text.unwrap_or_else(|_| response.to_vec()))
            })
            .collect();
        let stall = stall.map(String::from);
        let requests = Requests::default();
        tokio::spawn({
            let requests = requests.clone();
            async move {
                loop {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let (routes, stall, requests) = (routes.clone(), stall.clone(), requests.clone());
                    tokio::spawn(async move {
                        let mut request = [0; 2048];
                        let n = socket.read(&mut request).await.unwrap();
                        let request = String::from_utf8_lossy(&request[..n]).into_owned();
                        let path = request.split(' ').nth(1).unwrap_or("").to_string();
                        requests.lock().unwrap().push(request);
                        if let Some((_, response)) = routes.iter().find(|(p, _)| *p == path) {
                            socket.write_all(response).await.unwrap();
                        }
                        if stall == Some(path) {
                            std::future::pending::<()>().await;
                        }
                    });
                }
            }
        });
        (base, requests)
    }

    fn response(status: &str, headers: &str, body: &str) -> String {
        format!("HTTP/1.1 {status}\r\nConnection: close\r\n{headers}Content-Length: {}\r\n\r\n{body}", body.len())
    }

    /// A detail page with these (button text, link) pairs
    fn detail_page(links: &[(&str, &str)]) -> String {
        let buttons: String = links.iter().map(|(text, url)| format!("<a class='aio-red' href='{url}'>{text}</a>")).collect();
        // `{base}` is replaced after the length is counted, so no length is sent
        format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{buttons}")
    }

    /// Serves a detail page at `/`, and `file_response` at its download link.
    /// The connection for the file stays open when `stall` is set.
    async fn serve(file_response: &str, stall: bool) -> String {
        const FILE: &str = "/getcomics.org/dls/x.cbz";
        let page = detail_page(&[("Download now", "{base}/getcomics.org/dls/x.cbz")]);
        serve_routes(&[("/", page.as_str()), (FILE, file_response)], stall.then_some(FILE)).await.0
    }

    /// Until exactly `count` downloads have a partial file somewhere under `dir`
    pub async fn wait_for_parts(dir: &Path, count: usize) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while files_in(dir).iter().filter(|(name, _)| name.ends_with(".part")).count() != count {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("never {count} partial files: {:?}", files_in(dir)));
    }

    /// Serves a comic page at every path but that of its file `name`, which
    /// stops halfway until `true` is sent
    pub async fn gated_server(name: &str, body: &[u8]) -> (String, watch::Sender<bool>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let page = detail_page(&[("Download now", "{base}/dls/x")]).replace("{base}", &base);
        let file = attachment(name, body);
        let half = file.len() - body.len() / 2;
        let (gate, open) = watch::channel(false);
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let (page, file, mut open) = (page.clone(), file.clone(), open.clone());
                tokio::spawn(async move {
                    let mut request = [0; 2048];
                    let n = socket.read(&mut request).await.unwrap();
                    // The client may be gone, when cancelled
                    if request[..n].starts_with(b"GET /dls/x ") {
                        let _ = socket.write_all(&file[..half]).await;
                        let _ = open.wait_for(|open| *open).await;
                        let _ = socket.write_all(&file[half..]).await;
                    } else {
                        let _ = socket.write_all(page.as_bytes()).await;
                    }
                });
            }
        });
        (base, gate)
    }

    pub fn temp_dir() -> PathBuf {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("rustcomic-test-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    type Files = Vec<(String, Vec<u8>)>;

    /// Download straight into `dir`, so that tests can watch the files there
    pub fn into_dir(dir: &Path) -> DownloadOptions {
        let config = AppConfig {
            output_dir: dir.to_str().unwrap().into(),
            use_local_staging: false,
            // Their "comics" are a few bytes of text
            verify_archives: false,
            strip_junk_files: false,
            ..AppConfig::default()
        };
        DownloadOptions { config, ..DownloadOptions::default() }
    }

    #[tokio::test]
    async fn resumes_a_partial_file_or_starts_over() {
        let partly =
            |range: &str, body: &str| response("206 Partial Content", &format!("Content-Range: bytes {range}\r\n"), body);
        let whole = response("200 OK", "", "PK12345");
        let refused = response("416 Range Not Satisfiable", "", "");
        let shorter = |range: &str| response("416 Range Not Satisfiable", &format!("Content-Range: {range}\r\n"), "no");
        // What the server says to a Range request, how many requests it takes, and the file
        for (ranged, requests_made, expected) in [
            (partly("3-6/7", "rest"), 1, "PK-rest"),
            (whole.clone(), 1, "PK12345"),
            (refused, 2, "PK12345"),
            (shorter("bytes */9"), 2, "PK12345"),
            (shorter("bytes */?"), 2, "PK12345"),
            // As long as what is there, but not as the file it is a part of
            (shorter("bytes */3"), 2, "PK12345"),
            // Another file, or another part of it
            (partly("3-8/9", "rest!!"), 2, "PK12345"),
            (partly("0-6/7", "PK12345"), 2, "PK12345"),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let requests = Requests::default();
            tokio::spawn({
                let (requests, ranged, whole) = (requests.clone(), ranged.clone(), whole.clone());
                async move {
                    loop {
                        let (mut socket, _) = listener.accept().await.unwrap();
                        let mut request = [0; 2048];
                        let n = socket.read(&mut request).await.unwrap();
                        let request = String::from_utf8_lossy(&request[..n]).into_owned();
                        let answer = if request.contains("range: bytes=3-") { &ranged } else { &whole };
                        socket.write_all(answer.as_bytes()).await.unwrap();
                        requests.lock().unwrap().push(request);
                    }
                }
            });
            let dir = temp_dir();
            let part = dir.join("T.part");
            std::fs::write(&part, "PK-").unwrap();
            let url = format!("{base}/dls/x");
            let mut options = into_dir(&dir);
            options.resume = Some(Resume { part, url: url.clone(), total: 7 });
            let mirrors = [DownloadMirror { label: "Main Server".into(), url, source_type: SourceType::Direct }];
            let (_cancel, cancelled) = oneshot::channel();
            let offsets = Mutex::new(Vec::new());
            let report = |event| {
                if let DownloadEvent::Started { offset, resume } = event {
                    offsets.lock().unwrap().push((offset, resume.total));
                }
            };
            let client = http_client().unwrap();
            let result = download_from_mirrors(&client, &mirrors, "T", &options, cancelled, &report).await;
            assert_eq!(saved_size(result), 7, "{ranged}");
            assert_eq!(files_in(&dir), [("T/T.cbz".to_string(), expected.as_bytes().to_vec())], "{ranged}");
            assert_eq!(requests.lock().unwrap().len(), requests_made, "{ranged}");
            assert_eq!(*offsets.lock().unwrap(), [(if expected == "PK-rest" { 3 } else { 0 }, 7)]);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// Options that work in `root/stage` or, not staged, in `root/out`
    fn staged_in(root: &Path, staged: bool) -> DownloadOptions {
        let mut options = into_dir(&root.join("out"));
        options.config.use_local_staging = staged;
        options.config.staging_dir = root.join("stage").to_str().unwrap().into();
        options
    }

    /// What is left in both directories, also empty folders
    fn leftovers(root: &Path) -> usize {
        ["out", "stage"].iter().filter_map(|dir| std::fs::read_dir(root.join(dir)).ok()).map(Iterator::count).sum()
    }

    /// Download from a page with a mirror for each of `answers`; also returns the requests to them
    async fn from_mirrors(answers: &[&str], options: &DownloadOptions) -> (Result<Outcome>, Vec<String>) {
        let paths: Vec<String> = (0..answers.len()).map(|n| format!("/m{n}")).collect();
        let links: Vec<String> = paths.iter().map(|path| format!("{{base}}{path}")).collect();
        let links: Vec<(&str, &str)> = links.iter().map(|link| ("Mirror", link.as_str())).collect();
        let page = detail_page(&links);
        let mut routes = vec![("/", page.as_str())];
        routes.extend(paths.iter().map(String::as_str).zip(answers.iter().copied()));
        let (url, requests) = serve_routes(&routes, None).await;
        let (_cancel, cancelled) = oneshot::channel();
        let result = download_comic(&http_client().unwrap(), &url, "T", options, cancelled, &|_| ()).await;
        let requests = requests.lock().unwrap()[1..].to_vec();
        (result, requests)
    }

    /// 3 of 7 bytes, then the connection closes
    const DROPPED: &str = "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 7\r\n\r\nPK-";

    #[tokio::test]
    async fn a_dropped_transfer_goes_on_at_the_next_mirror() {
        let rest = response("206 Partial Content", "Content-Range: bytes 3-6/7\r\n", "rest");
        let other = response("200 OK", "", "PK12345");
        for staged in [false, true] {
            // An error or a web page in between, told by its header, writes nothing
            for (answers, expected) in [
                (vec![DROPPED, &rest], "PK-rest"),
                (vec![DROPPED, "HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n", &rest], "PK-rest"),
                (vec![DROPPED, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\n\r\nhi", &rest], "PK-rest"),
                (vec![DROPPED, &other], "PK12345"),
            ] {
                let root = temp_dir();
                let (result, requests) = from_mirrors(&answers, &staged_in(&root, staged)).await;
                assert_eq!(saved_size(result), 7);
                assert!(!requests[0].contains("range:"));
                assert!(requests[1..].iter().all(|r| r.contains("range: bytes=3-")), "{requests:?}");
                assert_eq!(files_in(&root), [("out/T/T.cbz".to_string(), expected.as_bytes().to_vec())]);
                assert_eq!(leftovers(&root), 1);
                std::fs::remove_dir_all(root).unwrap();
            }
        }
    }

    #[tokio::test]
    async fn a_written_web_page_deletes_the_partial_file() {
        let good = response("200 OK", "", "PK12345");
        for before in [
            // Only told by its first bytes, so it took the place of the partial file
            vec![DROPPED, "HTTP/1.1 200 OK\r\nContent-Length: 15\r\n\r\n<!DOCTYPE html>"],
            vec!["HTTP/1.1 200 OK\r\nContent-Length: 15\r\n\r\n<!DOCTYPE html>"],
            // Also if the connection broke
            vec!["HTTP/1.1 200 OK\r\nContent-Length: 99\r\n\r\n<!DOCTYPE html>"],
        ] {
            let root = temp_dir();
            let answers: Vec<&str> = before.iter().copied().chain([good.as_str()]).collect();
            let (result, requests) = from_mirrors(&answers, &staged_in(&root, true)).await;
            assert_eq!(saved_size(result), 7);
            assert!(!requests.last().unwrap().contains("range:"), "{before:?}");
            assert_eq!(files_in(&root), [("out/T/T.cbz".to_string(), b"PK12345".to_vec())]);
            assert_eq!(leftovers(&root), 1);
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[tokio::test]
    async fn no_partial_file_is_left_when_every_mirror_fails() {
        for staged in [false, true] {
            for last in [DROPPED, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n", ""] {
                let root = temp_dir();
                let (result, _) = from_mirrors(&[DROPPED, last], &staged_in(&root, staged)).await;
                assert!(result.unwrap_err().to_string().starts_with("All 2 mirrors failed"));
                assert_eq!(leftovers(&root), 0, "{last}");
                std::fs::remove_dir_all(root).unwrap();
            }
            // Nor beside the links for a browser
            let root = temp_dir();
            let page = detail_page(&[TWO_MIRRORS[0], ("Mediafire", "https://www.mediafire.com/file/abc")]);
            let (url, _) = serve_routes(&[("/", page.as_str()), ("/one", DROPPED)], None).await;
            let (_cancel, cancelled) = oneshot::channel();
            let options = staged_in(&root, staged);
            let result = download_comic(&http_client().unwrap(), &url, "T", &options, cancelled, &|_| ()).await;
            assert!(matches!(result.unwrap(), Outcome::LinksSaved(_)));
            assert_eq!(leftovers(&root), 1);
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    /// Downloads of each kind that is worked on in its own way: file name and bytes
    fn to_process() -> Vec<(&'static str, Vec<u8>)> {
        let page = crate::cbz::tests::page(64, 64, image::ImageFormat::Jpeg);
        let junk = zip_of(&[("1.jpg", &page), ("Thumbs.db", b"x")]);
        let pack = zip_of(&[("One.cbz", &junk), ("Two.cbz", &junk)]);
        // The last is a zip under another name
        vec![("a.cbz", junk.clone()), ("a.zip", pack), ("a.cbr", junk)]
    }

    #[tokio::test]
    async fn quitting_while_processing_keeps_the_download() {
        for (name, body) in to_process() {
            for (staged, quit) in [(false, true), (true, true), (true, false)] {
                let link = format!("/getcomics.org/dls/{name}");
                let page = detail_page(&[("Download now", &format!("{{base}}{link}"))]);
                let file = attachment(name, &body);
                let (url, _) = serve_routes(&[("/", page.as_bytes()), (&link, &file)], None).await;
                let root = temp_dir();
                let mut options = staged_in(&root, staged);
                options.config.verify_archives = true;
                options.config.strip_junk_files = true;
                let (cancel, cancelled) = oneshot::channel();
                let (cancel, kept) = (Mutex::new(Some(cancel)), Mutex::new(None));
                let report = |event| match event {
                    DownloadEvent::Started { resume, .. } => *kept.lock().unwrap() = Some(resume),
                    DownloadEvent::Extracting { .. } => {
                        options.keep_partial.store(quit, Ordering::Relaxed);
                        drop(cancel.lock().unwrap().take());
                    }
                    _ => {}
                };
                let client = http_client().unwrap();
                let result = download_comic(&client, &url, "T", &options, cancelled, &report).await;
                assert_eq!(result.unwrap(), Outcome::Cancelled);
                if !quit {
                    assert_eq!(leftovers(&root), 0, "{name}");
                    std::fs::remove_dir_all(root).unwrap();
                    continue;
                }
                let resume = kept.into_inner().unwrap().unwrap();
                assert_eq!(std::fs::read(&resume.part).unwrap(), body, "{name}");
                assert_eq!((files_in(&root).len(), resume.staged(&options.config)), (1, Some(true)), "{name}");
                std::fs::remove_dir_all(root).unwrap();
            }
        }
    }

    /// As above, but only once the original has been replaced by what was made of it
    #[test]
    fn quitting_late_in_processing_keeps_the_original() {
        for (name, body) in to_process() {
            for quit in [true, false] {
                let root = temp_dir();
                let mut options = staged_in(&root, true);
                options.config.verify_archives = true;
                options.config.strip_junk_files = true;
                let dir = Staging::create(&options.config.staging_root()).unwrap();
                let (file, part) = (dir.join(name), dir.join("a.part"));
                std::fs::write(&file, &body).unwrap();
                let keep_partial = Arc::new(AtomicBool::new(quit));
                let staging = Staging { path: dir.clone(), keep: false, part: part.clone(), keep_partial };
                let rules = Rules { unzip: true, convert_cbr: true, extractor: None, clean: true, verify: true, spare: None };
                let seen = AtomicBool::new(false);
                let cancelled = || seen.fetch_or(part.exists(), Ordering::Relaxed) || part.exists();
                let result = put_away(&file, &options.config, ("a", "a"), rules, staging, None, cancelled);
                assert!(matches!(result, Err(archive::Failure::Cancelled)), "{name}: {result:?}");
                assert!(seen.into_inner(), "{name}");
                if quit {
                    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "{name}");
                    assert_eq!(std::fs::read(&part).unwrap(), body, "{name}");
                } else {
                    assert_eq!(leftovers(&root), 0, "{name}");
                }
                std::fs::remove_dir_all(root).unwrap();
            }
        }
    }

    #[tokio::test]
    async fn a_whole_partial_file_is_not_downloaded_again() {
        let whole = "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */7\r\nContent-Length: 4\r\n\r\nnope";
        for staged in [false, true] {
            // Without a total the server did not say how much there is
            for total in [7, 0] {
                let root = temp_dir();
                let mut options = staged_in(&root, staged);
                let config = &options.config;
                let dir = Staging::create(&if staged { config.staging_root() } else { config.output_path() }).unwrap();
                let part = dir.join("Saga 1.part");
                std::fs::write(&part, "PK12345").unwrap();
                let (base, requests) = serve_routes(&[("/x", whole)], None).await;
                let url = format!("{base}/x");
                options.resume = Some(Resume { part, url: url.clone(), total });
                let mirrors = [DownloadMirror { label: "Main Server".into(), url, source_type: SourceType::Direct }];
                let (_cancel, cancelled) = oneshot::channel();
                let started = Mutex::new(Vec::new());
                let report = |event| {
                    if let DownloadEvent::Started { resume, offset } = event {
                        started.lock().unwrap().push((offset, resume.total));
                    }
                };
                let client = http_client().unwrap();
                let result = download_from_mirrors(&client, &mirrors, "T", &options, cancelled, &report).await;
                assert_eq!(saved_size(result), 7);
                // Named as before, though this answer has no name
                assert_eq!(files_in(&root), [("out/Saga 1/Saga 1.cbz".to_string(), b"PK12345".to_vec())]);
                assert_eq!((requests.lock().unwrap().len(), leftovers(&root)), (1, 1));
                assert_eq!(*started.lock().unwrap(), [(7, 7)]);
                std::fs::remove_dir_all(root).unwrap();
            }
        }
    }

    #[tokio::test]
    async fn quitting_keeps_the_partial_file_in_staging() {
        for staged in [false, true] {
            let url = serve("HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nPK", true).await;
            let root = temp_dir();
            let mut options = into_dir(&root.join("out"));
            options.config.use_local_staging = staged;
            options.config.staging_dir = root.join("stage").to_str().unwrap().into();
            let (cancel, cancelled) = oneshot::channel();
            let started = Arc::new(Mutex::new(None));
            let task = tokio::spawn({
                let (options, started) = (options.clone(), started.clone());
                async move {
                    let report = |event| {
                        if let DownloadEvent::Started { resume, .. } = event {
                            *started.lock().unwrap() = Some(resume);
                        }
                    };
                    download_comic(&http_client().unwrap(), &url, "T", &options, cancelled, &report).await
                }
            });
            let resume = loop {
                if let Some(resume) = started.lock().unwrap().clone().filter(|r| r.part.exists()) {
                    break resume;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            };
            options.keep_partial.store(true, Ordering::Relaxed);
            drop(cancel);
            assert_eq!(task.await.unwrap().unwrap(), Outcome::Cancelled);
            assert!(resume.part.is_file() && resume.staged(&options.config) == Some(true));

            // A path from elsewhere is never deleted
            let other = root.join("keep.part");
            std::fs::write(&other, "x").unwrap();
            Resume { part: other.clone(), ..resume.clone() }.discard(&options.config);
            assert!(other.exists());
            resume.discard(&options.config);
            assert!(!resume.part.parent().unwrap().exists());
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    /// Returns the result and the files left in the download directory
    async fn download(client: &Client, url: &str) -> (Result<Outcome>, Files) {
        let dir = temp_dir();
        let (_cancel, cancelled) = oneshot::channel();
        let result = download_comic(client, url, "T", &into_dir(&dir), cancelled, &|_| ()).await;
        let files = files_in(&dir);
        std::fs::remove_dir_all(dir).unwrap();
        (result, files)
    }

    /// What was saved, leaving out where
    fn saved_size(result: Result<Outcome>) -> u64 {
        match result.unwrap() {
            Outcome::Saved(saved) => saved.size,
            other => panic!("{other:?}"),
        }
    }

    async fn run(file_response: &str) -> (Result<Outcome>, Files) {
        download(&http_client().unwrap(), &serve(file_response, false).await).await
    }

    #[tokio::test]
    async fn saves_file() {
        let (result, files) = run("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nPK123").await;
        assert_eq!(saved_size(result), 5);
        assert_eq!(files, [("x/x.cbz".to_string(), b"PK123".to_vec())]);
    }

    #[tokio::test]
    async fn tags_a_cbz_and_survives_a_failed_lookup() {
        let zip = zip_of(&[("1.jpg", b"page")]);
        let mut file = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", zip.len()).into_bytes();
        file.extend(&zip);
        for (name, status, tagged) in [("x.cbz", "200 OK", true), ("x.cbz", "429 Slow", false), ("x.cbr", "200 OK", true)] {
            let link = format!("/getcomics.org/dls/{name}");
            let page = detail_page(&[("Download now", &format!("{{base}}{link}"))]);
            let routes = [("/", page.as_bytes()), (link.as_str(), &file)];
            let url = serve_routes(&routes, None).await.0;
            let dir = temp_dir();
            let (vine, _) = comicvine::tests::mock(status).await;
            let mut options = into_dir(&dir);
            options.config.use_local_staging = true;
            options.config.staging_dir = dir.join("staging").to_str().unwrap().into();
            options.tag = Some(Lookup { vine, hint: None, picked: None });
            let (_cancel, cancelled) = oneshot::channel();
            let client = http_client().unwrap();
            let result = download_comic(&client, &url, "Saga #3 (2012)", &options, cancelled, &|_| ()).await;
            let Outcome::Saved(saved) = result.unwrap() else { panic!("not saved") };
            let bytes = std::fs::read(saved.folder.join("x.cbz")).unwrap();
            let has_xml = bytes.windows(13).any(|w| w == b"ComicInfo.xml");
            assert_eq!((has_xml, saved.note.is_none()), (tagged, tagged), "{:?}", saved.note);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[tokio::test]
    async fn rejects_html_and_broken_downloads() {
        for response in [
            "HTTP/1.1 200 OK\r\nContent-Type: Text/HTML; charset=utf-8\r\nContent-Length: 2\r\n\r\nhi",
            "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: 8\r\n\r\n\n <html> ",
            // Connection closes before the promised length
            "HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nPK",
            "HTTP/1.1 500 Oops\r\nContent-Length: 0\r\n\r\n",
        ] {
            let (result, files) = run(response).await;
            assert!(result.is_err(), "{response}");
            assert!(files.is_empty(), "{response} left {files:?}");
        }
    }

    #[tokio::test]
    async fn cancel_removes_partial_file() {
        let url = serve("HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nPK", true).await;
        let dir = temp_dir();
        let (cancel, cancelled) = oneshot::channel();
        let task = tokio::spawn({
            let options = into_dir(&dir);
            async move { download_comic(&http_client().unwrap(), &url, "T", &options, cancelled, &|_| ()).await }
        });
        wait_for_parts(&dir, 1).await;

        drop(cancel);
        assert_eq!(task.await.unwrap().unwrap(), Outcome::Cancelled);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    const TWO_MIRRORS: [(&str, &str); 2] = [("Main Server", "{base}/one"), ("Mirror", "{base}/two")];

    #[tokio::test]
    async fn falls_back_to_next_mirror() {
        let page = detail_page(&TWO_MIRRORS);
        let good = response("200 OK", "", "PK123");
        for bad in [
            response("403 Forbidden", "", ""),
            response("200 OK", "Content-Type: text/html\r\n", "Just a moment..."),
            // Only found to be a web page once it is in the .part file
            response("200 OK", "", "<!DOCTYPE html>"),
            // Cut off, or no response at all
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 50\r\n\r\nPK".into(),
            String::new(),
        ] {
            let routes = [("/", page.as_str()), ("/one", &bad), ("/two", &good)];
            let (url, requests) = serve_routes(&routes, None).await;
            let (result, files) = download(&http_client().unwrap(), &url).await;
            assert_eq!(saved_size(result), 5, "{bad}");
            assert_eq!(files, [("T/T.cbz".to_string(), b"PK123".to_vec())], "{bad}");
            assert_eq!(requests.lock().unwrap().len(), 3);
        }
    }

    #[tokio::test]
    async fn falls_back_after_timeout() {
        let page = detail_page(&TWO_MIRRORS);
        let good = response("200 OK", "", "PK123");
        // No headers at all, then headers and part of the body
        for slow in ["", "HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nPK"] {
            let routes = [("/", page.as_str()), ("/one", slow), ("/two", &good)];
            let (url, _) = serve_routes(&routes, Some("/one")).await;
            let client = Client::builder().read_timeout(Duration::from_millis(300)).build().unwrap();
            let (result, files) = download(&client, &url).await;
            assert_eq!(saved_size(result), 5);
            assert_eq!(files.len(), 1);
        }
    }

    #[tokio::test]
    async fn saves_external_links_when_direct_mirrors_fail() {
        let page = detail_page(&[TWO_MIRRORS[0], TWO_MIRRORS[1], ("Mediafire", "https://www.mediafire.com/file/abc")]);
        let routes =
            [("/", page.as_str()), ("/one", &response("403 Forbidden", "", "")), ("/two", &response("404 Not Found", "", ""))];
        let (url, _) = serve_routes(&routes, None).await;
        let (result, files) = download(&http_client().unwrap(), &url).await;

        let [(name, content)] = &files[..] else { panic!("{files:?}") };
        assert_eq!(name, "T_links.txt");
        assert!(matches!(result.unwrap(), Outcome::LinksSaved(path) if path.ends_with(name)));
        let content = String::from_utf8(content.clone()).unwrap();
        for part in ["Title: T", "Mediafire: https://www.mediafire.com/file/abc", "Main Server: HTTP 403", "Mirror: HTTP 404"] {
            assert!(content.contains(part), "{part} is not in {content}");
        }
    }

    #[tokio::test]
    async fn total_failure_names_every_mirror() {
        let page = detail_page(&TWO_MIRRORS);
        let routes =
            [("/", page.as_str()), ("/one", &response("403 Forbidden", "", "")), ("/two", &response("404 Not Found", "", ""))];
        let (url, _) = serve_routes(&routes, None).await;
        let (result, files) = download(&http_client().unwrap(), &url).await;
        assert_eq!(result.unwrap_err().to_string(), "All 2 mirrors failed (Main Server: HTTP 403; Mirror: HTTP 404)");
        assert!(files.is_empty());

        let (url, _) = serve_routes(&[("/", &detail_page(&[]))], None).await;
        let (result, _) = download(&http_client().unwrap(), &url).await;
        assert!(result.unwrap_err().to_string().contains("No download mirrors"));
    }

    #[tokio::test]
    async fn cancel_stops_fallback() {
        let page = detail_page(&TWO_MIRRORS);
        let routes = [
            ("/", page.as_str()),
            ("/one", "HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nPK"),
            ("/two", &response("200 OK", "", "PK123")),
        ];
        let (url, requests) = serve_routes(&routes, Some("/one")).await;
        let dir = temp_dir();
        let (cancel, cancelled) = oneshot::channel();
        let task = tokio::spawn({
            let options = into_dir(&dir);
            async move { download_comic(&http_client().unwrap(), &url, "T", &options, cancelled, &|_| ()).await }
        });
        wait_for_parts(&dir, 1).await;

        cancel.send(()).unwrap();
        assert_eq!(task.await.unwrap().unwrap(), Outcome::Cancelled);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        assert!(!requests.lock().unwrap().iter().any(|r| r.starts_with("GET /two")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn saves_link_of_unknown_host_behind_redirect() {
        let landing = response("200 OK", "Content-Type: text/html\r\n", "host");
        let (host, _) = serve_routes(&[("/f", &landing)], None).await;
        let other = host.replace("127.0.0.1", "localhost");
        let redirect = response("302 Found", &format!("Location: {other}/f\r\n"), "");
        let page = detail_page(&[("Main Server", "{base}/dls/x")]);
        let (url, _) = serve_routes(&[("/", &page), ("/dls/x", &redirect)], None).await;

        let (result, files) = download(&http_client().unwrap(), &url).await;
        assert!(matches!(result.unwrap(), Outcome::LinksSaved(_)));
        let content = String::from_utf8(files[0].1.clone()).unwrap();
        assert!(content.contains(&format!("Main Server: {other}/f\n")), "{content}");
    }

    /// Pixeldrain's address is pointed at the local server
    #[tokio::test]
    async fn redirects_keep_referer_and_reach_pixeldrain_api() {
        for (api_response, saved) in [
            (response("200 OK", "Content-Disposition: attachment; filename=\"a.cbr\"\r\n", "Rar!"), true),
            (response("403 Forbidden", "", ""), false),
        ] {
            let routes = [
                ("/u/abc", &*response("200 OK", "Content-Type: text/html\r\n", "viewer")),
                ("/api/file/abc?download", &api_response),
            ];
            let (pixeldrain, requests) = serve_routes(&routes, None).await;
            let pixeldrain: SocketAddr = pixeldrain.strip_prefix("http://").unwrap().parse().unwrap();
            let viewer = format!("http://pixeldrain.com:{}/u/abc", pixeldrain.port());
            let redirect = response("302 Found", &format!("Location: {viewer}\r\n"), "");
            let page = detail_page(&[("Main Server", "{base}/dlds/x")]);
            let (url, _) = serve_routes(&[("/", &page), ("/dlds/x", &redirect)], None).await;

            let client = Client::builder().no_proxy().referer(false).resolve("pixeldrain.com", pixeldrain).build().unwrap();
            let (result, files) = download(&client, &url).await;

            let requests = requests.lock().unwrap();
            assert!(requests[1].starts_with("GET /api/file/abc?download "), "{requests:?}");
            // The other host gets the site as Referer, not the redirecting link
            for request in requests.iter() {
                assert!(request.contains("referer: https://getcomics.org/\r\n"), "{request}");
            }
            if saved {
                assert_eq!(saved_size(result), 4);
                assert_eq!(files, [("a/a.cbr".to_string(), b"Rar!".to_vec())]);
            } else {
                assert!(matches!(result.unwrap(), Outcome::LinksSaved(_)));
                let content = String::from_utf8(files[0].1.clone()).unwrap();
                assert!(content.contains(&format!("Main Server: {viewer}\n")), "{content}");
                assert!(content.contains("Main Server: HTTP 403"), "{content}");
            }
        }
    }

    /// A response whose body is a file called `name`
    pub fn attachment(name: &str, body: &[u8]) -> Vec<u8> {
        let head = format!(
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Disposition: attachment; filename=\"{name}\"\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        [head.as_bytes(), body].concat()
    }

    #[test]
    fn folder_name_stays_inside() {
        for (file, folder) in [("Saga 1.cbz", "Saga 1"), ("...cbz", "download"), ("a.b.zip", "a.b")] {
            assert_eq!(folder_name(Path::new(file)), folder);
        }
    }

    #[tokio::test]
    async fn corrupt_zip_falls_back_to_next_mirror() {
        let page = detail_page(&TWO_MIRRORS).into_bytes();
        let bad = attachment("p.zip", b"PK not really");
        let good = attachment("p.zip", &zip_of(&[("One.cbz", b"1"), ("Two.cbz", b"2")]));
        let (url, _) = serve_routes(&[("/", page), ("/one", bad), ("/two", good)], None).await;
        let dir = temp_dir();
        let (_cancel, cancelled) = oneshot::channel();
        let states = Mutex::new(Vec::new());
        let result = download_comic(&http_client().unwrap(), &url, "T", &into_dir(&dir), cancelled, &|event| {
            if let DownloadEvent::Mirror { state, .. } = event {
                states.lock().unwrap().push(state);
            }
        })
        .await;

        let Outcome::Saved(saved) = result.unwrap() else { panic!("not saved") };
        assert_eq!((saved.folder, saved.files), (dir.join("p"), Some(2)));
        assert!(matches!(&states.lock().unwrap()[1], MirrorState::Failed(r) if r.starts_with("corrupt zip")));
        let names: Vec<String> = files_in(&dir).into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["p/One.cbz", "p/Two.cbz"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn cancel_as_unpacking_starts_removes_zip() {
        let page = detail_page(&TWO_MIRRORS[..1]).into_bytes();
        let zip = attachment("p.zip", &zip_of(&[("One.cbz", b"1")]));
        let (url, _) = serve_routes(&[("/", page), ("/one", zip)], None).await;
        let dir = temp_dir();
        let (cancel, cancelled) = oneshot::channel();
        let cancel = Mutex::new(Some(cancel));
        let result = download_comic(&http_client().unwrap(), &url, "T", &into_dir(&dir), cancelled, &|event| {
            if let DownloadEvent::Extracting { .. } = event {
                cancel.lock().unwrap().take().unwrap().send(()).unwrap();
            }
        })
        .await;

        assert_eq!(result.unwrap(), Outcome::Cancelled);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Download `name` holding `body` with these settings
    pub async fn download_with(name: &str, body: &[u8], options: &DownloadOptions) -> Result<Outcome> {
        let page = detail_page(&TWO_MIRRORS[..1]).into_bytes();
        let (url, _) = serve_routes(&[("/", page), ("/one", attachment(name, body))], None).await;
        let (_cancel, cancelled) = oneshot::channel();
        download_comic(&http_client().unwrap(), &url, "Saga #2 (2012)", options, cancelled, &|_| ()).await
    }

    #[tokio::test]
    async fn a_corrupt_archive_fails_before_it_can_be_synced() {
        use crate::cbz::tests::page;
        let jpg = page(64, 64, image::ImageFormat::Jpeg);
        for staged in [false, true] {
            let root = temp_dir();
            let mut options = into_dir(&root.join("out"));
            options.config.use_local_staging = staged;
            options.config.staging_dir = root.join("stage").to_str().unwrap().into();
            options.config.verify_archives = true;
            let cut = zip_of(&[("1.jpg", &jpg[..jpg.len() / 2])]);
            // A good book in the same pack is not let through either
            let pack = zip_of(&[("Good.cbz", &zip_of(&[("1.jpg", &jpg)])), ("Bad.cbz", &cut)]);
            for (name, body) in [("x.cbz", &cut), ("p.zip", &pack), ("t.cbz", &b"PK not really".to_vec())] {
                let error = download_with(name, body, &options).await.unwrap_err().to_string();
                assert!(error.contains("corrupt archive"), "{name}: {error}");
            }
            assert_eq!(files_in(&root), []);
            let good = download_with("x.cbz", &zip_of(&[("1.jpg", &jpg)]), &options).await.unwrap();
            assert!(matches!(good, Outcome::Saved(_)), "{good:?}");
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    /// Download a comic called `name` with `first` on the first mirror and
    /// `second` on the other. Also returns how many requests were made.
    async fn from_two_mirrors(name: &str, first: &[u8], second: &[u8], options: &DownloadOptions) -> (Result<Outcome>, usize) {
        let page = detail_page(&TWO_MIRRORS).into_bytes();
        let routes = [("/", page), ("/one", attachment(name, first)), ("/two", attachment(name, second))];
        let (url, requests) = serve_routes(&routes, None).await;
        let (_cancel, cancelled) = oneshot::channel();
        let result = download_comic(&http_client().unwrap(), &url, "T", options, cancelled, &|_| ()).await;
        let count = requests.lock().unwrap().len();
        (result, count)
    }

    fn verifying(dir: &Path) -> DownloadOptions {
        let mut options = into_dir(dir);
        options.config.verify_archives = true;
        options
    }

    fn saved(result: Result<Outcome>) -> Saved {
        match result.unwrap() {
            Outcome::Saved(saved) => saved,
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_misnamed_rar_or_7z_gets_its_extension_on_the_first_mirror() {
        use crate::container::tests::{rar4_of, rar5_of, seven_zip_of};
        for (body, extension, convert) in [
            (rar5_of(b"pages"), "cbr", false),
            (rar4_of(b"pages"), "cbr", false),
            (seven_zip_of(b"pages"), "cb7", false),
            // Named first, so that conversion finds a .cbr
            (rar5_of(b"pages"), "cbr", true),
        ] {
            let dir = temp_dir();
            let mut options = verifying(&dir);
            options.config.convert_cbr = convert;
            let (result, requests) = from_two_mirrors("x.cbz", &body, b"unused", &options).await;
            let saved = saved(result);
            assert_eq!(requests, 2, "{extension}: the second mirror was asked");
            assert_eq!(saved.paths, [dir.join(format!("x/x.{extension}"))]);
            let note = saved.note.unwrap();
            let expected = if convert { "kept .cbr: no unrar" } else { &format!("saved as .{extension}: it is a ") };
            assert!(note.starts_with(expected), "{note}");
            assert_eq!(files_in(&dir), [(format!("x/x.{extension}"), body)]);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[tokio::test]
    async fn a_zip_named_cbr_is_checked_and_stripped_as_a_cbz() {
        use crate::cbz::tests::page;
        let jpg = page(64, 64, image::ImageFormat::Jpeg);
        let good = zip_of(&[("1.jpg", &jpg), ("Thumbs.db", b"x")]);
        let cut = zip_of(&[("1.jpg", &jpg[..jpg.len() / 2])]);
        let dir = temp_dir();
        let mut options = verifying(&dir);
        options.config.strip_junk_files = true;
        let (result, requests) = from_two_mirrors("x.cbr", &cut, &good, &options).await;
        let saved = saved(result);
        assert_eq!((requests, saved.note), (3, None));
        assert_eq!(saved.paths, [dir.join("x/x.cbz")]);
        let [(name, content)] = &files_in(&dir)[..] else { panic!("{:?}", files_in(&dir)) };
        assert_eq!(name, "x/x.cbz");
        assert!(!content.windows(9).any(|w| w == b"Thumbs.db"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_cut_off_or_unknown_comic_falls_back_to_the_next_mirror() {
        use crate::container::tests::{rar4_of, rar5_of, seven_zip_of};
        let good = rar5_of(b"pages");
        let short = |whole: Vec<u8>| whole[..whole.len() - 10].to_vec();
        for bad in [
            short(rar5_of(b"other")),
            short(rar4_of(b"other")),
            short(seven_zip_of(b"other")),
            b"<!DOCTYPE html><p>busy".to_vec(),
            // An error page that does not start as one
            b"Just a moment...".to_vec(),
        ] {
            // No later check would look at a .cbr
            for name in ["x.cbz", "x.cbr"] {
                let dir = temp_dir();
                let (result, requests) = from_two_mirrors(name, &bad, &good, &verifying(&dir)).await;
                saved(result);
                assert_eq!(requests, 3, "{bad:?}");
                assert_eq!(files_in(&dir), [("x/x.cbr".to_string(), good.clone())], "{bad:?}");
                std::fs::remove_dir_all(dir).unwrap();
            }
        }
    }

    #[tokio::test]
    async fn without_verification_a_comic_is_still_named_by_its_contents() {
        use crate::container::tests::rar5_of;
        let whole = rar5_of(b"pages");
        for (body, expected) in [(&whole[..whole.len() - 10], "x/x.cbr"), (&b"who knows"[..], "x/x.cbz")] {
            let dir = temp_dir();
            let (result, requests) = from_two_mirrors("x.cbz", body, b"unused", &into_dir(&dir)).await;
            saved(result);
            assert_eq!(requests, 2);
            assert_eq!(files_in(&dir), [(expected.to_string(), body.to_vec())]);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[tokio::test]
    async fn a_renamed_comic_never_overwrites() {
        use crate::container::tests::rar5_of;
        let dir = temp_dir();
        let options = verifying(&dir);
        for (content, expected) in [(b"first", "x/x.cbr"), (b"first", "x/x.cbr"), (b"other", "x/x (2).cbr")] {
            let (result, _) = from_two_mirrors("x.cbz", &rar5_of(content), b"unused", &options).await;
            assert_eq!(saved(result).paths, [dir.join(expected)]);
        }
        assert_eq!(files_in(&dir), [("x/x (2).cbr".to_string(), rar5_of(b"other")), ("x/x.cbr".to_string(), rar5_of(b"first"))]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn the_comics_of_a_pack_are_named_by_their_contents() {
        use crate::cbz::tests::page;
        use crate::container::tests::rar5_of;
        let zipped = zip_of(&[("1.jpg", &page(64, 64, image::ImageFormat::Jpeg))]);
        let rar = rar5_of(b"pages");
        // Each of the two "B" takes the other's extension
        let good = zip_of(&[("A.cbz", &rar), ("B.cbr", &zipped), ("B.cbz", &rar)]);
        let bad = zip_of(&[("A.cbz", &rar), ("C.cbz", &rar[..rar.len() - 10])]);
        let dir = temp_dir();
        let (result, requests) = from_two_mirrors("p.zip", &bad, &good, &verifying(&dir)).await;
        let saved = saved(result);
        assert_eq!(requests, 3);
        assert_eq!(saved.paths, [dir.join("p/A.cbr"), dir.join("p/B (2).cbz"), dir.join("p/B.cbr")]);
        assert_eq!(saved.note.as_deref(), Some("saved as .cbr: it is a RAR"));
        let expected = [("p/A.cbr", &rar), ("p/B (2).cbz", &zipped), ("p/B.cbr", &rar)];
        assert_eq!(files_in(&dir), expected.map(|(name, content)| (name.to_string(), content.clone())));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn staging_is_used_only_when_asked() {
        for staged in [false, true] {
            let root = temp_dir();
            let (out, stage) = (root.join("out"), root.join("stage"));
            let mut options = into_dir(&out);
            options.config.use_local_staging = staged;
            options.config.staging_dir = stage.to_str().unwrap().into();
            let zip = zip_of(&[("One.cbz", b"1")]);
            // What the output folder already holds stays
            std::fs::create_dir_all(out.join("p")).unwrap();
            std::fs::write(out.join("p/old.cbz"), "0").unwrap();

            let Outcome::Saved(saved) = download_with("p.zip", &zip, &options).await.unwrap() else { panic!("not saved") };
            assert_eq!((saved.folder, saved.files), (out.join("p"), Some(1)));
            let names: Vec<String> = files_in(&out).into_iter().map(|(name, _)| name).collect();
            assert_eq!(names, ["p/One.cbz", "p/old.cbz"]);
            assert_eq!(stage.exists(), staged);
            if staged {
                assert_eq!(std::fs::read_dir(&stage).unwrap().count(), 0);
            }
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[tokio::test]
    async fn download_follows_naming_settings() {
        let dir = temp_dir();
        let mut options = into_dir(&dir);
        options.config.use_local_staging = true;
        options.config.staging_dir = dir.join("stage").to_str().unwrap().into();
        options.config.group_by_series = true;
        download_with("Saga 002 (Digital) (x-Empire).cbz", b"PK1", &options).await.unwrap();
        options.config.group_by_series = false;
        options.config.clean_filenames = false;
        download_with("Saga 003 (Digital).cbz", b"PK2", &options).await.unwrap();
        options.config.auto_unzip = false;
        download_with("Pack.zip", &zip_of(&[("One.cbz", b"1")]), &options).await.unwrap();
        let names: Vec<String> = files_in(&dir).into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["Pack/Pack.zip", "Saga 003 (Digital)/Saga 003 (Digital).cbz", "Saga/Saga 002.cbz"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn unplaceable_download_leaves_staging() {
        let dir = temp_dir();
        let mut options = into_dir(&dir);
        options.config.use_local_staging = true;
        options.config.staging_dir = dir.join("stage").to_str().unwrap().into();
        // A file where the comic's folder belongs
        std::fs::write(dir.join("x"), "").unwrap();
        let error = download_with("x.cbz", b"PK1", &options).await.unwrap_err();
        assert!(format!("{error:#}").contains("Kept "), "{error:#}");
        let kept = files_in(&dir);
        assert!(kept.iter().any(|(_, content)| content == b"PK1"), "{kept:?} {error:#}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn series_folders_group_issues_by_start_year() {
        let (vine, _) = comicvine::tests::mock("200 OK").await;
        let lookup = Lookup { vine, hint: None, picked: None };
        for title in ["Saga #3 (2012)", "Saga #60 (2022)"] {
            assert_eq!(lookup.folder(title).await.as_deref(), Some("Saga (2012)"), "{title}");
        }
        // No match, or a week of many series
        assert_eq!(lookup.folder("Zzz #1 (2020)").await, None);
        assert_eq!(lookup.folder("Saga Weekly Pack").await, None);
        let (vine, _) = comicvine::tests::mock("500 Oops").await;
        assert_eq!(Lookup { vine, ..lookup.clone() }.folder("Saga #3").await, None);

        // Without a start year, the issue's cover year
        let picked = ComicVineMatch {
            volume_id: 1,
            name: "Saga".into(),
            start_year: None,
            publisher: None,
            issue_count: 0,
            url: String::new(),
            score: 0.0,
        };
        let lookup = Lookup { picked: Some(picked.clone()), ..lookup };
        assert_eq!(lookup.folder("Saga #3 (2015)").await.as_deref(), Some("Saga (2012)"));

        // A saved override beats that too, in the folder and in ComicInfo.xml
        let title = "Saga #3 (2015)";
        let saved = ComicVineMatch { volume_id: 7, name: "Mine".into(), start_year: Some(1999), ..picked };
        lookup.vine.overrides.lock().unwrap().set(&comicvine::parse_title(title), &saved).unwrap();
        assert_eq!(lookup.folder(title).await.as_deref(), Some("Mine (1999)"));
        let mut known = Metadata::default();
        assert!(lookup.xml(title, &mut known).await.unwrap().contains("<Series>Mine</Series>"));
        assert_eq!(known.volume_id, Some(7));
    }

    #[tokio::test]
    async fn downloads_into_the_series_folder() {
        for (staged, status, expected) in
            [(false, "200 OK", "Saga (2012)/x.cbz"), (true, "200 OK", "Saga (2012)/x.cbz"), (true, "500 Oops", "x/x.cbz")]
        {
            let root = temp_dir();
            let out = root.join("out");
            let mut options = into_dir(&out);
            options.config.use_local_staging = staged;
            options.config.staging_dir = root.join("stage").to_str().unwrap().into();
            let (vine, _) = comicvine::tests::mock(status).await;
            options.series = Some(Lookup { vine, hint: None, picked: None });
            download_with("x.cbz", b"PK1", &options).await.unwrap();
            assert_eq!(files_in(&out), [(expected.to_string(), b"PK1".to_vec())]);
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[tokio::test]
    async fn downloads_into_one_folder_at_once_do_not_collide() {
        for staged in [false, true] {
            let root = temp_dir();
            let out = root.join("out");
            let mut options = into_dir(&out);
            options.config.use_local_staging = staged;
            options.config.staging_dir = root.join("stage").to_str().unwrap().into();
            options.folder = Some("Saga (2012)".into());
            // Zips of one name, so partial, zip and unpack directory would all clash
            let (one, open_one) = gated_server("p.zip", &zip_of(&[("One.cbz", b"1")])).await;
            let (two, open_two) = gated_server("p.zip", &zip_of(&[("Two.cbz", b"2")])).await;
            let client = http_client().unwrap();
            let download = |url: String| {
                let (client, options) = (client.clone(), options.clone());
                async move {
                    let (_cancel, cancelled) = oneshot::channel();
                    download_comic(&client, &url, "T", &options, cancelled, &|_| ()).await
                }
            };
            let both_underway = async {
                wait_for_parts(&root, 2).await;
                open_one.send(true).unwrap();
                open_two.send(true).unwrap();
            };
            let (one, two, ()) = tokio::join!(download(one), download(two), both_underway);
            for result in [one, two] {
                assert!(matches!(result.unwrap(), Outcome::Saved(Saved { files: Some(1), .. })));
            }
            // Nothing is left over either
            assert_eq!(
                files_in(&root),
                [("out/Saga (2012)/One.cbz".to_string(), b"1".to_vec()), ("out/Saga (2012)/Two.cbz".to_string(), b"2".to_vec())]
            );
            assert_eq!(std::fs::read_dir(&out).unwrap().count(), 1);
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[tokio::test]
    async fn an_empty_folder_is_the_output_directory() {
        for staged in [false, true] {
            let root = temp_dir();
            let out = root.join("out");
            let mut options = into_dir(&out);
            options.config.use_local_staging = staged;
            options.config.staging_dir = root.join("stage").to_str().unwrap().into();
            options.folder = Some(String::new());
            download_with("a.cbz", b"PK1", &options).await.unwrap();
            download_with("p.zip", &zip_of(&[("b.cbz", b"2")]), &options).await.unwrap();
            let names: Vec<String> = files_in(&out).into_iter().map(|(name, _)| name).collect();
            assert_eq!(names, ["a.cbz", "b.cbz"]);
            std::fs::remove_dir_all(root).unwrap();
        }
    }
}
