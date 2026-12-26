use anyhow::{Context, Result};
use regex::Regex;
use reqwest::{Client, StatusCode, Url};
// Use ::scraper to reference the external crate (not our local module)
use ::scraper::{ElementRef, Html, Selector};
use serde::Serialize;
use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Duration;
use urlencoding::encode;

const BASE_URL: &str = "https://getcomics.org";
const PAGE_TIMEOUT: Duration = Duration::from_secs(15);

/// A comic result from the search
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ComicResult {
    pub title: String,
    /// As the listing gives them; not every post does
    pub year: Option<String>,
    pub size: Option<String>,
    #[serde(rename = "url")]
    pub page_url: String,
    pub thumbnail_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SourceType {
    /// The app can download it
    Direct,
    /// Needs a browser, so only the link can be saved
    External,
}

/// One download button of a detail page
#[derive(Debug, Clone, PartialEq)]
pub struct DownloadMirror {
    pub label: String,
    pub url: String,
    pub source_type: SourceType,
}

/// Hosts that need a browser: the name on their button, and their domain
const EXTERNAL_HOSTS: [(&str, &str); 13] = [
    ("Mediafire", "mediafire.com"),
    ("Mega", "mega.nz"),
    ("Mega", "mega.co.nz"),
    ("Terabox", "terabox.com"),
    ("Terabox", "1024terabox.com"),
    ("Zippyshare", "zippyshare.com"),
    ("Dropbox", "dropbox.com"),
    ("Google Drive", "drive.google.com"),
    ("Ufile", "ufile.io"),
    ("Userscloud", "userscloud.com"),
    ("Rootz", "rootz.so"),
    ("Vikingfile", "vikingfile.com"),
    ("Datanodes", "datanodes.to"),
];

/// Linked from detail pages, but never a download
const IGNORED_HOSTS: [&str; 11] = [
    "facebook.com",
    "twitter.com",
    "x.com",
    "instagram.com",
    "youtube.com",
    "reddit.com",
    "discord.com",
    "discord.gg",
    "t.me",
    "patreon.com",
    "paypal.com",
];

/// A list of comics that can be paged through
#[derive(Debug, Clone, PartialEq)]
pub enum FeedSource {
    Latest,
    Marvel,
    DC,
    Image,
    Indie,
    Search(String),
}

impl FeedSource {
    /// The feeds of the tab strip, in the order of the number keys
    pub const TABS: [FeedSource; 5] = [Self::Latest, Self::Marvel, Self::DC, Self::Image, Self::Indie];

    pub fn label(&self) -> String {
        match self {
            Self::Latest => "Latest".into(),
            Self::Marvel => "Marvel".into(),
            Self::DC => "DC".into(),
            Self::Image => "Image".into(),
            Self::Indie => "Indie".into(),
            Self::Search(query) => format!("Search: \"{query}\""),
        }
    }

    pub fn url(&self, page: u32) -> String {
        let path = match self {
            Self::Latest => "",
            Self::Marvel => "/cat/marvel",
            Self::DC => "/cat/dc",
            Self::Image => "/tag/image-comics",
            Self::Indie => "/cat/other-comics",
            Self::Search(query) => return format!("{BASE_URL}/page/{page}?s={}", encode(query)),
        };
        match page {
            0 | 1 => format!("{BASE_URL}{path}/"),
            _ => format!("{BASE_URL}{path}/page/{page}/"),
        }
    }
}

/// The comics on one page of a feed, or None past its end. A page of nothing but
/// news has no comics, yet is not the end.
pub async fn fetch_feed(client: &Client, feed: &FeedSource, page: u32) -> Result<Option<Vec<ComicResult>>> {
    let url = feed.url(page);
    let (status, body) = fetch_page(client, &url).await?;
    // The site answers 404 for pages past the last one
    if status == StatusCode::NOT_FOUND && page > 1 {
        return Ok(None);
    }
    if !status.is_success() {
        anyhow::bail!("HTTP {} for {}", status, url);
    }

    let results = parse_search_page(&body);
    // A genuine empty search has this heading; a block page does not
    if results.is_none() && !(matches!(feed, FeedSource::Search(_)) && body.contains("You searched for")) {
        anyhow::bail!("Unexpected page from getcomics.org (blocked, or the site changed)");
    }
    Ok(results)
}

/// Results from one or more pages of a feed
#[derive(Debug, Default)]
pub struct Batch {
    pub comics: Vec<ComicResult>,
    /// The first upstream page not taken
    pub next: u32,
    /// The feed has no more pages
    pub end: bool,
}

/// shortcut: strict filters may leave a page short after this many requests; `n` goes on from there
const MAX_PAGES_PER_BATCH: u32 = 12;

/// Fetch pages from `from` until `need` results that `keep` accepts are there. A
/// comic of `seen` is dropped: new posts push old ones onto the next page.
pub async fn gather<F>(
    from: u32,
    need: usize,
    mut seen: HashSet<String>,
    keep: impl Fn(&ComicResult) -> bool,
    mut fetch: impl FnMut(u32) -> F,
) -> Result<Batch>
where
    F: std::future::Future<Output = Result<Option<Vec<ComicResult>>>>,
{
    let mut batch = Batch { next: from, ..Batch::default() };
    while batch.comics.len() < need && batch.next < from + MAX_PAGES_PER_BATCH {
        let found = match fetch(batch.next).await {
            Ok(found) => found,
            // What is there already is worth showing; the page is asked again later
            Err(_) if !batch.comics.is_empty() => break,
            Err(e) => return Err(e),
        };
        let Some(found) = found else {
            batch.end = true;
            break;
        };
        batch.next += 1;
        batch.comics.extend(found.into_iter().filter(|c| keep(c) && (c.page_url.is_empty() || seen.insert(c.page_url.clone()))));
    }
    Ok(batch)
}

/// Get all download mirrors from a comic's detail page, best first
pub async fn get_download_mirrors(client: &Client, url: &str) -> Result<Vec<DownloadMirror>> {
    let (status, body) = fetch_page(client, url).await?;
    if !status.is_success() {
        anyhow::bail!("HTTP {} for {}", status, url);
    }
    let mirrors = parse_mirrors(&body);
    if mirrors.is_empty() {
        anyhow::bail!("No download mirrors found on page: {}", url);
    }
    Ok(mirrors)
}

/// The download buttons under one heading of a detail page
#[derive(Debug, Clone, PartialEq)]
pub struct DownloadSection {
    pub title: String,
    pub mirrors: Vec<DownloadMirror>,
}

/// What a detail page says about a comic
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ComicDetails {
    pub title: String,
    pub year: Option<String>,
    pub file_size: Option<String>,
    pub language: Option<String>,
    pub format: Option<String>,
    pub synopsis: String,
    /// What a collection or pack holds
    pub contained_issues: Vec<String>,
    pub cover_url: Option<String>,
    pub sections: Vec<DownloadSection>,
}

static SIZE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)Size\s*:\s*(\d[\d.,]*\s*[KMGT]B)").unwrap());
static YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Year\s*:\s*(\d{4}(?:\s*[-–]\s*\d{4})?)").unwrap());
static LANGUAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Language\s*:\s*([^|:]+?)\s*\|").unwrap());
static FORMAT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Format\s*:\s*([A-Za-z0-9]+)").unwrap());
static COLLECTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bcollect(?:s|ing)\b\s*:?\s+(.+)$").unwrap());

pub async fn get_details(client: &Client, url: &str) -> Result<ComicDetails> {
    let (status, body) = fetch_page(client, url).await?;
    if !status.is_success() {
        anyhow::bail!("HTTP {} for {}", status, url);
    }
    let details = parse_details(&body);
    if details.title.is_empty() {
        anyhow::bail!("Unexpected page from getcomics.org (blocked, or the site changed)");
    }
    Ok(details)
}

/// The text of an element, with runs of white space as one space
fn plain(element: ElementRef) -> String {
    element.text().collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse_details(body: &str) -> ComicDetails {
    let document = Html::parse_document(body);
    let select = |selector: &str| document.select(&Selector::parse(selector).unwrap()).next();
    let mut details = ComicDetails {
        title: select("h1.post-title").or_else(|| select("h1")).map(plain).unwrap_or_default(),
        cover_url: select("meta[property='og:image']").and_then(|m| m.value().attr("content")).map(String::from),
        ..ComicDetails::default()
    };
    let Some(content) = select(".post-contents") else { return details };

    let strong = Selector::parse("strong").unwrap();
    let mut synopsis = Vec::new();
    let mut heading = String::new();
    // The story comes first, then the downloads
    let mut past_story = false;
    let mut seen = HashSet::new();
    for element in content.descendants().filter_map(ElementRef::wrap) {
        match element.value().name() {
            "h2" | "h3" | "h4" => {
                heading = plain(element);
                if heading.contains("Download") {
                    past_story = true;
                    heading.clear();
                }
            }
            "p" => {
                let mut text = plain(element);
                if text.starts_with("Notes") {
                    break;
                }
                if text.contains("Size :") || text.contains("Language :") {
                    past_story = true;
                    let field = |regex: &Regex| regex.captures(&text).map(|c| c[1].to_string());
                    details.file_size = details.file_size.or_else(|| field(&SIZE));
                    details.year = details.year.or_else(|| field(&YEAR));
                    details.language = details.language.or_else(|| field(&LANGUAGE));
                    details.format = details.format.or_else(|| field(&FORMAT));
                } else if !past_story {
                    // "<title> : " in bold opens the story
                    let lead = element.select(&strong).next().map(plain).filter(|s| s.ends_with(':'));
                    if let Some(rest) = lead.and_then(|lead| text.strip_prefix(&lead)) {
                        text = rest.trim().to_string();
                    }
                    if !text.is_empty() {
                        synopsis.push(text);
                    }
                }
            }
            "li" => {
                let text = plain(element);
                let name = text.split(" : Download").next().unwrap_or_default();
                let name = name.split(" | ").next().unwrap_or_default().trim();
                if !name.is_empty() {
                    details.contained_issues.push(name.to_string());
                }
            }
            "a" => {
                let Some(mirror) = classify_link(element) else { continue };
                if !seen.insert(mirror.url.clone()) {
                    continue;
                }
                match details.sections.last_mut().filter(|s| s.title == heading) {
                    Some(section) => section.mirrors.push(mirror),
                    None => details.sections.push(DownloadSection { title: heading.clone(), mirrors: vec![mirror] }),
                }
            }
            _ => {}
        }
    }
    if details.contained_issues.is_empty() {
        if let Some(collected) = synopsis.iter().find_map(|p| COLLECTS.captures(p)) {
            details.contained_issues = collected[1].split(',').map(|i| i.trim().to_string()).collect();
        }
    }
    details.synopsis = synopsis.join("\n\n");
    details
}

async fn fetch_page(client: &Client, url: &str) -> Result<(StatusCode, String)> {
    let response = client.get(url).timeout(PAGE_TIMEOUT).send().await.context("Failed to fetch page")?;
    let status = response.status();
    let body = response.text().await.context("Failed to read response body")?;
    Ok((status, body))
}

/// Find all comics on a search results page, or None if it lists no posts at all
fn parse_search_page(body: &str) -> Option<Vec<ComicResult>> {
    let document = Html::parse_document(body);
    let article_sel = Selector::parse("article").unwrap();
    let post_title_sel = Selector::parse("h1.post-title").unwrap();
    let h1_sel = Selector::parse("h1").unwrap();
    let a_sel = Selector::parse("a[href]").unwrap();

    let mut any_post = false;
    let comics = document
        .select(&article_sel)
        .filter_map(|article| {
            // Try h1.post-title first, then fall back to any h1
            let title_el = article.select(&post_title_sel).next().or_else(|| article.select(&h1_sel).next())?;
            let href = title_el.select(&a_sel).next()?.value().attr("href")?;
            any_post = true;
            let text = article.text().collect::<Vec<_>>().join(" ");
            let field = |regex: &Regex| regex.captures(&text).map(|c| c[1].to_string());
            is_comic(article, href).then(|| ComicResult {
                title: title_el.text().collect::<String>().trim().to_string(),
                year: field(&YEAR),
                size: field(&SIZE),
                page_url: href.to_string(),
                thumbnail_url: find_thumbnail(article),
            })
        })
        .collect();
    any_post.then_some(comics)
}

/// Categories, and first parts of a post's path, that hold comics
const COMIC_SECTIONS: [&str; 4] = ["dc", "marvel", "image", "other-comics"];

/// The same for announcements, blog posts and advertising
const OTHER_SECTIONS: [&str; 7] = ["news", "blog", "info", "uncategorized", "announcement", "announcements", "sponsored"];

/// Static pages, which searches find too
const STATIC_PAGES: [&str; 7] = ["support", "how-to-download", "contact", "faq", "dmca", "privacy-policy", "about"];

/// The line under each comic: "Year : 2026 | Size : 70 MB", or "Size : - MB" if the size is not given
static METADATA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bYear\s*:\s*\d{4}|\bSize\s*:[^|:]*\b[KMGT]B\b").unwrap());

/// The last part of a weekly release's path: "2026-12-23-weekly-pack", "2020-03-25-dc-week", and
/// "dc-week-2017-06-14". Not told by `tag-image-week` and the like, which single issues have too
static WEEKLY_SLUG: LazyLock<Regex> = LazyLock::new(|| {
    let date = r"\d{4}-\d{2}-\d{2}";
    let week = "(dc|marvel|image|indie)-week";
    Regex::new(&format!("^({date}-(weekly-pack|{week})|{week}-{date})(-|$)")).unwrap()
});

/// Whether a post of a listing is a comic, and not a week's releases in one. Never judged by its title, and in doubt it is one.
fn is_comic(article: ElementRef, href: &str) -> bool {
    let has_class = |name: &str| article.value().classes().any(|c| c == name);
    let url = Url::parse(BASE_URL).and_then(|base| base.join(href)).ok();
    let path: Vec<&str> =
        url.as_ref().and_then(Url::path_segments).into_iter().flatten().filter(|part| !part.is_empty()).collect();
    if has_class("type-page") || matches!(path[..], [page] if STATIC_PAGES.contains(&page)) {
        return false;
    }
    // Before the metadata, which these have as well
    if path.last().is_some_and(|slug| WEEKLY_SLUG.is_match(slug)) {
        return false;
    }
    // Before the sections: a few real comics are filed under /blog/ only
    if METADATA.is_match(&article.text().collect::<Vec<_>>().join(" ")) {
        return true;
    }
    let section = path.first().copied().unwrap_or_default();
    if OTHER_SECTIONS.contains(&section) {
        return false;
    }
    // The label on the card names one category, the classes name all
    let label_sel = Selector::parse("a.post-category[href]").unwrap();
    let labels: Vec<&str> =
        article.select(&label_sel).filter_map(|a| a.value().attr("href")?.split_once("/cat/")?.1.split('/').next()).collect();
    let in_any = |sections: &[&str]| {
        article
            .value()
            .classes()
            .filter_map(|c| c.strip_prefix("category-"))
            .chain(labels.iter().copied())
            .any(|c| sections.contains(&c))
    };
    COMIC_SECTIONS.contains(&section) || in_any(&COMIC_SECTIONS) || !(has_class("sticky") || in_any(&OTHER_SECTIONS))
}

/// The cover shown in a search result. A lazily loaded image has its real URL in
/// a data attribute, and may have a placeholder in `src`.
fn find_thumbnail(article: ElementRef) -> Option<String> {
    let img_sel = Selector::parse("img").unwrap();
    let base = Url::parse(BASE_URL).ok()?;
    article.select(&img_sel).find_map(|img| {
        ["data-src", "data-lazy-src", "src"]
            .into_iter()
            .filter_map(|name| img.value().attr(name))
            .filter(|src| !src.trim().is_empty())
            .filter_map(|src| base.join(src).ok())
            .find(|url| matches!(url.scheme(), "http" | "https"))
            .map(String::from)
    })
}

/// Find the download links of a detail page: the main server first, then other
/// direct mirrors, then external hosts
fn parse_mirrors(body: &str) -> Vec<DownloadMirror> {
    let document = Html::parse_document(body);
    let a_sel = Selector::parse("a[href]").unwrap();

    let mut mirrors: Vec<DownloadMirror> = document
        .select(&a_sel)
        // Anyone can post a link in the comments
        .filter(|a| !in_comments(*a))
        .filter_map(classify_link)
        .collect();
    // Stable, so the page order is kept within a tier
    mirrors.sort_by_key(|m| match m.source_type {
        SourceType::Direct if m.label == "Main Server" => 0,
        SourceType::Direct => 1,
        SourceType::External => 2,
    });
    let mut seen = HashSet::new();
    mirrors.retain(|m| seen.insert(m.url.clone()));
    mirrors
}

fn in_comments(element: ElementRef) -> bool {
    const CLASSES: [&str; 5] = ["comment", "comment-body", "comment-content", "comment-list", "comments-area"];
    element
        .ancestors()
        .filter_map(ElementRef::wrap)
        .any(|e| e.value().attr("id") == Some("comments") || e.value().classes().any(|c| CLASSES.contains(&c)))
}

/// The mirror a link stands for, or None if it is not a download link.
/// GetComics hides most hosts behind its own redirect links, so the text of the
/// button counts as much as the URL.
fn classify_link(a: ElementRef) -> Option<DownloadMirror> {
    let url = Url::parse(BASE_URL).ok()?.join(a.value().attr("href")?.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?;
    let text = a.text().collect::<String>();
    // Upper case words between single spaces, to match whole words only
    let words = format!("{} {}", a.value().attr("title").unwrap_or(""), text)
        .to_uppercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let words = format!(" {words} ");
    let says = |phrase: &str| words.contains(&format!(" {} ", phrase.to_uppercase()));

    if says("read online") || says("how to download") || IGNORED_HOSTS.iter().any(|d| on_domain(host, d)) {
        return None;
    }

    let external = EXTERNAL_HOSTS
        .iter()
        .find(|(_, domain)| on_domain(host, domain))
        .or_else(|| EXTERNAL_HOSTS.iter().find(|(name, _)| says(name)))
        .map(|(name, _)| *name);
    let pixeldrain_host = on_domain(host, "pixeldrain.com");
    let pixeldrain = pixeldrain_host || says("pixeldrain");
    let main = says("main server") || says("download now");
    let mirror = says("mirror");
    let getcomics = on_domain(host, "getcomics.org");
    let download_path = ["/dls/", "/dlds/", "/download"].iter().any(|p| url.path().starts_with(p));
    let file_server = is_file_server(&url);

    let is_download = if getcomics {
        download_path
    } else {
        let button = a.value().classes().any(|c| c.starts_with("aio-"));
        button || external.is_some() || pixeldrain || file_server || main || mirror
    };
    if !is_download {
        return None;
    }

    let direct = if external.is_some() {
        false
    } else if pixeldrain_host {
        // Albums (`/l/`) have no single file to fetch
        pixeldrain_api_url(&url).is_some() || url.path().starts_with("/api/file/")
    } else {
        pixeldrain || getcomics || file_server || main || mirror
    };
    let label = if let Some(name) = external {
        name.to_string()
    } else if pixeldrain {
        "Pixeldrain".to_string()
    } else if main {
        "Main Server".to_string()
    } else if mirror {
        "Mirror".to_string()
    } else if getcomics || file_server {
        "GetComics".to_string()
    } else {
        Some(text.trim()).filter(|t| !t.is_empty()).unwrap_or(host).to_string()
    };

    Some(DownloadMirror { label, url: url.into(), source_type: if direct { SourceType::Direct } else { SourceType::External } })
}

fn on_domain(host: &str, domain: &str) -> bool {
    host.strip_suffix(domain).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// Whether a URL is on the site's own file servers
pub fn is_file_server(url: &Url) -> bool {
    url.host_str().is_some_and(|host| on_domain(host, "comicfiles.ru"))
}

/// Whether a URL is on a host that a direct download cannot use
pub fn needs_browser(url: &Url) -> bool {
    url.host_str().is_some_and(|host| on_domain(host, "pixeldrain.com") || EXTERNAL_HOSTS.iter().any(|(_, d)| on_domain(host, d)))
}

/// The download URL for a Pixeldrain file page, `/u/<id>`
pub fn pixeldrain_api_url(url: &Url) -> Option<Url> {
    if !on_domain(url.host_str()?, "pixeldrain.com") {
        return None;
    }
    let id = url.path().strip_prefix("/u/")?.trim_end_matches('/');
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    let mut api = url.clone();
    api.set_path(&format!("/api/file/{id}"));
    api.set_query(Some("download"));
    api.set_fragment(None);
    Some(api)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn gathers_pages_until_enough() {
        let comic = |id: u32| ComicResult {
            title: id.to_string(),
            page_url: id.to_string(),
            thumbnail_url: None,
            ..ComicResult::default()
        };
        // Three pages of five, each repeating the last of the one before
        let fetch = |page: u32| async move { Ok((page <= 3).then(|| (page * 4 - 4..=page * 4).map(comic).collect())) };
        let batch = gather(1, 7, HashSet::new(), |_| true, fetch).await.unwrap();
        assert_eq!((batch.comics.len(), batch.next, batch.end), (9, 3, false));
        let batch = gather(1, 99, HashSet::new(), |_| true, fetch).await.unwrap();
        assert_eq!((batch.comics.len(), batch.next, batch.end), (13, 4, true));
        let batch = gather(2, 1, HashSet::from(["4".to_string()]), |c| c.title != "5", fetch).await.unwrap();
        assert_eq!(batch.comics.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["6", "7", "8"]);
        // A filter nothing passes stops at the cap, and a failure keeps what came before
        let endless = |_| async { Ok(Some(vec![comic(0)])) };
        let batch = gather(1, 1, HashSet::new(), |_| false, endless).await.unwrap();
        assert_eq!((batch.next, batch.end), (13, false));
        let failing = |page: u32| async move { (page == 1).then(|| Some(vec![comic(1)])).ok_or_else(|| anyhow::anyhow!("off")) };
        assert_eq!(gather(1, 5, HashSet::new(), |_| true, failing).await.unwrap().next, 2);
        assert!(gather(2, 5, HashSet::new(), |_| true, failing).await.is_err());
    }

    #[test]
    fn builds_feed_urls() {
        use FeedSource::*;
        for (feed, path) in
            [(Latest, ""), (Marvel, "/cat/marvel"), (DC, "/cat/dc"), (Image, "/tag/image-comics"), (Indie, "/cat/other-comics")]
        {
            assert_eq!(feed.url(1), format!("https://getcomics.org{path}/"));
            assert_eq!(feed.url(3), format!("https://getcomics.org{path}/page/3/"));
        }
        assert_eq!(Search("a b".into()).url(3), "https://getcomics.org/page/3?s=a%20b");
    }

    #[test]
    fn parses_details() {
        let details = parse_details(include_str!("../tests/fixtures/details.html"));
        assert_eq!(details.title, "Venom Vol. 1 – Behind the Masque (TPB) (2026)");
        assert_eq!(details.file_size.as_deref(), Some("422 MB"));
        assert_eq!(details.year.as_deref(), Some("2026"));
        assert_eq!(details.language.as_deref(), Some("English"));
        assert_eq!(details.format.as_deref(), Some("JPG"));
        assert!(details.synopsis.starts_with("Together, they are the hero. When"), "{}", details.synopsis);
        assert!(!details.synopsis.contains("Notes"));
        assert_eq!(details.contained_issues, ["Superman #45", "Zatanna #9"]);
        assert!(details.cover_url.unwrap().ends_with("Venom.jpg"));
        let sections: Vec<_> = details.sections.iter().map(|s| (s.title.as_str(), s.mirrors.len())).collect();
        assert_eq!(sections, [("DC COMICS", 1), ("Second Pack", 1)]);
        // Without a list, what it collects stands in
        let tpb = "<h1>T</h1><div class='post-contents'><p>Story. Collects A #1-5, B #2</p></div>";
        assert_eq!(parse_details(tpb).contained_issues, ["A #1-5", "B #2"]);
    }

    #[test]
    fn parses_search_page() {
        let results = parse_search_page(include_str!("../tests/fixtures/search.html"));
        let expected = [
            (
                "Batman – Faces (TPB) (1995)",
                "https://getcomics.org/dc/batman-faces-tpb-1995/",
                Some("https://i0.wp.com/getcomics.org/share/uploads/2026/12/Batman-Faces-TPB-1995.jpg?fit=400%2C617&ssl=1"),
            ),
            ("Batman #16 (2026)", "https://getcomics.org/dc/batman-16-2026/", None),
        ]
        .map(|(title, url, cover)| ComicResult {
            title: title.into(),
            page_url: url.into(),
            thumbnail_url: cover.map(String::from),
            ..ComicResult::default()
        });
        assert_eq!(results.unwrap(), expected);
    }

    /// A post as the site lists it, by its extra classes, path and excerpt
    fn card(classes: &str, path: &str, title: &str, excerpt: &str) -> String {
        format!(
            "<article class='post-1 {classes} status-publish hentry'><div class='post-info'>\
             <h1 class='post-title'><a href='https://getcomics.org{path}'>{title}</a></h1>\
             <p class='post-excerpt'>{excerpt}</p></div></article>"
        )
    }

    fn kept(page: &str) -> Vec<String> {
        parse_search_page(page).expect("a page with posts").into_iter().map(|c| c.title).collect()
    }

    #[test]
    fn reads_the_year_and_size_of_a_card() {
        let of = |excerpt: &str| {
            let comic = parse_search_page(&card("", "/dc/x/", "X", excerpt)).unwrap().remove(0);
            (comic.year, comic.size)
        };
        let some = |text: &str| Some(text.to_string());
        assert_eq!(of("<strong>Year :</strong> 2026 | <strong>Size :</strong> 70 MB"), (some("2026"), some("70 MB")));
        assert_eq!(of("Year : 1995-1996 | Size : - MB"), (some("1995-1996"), None));
        assert_eq!(of("A story"), (None, None));
    }

    /// Markup copied from the site
    #[test]
    fn keeps_only_comics_of_a_listing() {
        let titles = [
            "FCBD 2026 – Comics Giveaway Day 2026",
            "ODB – Oddities, Discord, and B-Sides – Lyrical Ruckus in the City (2024)",
            "A Mischief of Magpies #1 – 2 (2026)",
        ];
        assert_eq!(kept(include_str!("../tests/fixtures/listing.html")), titles);
    }

    #[test]
    fn drops_posts_that_are_no_comics() {
        // Each has one sign only, so that every rule is tested by itself
        let label = "<a class='post-category' href='https://getcomics.org/cat/news/'>News</a>";
        for (classes, path, excerpt) in [
            ("type-page", "/some-page/", ""),
            // Metadata does not make a static page a comic
            ("type-page", "/some-page/", "Year : 2026 | Size : 70 MB"),
            ("type-post", "/support/", ""),
            ("type-post", "/about", ""),
            ("type-post", "/news/a/", ""),
            ("type-post", "/blog/getcomics-is-10-years-old/", ""),
            ("type-post", "/sponsored/a/", "The size: it matters. Best year: this one"),
            ("type-post category-news", "/a/b/", ""),
            ("type-post category-blog", "/a/b/", ""),
            ("type-post category-sponsored", "/a/b/", ""),
            ("type-post", "/a/b/", label),
            ("type-post sticky", "/a/b/", ""),
            // Real: "Our Donation Money is Gone"
            ("type-post category-news category-other-comics", "/news/our-donation-money-is-gone/", ""),
        ] {
            assert_eq!(kept(&card(classes, path, "T", excerpt)), [""; 0], "{classes} {path} {excerpt}");
        }
    }

    /// Classes, paths and titles copied from the site
    #[test]
    fn drops_weekly_releases() {
        let all = "category-dc category-marvel category-other-comics tag-dc-week tag-image-week tag-indie-week tag-marvel-week";
        for (classes, path) in [
            (all, "/other-comics/2026-12-09-weekly-pack/"),
            (all, "/dc/2026-12-09-weekly-pack/"),
            (all, "/marvel/2026-12-09-weekly-pack"),
            ("category-dc tag-dc-week", "/dc/2020-03-25-dc-week/"),
            ("category-marvel tag-marvel-week", "/marvel/2020-03-25-marvel-week/"),
            ("category-other-comics tag-image-week", "/other-comics/2020-03-25-image-week/"),
            ("category-other-comics tag-indie-week", "/other-comics/2020-03-25-indie-week/"),
            // Odd ones
            ("category-dc tag-dc-week", "/dc/dc-week-2017-06-14/"),
            ("category-dc tag-dc-week", "/dc/2015-01-14-dc-week-free-download/"),
            ("category-other-comics tag-indie-week", "/other-comics/2018-08-01-indie-week-2/"),
        ] {
            for excerpt in ["", "<strong>Year : </strong>2026 | <strong>Size :</strong> - MB"] {
                assert_eq!(kept(&card(&format!("type-post {classes}"), path, "T", excerpt)), [""; 0], "{path} {excerpt}");
            }
        }
        for (classes, path, title) in [
            (
                "category-other-comics tag-weekly-world-news",
                "/other-comics/weekly-world-news-1-2026/",
                "Weekly World News #1 (2026)",
            ),
            ("category-dc", "/dc/52-week-1-52-2006-2007/", "52 Week #1 – 52 (2006-2007)"),
            (
                "category-marvel",
                "/marvel/star-wars-weekly-collection-1-171-1978-1983-marvel-uk/",
                "Star Wars Weekly (Collection) #1 – 171 (1978-1983) (Marvel UK)",
            ),
            // A single issue with the tag of a week
            (
                "category-other-comics tag-image-week",
                "/other-comics/bitch-planet-triple-feature-4-2017/",
                "Bitch Planet – Triple Feature #4 (2017)",
            ),
            // Made up: a book, and a title like that of a weekly release
            ("category-dc", "/dc/the-long-week-tpb-2020/", "The Long Week (TPB) (2020)"),
            ("category-dc", "/dc/a/", "2026.12.09 Weekly Pack"),
        ] {
            assert_eq!(kept(&card(&format!("type-post {classes}"), path, title, "")), [title]);
        }
    }

    #[test]
    fn keeps_comics_that_look_like_other_posts() {
        for (classes, path, excerpt) in [
            // No cover, and no or an odd excerpt
            ("type-post category-dc", "/dc/a/", ""),
            ("type-post", "/unknown/a/", ""),
            ("type-post category-new-publisher", "/new-publisher/a/", "Free!"),
            // Also filed as news
            ("type-post category-news category-other-comics", "/a/b/", ""),
            ("type-post category-news", "/other-comics/a/", ""),
            // Pinned
            ("type-post sticky category-marvel", "/a/b/", ""),
            ("type-post sticky", "/marvel/a/", ""),
            ("type-post sticky", "/a/b/", "<strong>Year : </strong>2026"),
            // Filed as a blog post only
            ("type-post category-blog", "/blog/a/", "<strong>Year :</strong>&nbsp;2026 | <strong>Size :</strong> 70 MB"),
            ("type-post category-blog", "/blog/a/", "<strong>Size :</strong> - MB"),
            // The comment count follows without a space
            ("type-post category-blog", "/blog/a/", "<strong>Size :</strong> - MB<a>0</a>"),
            // Only the whole of a path is a static page
            ("type-post", "/marvel/support/", ""),
        ] {
            assert_eq!(kept(&card(classes, path, "T", excerpt)), ["T"], "{classes} {path} {excerpt}");
        }
        for title in ["Discord #1 (2026)", "Daily News", "Blog", "Giveaway", "Support"] {
            assert_eq!(kept(&card("type-post category-marvel", "/marvel/discord-1-2026/", title, "")), [title]);
        }
    }

    #[tokio::test]
    async fn pages_without_comics_are_not_the_end() {
        let news = card("type-post category-news", "/news/a/", "News", "");
        let comic = |n: u32| card("type-post category-dc", &format!("/dc/{n}/"), &n.to_string(), "");
        // Mixed, only news, mixed with a comic pushed on from page 1, then nothing
        let pages = [news.clone() + &comic(1) + &comic(2), news.clone(), comic(2) + &news + &comic(3), String::new()];
        let fetch = |page: u32| {
            let found = parse_search_page(&pages[page as usize - 1]);
            async move { Ok(found) }
        };
        let batch = gather(1, 3, HashSet::new(), |_| true, fetch).await.unwrap();
        assert_eq!(batch.comics.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["1", "2", "3"]);
        assert_eq!((batch.next, batch.end), (4, false));
        let batch = gather(2, 9, HashSet::new(), |_| true, fetch).await.unwrap();
        assert_eq!((batch.comics.len(), batch.next, batch.end), (2, 4, true));
        // A search that finds only such posts ends without results
        let only_news = |page: u32| {
            let found = parse_search_page(if page == 1 { &news } else { "" });
            async move { Ok(found) }
        };
        let batch = gather(1, 9, HashSet::new(), |_| true, only_news).await.unwrap();
        assert_eq!((batch.comics.len(), batch.next, batch.end), (0, 2, true));
        // Nor is a page of weekly releases only, as in a search for "weekly pack"
        let weekly = card("type-post category-dc", "/dc/2026-12-09-weekly-pack/", "2026.12.09 Weekly Pack", "Year : 2026");
        assert_eq!(parse_search_page(&weekly), Some(Vec::new()));
    }

    #[test]
    fn finds_thumbnail_url() {
        let thumbnail = |img: &str| {
            let page = format!("<article>{img}<h1><a href='/x'>T</a></h1></article>");
            parse_search_page(&page).unwrap().remove(0).thumbnail_url
        };
        let found = |url: &str| Some(url.to_string());
        assert_eq!(thumbnail("<img src='https://h/a.jpg'>"), found("https://h/a.jpg"));
        assert_eq!(thumbnail("<img src='https://h/blank.gif' data-src='https://h/a.jpg'>"), found("https://h/a.jpg"));
        assert_eq!(thumbnail("<img src='data:image/gif;base64,AA' data-lazy-src='//h/a.jpg'>"), found("https://h/a.jpg"));
        assert_eq!(thumbnail("<img data-src='' src='/a.jpg'>"), found("https://getcomics.org/a.jpg"));
        assert_eq!(thumbnail("<img src=''><img src='https://h/b.jpg'>"), found("https://h/b.jpg"));
        assert_eq!(thumbnail("<img src='data:image/gif;base64,AA'>"), None);
        assert_eq!(thumbnail(""), None);
    }

    fn summary(page: &str) -> Vec<(String, String, SourceType)> {
        parse_mirrors(page).into_iter().map(|m| (m.label, m.url, m.source_type)).collect()
    }

    #[test]
    fn lists_all_mirrors_direct_first() {
        use SourceType::{Direct, External};
        let expected = [
            ("Main Server", "https://getcomics.org/dls/main", Direct),
            // Same tier, so in page order
            ("Pixeldrain", "https://getcomics.org/dlds/pixel", Direct),
            ("Mirror", "https://getcomics.org/dlds/mirror", Direct),
            ("Mediafire", "https://getcomics.org/dls/mediafire", External),
            ("Mega", "https://mega.nz/file/abc#key", External),
            ("Pixeldrain", "https://pixeldrain.com/l/album", External),
            ("UploadHub", "https://uploadhub.example/f/1", External),
        ]
        .map(|(label, url, kind)| (label.to_string(), url.to_string(), kind));
        assert_eq!(summary(include_str!("../tests/fixtures/detail.html")), expected);
        assert_eq!(summary("<a href='/x'>Other</a><a href='/about'>Download now</a>"), []);
    }

    #[test]
    fn rewrites_only_pixeldrain_file_pages() {
        let api = |url: &str| pixeldrain_api_url(&Url::parse(url).unwrap()).map(String::from);
        assert_eq!(api("https://pixeldrain.com/u/Ab3-_x"), Some("https://pixeldrain.com/api/file/Ab3-_x?download".into()));
        for url in [
            "https://pixeldrain.com/l/Ab3",
            "https://pixeldrain.com/u/",
            "https://pixeldrain.com/u/a/b",
            "https://notpixeldrain.com/u/Ab3",
        ] {
            assert_eq!(api(url), None, "{url}");
        }
        let kind = |url: &str| summary(&format!("<a href='{url}'>x</a>")).remove(0).2;
        assert_eq!(kind("https://pixeldrain.com/u/Ab3"), SourceType::Direct);
        assert_eq!(kind("https://pixeldrain.com/l/Ab3"), SourceType::External);
    }
}
