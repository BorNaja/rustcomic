use anyhow::{Context, Result};
use reqwest::{Client, StatusCode, Url};
// Use ::scraper to reference the external crate (not our local module)
use ::scraper::{ElementRef, Html, Selector};
use std::collections::HashSet;
use std::time::Duration;
use urlencoding::encode;

const BASE_URL: &str = "https://getcomics.org";
const PAGE_TIMEOUT: Duration = Duration::from_secs(15);

/// A comic result from the search
#[derive(Debug, Clone, PartialEq)]
pub struct ComicResult {
    pub title: String,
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

/// Search getcomics.org and return one page of results.
/// An empty list means there are no (more) results.
pub async fn search_comics(client: &Client, query: &str, page: u32) -> Result<Vec<ComicResult>> {
    let url = format!("{}/page/{}?s={}", BASE_URL, page, encode(query));
    let (status, body) = fetch_page(client, &url).await?;

    // The site answers 404 for pages past the last one
    if status == StatusCode::NOT_FOUND && page > 1 {
        return Ok(Vec::new());
    }
    if !status.is_success() {
        anyhow::bail!("HTTP {} for {}", status, url);
    }

    let results = parse_search_page(&body);
    // A genuine empty result page still has this heading; a block page does not
    if results.is_empty() && !body.contains("You searched for") {
        anyhow::bail!("Unexpected page from getcomics.org (blocked, or the site changed)");
    }
    Ok(results)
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

async fn fetch_page(client: &Client, url: &str) -> Result<(StatusCode, String)> {
    let response = client
        .get(url)
        .timeout(PAGE_TIMEOUT)
        .send()
        .await
        .context("Failed to fetch page")?;
    let status = response.status();
    let body = response.text().await.context("Failed to read response body")?;
    Ok((status, body))
}

/// Find all comics on a search results page
fn parse_search_page(body: &str) -> Vec<ComicResult> {
    let document = Html::parse_document(body);
    let article_sel = Selector::parse("article").unwrap();
    let post_title_sel = Selector::parse("h1.post-title").unwrap();
    let h1_sel = Selector::parse("h1").unwrap();
    let a_sel = Selector::parse("a[href]").unwrap();

    document
        .select(&article_sel)
        .filter_map(|article| {
            // Try h1.post-title first, then fall back to any h1
            let title_el = article
                .select(&post_title_sel)
                .next()
                .or_else(|| article.select(&h1_sel).next())?;
            let href = title_el.select(&a_sel).next()?.value().attr("href")?;
            Some(ComicResult {
                title: title_el.text().collect::<String>().trim().to_string(),
                page_url: href.to_string(),
                thumbnail_url: find_thumbnail(article),
            })
        })
        .collect()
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
    element.ancestors().filter_map(ElementRef::wrap).any(|e| {
        e.value().attr("id") == Some("comments") || e.value().classes().any(|c| CLASSES.contains(&c))
    })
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

    Some(DownloadMirror {
        label,
        url: url.into(),
        source_type: if direct { SourceType::Direct } else { SourceType::External },
    })
}

fn on_domain(host: &str, domain: &str) -> bool {
    host.strip_suffix(domain)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// Whether a URL is on the site's own file servers
pub fn is_file_server(url: &Url) -> bool {
    url.host_str().is_some_and(|host| on_domain(host, "comicfiles.ru"))
}

/// Whether a URL is on a host that a direct download cannot use
pub fn needs_browser(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        on_domain(host, "pixeldrain.com") || EXTERNAL_HOSTS.iter().any(|(_, d)| on_domain(host, d))
    })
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
        });
        assert_eq!(results, expected);
    }

    #[test]
    fn finds_thumbnail_url() {
        let thumbnail = |img: &str| {
            let page = format!("<article>{img}<h1><a href='/x'>T</a></h1></article>");
            parse_search_page(&page).remove(0).thumbnail_url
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
        assert_eq!(
            api("https://pixeldrain.com/u/Ab3-_x"),
            Some("https://pixeldrain.com/api/file/Ab3-_x?download".into())
        );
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
