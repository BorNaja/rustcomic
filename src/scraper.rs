use anyhow::{Context, Result};
use reqwest::Client;
// Use ::scraper to reference the external crate (not our local module)
use ::scraper::{Html, Selector};
use urlencoding::encode;

const BASE_URL: &str = "https://getcomics.org";
const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

/// A comic result from the search
#[derive(Debug, Clone)]
pub struct ComicResult {
    pub title: String,
    pub page_url: String,
    pub download_url: String,
    pub source_type: SourceType,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SourceType {
    Direct,
    Mediafire,
    Unknown,
}

impl std::fmt::Display for SourceType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SourceType::Direct => write!(f, "Direct"),
            SourceType::Mediafire => write!(f, "Mediafire"),
            SourceType::Unknown => write!(f, "Unknown"),
        }
    }
}

/// Search getcomics.org and return comic results
pub async fn search_comics(query: &str, page: u32, num_results: u32) -> Result<Vec<ComicResult>> {
    let client = Client::builder()
        .user_agent(USER_AGENT)
        .timeout(std::time::Duration::from_secs(15))
        .build()?;

    // Step 1: Find article pages
    let search_url = format!("{}/page/{}?s={}", BASE_URL, page, encode(query));
    let page_links = find_article_pages(&client, &search_url).await?;

    if page_links.is_empty() {
        return Ok(Vec::new());
    }

    // Limit to num_results
    let page_links: Vec<_> = page_links.into_iter().take(num_results as usize).collect();

    // Step 2: Get download links from each page
    let mut results = Vec::new();
    for (url, title) in &page_links {
        match get_download_link(&client, url).await {
            Ok((download_url, source_type)) => {
                results.push(ComicResult {
                    title: title.clone(),
                    page_url: url.clone(),
                    download_url,
                    source_type,
                });
            }
            Err(_) => {
                // Skip comics without download links
                continue;
            }
        }
    }

    Ok(results)
}

/// Find all article pages from a search results page
async fn find_article_pages(client: &Client, url: &str) -> Result<Vec<(String, String)>> {
    let response = client
        .get(url)
        .send()
        .await
        .context("Failed to fetch search page")?;

    if !response.status().is_success() {
        anyhow::bail!("HTTP {} for {}", response.status(), url);
    }

    let body = response.text().await.context("Failed to read response body")?;
    let document = Html::parse_document(&body);

    let article_sel = Selector::parse("article").unwrap();
    let h1_sel = Selector::parse("h1.post-title").unwrap();
    let a_sel = Selector::parse("a").unwrap();

    let mut links = Vec::new();

    for article in document.select(&article_sel) {
        // Try h1.post-title first, then fall back to any h1
        let title_el = article
            .select(&h1_sel)
            .next()
            .or_else(|| {
                let h1_sel = Selector::parse("h1").unwrap();
                article.select(&h1_sel).next()
            });

        if let Some(title_el) = title_el {
            if let Some(a_tag) = title_el.select(&a_sel).next() {
                if let Some(href) = a_tag.value().attr("href") {
                    let title = title_el.text().collect::<String>().trim().to_string();
                    links.push((href.to_string(), title));
                }
            }
        }
    }

    Ok(links)
}

/// Get the download link from a comic's detail page
async fn get_download_link(client: &Client, url: &str) -> Result<(String, SourceType)> {
    let response = client
        .get(url)
        .send()
        .await
        .context("Failed to fetch comic page")?;

    if !response.status().is_success() {
        anyhow::bail!("HTTP {} for {}", response.status(), url);
    }

    let body = response.text().await.context("Failed to read response body")?;
    let document = Html::parse_document(&body);

    let a_sel = Selector::parse("a[href]").unwrap();

    // First pass: look for direct download links
    for a_tag in document.select(&a_sel) {
        let href = a_tag.value().attr("href").unwrap_or("");
        let text = a_tag.text().collect::<String>().to_uppercase();
        let title_attr = a_tag.value().attr("title").unwrap_or("").to_uppercase();

        if (text.contains("DOWNLOAD NOW") || title_attr.contains("DOWNLOAD NOW") || text.contains("MAIN SERVER"))
            && (href.contains("getcomics.org/download")
                || href.contains("getcomics.org/dlds/")
                || href.contains("getcomics.org/dls/"))
        {
            return Ok((href.to_string(), SourceType::Direct));
        }
    }

    // Second pass: look for Mediafire links
    for a_tag in document.select(&a_sel) {
        let href = a_tag.value().attr("href").unwrap_or("");
        let text = a_tag.text().collect::<String>().to_uppercase();
        let title_attr = a_tag.value().attr("title").unwrap_or("").to_uppercase();

        if text.contains("MEDIAFIRE") || title_attr.contains("MEDIAFIRE") {
            return Ok((href.to_string(), SourceType::Mediafire));
        }
    }

    anyhow::bail!("No download link found on page: {}", url)
}
