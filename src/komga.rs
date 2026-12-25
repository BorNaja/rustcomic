//! Lists what a Komga server holds, for the "already owned" badges.
//!
//! The API key goes in a header, and is never part of an error message.

use crate::ownership::{Book, Library, Series};
use reqwest::header::{HeaderValue, ACCEPT, CONTENT_TYPE};
use reqwest::{redirect, Client};
use serde_json::Value;
use std::time::Duration;

const PAGE_SIZE: usize = 500;
/// For each page
const TIMEOUT: Duration = Duration::from_secs(30);
/// Ends a server that never says which page is the last
const MAX_PAGES: usize = 2000;

pub async fn fetch(url: &str, key: &str) -> Result<Library, String> {
    let mut secret = HeaderValue::from_str(key).map_err(|_| "Komga: the API key has characters a header cannot hold")?;
    secret.set_sensitive(true);
    // No redirects: they would take the key along, to wherever they point
    let client = Client::builder()
        .redirect(redirect::Policy::none())
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| format!("Komga: {}", e.without_url()))?;
    let series = pages(&client, url, &secret, "series").await?;
    let books = pages(&client, url, &secret, "books").await?;

    let text = |v: &Value| v.as_str().map(str::trim).unwrap_or_default().to_string();
    let year = |v: &Value| v.as_str().and_then(|d| d.get(..4)?.parse().ok());
    Ok(Library::new(
        series.iter().map(|s| Series {
            id: text(&s["id"]),
            title: match text(&s["metadata"]["title"]) {
                title if title.is_empty() => text(&s["name"]),
                title => title,
            },
            folder: text(&s["name"]),
            release_year: year(&s["booksMetadata"]["releaseDate"]),
        }),
        books.iter().filter(|b| b["deleted"].as_bool() != Some(true)).map(|b| Book {
            series_id: text(&b["seriesId"]),
            name: text(&b["name"]),
            title: text(&b["metadata"]["title"]),
            number: text(&b["metadata"]["number"]),
            year: year(&b["metadata"]["releaseDate"]),
        }),
    ))
}

/// The `content` of every page of one listing
async fn pages(client: &Client, url: &str, key: &HeaderValue, what: &str) -> Result<Vec<Value>, String> {
    let mut all = Vec::new();
    // Komga before 1.19.0 has no "list" routes
    let mut legacy = false;
    for page in 0..MAX_PAGES {
        let query = format!("page={page}&size={PAGE_SIZE}");
        let send = |legacy: bool| {
            let request = if legacy {
                client.get(format!("{url}/api/v1/{what}?{query}"))
            } else {
                client.post(format!("{url}/api/v1/{what}/list?{query}")).header(CONTENT_TYPE, "application/json").body("{}")
            };
            request.header("X-API-Key", key.clone()).header(ACCEPT, "application/json").send()
        };
        let failed = |e: reqwest::Error| {
            let why = if e.is_timeout() { "timed out" } else { "cannot be reached" };
            format!("Komga {why}")
        };
        let mut response = send(legacy).await.map_err(failed)?;
        if !legacy && matches!(response.status().as_u16(), 404 | 405) {
            legacy = true;
            response = send(legacy).await.map_err(failed)?;
        }
        match response.status().as_u16() {
            401 | 403 => return Err("Komga refused the API key".into()),
            _ if !response.status().is_success() => return Err(format!("Komga: HTTP {}", response.status())),
            _ => {}
        }
        let bytes = response.bytes().await.map_err(|_| "Komga cut off")?;
        let mut answer: Value = serde_json::from_slice(&bytes).map_err(|_| "Komga sent no JSON")?;
        let Some(content) = answer["content"].as_array_mut() else { return Err("Komga sent no list".into()) };
        let empty = content.is_empty();
        all.append(content);
        if empty || answer["last"].as_bool() != Some(false) {
            return Ok(all);
        }
    }
    Err("Komga: too many pages".into())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    type Requests = Arc<Mutex<Vec<String>>>;

    /// A Komga with two pages of series and of books
    pub async fn mock(status: &'static str) -> (String, Requests) {
        serve(status, None).await
    }

    /// As `mock`, but answering every POST with `post_status`, if given
    async fn serve(status: &'static str, post_status: Option<&'static str>) -> (String, Requests) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Requests::default();
        let seen = requests.clone();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let (mut buffer, mut n) = ([0; 4096], 0);
                // The body of a POST may come on its own
                let request = loop {
                    let read = socket.read(&mut buffer[n..]).await.unwrap();
                    n += read;
                    let request = String::from_utf8_lossy(&buffer[..n]).into_owned();
                    let whole = match request.starts_with("POST") {
                        true => request.ends_with("\r\n\r\n{}"),
                        false => request.ends_with("\r\n\r\n"),
                    };
                    if whole || read == 0 {
                        break request;
                    }
                };
                let status = post_status.filter(|_| request.starts_with("POST")).unwrap_or(status);
                let first = request.contains("page=0&");
                let content = match (request.contains("/api/v1/series"), first) {
                    (true, true) => r#"[{"id":"a","name":"Saga (2012)","metadata":{"title":"Saga"}}]"#,
                    (true, false) => r#"[{"id":"b","name":"Batman (1940)","metadata":{"title":"Batman"}}]"#,
                    (false, true) => r#"[{"seriesId":"a","name":"Saga 060","metadata":{"title":"Saga #60","number":"60","releaseDate":"2022-01-26"}}]"#,
                    (false, false) => r#"[{"seriesId":"b","name":"Batman 001","metadata":{"title":"Batman #1","number":"1"}}]"#,
                };
                seen.lock().unwrap().push(request);
                let body = format!(r#"{{"content":{content},"last":{}}}"#, !first);
                let head = format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", body.len());
                let _ = socket.write_all((head + &body).as_bytes()).await;
            }
        });
        (base, requests)
    }

    #[tokio::test]
    async fn reads_every_page_with_the_key_in_a_header() {
        let (url, requests) = mock("200 OK").await;
        let library = fetch(&url, "secretkey1234").await.unwrap();
        for title in ["Saga #60 (2022)", "Batman #1 (1940)"] {
            assert!(library.find(title).is_some(), "{title}");
        }
        let sent = requests.lock().unwrap().clone();
        assert_eq!(sent.len(), 4);
        assert_eq!(lines(&sent), [post("series", 0), post("series", 1), post("books", 0), post("books", 1)]);
        for request in &sent {
            assert!(request.contains("x-api-key: secretkey1234"));
            assert!(request.contains("content-type: application/json") && request.ends_with("\r\n\r\n{}"), "{request}");
        }
    }

    fn lines(requests: &[String]) -> Vec<&str> {
        requests.iter().map(|r| r.lines().next().unwrap()).collect()
    }

    fn post(what: &str, page: u32) -> String {
        format!("POST /api/v1/{what}/list?page={page}&size=500 HTTP/1.1")
    }

    #[tokio::test]
    async fn falls_back_to_get_on_an_older_server() {
        for refusal in ["404 Not Found", "405 Method Not Allowed"] {
            let (url, requests) = serve("200 OK", Some(refusal)).await;
            let library = fetch(&url, "secretkey1234").await.unwrap();
            assert!(library.find("Batman #1 (1940)").is_some(), "{refusal}");
            let sent = requests.lock().unwrap().clone();
            let get = |what: &str, page: u32| format!("GET /api/v1/{what}?page={page}&size=500 HTTP/1.1");
            // One refused POST for each listing, then only GET
            let expected = [
                post("series", 0),
                get("series", 0),
                get("series", 1),
                post("books", 0),
                get("books", 0),
                get("books", 1),
            ];
            assert_eq!(lines(&sent), expected);
            assert!(sent.iter().all(|r| r.contains("x-api-key: secretkey1234")));
        }
    }

    #[tokio::test]
    async fn errors_are_plain_and_never_hold_the_key() {
        for (status, expected) in [("401 No", "refused"), ("403 No", "refused"), ("500 Oops", "HTTP 500"), ("302 Found", "HTTP 302")] {
            let (url, _) = mock(status).await;
            let error = fetch(&url, "secretkey1234").await.unwrap_err();
            assert!(error.contains(expected) && !error.contains("secretkey"), "{error}");
        }
        let error = fetch("http://127.0.0.1:1", "secretkey1234").await.unwrap_err();
        assert!(error.contains("reached") && !error.contains("secretkey"), "{error}");
        assert!(!fetch("http://x", "secretkey\n").await.unwrap_err().contains("secretkey"));
    }
}
