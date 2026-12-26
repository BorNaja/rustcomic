//! Experimental: metadata from the ComicVine API, asked for by the Info pane, by
//! the naming of series folders and by the tagging of a finished download.
//!
//! The API key is part of every request URL, so no error may carry a URL.

use crate::config::{self, AppConfig};
use crate::diskcache::DiskCache;
use crate::naming;
use crate::overrides::Overrides;
use anyhow::{Context, Result};
use regex::Regex;
use reqwest::{header::USER_AGENT, Client, Url};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::OnceCell;

const BASE: &str = "https://comicvine.gamespot.com/api";
const AGENT: &str = concat!("rustcomic/", env!("CARGO_PKG_VERSION"));
/// Between two requests
const INTERVAL: Duration = Duration::from_millis(1100);
const TIMEOUT: Duration = Duration::from_secs(15);
/// How long an answer is reused without asking again
const TTL: Duration = Duration::from_secs(14 * 24 * 60 * 60);
const MAX_MATCHES: usize = 5;
/// Most bytes of answers kept on disk; a day of browsing is about 1 MB
const MAX_CACHE: u64 = 20 * 1024 * 1024;

/// What a GetComics title says
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedTitle {
    pub series: String,
    pub issue: Option<String>,
    pub volume: Option<u32>,
    pub year: Option<u32>,
}

/// "(2012)" or "(2005-2006)", of which the first year counts
pub static YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(((?:19|20)\d\d)[^)]*\)").unwrap());
static ISSUE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"#\s*(\d+(?:\.\d+)?)(\s*[-–]\s*#?\d)?").unwrap());
static VOLUME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:vol\.?|volume|v)\s*(\d+)\b").unwrap());
pub static BRACKETS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[(\[{][^)\]}]*[)\]}]").unwrap());
static TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(#|\b(vol\.?|volume|v)\s*\d+\b).*$").unwrap());
static BREAKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)</(p|li|h\d|tr)>|<br\s*/?>").unwrap());

pub fn parse_title(title: &str) -> ParsedTitle {
    let issue = ISSUE.captures(title);
    let range = issue.as_ref().is_some_and(|c| c.get(2).is_some());
    let plain = BRACKETS.replace_all(title, "");
    let series = TAIL.replace(&plain, "");
    let series = series.trim().trim_end_matches(['-', '–', ':', ',']).trim();
    ParsedTitle {
        series: match series {
            "" => naming::series_name(title).unwrap_or_else(|| title.to_string()),
            series => series.to_string(),
        },
        issue: issue.filter(|_| !range).map(|c| c[1].to_string()),
        volume: VOLUME.captures(title).and_then(|c| c[1].parse().ok()),
        year: YEAR.captures_iter(title).last().and_then(|c| c[1].parse().ok()),
    }
}

/// The publisher a comic page is filed under, from its URL
pub fn publisher_hint(page_url: &str) -> Option<&'static str> {
    [("/marvel/", "marvel"), ("/dc/", "dc comics")].into_iter().find(|(path, _)| page_url.contains(path)).map(|(_, name)| name)
}

/// A ComicVine volume that may be the comic
#[derive(Debug, Clone, PartialEq)]
pub struct ComicVineMatch {
    pub volume_id: u64,
    pub name: String,
    pub start_year: Option<u32>,
    pub publisher: Option<String>,
    pub issue_count: u32,
    pub url: String,
    pub score: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Confidence {
    High,
    Medium,
    Low,
}

impl ComicVineMatch {
    pub fn confidence(&self) -> Confidence {
        match self.score {
            s if s >= 0.85 => Confidence::High,
            s if s >= 0.65 => Confidence::Medium,
            _ => Confidence::Low,
        }
    }
}

/// What ComicVine says about a matched comic
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MergedMetadata {
    pub title: Option<String>,
    pub series: String,
    pub number: Option<String>,
    pub volume: Option<u32>,
    pub publisher: Option<String>,
    /// Cover date, or else release date, as `YYYY-MM-DD`
    pub date: Option<String>,
    pub writers: Vec<String>,
    pub pencillers: Vec<String>,
    pub inkers: Vec<String>,
    pub colorists: Vec<String>,
    pub cover_artists: Vec<String>,
    pub characters: Vec<String>,
    pub story_arcs: Vec<String>,
    pub summary: String,
    pub url: String,
    /// Of the issue the title names, if it was found
    pub issue_id: Option<u64>,
}

fn words(name: &str) -> HashSet<String> {
    name.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty() && *w != "the").map(String::from).collect()
}

/// From 0 to 1: the title counts most, then the start year, then the publisher.
/// None if the names have too little in common.
fn score(parsed: &ParsedTitle, hint: Option<&str>, found: &ComicVineMatch) -> Option<f64> {
    let (a, b) = (words(&parsed.series), words(&found.name));
    let similarity = 2.0 * a.intersection(&b).count() as f64 / (a.len() + b.len()).max(1) as f64;
    if similarity < 0.3 {
        return None;
    }
    let year = match (parsed.year, found.start_year) {
        // A series cannot start after the comic came out
        (Some(comic), Some(start)) if start > comic + 1 => 0.0,
        (Some(comic), Some(start)) => 1.0 / (1.0 + f64::from(comic.saturating_sub(start)) / 5.0),
        _ => 0.5,
    };
    let publisher = match (hint, &found.publisher) {
        (Some(hint), Some(name)) => f64::from(u8::from(name.to_lowercase().contains(hint))),
        _ => 0.5,
    };
    let number = parsed.issue.as_ref().and_then(|i| i.parse::<f64>().ok());
    let too_short = number.is_some_and(|n| n > f64::from(found.issue_count) && found.issue_count > 0);
    Some(0.7 * similarity + 0.2 * year + 0.1 * publisher - if too_short { 0.15 } else { 0.0 })
}

/// HTML as plain text, a line for each block
pub fn strip_html(html: &str) -> String {
    let broken = BREAKS.replace_all(html, "\n");
    let text: String = scraper::Html::parse_fragment(&broken).root_element().text().collect();
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    lines.join("\n")
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

fn names(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(|v| text(&v["name"])).collect()
}

/// Whether an answer holds anything. An empty one may be out of date tomorrow, as
/// new comics are added, so it is kept for the session only.
fn has_results(answer: &Value) -> bool {
    match &answer["results"] {
        Value::Null => false,
        Value::Array(results) => !results.is_empty(),
        _ => true,
    }
}

#[derive(Clone)]
pub struct ComicVine {
    client: Client,
    pub key: String,
    pub base: String,
    pub cache: Option<DiskCache>,
    /// When the last request went out; shared by all clones
    last: Arc<tokio::sync::Mutex<Option<Instant>>>,
    /// The answers of this session by URL, so that one asked for by several at
    /// once is requested once; shared by all clones
    answers: Arc<Mutex<HashMap<String, Arc<OnceCell<Value>>>>>,
    /// Held by the download looking up its series folder
    pub turn: Arc<tokio::sync::Mutex<()>>,
    /// The volumes the user chose; shared by all clones
    pub overrides: Arc<Mutex<Overrides>>,
}

/// Leaves out the key
impl std::fmt::Debug for ComicVine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ComicVine")
    }
}

/// Where the answers are kept between sessions, first cut to its size cap
pub fn cache() -> Option<DiskCache> {
    config::cache_dir("comicvine").map(|dir| open_cache(dir, MAX_CACHE))
}

fn open_cache(dir: PathBuf, max: u64) -> DiskCache {
    let cache = DiskCache { dir, extension: "json" };
    cache.evict(max);
    cache
}

impl ComicVine {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            key: String::new(),
            base: BASE.into(),
            cache: None,
            last: Arc::default(),
            answers: Arc::default(),
            turn: Arc::default(),
            overrides: Arc::default(),
        }
    }

    /// The volume the user chose for this series, if any
    pub fn chosen(&self, parsed: &ParsedTitle) -> Option<ComicVineMatch> {
        self.overrides.lock().unwrap_or_else(|e| e.into_inner()).find(parsed)
    }

    /// The candidates, with the chosen volume first
    pub async fn ranked(&self, parsed: &ParsedTitle, hint: Option<&str>) -> Result<Vec<ComicVineMatch>> {
        let mut matches = self.search(parsed, hint).await?;
        if let Some(chosen) = self.chosen(parsed) {
            let first = match matches.iter().position(|m| m.volume_id == chosen.volume_id) {
                // As found, which tells more than what was saved
                Some(at) => ComicVineMatch { score: 1.0, ..matches.remove(at) },
                None => chosen,
            };
            matches.insert(0, first);
            matches.truncate(MAX_MATCHES);
        }
        Ok(matches)
    }

    /// A client with the current key, if ComicVine is enabled and there is a key
    pub fn enabled(&self, config: &AppConfig) -> Option<Self> {
        let key = config.comicvine_key();
        (config.comicvine_enabled && !key.is_empty()).then(|| self.with_key(key))
    }

    pub fn with_key(&self, key: String) -> Self {
        Self { key, ..self.clone() }
    }

    fn redact(&self, message: &str) -> String {
        if self.key.is_empty() {
            message.to_string()
        } else {
            message.replace(&self.key, "••••")
        }
    }

    /// One answer of the API, asked for only once however many want it. A failed
    /// request is not kept.
    async fn get(&self, path: &str, params: &[(&str, &str)]) -> Result<Value> {
        let mut url = Url::parse_with_params(&format!("{}{path}", self.base), params)?;
        url.query_pairs_mut().append_pair("format", "json");
        // Without the key, so that it is not part of the file name either
        let name = url.to_string();
        let answer = self.answers.lock().unwrap_or_else(|e| e.into_inner()).entry(name.clone()).or_default().clone();
        answer.get_or_try_init(|| self.request(url, name)).await.cloned()
    }

    /// From the cache if it is fresh there, else from the API
    async fn request(&self, mut url: Url, name: String) -> Result<Value> {
        let cached = self.cache.as_ref().and_then(|c| c.read(&name, Some(TTL)));
        if let Some(value) = cached.and_then(|bytes| serde_json::from_slice(&bytes).ok()).filter(has_results) {
            return Ok(value);
        }

        {
            let mut last = self.last.lock().await;
            if let Some(at) = *last {
                tokio::time::sleep(INTERVAL.saturating_sub(at.elapsed())).await;
            }
            *last = Some(Instant::now());
        }
        url.query_pairs_mut().append_pair("api_key", &self.key);
        let response = self
            .client
            .get(url)
            .header(USER_AGENT, AGENT)
            .timeout(TIMEOUT)
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context("Cannot reach ComicVine")?;
        match response.status().as_u16() {
            420 | 429 => anyhow::bail!("ComicVine rate limit reached, try again later"),
            401 => anyhow::bail!("ComicVine refused the API key"),
            _ if !response.status().is_success() => anyhow::bail!("ComicVine: HTTP {}", response.status()),
            _ => {}
        }
        let bytes = response.bytes().await.map_err(reqwest::Error::without_url).context("ComicVine cut off")?;
        let value: Value = serde_json::from_slice(&bytes).context("ComicVine sent no JSON")?;
        if value["status_code"].as_u64() != Some(1) {
            let why = value["error"].as_str().unwrap_or("unknown error");
            anyhow::bail!("ComicVine: {}", self.redact(why));
        }
        if let Some(cache) = self.cache.as_ref().filter(|_| has_results(&value)) {
            cache.write(&name, &bytes);
        }
        Ok(value)
    }

    /// The volumes that may be this comic, the most likely first
    pub async fn search(&self, parsed: &ParsedTitle, hint: Option<&str>) -> Result<Vec<ComicVineMatch>> {
        let fields = "id,name,start_year,publisher,count_of_issues,site_detail_url";
        let params = [("resources", "volume"), ("query", &parsed.series), ("limit", "20"), ("field_list", fields)];
        let found = self.get("/search/", &params).await?;
        let mut matches: Vec<ComicVineMatch> = found["results"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| {
                let mut found = ComicVineMatch {
                    volume_id: v["id"].as_u64()?,
                    name: text(&v["name"])?,
                    start_year: v["start_year"].as_str().and_then(|y| y.trim().parse().ok()),
                    publisher: text(&v["publisher"]["name"]),
                    issue_count: v["count_of_issues"].as_u64().unwrap_or(0) as u32,
                    url: text(&v["site_detail_url"]).unwrap_or_default(),
                    score: 0.0,
                };
                found.score = score(parsed, hint, &found)?;
                Some(found)
            })
            .collect();
        matches.sort_by(|a, b| b.score.total_cmp(&a.score));
        matches.truncate(MAX_MATCHES);
        Ok(matches)
    }

    /// The details of the issue the title names, or else of the volume
    pub async fn metadata(&self, parsed: &ParsedTitle, found: &ComicVineMatch) -> Result<MergedMetadata> {
        let issue_id = match &parsed.issue {
            Some(number) => {
                let filter = format!("volume:{},issue_number:{number}", found.volume_id);
                let issues = self.get("/issues/", &[("filter", &filter), ("field_list", "id")]).await?;
                issues["results"][0]["id"].as_u64()
            }
            None => None,
        };
        let path = match issue_id {
            Some(id) => format!("/issue/4000-{id}/"),
            None => format!("/volume/4050-{}/", found.volume_id),
        };
        let answer = self.get(&path, &[]).await?;
        let data = &answer["results"];

        let mut meta = MergedMetadata {
            issue_id,
            title: issue_id.and_then(|_| text(&data["name"])),
            series: found.name.clone(),
            number: parsed.issue.clone(),
            volume: parsed.volume.or(found.start_year),
            publisher: found.publisher.clone(),
            date: text(&data["cover_date"]).or_else(|| text(&data["store_date"])),
            characters: names(&data["character_credits"]),
            story_arcs: names(&data["story_arc_credits"]),
            summary: strip_html(data["description"].as_str().or(data["deck"].as_str()).unwrap_or("")),
            url: text(&data["site_detail_url"]).unwrap_or_else(|| found.url.clone()),
            ..MergedMetadata::default()
        };
        for person in data["person_credits"].as_array().into_iter().flatten() {
            let Some(name) = text(&person["name"]) else { continue };
            for role in person["role"].as_str().unwrap_or("").split(',') {
                let list = match role.trim() {
                    "writer" => &mut meta.writers,
                    "penciler" | "penciller" | "artist" => &mut meta.pencillers,
                    "inker" => &mut meta.inkers,
                    "colorist" => &mut meta.colorists,
                    "cover" => &mut meta.cover_artists,
                    _ => continue,
                };
                list.push(name.clone());
            }
        }
        Ok(meta)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::download::{http_client, tests::temp_dir};
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const KEY: &str = "secretkey1234";

    type Requests = Arc<Mutex<Vec<String>>>;

    /// A ComicVine that answers every path with `status`, and a body by the path
    pub async fn mock(status: &'static str) -> (ComicVine, Requests) {
        let volumes = r#"[{"id":1,"name":"Saga","start_year":"2012","publisher":{"name":"Image"},"count_of_issues":70},
            {"id":2,"name":"Saga of the Swamp Thing","start_year":"1982","count_of_issues":45},
            {"id":3,"name":"Unrelated","start_year":"2012"}]"#;
        mock_search(status, volumes.into()).await
    }

    /// As [`mock`], answering a search with `volumes`
    async fn mock_search(status: &'static str, volumes: String) -> (ComicVine, Requests) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Requests::default();
        let seen = requests.clone();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0; 4096];
                let n = socket.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..n]).into_owned();
                let results = if request.contains("GET /search/") {
                    volumes.as_str()
                } else if request.contains("GET /issues/") {
                    r#"[{"id":9}]"#
                } else {
                    r#"{"name":"Chapter Three","cover_date":"2012-05-01",
                        "description":"<p>Marko &amp; Alana <b>run</b>.</p><p>Again</p>",
                        "person_credits":[{"name":"BKV","role":"writer"},{"name":"Fiona","role":"artist, cover"}],
                        "character_credits":[{"name":"Alana"}]}"#
                };
                seen.lock().unwrap().push(request);
                let body = format!(r#"{{"status_code":1,"error":"OK","results":{results}}}"#);
                let head = format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", body.len());
                let _ = socket.write_all((head + &body).as_bytes()).await;
            }
        });
        let mut vine = ComicVine::new(http_client().unwrap());
        vine.base = base;
        vine.key = KEY.into();
        (vine, requests)
    }

    #[test]
    fn parses_titles() {
        let parsed = |t| {
            let p = parse_title(t);
            (p.series, p.issue, p.volume, p.year)
        };
        let s = String::from;
        assert_eq!(parsed("Saga #3 (2012)"), (s("Saga"), Some(s("3")), None, Some(2012)));
        assert_eq!(parsed("Venom Vol. 1 – Behind the Masque (TPB) (2026)"), (s("Venom"), None, Some(1), Some(2026)));
        assert_eq!(parsed("Dark Detective #1 – 6 (2005)"), (s("Dark Detective"), None, None, Some(2005)));
    }

    #[test]
    fn strips_html() {
        assert_eq!(strip_html("<p>A &amp; <i>B</i></p><p>C &lt;3</p>"), "A & B\nC <3");
    }

    #[test]
    fn opening_the_cache_cuts_it_to_its_cap() {
        let dir = temp_dir();
        for (name, age) in [("old", 60), ("new", 0)] {
            let file = std::fs::File::create(dir.join(name).with_extension("json")).unwrap();
            file.set_len(10).unwrap();
            file.set_modified(std::time::SystemTime::now() - Duration::from_secs(age)).unwrap();
        }
        open_cache(dir.clone(), 15);
        assert_eq!(["old.json", "new.json"].map(|f| dir.join(f).exists()), [false, true]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn matches_and_caches() {
        let (mut vine, requests) = mock("200 OK").await;
        let dir = temp_dir();
        vine.cache = Some(DiskCache { dir: dir.clone(), extension: "json" });
        let parsed = parse_title("Saga #3 (2012)");
        let started = Instant::now();
        let matches = vine.search(&parsed, None).await.unwrap();
        let ids: Vec<u64> = matches.iter().map(|m| m.volume_id).collect();
        assert_eq!(ids, [1, 2]);
        assert_eq!(matches[0].confidence(), Confidence::High);
        assert_ne!(matches[1].confidence(), Confidence::High);

        let meta = vine.metadata(&parsed, &matches[0]).await.unwrap();
        assert!(started.elapsed() >= INTERVAL * 2, "not rate limited");
        assert_eq!(meta.summary, "Marko & Alana run.\nAgain");
        assert_eq!(
            (meta.writers, meta.pencillers, meta.cover_artists),
            (vec!["BKV".into()], vec!["Fiona".into()], vec!["Fiona".into()])
        );
        let sent = requests.lock().unwrap().clone();
        assert_eq!(sent.len(), 3);
        assert!(sent[0].contains(&format!("user-agent: {AGENT}")) && sent[0].contains("format=json"));
        assert!(sent[1].contains("volume%3A1%2Cissue_number%3A3"));

        // Asked again in another session: answered from disk, where the key is not
        vine.answers = Arc::default();
        vine.search(&parsed, None).await.unwrap();
        vine.metadata(&parsed, &matches[0]).await.unwrap();
        assert_eq!(requests.lock().unwrap().len(), 3);
        for file in std::fs::read_dir(&dir).unwrap() {
            assert!(!std::fs::read_to_string(file.unwrap().path()).unwrap().contains(KEY));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn an_empty_answer_is_not_kept_on_disk() {
        let (mut vine, requests) = mock_search("200 OK", "[]".into()).await;
        let dir = temp_dir();
        let cache = DiskCache { dir: dir.clone(), extension: "json" };
        vine.cache = Some(cache.clone());
        let parsed = parse_title("Brand New #1 (2026)");
        for asked in [1, 1] {
            assert_eq!(vine.search(&parsed, None).await.unwrap(), []);
            assert_eq!(requests.lock().unwrap().len(), asked, "asked again within a session");
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

        // Another session asks again, also if an earlier version did keep it
        let name = vine.answers.lock().unwrap().keys().next().unwrap().clone();
        cache.write(&name, br#"{"status_code":1,"results":[]}"#);
        vine.answers = Arc::default();
        vine.search(&parsed, None).await.unwrap();
        assert_eq!(requests.lock().unwrap().len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn issues_of_a_run_queued_together_are_looked_up_once() {
        let (vine, requests) = mock("200 OK").await;
        let (one, two) = (parse_title("Saga #1 (2012)"), parse_title("Saga #2 (2012)"));
        // In flight together, on two clones
        let other = vine.clone();
        let (first, second) = tokio::join!(vine.search(&one, None), other.search(&two, None));
        assert_eq!(first.unwrap()[0].volume_id, second.unwrap()[0].volume_id);
        assert_eq!(requests.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn parses_the_top_five_candidates() {
        let volumes: Vec<String> = (1..=7)
            .map(|i| {
                format!(
                    r#"{{"id":{i},"name":"Saga","start_year":"{}","publisher":{{"name":"Image"}},"count_of_issues":{i}0}}"#,
                    2000 + i
                )
            })
            .collect();
        let (vine, _) = mock_search("200 OK", format!("[{}]", volumes.join(","))).await;
        let found = vine.ranked(&parse_title("Saga (2007)"), None).await.unwrap();
        let ids: Vec<u64> = found.iter().map(|m| m.volume_id).collect();
        assert_eq!(ids, [7, 6, 5, 4, 3]);
        let top = &found[0];
        assert_eq!(
            (top.name.as_str(), top.start_year, top.publisher.as_deref(), top.issue_count),
            ("Saga", Some(2007), Some("Image"), 70)
        );
    }

    #[tokio::test]
    async fn a_chosen_volume_beats_the_auto_match() {
        let (vine, _) = mock("200 OK").await;
        let parsed = parse_title("Saga #3 (2012)");
        let auto = vine.ranked(&parsed, None).await.unwrap();
        assert_eq!(auto[0].volume_id, 1);
        vine.overrides.lock().unwrap().set(&parsed, &auto[1]).unwrap();
        // Also for the clones made before
        let chosen = vine.clone().ranked(&parsed, None).await.unwrap();
        assert_eq!((chosen[0].volume_id, chosen[0].confidence(), chosen.len()), (2, Confidence::High, 2));
        vine.overrides.lock().unwrap().clear(&parsed).unwrap();
        assert_eq!(vine.ranked(&parsed, None).await.unwrap()[0].volume_id, 1);
    }

    #[tokio::test]
    async fn errors_are_plain_and_never_hold_the_key() {
        let parsed = parse_title("Saga #3");
        for (status, expected) in [("420 Slow", "rate limit"), ("429 Slow", "rate limit"), ("500 Oops", "HTTP 500")] {
            let (vine, _) = mock(status).await;
            let error = format!("{:#}", vine.search(&parsed, None).await.unwrap_err());
            assert!(error.contains(expected) && !error.contains(KEY), "{error}");
        }
        let mut vine = ComicVine::new(http_client().unwrap());
        vine.key = KEY.into();
        vine.base = "http://127.0.0.1:1".into();
        let error = vine.search(&parsed, None).await.unwrap_err();
        assert!(!format!("{error:#} {error:?}").contains(KEY), "{error:?}");
        assert_eq!(format!("{vine:?}"), "ComicVine");
    }
}
