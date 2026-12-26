//! The subcommands, for pipes, scripts and timers. They never touch the
//! terminal: results go to stdout, everything else to stderr.

use crate::download;
use crate::scraper::{self, ComicResult, FeedSource};
use anyhow::Result;
use clap::builder::NonEmptyStringValueParser;
use clap::{Args, Subcommand};
use std::collections::HashSet;
use std::io::{self, Write};

#[derive(Subcommand, Debug, Clone)]
pub enum Command {
    /// Search getcomics.org and print the results
    ///
    /// Prints a line per comic: title, year, size and URL, separated by tabs. A
    /// year or size that the site does not give is left empty.
    Search(SearchArgs),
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

/// An error makes the exit code non-zero. A reader that has seen enough, such as
/// `head`, is none.
pub async fn run(command: Command) -> Result<()> {
    let result = match command {
        Command::Search(args) => {
            let client = download::http_client()?;
            let feed = FeedSource::Search(args.query.clone());
            search(&args, |page| scraper::fetch_feed(&client, &feed, page), &mut io::stdout()).await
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
    F: std::future::Future<Output = Result<Option<Vec<ComicResult>>>>,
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

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use std::cell::Cell;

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
}
