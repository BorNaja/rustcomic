//! The subcommands, for pipes, scripts and timers. They never touch the
//! terminal: results go to stdout, everything else to stderr.

use crate::archive::Extractor;
use crate::comicvine::{self, ComicVine};
use crate::config::{self, AppConfig};
use crate::download::{self, format_bytes, DownloadEvent, DownloadOptions, DownloadStatus, DownloadTask, MirrorState};
use crate::history::{self, History, State};
use crate::komga;
use crate::overrides::{self, Overrides};
use crate::rsync::{self, SyncState};
use crate::scraper::{self, ComicResult, DownloadGroup, FeedSource};
use anyhow::{Context, Result};
use clap::builder::NonEmptyStringValueParser;
use clap::{Args, Subcommand};
use futures_util::future::BoxFuture;
use reqwest::{Client, Url};
use std::collections::HashSet;
use std::future::Future;
use std::io::{self, IsTerminal, Read, Write};
use std::ops::RangeInclusive;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::oneshot;

#[derive(Subcommand, Debug, Clone)]
pub enum Command {
    /// Search getcomics.org and print the results
    ///
    /// Prints a line per comic: title, year, size and URL, separated by tabs. A
    /// year or size that the site does not give is left empty.
    Search(SearchArgs),

    /// Download comics from their getcomics.org pages
    ///
    /// Works with the saved settings, one comic after the other, and prints the path
    /// of each saved file. Goes on after a failure; the exit code then is not zero.
    Get(GetArgs),

    /// Send the finished downloads not synced yet with rsync, and list the Komga library
    ///
    /// Does what is set up in the Options screen or config.toml, and prints the path of
    /// each file sent. Komga is only asked for its library, as the terminal UI does after
    /// a sync: this checks the server and the key, but does not make it scan for new files.
    Sync(SyncArgs),
}

#[derive(Args, Debug, Clone)]
pub struct SearchArgs {
    /// What to search for
    #[arg(value_parser = NonEmptyStringValueParser::new())]
    pub query: String,

    /// The results page to start from
    #[arg(long, value_name = "N", default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..=1_000_000))]
    pub page: u32,

    /// Print at most this many results, from as many pages as that takes [default: the results of one page]
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    pub limit: Option<u32>,

    /// Print a JSON array of objects
    #[arg(long, conflicts_with = "urls_only")]
    pub json: bool,

    /// Print only the URLs, one per line
    #[arg(short, long)]
    pub urls_only: bool,
}

#[derive(Args, Debug, Clone)]
pub struct GetArgs {
    /// The pages of the comics; `-`, or none in a pipe, reads URLs or `rustcomic search` lines from stdin
    pub urls: Vec<String>,

    /// Download directory for this run [default: the saved one, or ~/Downloads/Comics]
    #[arg(short, long, value_name = "DIR")]
    pub output: Option<String>,

    /// Then sync what was downloaded, with rsync and Komga as far as they are set up
    #[arg(long)]
    pub sync: bool,

    /// Download every book of a page that has several
    #[arg(long, conflicts_with = "pick")]
    pub all: bool,

    /// Download these books of a page that has several, by their numbers, such as 1,3-5. For one URL only
    #[arg(long, value_name = "SPEC")]
    pub pick: Option<Pick>,

    /// Print only errors to stderr
    #[arg(short, long)]
    pub quiet: bool,
}

/// Numbers and ranges from 1 on, as typed for `--pick`
#[derive(Debug, Clone, PartialEq)]
pub struct Pick(Vec<RangeInclusive<usize>>);

impl FromStr for Pick {
    type Err = String;

    fn from_str(spec: &str) -> Result<Self, String> {
        let number = |text: &str| match text.trim().parse() {
            Ok(0) => Err("the books are numbered from 1".to_string()),
            Ok(n) => Ok(n),
            Err(_) => Err(format!("\"{}\" is no number; use numbers and ranges such as 1,3-5", text.trim())),
        };
        let range = |part: &str| {
            let (first, last) = part.split_once('-').unwrap_or((part, part));
            let (first, last) = (number(first)?, number(last)?);
            if first > last {
                return Err(format!("the range {first}-{last} is backwards"));
            }
            Ok(first..=last)
        };
        spec.split(',').map(range).collect::<Result<_, _>>().map(Self)
    }
}

impl Pick {
    /// The places from 0 on that are picked among `count`, each once and in order
    fn of(&self, count: usize) -> Result<Vec<usize>> {
        if let Some(range) = self.0.iter().find(|r| *r.end() > count) {
            let books = if count == 1 { "book" } else { "books" };
            anyhow::bail!("--pick {} is out of range: the page has {count} {books}", range.end());
        }
        Ok((0..count).filter(|i| self.0.iter().any(|r| r.contains(&(i + 1)))).collect())
    }
}

#[derive(Args, Debug, Clone)]
pub struct SyncArgs {
    /// Leave out Komga
    #[arg(long, conflicts_with = "komga_only")]
    pub rsync_only: bool,

    /// Leave out rsync
    #[arg(long)]
    pub komga_only: bool,

    /// Let rsync say whether it could send the files, without sending or deleting any
    #[arg(long)]
    pub dry_run: bool,
}

/// An error makes the exit code non-zero. A reader that has seen enough, such as
/// `head`, is none.
pub async fn run(command: Command) -> Result<()> {
    let result = match command {
        Command::Search(args) => {
            let client = download::http_client()?;
            let feed = FeedSource::Search(args.query.clone());
            search(&args, |page| scraper::fetch_feed(&client, &feed, page), &mut io::stdout()).await
        }
        Command::Get(args) => get(args).await,
        Command::Sync(args) => {
            let config = settings()?;
            let to = Targets::new(&config, args.rsync_only, args.komga_only)?;
            // Komga needs no history, which another instance may have locked
            let mut history = if to.rsync { open_history()? } else { History::default() };
            Sync { config: &config, to: &to, only: None, dry_run: args.dry_run, quiet: false }
                .run(&mut history, &mut io::stdout())
                .await
        }
    };
    match result {
        Err(e) if is_broken_pipe(&e) => Ok(()),
        other => other,
    }
}

fn is_broken_pipe(error: &anyhow::Error) -> bool {
    error.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
}

/// Print to stderr. Unlike `eprintln!`, this does not panic if it is closed.
fn say(message: &str) {
    let _ = writeln!(io::stderr(), "{message}");
}

async fn search<F>(args: &SearchArgs, mut fetch: impl FnMut(u32) -> F, out: &mut impl Write) -> Result<()>
where
    F: Future<Output = Result<Option<Vec<ComicResult>>>>,
{
    let limit = args.limit.map_or(usize::MAX, |n| n as usize);
    // Without a limit, the first page that has any comics
    let need = args.limit.map_or(1, |n| n as usize);
    let (mut page, mut count, mut end) = (args.page, 0, false);
    let mut seen = HashSet::new();
    let mut all = Vec::new();
    while count < need && !end {
        let mut batch = scraper::gather(page, need - count, seen.clone(), |_| true, &mut fetch).await?;
        batch.comics.truncate(limit - count);
        (page, end) = (batch.next, batch.end);
        count += batch.comics.len();
        seen.extend(batch.comics.iter().map(|c| c.page_url.clone()));
        if args.json {
            all.extend(batch.comics);
            continue;
        }
        for comic in &batch.comics {
            let line = if args.urls_only { column(&comic.page_url) } else { tsv(comic) };
            writeln!(out, "{line}")?;
        }
    }
    if args.json {
        writeln!(out, "{}", serde_json::to_string_pretty(&all)?)?;
    }
    out.flush()?;
    if count == 0 {
        say("No results found.");
    }
    Ok(())
}

fn tsv(comic: &ComicResult) -> String {
    let optional = |text: &Option<String>| column(text.as_deref().unwrap_or_default());
    [column(&comic.title), optional(&comic.year), optional(&comic.size), column(&comic.page_url)].join("\t")
}

/// `text` without anything that would end a column or a line, or control a terminal
fn column(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// The saved settings. Unlike the terminal UI, a script must not go on with the
/// defaults if the file is broken.
fn settings() -> Result<AppConfig> {
    let Some(path) = config::path() else { return Ok(AppConfig::default()) };
    let found = config::load(&path).with_context(|| format!("Cannot use {}", config::short(&path)))?;
    Ok(found.unwrap_or_default())
}

/// The history, locked against other instances for as long as it is held
fn open_history() -> Result<History> {
    let Some(path) = history::path() else { return Ok(History::default()) };
    let (history, warning) = History::load(path);
    match warning {
        Some(why) if !history.is_recorded() => anyhow::bail!("{why}"),
        Some(warning) => say(&warning),
        None => {}
    }
    Ok(history)
}

async fn get(args: GetArgs) -> Result<()> {
    let mut stdin = io::stdin();
    let mut piped = String::new();
    if args.urls.is_empty() && stdin.is_terminal() {
        anyhow::bail!("No URLs given, and none piped in");
    }
    if args.urls.is_empty() || args.urls.iter().any(|u| u == "-") {
        let mut bytes = Vec::new();
        stdin.read_to_end(&mut bytes).context("Cannot read stdin")?;
        piped = String::from_utf8_lossy(&bytes).into_owned();
    }
    let targets = targets(&args.urls, &piped);
    if targets.is_empty() {
        say("Nothing to download.");
        return Ok(());
    }
    check_pick(args.pick.as_ref(), targets.len())?;

    let mut config = settings()?;
    if let Some(output) = &args.output {
        config.output_dir = config::absolute(output).to_string_lossy().into_owned();
    }
    // Known before anything is downloaded
    let sync_to = args.sync.then(|| Targets::new(&config, false, false)).transpose()?;
    let client = download::http_client()?;
    let mut vine = ComicVine::new(client.clone());
    vine.cache = comicvine::cache();
    if let Some(path) = overrides::path() {
        let (overrides, warning) = Overrides::load(path);
        vine.overrides = Arc::new(Mutex::new(overrides));
        warning.iter().for_each(|w| say(w));
    }
    let vine = vine.enabled(&config);
    let history = open_history()?;
    let mut getter =
        Getter { client, vine, extractor: Extractor::find(), config, history, all: args.all, pick: args.pick, quiet: args.quiet };
    getter.run(&targets, sync_to, &mut Stop::on_signals()?, &mut io::stdout()).await
}

/// The numbers are those of one page
fn check_pick(pick: Option<&Pick>, urls: usize) -> Result<()> {
    if pick.is_some() && urls > 1 {
        anyhow::bail!("--pick is for the books of one page, but {urls} URLs were given");
    }
    Ok(())
}

/// What a page with several books has, by the numbers for `--pick`
fn listing(groups: &[DownloadGroup]) -> String {
    let mut text = format!("{} books on this page, so none was downloaded:", groups.len());
    let mut heading = "";
    for (index, group) in groups.iter().enumerate() {
        if group.heading != heading {
            heading = &group.heading;
            text += &format!("\n  {}", column(heading));
        }
        text += &format!("\n  {}. {}", index + 1, column(&group.name()));
    }
    text + "\nRun it again with --all, or with --pick and their numbers, such as --pick 1,3-5"
}

/// The URLs asked for, each once, or the text that is none. Without arguments, all
/// are from the lines of `piped`, as are those `-` stands for.
fn targets(given: &[String], piped: &str) -> Vec<Result<String, String>> {
    let all = ["-".to_string()];
    let given = if given.is_empty() { &all } else { given };
    let mut seen = HashSet::new();
    given
        .iter()
        .flat_map(|arg| if arg == "-" { piped.lines().collect() } else { vec![arg.as_str()] })
        .filter(|line| !line.trim().is_empty())
        .map(|line| url_in(line).ok_or_else(|| column(line)))
        .filter(|target| seen.insert(target.clone()))
        .collect()
}

/// A line that is a URL, or the last one among its tab-separated columns
fn url_in(line: &str) -> Option<String> {
    let is_url = |text: &&str| Url::parse(text).is_ok_and(|u| matches!(u.scheme(), "http" | "https"));
    line.rsplit('\t').map(str::trim).find(is_url).map(String::from)
}

/// Told to end, by Ctrl+C or a service manager
struct Stop {
    signal: BoxFuture<'static, ()>,
    told: bool,
}

impl Stop {
    fn new(signal: impl Future<Output = ()> + Send + 'static) -> Self {
        Self { signal: Box::pin(signal), told: false }
    }

    /// The handlers stay in place, so from here on only this ends the program
    fn on_signals() -> io::Result<Self> {
        let (mut interrupt, mut terminate) = (signal(SignalKind::interrupt())?, signal(SignalKind::terminate())?);
        Ok(Self::new(async move {
            tokio::select! {
                _ = interrupt.recv() => {}
                _ = terminate.recv() => {}
            }
        }))
    }

    async fn wait(&mut self) {
        if !self.told {
            self.signal.as_mut().await;
            self.told = true;
        }
    }
}

struct Getter {
    client: Client,
    vine: Option<ComicVine>,
    extractor: Option<Extractor>,
    config: AppConfig,
    history: History,
    /// Which books of a page with several
    all: bool,
    pick: Option<Pick>,
    quiet: bool,
}

impl Getter {
    async fn run(
        &mut self,
        targets: &[Result<String, String>],
        sync_to: Option<Targets>,
        stop: &mut Stop,
        out: &mut impl Write,
    ) -> Result<()> {
        let (mut done, mut failed) = (Vec::new(), 0);
        let mut fail = |e: anyhow::Error| {
            failed += 1;
            say(&format!("Error: {e:#}"));
        };
        'all: for target in targets {
            let url = match target {
                Ok(url) => url,
                Err(text) => {
                    fail(anyhow::anyhow!("Not a URL: {text}"));
                    continue;
                }
            };
            let books = self.books(url, stop).await;
            if stop.told {
                break;
            }
            let books = match books {
                Ok(books) => books,
                Err(e) => {
                    fail(e.context(url.clone()));
                    continue;
                }
            };
            for (title, book) in books {
                let named = |e: anyhow::Error| match &book {
                    Some(book) => e.context(format!("{url}: {}", column(book))),
                    None => e.context(url.clone()),
                };
                let result = self.one(url, title, book.clone(), stop, out).await.map_err(named);
                if stop.told {
                    break 'all;
                }
                match result {
                    Ok(id) => done.push(id),
                    Err(e) => fail(e),
                }
            }
        }
        let synced = match &sync_to {
            Some(to) if !done.is_empty() && !stop.told => {
                let sync = Sync { config: &self.config, to, only: Some(&done), dry_run: false, quiet: self.quiet };
                // The paths are printed already
                let mut unprinted = io::sink();
                tokio::select! {
                    synced = sync.run(&mut self.history, &mut unprinted) => synced,
                    // Kills the rsync
                    _ = stop.wait() => Ok(()),
                }
            }
            _ => Ok(()),
        };
        if stop.told {
            anyhow::bail!("Interrupted");
        }
        if failed > 0 {
            if let Err(e) = synced {
                say(&format!("Error: {e:#}"));
            }
            anyhow::bail!("{failed} of {} downloads failed", failed + done.len());
        }
        synced
    }

    /// What to download from a page: titles, and which book each is if there are
    /// several. An error lists them if none was asked for.
    async fn books(&self, url: &str, stop: &mut Stop) -> Result<Vec<(String, Option<String>)>> {
        let details = tokio::select! {
            details = scraper::get_details(&self.client, url) => details?,
            _ = stop.wait() => anyhow::bail!("Interrupted"),
        };
        let groups = details.groups;
        let picked = match &self.pick {
            // Without any, the download says so
            Some(pick) if !groups.is_empty() => pick.of(groups.len())?,
            _ if groups.len() > 1 && !self.all => anyhow::bail!("{}", listing(&groups)),
            _ => (0..groups.len()).collect(),
        };
        if groups.len() < 2 {
            return Ok(vec![(details.title, None)]);
        }
        Ok(picked.into_iter().map(|i| (groups[i].title.clone(), Some(groups[i].title.clone()))).collect())
    }

    /// Download one comic, print its files and return its id in the history
    async fn one(
        &mut self,
        url: &str,
        title: String,
        book: Option<String>,
        stop: &mut Stop,
        out: &mut impl Write,
    ) -> Result<u64> {
        let id = self.history.last_id() + 1;
        let output_dir = self.config.output_dir.clone();
        let options = DownloadOptions::new(&self.config, self.vine.clone(), self.extractor, url, output_dir, None);
        let options = DownloadOptions { book, ..options };
        let mut task = DownloadTask::queued(id, title, url.into(), options.clone(), self.vine.as_ref());
        task.status = DownloadStatus::Downloading;
        let title = task.title.clone();
        let quiet = self.quiet;
        if !quiet {
            say(&format!("Downloading {}", column(&title)));
        }
        // An error shows again in the last write, below
        let _ = self.history.record(std::slice::from_ref(&task), &[]);

        let state = Mutex::new((task, &mut self.history, 0));
        let report = |event: DownloadEvent| {
            let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
            let (task, history, tenths) = &mut *state;
            if let Some(line) = progress(task, &event, tenths).filter(|_| !quiet) {
                say(&format!("  {line}"));
            }
            let recorded = !matches!(event, DownloadEvent::Progress { .. });
            task.apply(event);
            if recorded {
                let _ = history.record(std::slice::from_ref(task), &[]);
            }
        };
        let (cancel, cancelled) = oneshot::channel();
        let result = {
            let work = download::download_comic(&self.client, url, &title, &options, cancelled, &report);
            tokio::pin!(work);
            tokio::select! {
                result = &mut work => result,
                _ = stop.wait() => {
                    drop(cancel);
                    // It removes its partial file first
                    work.await
                }
            }
        };
        report(DownloadEvent::Finished(result));
        let (task, ..) = state.into_inner().unwrap_or_else(|e| e.into_inner());

        let Some(saved) = task.saved.as_ref().filter(|_| task.status == DownloadStatus::Completed) else {
            anyhow::bail!("{}", task.error.unwrap_or_else(|| "Cancelled".into()));
        };
        if !quiet {
            let note = task.error.as_ref().map(|note| format!(" ({note})")).unwrap_or_default();
            say(&format!("  Saved to {}{note}", config::short(&saved.folder)));
        }
        print_paths(&saved.paths, out)?;
        self.history.record(std::slice::from_ref(&task), &[]).context("Saved, but not recorded in the download history")?;
        Ok(id)
    }
}

/// One path per line. Nobody reading them is no reason to stop downloading.
fn print_paths(paths: &[PathBuf], out: &mut impl Write) -> io::Result<()> {
    let mut lines = Vec::new();
    for path in paths {
        lines.extend_from_slice(path.as_os_str().as_bytes());
        lines.push(b'\n');
    }
    match out.write_all(&lines).and_then(|()| out.flush()) {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        other => other,
    }
}

/// What to say about an event that `task` has not taken in yet. Progress is told in
/// steps of 10%, the last one kept in `tenths`.
fn progress(task: &DownloadTask, event: &DownloadEvent, tenths: &mut u64) -> Option<String> {
    let label = |index: &usize| task.mirrors.get(*index).map_or("Mirror", |(m, _)| m.label.as_str());
    match event {
        DownloadEvent::Mirror { index, state: MirrorState::Trying } => {
            *tenths = 0;
            Some(format!("Trying {}", label(index)))
        }
        DownloadEvent::Mirror { index, state: MirrorState::Failed(why) } => Some(format!("{} failed: {why}", label(index))),
        DownloadEvent::Progress { downloaded, total } => {
            let now = (downloaded * 10).checked_div(*total)?;
            (now > *tenths).then(|| {
                *tenths = now;
                format!("{}% of {}", now * 10, format_bytes(*total))
            })
        }
        DownloadEvent::Extracting { .. } => Some("Processing".into()),
        _ => None,
    }
}

/// Where to sync to
struct Targets {
    rsync: bool,
    /// The URL and the key
    komga: Option<(String, String)>,
}

impl Targets {
    /// All that are set up, or the one asked for; an error if there is none
    fn new(config: &AppConfig, rsync_only: bool, komga_only: bool) -> Result<Self> {
        let rsync = !komga_only && !config.rsync_destination.trim().is_empty();
        let komga = config.komga().filter(|_| !rsync_only);
        if !rsync && komga.is_none() {
            let needed = match (rsync_only, komga_only) {
                (true, _) => "rsync is not set up: set rsync_destination",
                (_, true) => "Komga is not set up: set komga_url and komga_api_key",
                _ => "Nothing to sync to: set rsync_destination, or komga_url and komga_api_key,",
            };
            anyhow::bail!("{needed} in the Options screen or in config.toml");
        }
        Ok(Self { rsync, komga })
    }
}

struct Sync<'a> {
    config: &'a AppConfig,
    to: &'a Targets,
    /// The ids of the downloads to send, instead of all
    only: Option<&'a [u64]>,
    dry_run: bool,
    quiet: bool,
}

impl Sync<'_> {
    /// Send the finished downloads that are not synced yet and print their files, then
    /// list the Komga library. Goes on after a failure.
    async fn run(&self, history: &mut History, out: &mut impl Write) -> Result<()> {
        let note = |message: &str| {
            if !self.quiet {
                say(message);
            }
        };
        let mut failed = false;
        if self.to.rsync {
            let config = if self.dry_run { rsync::dry_run(self.config) } else { self.config.clone() };
            let waiting: Vec<DownloadTask> = history
                .entries
                .iter()
                // As in the terminal UI, one cleared from the list is done with
                .filter(|e| e.state == State::Finished && e.sync != SyncState::Synced && !e.cleared_from_ui)
                .filter(|e| self.only.is_none_or(|ids| ids.contains(&e.id)))
                .map(|e| e.task())
                .collect();
            if waiting.is_empty() {
                note("All downloads are synced");
            }
            for mut task in waiting {
                let title = column(&task.title);
                let files = task.saved.as_ref().map(|s| s.paths.clone()).unwrap_or_default();
                note(&format!("{} {title}", if self.dry_run { "Checking" } else { "Syncing" }));
                task.sync = match rsync::push(&config, task.options.config.output_path(), &files).await {
                    Ok(()) => SyncState::Synced,
                    Err(why) => {
                        failed = true;
                        say(&format!("Error: {title}: {why}"));
                        SyncState::Failed(why)
                    }
                };
                let sent = task.sync == SyncState::Synced;
                if !self.dry_run {
                    history.record(&[task], &[]).context("Cannot save the download history")?;
                }
                if sent {
                    print_paths(&files, out)?;
                }
            }
        }
        if let Some((url, key)) = &self.to.komga {
            match komga::fetch(url, key).await {
                Ok(_) => note("Komga listed its library"),
                Err(why) => {
                    failed = true;
                    say(&format!("Error: {why}"));
                }
            }
        }
        if failed {
            anyhow::bail!("The sync is incomplete");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::tests::files_in;
    use crate::download::tests::{attachment, gated_server, into_dir, serve_routes, temp_dir, wait_for_parts};
    use crate::history::Entry;
    use clap::Parser;
    use std::cell::Cell;
    use std::future::pending;

    fn search_args(args: &[&str]) -> SearchArgs {
        let args = crate::Args::try_parse_from([&["rustcomic", "search", "saga"], args].concat()).unwrap();
        let Some(Command::Search(args)) = args.command else { panic!() };
        args
    }

    fn comic(id: u32) -> ComicResult {
        ComicResult { title: format!("Saga #{id}"), page_url: format!("https://page/{id}"), ..ComicResult::default() }
    }

    /// What a search of three pages of five prints, and how many pages it asked for
    async fn searched(args: &[&str]) -> (String, u32) {
        let (asked, mut out) = (Cell::new(0), Vec::new());
        let fetch = |page: u32| {
            asked.set(asked.get() + 1);
            async move { Ok((page <= 3).then(|| (page * 5 - 4..=page * 5).map(comic).collect())) }
        };
        search(&search_args(args), fetch, &mut out).await.unwrap();
        (String::from_utf8(out).unwrap(), asked.get())
    }

    #[test]
    fn tsv_columns_never_break() {
        let mut comic = ComicResult { title: " Saga\t#1\r\n(2012)\u{1b}[31m ".into(), page_url: "https://p/".into(), ..comic(1) };
        assert_eq!(tsv(&comic), "Saga #1 (2012) [31m\t\t\thttps://p/");
        (comic.year, comic.size) = (Some("2012".into()), Some("70\tMB".into()));
        assert_eq!(tsv(&comic), "Saga #1 (2012) [31m\t2012\t70 MB\thttps://p/");
    }

    #[tokio::test]
    async fn the_limit_decides_how_many_pages_are_fetched() {
        let lines = |(out, asked): (String, u32)| (out.lines().count(), asked);
        assert_eq!(lines(searched(&[]).await), (5, 1));
        assert_eq!(lines(searched(&["--limit", "3"]).await), (3, 1));
        assert_eq!(lines(searched(&["--limit", "7"]).await), (7, 2));
        assert_eq!(lines(searched(&["--limit", "99"]).await), (15, 4));
        assert_eq!(searched(&["-u", "--page", "3", "--limit", "1"]).await.0, "https://page/11\n");
        assert_eq!(searched(&["--page", "9"]).await.0, "");
    }

    #[tokio::test]
    async fn json_is_one_array() {
        let (out, _) = searched(&["--json", "--limit", "6"]).await;
        let found: Vec<serde_json::Value> = serde_json::from_str(&out).unwrap();
        assert_eq!(found.len(), 6);
        let first = serde_json::json!({
            "title": "Saga #1", "year": null, "size": null, "url": "https://page/1", "thumbnail_url": null
        });
        assert_eq!(found[0], first);
        assert_eq!(searched(&["--json", "--page", "9"]).await.0, "[]\n");
    }

    #[tokio::test]
    async fn a_closed_pipe_ends_the_search_quietly() {
        let (reader, mut writer) = io::pipe().unwrap();
        drop(reader);
        let fetch = |_| async { Ok(Some(vec![comic(1)])) };
        let error = search(&search_args(&[]), fetch, &mut writer).await.unwrap_err();
        assert!(is_broken_pipe(&error));
        assert!(!is_broken_pipe(&anyhow::anyhow!("HTTP 500")));
    }

    #[test]
    fn urls_come_from_arguments_and_lines_each_once() {
        let of = |given: &[&str], piped: &str| {
            let given: Vec<String> = given.iter().map(|s| s.to_string()).collect();
            targets(&given, piped)
        };
        let ok = |url: &str| Ok(url.to_string());
        let piped = "\n  https://p/1  \r\nSaga #2 (2012)\t2012\t70 MB\thttps://p/2\n\t\nhttp://p/3\nhttps://p/1\n";
        assert_eq!(of(&[], piped), [ok("https://p/1"), ok("https://p/2"), ok("http://p/3")]);
        assert_eq!(of(&["-"], piped).len(), 3);
        assert_eq!(of(&["https://p/9", "-"], piped).len(), 4);
        // Not read unless asked for
        assert_eq!(of(&["https://p/9", "https://p/9"], piped), [ok("https://p/9")]);
        // Titles may look like URLs, and columns may be empty or missing
        assert_eq!(of(&[], "http://title\t\t\thttps://p/1"), [ok("https://p/1")]);
        assert_eq!(of(&[], "Saga\t2012\nfile:///etc/passwd"), [Err("Saga 2012".into()), Err("file:///etc/passwd".into())]);
        assert!(of(&[], " \n\n").is_empty());
    }

    fn getter(dir: &std::path::Path) -> Getter {
        let config = into_dir(&dir.join("out")).config;
        let (history, _) = History::load(dir.join("history.json"));
        let client = download::http_client().unwrap();
        Getter { client, vine: None, extractor: None, config, history, all: false, pick: None, quiet: true }
    }

    const PAGE: &str = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n\
        <h1 class='post-title'>Saga #1 (2012)</h1><a class='aio-red' href='{base}/dls/x'>Download now</a>";

    #[tokio::test]
    async fn a_failed_download_does_not_stop_the_others() {
        let dir = temp_dir();
        let file = attachment("Saga 1.cbz", b"comic");
        let (base, _) = serve_routes(&[("/saga", PAGE.as_bytes()), ("/dls/x", &file)], None).await;
        let targets = [Err("junk".into()), Ok(format!("{base}/missing")), Ok(format!("{base}/saga"))];
        let (mut getter, mut out, mut stop) = (getter(&dir), Vec::new(), Stop::new(pending()));
        let error = getter.run(&targets, None, &mut stop, &mut out).await.unwrap_err();
        assert_eq!(error.to_string(), "2 of 3 downloads failed");

        let printed = String::from_utf8(out).unwrap();
        assert_eq!(std::fs::read(printed.strip_suffix('\n').unwrap()).unwrap(), b"comic");
        drop(getter);
        let (history, _) = History::load(dir.join("history.json"));
        let [entry] = &history.entries[..] else { panic!("{:?}", history.entries) };
        assert_eq!((entry.id, entry.state, entry.title.as_str()), (1, State::Finished, "Saga #1 (2012)"));
        assert_eq!((entry.meta.issue.as_deref(), &entry.sync), (Some("1"), &SyncState::None));

        drop(history);
        // All well, although nobody reads the paths. The other entry stays.
        let mut getter = self::getter(&dir);
        let (reader, mut writer) = io::pipe().unwrap();
        drop(reader);
        getter.run(&targets[2..], None, &mut stop, &mut writer).await.unwrap();
        assert_eq!(getter.history.entries.iter().map(|e| e.id).collect::<Vec<_>>(), [1, 2]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn several_books_are_listed_until_some_are_asked_for() {
        let dir = temp_dir();
        let url = download::tests::two_books(false).await;
        let mut getter = getter(&dir);
        let mut stop = Stop::new(pending());
        let targets = [Ok(url.clone())];

        let mut out = Vec::new();
        let error = getter.run(&targets, None, &mut stop, &mut out).await.unwrap_err();
        assert_eq!((error.to_string().as_str(), out.len()), ("1 of 1 downloads failed", 0));
        assert!(getter.history.entries.is_empty() && !dir.join("out").exists());
        // What `run` says on stderr
        let listed = getter.books(&url, &mut stop).await.unwrap_err().to_string();
        assert!(listed.contains("\n  1. Saga Book 1 (2014) (841 MB)\n  2. Saga Book 3 (2019) (761 MB)\n"), "{listed}");
        assert!(listed.contains("--all") && listed.contains("--pick"), "{listed}");

        let contents = |out: &[u8]| -> Vec<Vec<u8>> {
            std::str::from_utf8(out).unwrap().lines().map(|path| std::fs::read(path).unwrap()).collect()
        };
        getter.pick = Some("2".parse().unwrap());
        getter.run(&targets, None, &mut stop, &mut out).await.unwrap();
        assert_eq!(contents(&out), [b"three"]);
        getter.pick = Some("2-3".parse().unwrap());
        assert!(getter.books(&url, &mut stop).await.unwrap_err().to_string().contains("the page has 2 books"));

        (getter.pick, getter.all) = (None, true);
        out.clear();
        getter.run(&targets, None, &mut stop, &mut out).await.unwrap();
        assert_eq!(contents(&out), [b"one".to_vec(), b"three".to_vec()]);
        let entries: Vec<_> = getter.history.entries.iter().map(|e| (e.id, e.book.as_deref().unwrap())).collect();
        assert_eq!(entries, [(1, "Saga Book 3 (2019)"), (2, "Saga Book 1 (2014)"), (3, "Saga Book 3 (2019)")]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn picks_are_numbers_and_ranges() {
        let pick = |spec: &str| spec.parse::<Pick>();
        assert_eq!(pick("1,3-5").unwrap().of(6).unwrap(), [0, 2, 3, 4]);
        // Each once, in the order of the page
        assert_eq!(pick(" 4 , 2-3,3 ").unwrap().of(4).unwrap(), [1, 2, 3]);
        assert_eq!(pick("1").unwrap().of(1).unwrap(), [0]);
        for spec in ["", ",", "1,", "0", "0-2", "3-1", "a", "1-", "-1", "1-2-3", "1.5"] {
            assert!(pick(spec).is_err(), "{spec}");
        }
        for spec in ["3", "1-3", "1-18446744073709551615"] {
            assert!(pick(spec).unwrap().of(2).is_err(), "{spec}");
        }
        let one = pick("1").unwrap();
        assert!(check_pick(Some(&one), 1).is_ok() && check_pick(None, 2).is_ok());
        assert!(check_pick(Some(&one), 2).unwrap_err().to_string().contains("2 URLs"));
        let parse = |args: &[&str]| crate::Args::try_parse_from([&["x", "get", "u"], args].concat());
        assert!(parse(&["--all"]).is_ok() && parse(&["--pick", "1,3-5"]).is_ok());
        assert!(parse(&["--all", "--pick", "1"]).is_err() && parse(&["--pick", "x"]).is_err());
    }

    #[tokio::test]
    async fn a_failed_sync_is_an_error_and_recorded() {
        let dir = temp_dir();
        let file = attachment("Saga 1.cbz", b"comic");
        let (base, _) = serve_routes(&[("/saga", PAGE.as_bytes()), ("/dls/x", &file)], None).await;
        let mut getter = getter(&dir);
        assert!(Targets::new(&getter.config, false, false).is_err());
        // Refused before rsync is run
        getter.config.rsync_destination = getter.config.output_dir.clone();
        let to = Targets::new(&getter.config, false, false).unwrap();
        let mut stop = Stop::new(pending());
        assert!(getter.run(&[Ok(format!("{base}/saga"))], Some(to), &mut stop, &mut Vec::new()).await.is_err());
        let entry = &getter.history.entries[0];
        assert_eq!(entry.state, State::Finished);
        assert_eq!(entry.sync, SyncState::Failed("The rsync destination is the download directory".into()));
        assert!(entry.files[0].is_file() && entry.destination == getter.config.output_dir);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn stopping_removes_the_partial_file() {
        let dir = temp_dir();
        // The page of `gated_server` has no title, so only its file is used
        let (gated, _gate) = gated_server("Saga 1.cbz", &[b'x'; 4096]).await;
        let page = PAGE.replace("{base}", &gated);
        let (base, _) = serve_routes(&[("/saga", page)], None).await;
        let watched = dir.clone();
        let mut stop = Stop::new(async move { wait_for_parts(&watched, 1).await });
        let mut getter = getter(&dir);
        let targets = [Ok(format!("{base}/saga")), Ok(format!("{base}/never"))];
        let mut out = Vec::new();
        let result = getter.run(&targets, None, &mut stop, &mut out).await;
        assert_eq!(result.unwrap_err().to_string(), "Interrupted");
        assert_eq!(getter.history.entries.iter().map(|e| e.state).collect::<Vec<_>>(), [State::Cancelled]);
        assert!(out.is_empty() && files_in(&dir).iter().all(|(name, _)| name.starts_with("history")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn sync_reaches_what_is_set_up_and_a_dry_run_records_nothing() {
        let mut config = AppConfig::default();
        let error = |config: &AppConfig, rsync, komga| Targets::new(config, rsync, komga).err().map(|e| e.to_string());
        assert!(error(&config, false, false).unwrap().starts_with("Nothing to sync to"));
        config.rsync_destination = "host:/c".into();
        assert!(error(&config, false, true).unwrap().starts_with("Komga is not set up"));
        assert_eq!(error(&config, true, false), None);
        let (url, _) = crate::komga::tests::mock("200 OK").await;
        (config.rsync_destination, config.komga_url, config.komga_api_key) = (String::new(), Some(url), Some("key".into()));
        assert!(error(&config, true, false).unwrap().starts_with("rsync is not set up"));
        fn sync<'a>(config: &'a AppConfig, to: &'a Targets, dry_run: bool) -> Sync<'a> {
            Sync { config, to, only: None, dry_run, quiet: true }
        }
        let to = Targets::new(&config, false, false).unwrap();
        sync(&config, &to, false).run(&mut History::default(), &mut Vec::new()).await.unwrap();
        let (url, _) = crate::komga::tests::mock("401 Unauthorized").await;
        let to = Targets { rsync: false, komga: Some((url, "key".into())) };
        assert!(sync(&config, &to, false).run(&mut History::default(), &mut Vec::new()).await.is_err());

        // Only the first is finished, shown and not synced. Its file is gone, so rsync is not run.
        let dir = temp_dir();
        let (mut history, _) = History::load(dir.join("history.json"));
        for (id, state, sync, cleared_from_ui) in [
            (1, State::Finished, SyncState::None, false),
            (2, State::Finished, SyncState::Synced, false),
            (3, State::Finished, SyncState::None, true),
            (4, State::Failed, SyncState::None, false),
        ] {
            let folder = Some(PathBuf::from("/gone"));
            history.entries.push(Entry { id, state, sync, cleared_from_ui, folder, ..Entry::default() });
        }
        config.rsync_destination = "host:/c".into();
        let to = Targets::new(&config, true, false).unwrap();
        let states = |history: &History| history.entries.iter().map(|e| e.sync.clone()).collect::<Vec<_>>();
        let before = states(&history);
        let mut out = Vec::new();
        assert!(sync(&config, &to, true).run(&mut history, &mut out).await.is_err());
        assert_eq!(states(&history), before);
        assert!(sync(&config, &to, false).run(&mut history, &mut out).await.is_err());
        let gone = SyncState::Failed("The local files are gone".into());
        assert_eq!(states(&history), [gone, SyncState::Synced, SyncState::None, SyncState::None]);
        assert!(out.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bare_flags_open_the_terminal_ui_and_subcommands_have_their_own() {
        let parse = |args: &[&str]| crate::Args::try_parse_from([&["rustcomic"], args].concat());
        assert!(parse(&[]).unwrap().command.is_none());
        let all = ["-q", "batman", "-d", "2023", "-o", "/c", "--min", "5", "--max", "10"];
        let bare = parse(&all).unwrap();
        assert!(bare.command.is_none());
        assert_eq!((bare.query.as_deref(), bare.output.as_deref()), (Some("batman"), Some("/c")));
        assert_eq!((bare.date, bare.min, bare.max), (Some(2023), Some(5), Some(10)));
        // Even a search for the name of a subcommand
        assert!(parse(&["--query", "sync"]).unwrap().command.is_none());

        let Some(Command::Search(search)) = parse(&["search", "saga"]).unwrap().command else { panic!() };
        assert_eq!(
            (search.query.as_str(), search.page, search.limit, search.json, search.urls_only),
            ("saga", 1, None, false, false)
        );
        let Some(Command::Get(get)) = parse(&["get", "-q", "-o", "/c", "--sync", "-", "https://p/"]).unwrap().command else {
            panic!()
        };
        assert_eq!((get.urls.len(), get.output.as_deref(), get.sync, get.quiet), (2, Some("/c"), true, true));
        let Some(Command::Sync(sync)) = parse(&["sync", "--komga-only"]).unwrap().command else { panic!() };
        assert_eq!((sync.rsync_only, sync.komga_only, sync.dry_run), (false, true, false));

        for wrong in [
            &["search"][..],
            &["search", ""],
            &["search", "x", "--page", "0"],
            &["search", "x", "--limit", "0"],
            &["search", "x", "--json", "-u"],
            &["sync", "--rsync-only", "--komga-only"],
            // Would be ignored
            &["-o", "/c", "get", "https://p/"],
            &["unknown"],
        ] {
            assert!(parse(wrong).is_err(), "{wrong:?}");
        }
    }
}
