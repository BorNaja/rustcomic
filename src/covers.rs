//! Cover images: fetched, decoded and scaled in background tasks, and kept in memory,
//! with the fetched bytes on disk for the next run.

use crate::diskcache::DiskCache;
use anyhow::{Context, Result};
use futures_util::StreamExt;
use image::{DynamicImage, ImageReader, Limits};
use ratatui::{
    layout::{Constraint, Flex, Layout, Rect},
    style::{Color, Style},
    widgets::Paragraph,
    Frame,
};
use ratatui_image::{
    picker::{Picker, ProtocolType},
    protocol::StatefulProtocol,
    FilterType, Resize, ResizeEncodeRender, StatefulImage,
};
use reqwest::Client;
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, Semaphore};
use tokio::task::{spawn_blocking, JoinSet};

const MAX_FETCHES: usize = 4;
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BYTES: usize = 5 * 1024 * 1024;
/// A small file can still decode to a huge image
const MAX_SIDE: u32 = 10_000;
const MAX_DECODED_BYTES: u64 = 256 * 1024 * 1024;
/// Largest size kept in memory, in pixels; more than a card shows
const KEPT_SIZE: (u32, u32) = (600, 900);
/// Past this many covers, a new page empties the cache, and drawing drops those off screen
const MAX_CACHED: usize = 60;
const RESIZE: Resize = Resize::Fit(Some(FilterType::Triangle));

enum Cover {
    /// Being fetched, or being scaled to a new size
    Loading,
    Ready(Box<StatefulProtocol>),
    Failed,
}

pub struct Covers {
    /// Knows the terminal's graphics protocol and font size
    pub picker: Picker,
    client: Client,
    /// The cache on disk and its size cap in bytes; None keeps covers in memory only
    pub disk: Option<(DiskCache, u64)>,
    cache: HashMap<String, Cover>,
    fetches: Arc<Semaphore>,
    /// Dropping or aborting these stops fetches
    tasks: JoinSet<()>,
    finished: mpsc::UnboundedReceiver<(String, Cover)>,
    sender: mpsc::UnboundedSender<(String, Cover)>,
}

impl Covers {
    pub fn new(client: Client) -> Self {
        let (sender, finished) = mpsc::unbounded_channel();
        Self {
            picker: Picker::halfblocks(),
            client,
            disk: None,
            cache: HashMap::new(),
            fetches: Arc::new(Semaphore::new(MAX_FETCHES)),
            tasks: JoinSet::new(),
            finished,
            sender,
        }
    }

    /// Keep fetched covers in `disk`, first cutting it to `max` bytes in the background
    pub fn use_disk(&mut self, disk: DiskCache, max: u64) {
        let old = disk.clone();
        self.disk = Some((disk, max));
        std::thread::spawn(move || old.evict(max));
    }

    /// Whether images may stay on screen when text is written over them
    pub fn leaves_artifacts(&self) -> bool {
        matches!(self.picker.protocol_type(), ProtocolType::Sixel | ProtocolType::Iterm2)
    }

    /// Stop work for the previous results page. Its finished covers stay cached.
    pub fn start_page(&mut self) {
        self.tasks.abort_all();
        if self.cache.len() > MAX_CACHED {
            self.cache.clear();
        }
        self.cache.retain(|_, cover| matches!(cover, Cover::Ready(_)));
    }

    /// Bound the memory of a long scroll: keep only `on_screen` once the cache is full
    pub fn trim(&mut self, on_screen: &[&str]) {
        if self.cache.len() > MAX_CACHED {
            self.cache.retain(|url, _| on_screen.contains(&url.as_str()));
        }
    }

    /// Take in finished covers, returning whether there were any
    pub fn update(&mut self) -> bool {
        while self.tasks.try_join_next().is_some() {}
        let mut changed = false;
        while let Ok((url, cover)) = self.finished.try_recv() {
            // One that is not awaited belongs to an earlier page
            if let Some(entry @ Cover::Loading) = self.cache.get_mut(&url) {
                *entry = cover;
                changed = true;
            }
        }
        changed
    }

    /// Draw a cover, or a placeholder while it is fetched or scaled. It is scaled
    /// to `area`, of which only `clip` is drawn.
    pub fn draw(&mut self, f: &mut Frame, area: Rect, clip: Rect, url: Option<&str>) {
        let Some(url) = url else {
            return draw_placeholder(f, clip, "[No Cover]");
        };
        if !self.cache.contains_key(url) {
            self.cache.insert(url.to_string(), Cover::Loading);
            let disk = self.disk.clone();
            let cover = load(self.client.clone(), url.to_string(), disk, self.fetches.clone(), self.picker.clone());
            self.spawn(url, cover);
        }
        let Some(entry) = self.cache.get_mut(url) else { return };
        match entry {
            Cover::Loading => draw_placeholder(f, clip, "Loading..."),
            Cover::Failed => draw_placeholder(f, clip, "[No Cover]"),
            Cover::Ready(protocol) => {
                if let Some(size) = protocol.needs_resize(&RESIZE, area) {
                    // Scaling and encoding are too slow to do while drawing
                    if let Cover::Ready(protocol) = std::mem::replace(entry, Cover::Loading) {
                        self.spawn(url, encode(protocol, size));
                    }
                    return draw_placeholder(f, clip, "Loading...");
                }
                let size = protocol.size_for(RESIZE, area);
                // ratatui-image moves the cursor wrongly after a Kitty image one column wide
                if size.width < 2 {
                    return draw_placeholder(f, clip, "[No Cover]");
                }
                let [centered] = Layout::horizontal([Constraint::Length(size.width)])
                    .flex(Flex::Center)
                    .areas(Rect { height: size.height, ..area });
                let shown = centered.intersection(clip);
                if shown == centered {
                    f.render_stateful_widget(StatefulImage::new().resize(RESIZE), centered, protocol.as_mut());
                } else if matches!(self.picker.protocol_type(), ProtocolType::Kitty | ProtocolType::Halfblocks) {
                    // These draw by rows, and stop at the end of the area given
                    protocol.render(shown, f.buffer_mut());
                } else {
                    // shortcut: Sixel and iTerm2 send an image whole, so a cut one is not
                    // drawn; crop the pixels if that gap matters
                    draw_placeholder(f, clip, "⋯");
                }
            }
        }
    }

    /// Run `work` in the background; an error or a panic makes the cover `Failed`
    fn spawn(&mut self, url: &str, work: impl std::future::Future<Output = Result<Cover>> + Send + 'static) {
        let (url, sender) = (url.to_string(), self.sender.clone());
        self.tasks.spawn(async move {
            let cover = work.await.unwrap_or(Cover::Failed);
            // Fails only when the app is quitting
            let _ = sender.send((url, cover));
        });
    }
}

async fn load(
    client: Client,
    url: String,
    disk: Option<(DiskCache, u64)>,
    fetches: Arc<Semaphore>,
    picker: Picker,
) -> Result<Cover> {
    let _permit = fetches.acquire_owned().await?;
    let ready = |picker: &Picker, image| Cover::Ready(Box::new(picker.new_resize_protocol(image)));

    if let Some((cache, _)) = disk.clone() {
        let (url, picker) = (url.clone(), picker.clone());
        let hit = spawn_blocking(move || {
            let image = decode(&cache.read(&url, None)?);
            // A damaged file is fetched again
            if image.is_err() {
                cache.remove(&url);
            }
            image.ok().map(|image| ready(&picker, image))
        })
        .await?;
        if let Some(cover) = hit {
            return Ok(cover);
        }
    }

    let bytes = fetch(&client, &url).await?;
    spawn_blocking(move || {
        let image = decode(&bytes)?;
        // Only what decodes is worth keeping
        if let Some((cache, max)) = disk {
            cache.write(&url, &bytes);
            cache.evict(max);
        }
        Ok(ready(&picker, image))
    })
    .await?
}

async fn encode(mut protocol: Box<StatefulProtocol>, size: Rect) -> Result<Cover> {
    spawn_blocking(move || {
        protocol.resize_encode(&RESIZE, size);
        // An unreported failure would be tried again by every draw
        protocol.last_encoding_result().context("Image was not encoded")??;
        Ok(Cover::Ready(protocol))
    })
    .await?
}

async fn fetch(client: &Client, url: &str) -> Result<Vec<u8>> {
    // The timeout covers the whole body
    let response = client.get(url).timeout(FETCH_TIMEOUT).send().await?.error_for_status()?;
    let mut bytes = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        if bytes.len() + chunk.len() > MAX_BYTES {
            anyhow::bail!("Cover is larger than {} bytes", MAX_BYTES);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn decode(bytes: &[u8]) -> Result<DynamicImage> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODED_BYTES);

    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    reader.limits(limits);
    let image = reader.decode()?;
    let (width, height) = KEPT_SIZE;
    if image.width() > width || image.height() > height {
        return Ok(image.thumbnail(width, height));
    }
    Ok(image)
}

fn draw_placeholder(f: &mut Frame, area: Rect, text: &str) {
    let [middle] = Layout::vertical([Constraint::Length(1)]).flex(Flex::Center).areas(area);
    let text = Paragraph::new(text).centered().style(Style::default().fg(Color::DarkGray));
    f.render_widget(text, middle);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::http_client;
    use image::{ImageFormat, Rgba};
    use ratatui::{backend::TestBackend, Terminal};
    use ratatui_image::protocol::ImageSource;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(width, height).write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    /// Answers every request with `status` and `body`, without a Content-Length
    async fn serve(status: &'static str, body: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/cover", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let _ = socket.read(&mut [0; 2048]).await;
                let head = format!("HTTP/1.1 {status}\r\nConnection: close\r\n\r\n");
                let _ = socket.write_all(head.as_bytes()).await;
                // Fails when the client hangs up at the size cap
                let _ = socket.write_all(&body).await;
            }
        });
        url
    }

    fn covers() -> Covers {
        Covers::new(http_client().unwrap())
    }

    fn draw(covers: &mut Covers, (width, height): (u16, u16), url: &str) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| covers.draw(f, f.area(), f.area(), Some(url))).unwrap();
        terminal.backend().buffer().content().iter().map(|c| c.symbol()).collect()
    }

    /// Draw until the cover is no longer loading
    async fn settle(covers: &mut Covers, size: (u16, u16), url: &str) -> String {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let screen = draw(covers, size, url);
                if !screen.contains("Loading...") {
                    return screen;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
                covers.update();
            }
        })
        .await
        .expect("cover never settled")
    }

    #[tokio::test]
    async fn shows_covers_and_scales_them_to_new_sizes() {
        let url = serve("200 OK", png(400, 617)).await;
        let mut covers = covers();
        assert!(draw(&mut covers, (24, 14), &url).contains("Loading..."));
        for size in [(24, 14), (40, 14), (13, 30)] {
            let screen = settle(&mut covers, size, &url).await;
            // The image is one color, so what fills its cells depends on ratatui-image
            assert!(!screen.contains("[No Cover]"));
            assert!(matches!(&covers.cache[&url], Cover::Ready(p) if p.needs_resize(&RESIZE, Rect::new(0, 0, size.0, size.1)).is_none()));
        }
    }

    #[tokio::test]
    async fn disk_cache_saves_fetches_and_heals() {
        let dir = crate::download::tests::temp_dir();
        let disk = DiskCache { dir: dir.clone(), extension: "img" };
        let with_disk = || {
            let mut covers = covers();
            covers.disk = Some((disk.clone(), 1 << 20));
            covers
        };
        let url = serve("200 OK", png(40, 60)).await;
        settle(&mut with_disk(), (24, 14), &url).await;
        assert_eq!(std::fs::read(disk.path(&url)).unwrap(), png(40, 60));

        // A hit needs no server: nothing listens on port 1
        let offline = "http://127.0.0.1:1/cover";
        disk.write(offline, &png(40, 60));
        assert!(!settle(&mut with_disk(), (24, 14), offline).await.contains("[No Cover]"));

        // A damaged file is replaced
        disk.write(&url, b"junk");
        assert!(!settle(&mut with_disk(), (24, 14), &url).await.contains("[No Cover]"));
        assert_eq!(std::fs::read(disk.path(&url)).unwrap(), png(40, 60));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn bad_covers_show_a_placeholder() {
        for (status, body) in [
            ("404 Not Found", png(4, 6)),
            ("200 OK", b"<html>not an image</html>".to_vec()),
            ("200 OK", png(4, 6)[..40].to_vec()),
            ("200 OK", Vec::new()),
        ] {
            let url = serve(status, body).await;
            assert!(settle(&mut covers(), (24, 14), &url).await.contains("[No Cover]"));
        }
    }

    #[tokio::test]
    async fn fetch_stops_at_the_size_cap() {
        let client = http_client().unwrap();
        let url = serve("200 OK", vec![0; MAX_BYTES]).await;
        assert_eq!(fetch(&client, &url).await.unwrap().len(), MAX_BYTES);
        let url = serve("200 OK", vec![0; MAX_BYTES + 1]).await;
        assert!(fetch(&client, &url).await.unwrap_err().to_string().contains("larger than"));
    }

    #[test]
    fn decode_limits_dimensions() {
        assert!(decode(&png(MAX_SIDE + 1, 1)).is_err());
        let image = decode(&png(1200, 1800)).unwrap();
        assert_eq!((image.width(), image.height()), KEPT_SIZE);
    }

    #[tokio::test]
    async fn covers_of_an_earlier_page_are_ignored() {
        let mut covers = covers();
        covers.cache.insert("old".into(), Cover::Loading);
        covers.cache.insert("bad".into(), Cover::Failed);
        covers.start_page();
        assert!(covers.cache.is_empty());
        covers.sender.send(("old".into(), Cover::Failed)).unwrap();
        assert!(!covers.update() && covers.cache.is_empty());
    }

    #[test]
    fn a_full_cache_keeps_only_what_is_on_screen() {
        let mut covers = covers();
        for i in 0..MAX_CACHED {
            covers.cache.insert(i.to_string(), Cover::Failed);
        }
        covers.trim(&["0"]);
        assert_eq!(covers.cache.len(), MAX_CACHED);
        covers.cache.insert("new".into(), Cover::Failed);
        covers.trim(&["0"]);
        assert_eq!(covers.cache.keys().collect::<Vec<_>>(), ["0"]);
    }

    #[tokio::test]
    async fn a_cut_cover_stays_inside_its_clip_without_rescaling() {
        let url = serve("200 OK", png(400, 617)).await;
        let mut covers = covers();
        settle(&mut covers, (24, 14), &url).await;
        let mut terminal = Terminal::new(TestBackend::new(24, 14)).unwrap();
        let (full, clip) = (Rect::new(0, 0, 24, 14), Rect::new(0, 0, 24, 5));
        terminal.draw(|f| covers.draw(f, full, clip, Some(&url))).unwrap();
        let buffer = terminal.backend().buffer();
        assert!((0..24).any(|x| buffer[(x, 4)] != ratatui::buffer::Cell::default()));
        assert!((5..14).all(|y| (0..24).all(|x| buffer[(x, y)] == ratatui::buffer::Cell::default())));
        assert!(matches!(&covers.cache[&url], Cover::Ready(p) if p.needs_resize(&RESIZE, full).is_none()));
    }

    /// A second scaling would happen while drawing
    #[test]
    fn centered_cover_needs_no_second_scaling() {
        for (width, height) in [(400, 617), (480, 737), (400, 612), (617, 400), (50, 77), (333, 500)] {
            for font in [(10, 20), (8, 17), (9, 18), (11, 23)] {
                let image = ImageSource::new(DynamicImage::new_luma8(width, height), font, Rgba([0; 4]));
                for (columns, rows) in (2..50).flat_map(|c| (1..30).map(move |r| (c, r))) {
                    let area = Rect::new(0, 0, columns, rows);
                    let size = RESIZE.render_area(&image, font, area);
                    assert_eq!(RESIZE.render_area(&image, font, size), size, "{width}x{height} in {area}");
                }
            }
        }
    }
}
