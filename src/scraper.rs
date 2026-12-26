use anyhow::{Context, Result};
use regex::Regex;
use reqwest::{Client, StatusCode, Url};
// Use ::scraper to reference the external crate (not our local module)
use ::scraper::{ElementRef, Html, Selector};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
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

/// Get what a comic's detail page offers: one group for most, several for a run
/// in parts or a set of volumes
pub async fn get_download_groups(client: &Client, url: &str) -> Result<Vec<DownloadGroup>> {
    let (status, body) = fetch_page(client, url).await?;
    if !status.is_success() {
        anyhow::bail!("HTTP {} for {}", status, url);
    }
    let groups = parse_groups(&Html::parse_document(&body));
    if groups.is_empty() {
        anyhow::bail!("No download mirrors found on page: {}", url);
    }
    Ok(groups)
}

/// One book of a detail page, or one part of a run, with the links that all lead
/// to the same file
#[derive(Debug, Clone, PartialEq)]
pub struct DownloadGroup {
    /// The heading it is listed under, such as "TPBs", or empty
    pub heading: String,
    /// No other group of the page has the same
    pub title: String,
    pub size: Option<String>,
    /// Best first
    pub mirrors: Vec<DownloadMirror>,
}

impl DownloadGroup {
    /// `Title (size)`, and whether only links for a browser can be saved
    pub fn name(&self) -> String {
        let direct = self.mirrors.iter().any(|m| m.source_type == SourceType::Direct);
        let facts: Vec<&str> = self.size.as_deref().into_iter().chain((!direct).then_some("browser only")).collect();
        match facts.is_empty() {
            true => self.title.clone(),
            false => format!("{} ({})", self.title, facts.join(", ")),
        }
    }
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
    pub groups: Vec<DownloadGroup>,
}

static SIZE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)Size\s*:\s*(\d[\d.,]*\s*[KMGT]B)").unwrap());
static YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Year\s*:\s*(\d{4}(?:\s*[-–]\s*\d{4})?)").unwrap());
/// "(841 MB)" in the title of a list item
static SIZE_LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\s*\(\s*(\d[\d.,]*\s*[KMGT]B)\s*\)").unwrap());
/// Where the facts of a "Language : ... | Year : ... | Size : ..." paragraph begin, after its title
static FACTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(Language|(Image )?Format|Year|Size)\s*:").unwrap());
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
        groups: parse_groups(&document),
        ..ComicDetails::default()
    };
    let Some(content) = select(".post-contents") else { return details };

    let strong = Selector::parse("strong").unwrap();
    let link = Selector::parse("a[href]").unwrap();
    let mut synopsis = Vec::new();
    // The story comes first, then the downloads
    let mut past_story = false;
    for element in content.descendants().filter_map(ElementRef::wrap) {
        match element.value().name() {
            "h2" | "h3" | "h4" => past_story |= plain(element).contains("Download"),
            "p" => {
                let mut text = plain(element);
                if text.starts_with("Notes") {
                    break;
                }
                if is_facts(&text) {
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
            // One with links is among the groups
            "li" if !element.select(&link).any(|a| classify_link(a).is_some()) => {
                let text = plain(element);
                let name = text.split(" : Download").next().unwrap_or_default();
                let name = name.split(" | ").next().unwrap_or_default().trim();
                if !name.is_empty() {
                    details.contained_issues.push(name.to_string());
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

/// Whether a paragraph lists the size and such of a download
fn is_facts(text: &str) -> bool {
    text.contains("Size :") || text.contains("Language :")
}

/// Find what a detail page offers. A list item with a title of its own, a
/// paragraph with the size, and a heading each start a group.
fn parse_groups(document: &Html) -> Vec<DownloadGroup> {
    let find = |selector: &str| document.select(&Selector::parse(selector).unwrap()).next();
    let mut groups = find(".post-contents").map(groups_in).unwrap_or_default();
    if groups.is_empty() {
        groups = groups_in(document.root_element());
    }
    let page = find("h1.post-title").or_else(|| find("h1")).map(plain).filter(|t| !t.is_empty());
    for index in 0..groups.len() {
        let group = &groups[index];
        let title = [&group.title, &group.heading].into_iter().find(|t| !t.is_empty());
        let title = title.or(page.as_ref()).cloned().unwrap_or_else(|| "Download".into());
        // A choice is remembered by its title
        let numbered = (2..).map(|n| format!("{title} ({n})"));
        let mut names = std::iter::once(title.clone()).chain(numbered);
        groups[index].title = names.find(|t| groups[..index].iter().all(|g| g.title != *t)).unwrap_or(title);
    }
    groups
}

fn groups_in(content: ElementRef) -> Vec<DownloadGroup> {
    let group = |heading: &str, title: String, size| DownloadGroup { heading: heading.into(), title, size, mirrors: Vec::new() };
    let mut groups = vec![group("", String::new(), None)];
    // The group of the links outside of titled list items, and those of such items
    let mut block = 0;
    let mut items = HashMap::new();
    let mut heading = String::new();
    let mut seen = HashSet::new();
    for element in content.descendants().filter_map(ElementRef::wrap) {
        match element.value().name() {
            "h2" | "h3" | "h4" => {
                heading = plain(element);
                // These two are on every page
                if heading.contains("Download") || heading.starts_with("The Story") {
                    heading.clear();
                }
                block = groups.len();
                groups.push(group(&heading, String::new(), None));
            }
            "p" => {
                let text = plain(element);
                if is_facts(&text) {
                    let mut title = text[..FACTS.find(&text).map_or(0, |m| m.start())].trim().to_string();
                    let year = YEAR.captures(&text).map(|c| c[1].to_string());
                    if let Some(year) = year.filter(|y| !title.is_empty() && !title.contains(&y[..4])) {
                        title += &format!(" ({year})");
                    }
                    block = groups.len();
                    groups.push(group(&heading, title, SIZE.captures(&text).map(|c| c[1].to_string())));
                }
            }
            "li" => {
                let before = element.descendants().take_while(|n| n.value().as_element().is_none_or(|e| e.name() != "a"));
                let label: String = before.filter_map(|n| n.value().as_text()).map(|t| &**t).collect();
                let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
                let title = SIZE_LABEL.replace(&label, "");
                let title = title.trim().trim_end_matches([':', '|', '-', '–', ' ']);
                if title.contains(char::is_alphanumeric) {
                    items.insert(element.id(), groups.len());
                    groups.push(group(&heading, title.into(), SIZE_LABEL.captures(&label).map(|c| c[1].to_string())));
                }
            }
            // Anyone can post a link in the comments
            "a" if !in_comments(element) => {
                let Some(mirror) = classify_link(element).filter(|m| seen.insert(m.url.clone())) else { continue };
                let index = element.ancestors().find_map(|n| items.get(&n.id())).copied().unwrap_or(block);
                groups[index].mirrors.push(mirror);
            }
            _ => {}
        }
    }
    groups.retain(|g| !g.mirrors.is_empty());
    for group in &mut groups {
        // Stable, so the page order is kept within a tier
        group.mirrors.sort_by_key(|m| match m.source_type {
            SourceType::Direct if m.label == "Main Server" => 0,
            SourceType::Direct => 1,
            SourceType::External => 2,
        });
    }
    groups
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
        let groups: Vec<_> = details.groups.iter().map(|g| (g.title.as_str(), g.mirrors.len())).collect();
        assert_eq!(groups, [("DC COMICS", 1), ("Second Pack", 1)]);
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
        let mut groups = parse_groups(&Html::parse_document(page));
        assert!(groups.len() < 2, "{groups:?}");
        groups.pop().into_iter().flat_map(|g| g.mirrors).map(|m| (m.label, m.url, m.source_type)).collect()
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

    /// Links as (text, URL), with the site's own redirects as `/dls/...`
    fn links(links: &[(&str, &str)]) -> String {
        links.iter().map(|(text, url)| format!("<a href='{url}'><span>{text}</span></a>")).collect::<Vec<_>>().join(" | ")
    }

    fn page(title: &str, contents: &str) -> String {
        format!("<h1 class='post-title'>{title}</h1><section class='post-contents'><h2>The Story – {title}</h2><p>Story.</p>{contents}</section>")
    }

    /// Heading, name and the paths of the direct mirrors, in the order they are tried
    fn groups(page: &str) -> Vec<(String, String, String)> {
        let found = parse_groups(&Html::parse_document(page));
        // The Info pane shows the same as is downloaded
        assert_eq!(parse_details(page).groups, found);
        let direct = |g: &DownloadGroup| {
            let direct = g.mirrors.iter().filter(|m| m.source_type == SourceType::Direct);
            direct.map(|m| m.url.trim_start_matches("https://getcomics.org/dls/").to_string()).collect::<Vec<_>>().join(" ")
        };
        found.iter().map(|g| (g.heading.clone(), g.name(), direct(g))).collect()
    }

    fn group(heading: &str, name: &str, direct: &str) -> (String, String, String) {
        (heading.into(), name.into(), direct.into())
    }

    #[test]
    fn each_part_of_a_run_is_a_group() {
        let batman = page(
            "Batman Vol. 3 #1 – 42 (2016-2018)",
            &format!(
                "<h2>Free DC Comics Download</h2><p><strong>Batman Vol. 3</strong><br><strong>Language :</strong> English | \
                 <strong>Year :</strong> 2016-2018 | <strong>Size :</strong> 1.4 GB</p><a href='https://read.example/x' class='aio-red'>Read Online</a>\
                 <ul><li>Batman #1 – 20 (2016-2017) (810 MB)<strong> :</strong><br>{}</li><li>Batman #21 – 42 (2017-2018) (644 MB) : {}</li></ul>\
                 <p>Notes :</p><ul><li>See the <a href='https://getcomics.info/how-to'>how-to download page</a></li></ul>",
                links(&[("TERABOX", "https://1024terabox.com/a"), ("Mirror Server", "/dls/a2"), ("Main Server", "/dls/a1")]),
                links(&[("Main Server", "/dls/b1"), ("ROOTZ", "https://rootz.so/b")]),
            ),
        );
        let expected =
            [group("", "Batman #1 – 20 (2016-2017) (810 MB)", "a1 a2"), group("", "Batman #21 – 42 (2017-2018) (644 MB)", "b1")];
        assert_eq!(groups(&batman), expected);
        // They are downloads, not what a book contains
        assert_eq!(parse_details(&batman).contained_issues, [""; 0]);
    }

    #[test]
    fn formats_of_one_story_stay_apart() {
        // Saga: the first books have no "Main Server"
        let saga = format!(
            "<ul><li>Saga Book 1 (2014) (841 MB) : {}</li><li>Saga Book 3 (2019) (761 MB) : {}</li></ul>",
            links(&[("Link 1", "/dls/s1"), ("Link 2", "/dls/s2")]),
            links(&[("Main Server", "/dls/s3")]),
        );
        let expected = [group("", "Saga Book 1 (2014) (841 MB)", "s1 s2"), group("", "Saga Book 3 (2019) (761 MB)", "s3")];
        assert_eq!(groups(&page("Saga", &saga)), expected);

        // Birthright: a torrent, the pack, and volumes that are listed twice under a heading
        let birthright = format!(
            "<p>Birthright #1 – 50 + TPBs<br>Language : English | Year : 2014-2021 | Size : 5.2 GB</p>\
             <div><a class='aio-blue' href='https://torrent.example/1'>TORRENT Link</a></div>\
             <ul><li>Birthright #1 – 50 (2014-2021) (2.3 GB) : {}</li></ul>\
             <h3>TPBs</h3><ul><li>Birthright Vol. 9 (2020) (234 MB) : {}</li><li>Birthright Vol. 9 (2020) (629 MB) : {}</li></ul>",
            links(&[("PIXELDRAIN", "/dls/pack"), ("MEGA", "/dls/mega")]),
            links(&[("Main Server", "/dls/v9")]),
            links(&[("PIXELDRAIN", "/dls/v9-hd")]),
        );
        let expected = [
            group("", "Birthright #1 – 50 + TPBs (2014-2021) (5.2 GB, browser only)", ""),
            group("", "Birthright #1 – 50 (2014-2021) (2.3 GB)", "pack"),
            group("TPBs", "Birthright Vol. 9 (2020) (234 MB)", "v9"),
            group("TPBs", "Birthright Vol. 9 (2020) (2) (629 MB)", "v9-hd"),
        ];
        assert_eq!(groups(&page("Birthright", &birthright)), expected);
    }

    #[test]
    fn a_patch_does_not_hide_the_full_pack() {
        let darkness = format!(
            "<p>UPDATE MISSING FILE:</p><ul><li>The Darkness #106 (2012) (66 MB) : {}</li></ul><h2>Free Comics Download</h2>\
             <p>The Darkness #1 – 116<br>Language : English | Year : 2007-2013 | Size : 1.6 GB</p>\
             <div class='aio-button-center'><a class='aio-red' href='/dls/full'>PIXELDRAIN</a></div>\
             <div class='aio-button-center'><a class='aio-blue' href='/dls/mega'>MEGA</a></div>",
            links(&[("Main Server", "/dls/patch")]),
        );
        let expected = [
            group("", "The Darkness #106 (2012) (66 MB)", "patch"),
            group("", "The Darkness #1 – 116 (2007-2013) (1.6 GB)", "full"),
        ];
        assert_eq!(groups(&page("The Darkness", &darkness)), expected);
    }

    #[test]
    fn a_page_of_one_book_is_one_group() {
        let one = "<h2>Free Comics Download</h2><p>Venom War<br>Language : English | Year : 2026 | Size : 1.8 GB</p>\
             <a class='aio-red' href='/dls/a'>DOWNLOAD NOW</a><a class='aio-blue' href='/dls/b'>Mirror</a>\
             <ul><li><a href='/dls/c'>Main Server</a></li></ul>";
        assert_eq!(groups(&page("Venom War (2026)", one)), [group("", "Venom War (2026) (1.8 GB)", "a c b")]);
        // Without any facts, the page gives the name
        assert_eq!(groups(&page("X", "<a class='aio-red' href='/dls/a'>Main Server</a>")), [group("", "X", "a")]);
        // The same link again is no second book
        let twice = "<a href='/dls/a'>Main Server</a><ul><li>Again : <a href='/dls/a'>Main Server</a></li></ul>";
        assert_eq!(groups(&page("X", twice)).len(), 1);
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
