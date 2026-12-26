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
use crate::scraper::{self, ComicResult, FeedSource};
use anyhow::{Context, Result};
use clap::builder::NonEmptyStringValueParser;
use clap::{Args, Subcommand};
use futures_util::future::BoxFuture;
use reqwest::{Client, Url};
use std::collections::HashSet;
use std::future::Future;
use std::io::{self, IsTerminal, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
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

    /// Print only errors to stderr
    #[arg(short, long)]
    pub quiet: bool,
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

    let mut config = settings()?;
    if let Some(output) = &args.output {
        config.output_dir = config::absolute(output).to_string_lossy().into_owned();
    }
    // Known before anything is downloaded
    let sync_to = args.sync.then(|| Targets::new(&config)).transpose()?;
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
    let mut getter = Getter { client, vine, extractor: Extractor::find(), config, history, quiet: args.quiet };
    getter.run(&targets, sync_to, &mut Stop::on_signals()?, &mut io::stdout()).await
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
        for target in targets {
            let result = match target {
                Ok(url) => self.one(url, stop, out).await.with_context(|| url.clone()),
                Err(text) => Err(anyhow::anyhow!("Not a URL: {text}")),
            };
            if stop.told {
                break;
            }
            match result {
                Ok(id) => done.push(id),
                Err(e) => {
                    failed += 1;
                    say(&format!("Error: {e:#}"));
                }
            }
        }
        let synced = match sync_to {
            Some(sync_to) if !done.is_empty() && !stop.told => tokio::select! {
                synced = sync(&self.config, &sync_to, &mut self.history, Some(&done), self.quiet) => synced,
                // Kills the rsync
                _ = stop.wait() => Ok(()),
            },
            _ => Ok(()),
        };
        if stop.told {
            anyhow::bail!("Interrupted");
        }
        if failed > 0 {
            if let Err(e) = synced {
                say(&format!("Error: {e:#}"));
            }
            anyhow::bail!("{failed} of {} downloads failed", targets.len());
        }
        synced
    }

    /// Download one comic, print its files and return its id in the history
    async fn one(&mut self, url: &str, stop: &mut Stop, out: &mut impl Write) -> Result<u64> {
        let details = tokio::select! {
            details = scraper::get_details(&self.client, url) => details?,
            _ = stop.wait() => anyhow::bail!("Interrupted"),
        };
        let id = self.history.last_id() + 1;
        let output_dir = self.config.output_dir.clone();
        let options = DownloadOptions::new(&self.config, self.vine.clone(), self.extractor, url, output_dir, None);
        let mut task = DownloadTask::queued(id, details.title, url.into(), options.clone(), self.vine.as_ref());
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
    /// All that are set up; an error if none is
    fn new(config: &AppConfig) -> Result<Self> {
        let found = Self { rsync: !config.rsync_destination.trim().is_empty(), komga: config.komga() };
        if !found.rsync && found.komga.is_none() {
            anyhow::bail!(
                "Nothing to sync to: set rsync_destination, or komga_url and komga_api_key, in the Options screen or config.toml"
            );
        }
        Ok(found)
    }
}

/// Send the finished downloads that are not synced yet, of those with an id in `only`
/// if given, then list the Komga library. Goes on after a failure.
async fn sync(config: &AppConfig, to: &Targets, history: &mut History, only: Option<&[u64]>, quiet: bool) -> Result<()> {
    let mut failed = 0;
    let waiting: Vec<DownloadTask> = history
        .entries
        .iter()
        // As in the terminal UI, one cleared from the list is done with
        .filter(|e| to.rsync && e.state == State::Finished && e.sync != SyncState::Synced && !e.cleared_from_ui)
        .filter(|e| only.is_none_or(|ids| ids.contains(&e.id)))
        .map(|e| e.task())
        .collect();
    for mut task in waiting {
        let files = task.saved.as_ref().map(|s| s.paths.clone()).unwrap_or_default();
        if !quiet {
            say(&format!("Syncing {}", column(&task.title)));
        }
        task.sync = match rsync::push(config, task.options.config.output_path(), &files).await {
            Ok(()) => SyncState::Synced,
            Err(why) => {
                failed += 1;
                say(&format!("Error: {}: {why}", column(&task.title)));
                SyncState::Failed(why)
            }
        };
        history.record(&[task], &[]).context("Cannot save the download history")?;
    }
    if let Some((url, key)) = &to.komga {
        match komga::fetch(url, key).await {
            Ok(_) if !quiet => say("Komga library listed"),
            Ok(_) => {}
            Err(why) => {
                failed += 1;
                say(&format!("Error: {why}"));
            }
        }
    }
    if failed > 0 {
        anyhow::bail!("The sync is incomplete");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::tests::files_in;
    use crate::download::tests::{attachment, gated_server, into_dir, serve_routes, temp_dir, wait_for_parts};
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
        Getter { client, vine: None, extractor: None, config, history, quiet: true }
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
    async fn a_failed_sync_is_an_error_and_recorded() {
        let dir = temp_dir();
        let file = attachment("Saga 1.cbz", b"comic");
        let (base, _) = serve_routes(&[("/saga", PAGE.as_bytes()), ("/dls/x", &file)], None).await;
        let mut getter = getter(&dir);
        assert!(Targets::new(&getter.config).is_err());
        // Refused before rsync is run
        getter.config.rsync_destination = getter.config.output_dir.clone();
        let to = Targets::new(&getter.config).unwrap();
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
}
