//! Cover images: fetched, decoded and scaled in background tasks, and kept in memory,
//! with the fetched bytes on disk for the next run.

use crate::diskcache::DiskCache;
use crate::kitty;
use anyhow::{Context, Result};
use futures_util::StreamExt;
use image::{DynamicImage, ImageReader, Limits};
use ratatui::{
    buffer::{Buffer, Cell},
    layout::{Constraint, Flex, Layout, Rect},
    style::{Color, Style},
    widgets::{Paragraph, Widget},
};
use ratatui_image::{
    picker::{Picker, ProtocolType},
    protocol::{StatefulProtocol, StatefulProtocolType},
    FilterType, Resize, ResizeEncodeRender,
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

/// Where a cover goes
#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    /// The cover is scaled to this
    pub area: Rect,
    /// The part of `area` that may be drawn
    pub clip: Rect,
    pub url: Option<String>,
    /// The popups under it; 0 for a cover behind them all
    pub layer: usize,
}

/// A cover is scaled and sent to the terminal for one size, so one in a popup
/// has a state apart from the card of the same comic
type Key = (String, bool);

pub struct Covers {
    /// Knows the terminal's graphics protocol and font size
    pub picker: Picker,
    pub placeholder_color: Color,
    client: Client,
    /// The cache on disk and its size cap in bytes; None keeps covers in memory only
    pub disk: Option<(DiskCache, u64)>,
    cache: HashMap<Key, Cover>,
    fetches: Arc<Semaphore>,
    /// Dropping or aborting these stops fetches
    tasks: JoinSet<()>,
    finished: mpsc::UnboundedReceiver<(Key, Cover)>,
    sender: mpsc::UnboundedSender<(Key, Cover)>,
}

impl Covers {
    pub fn new(client: Client) -> Self {
        let (sender, finished) = mpsc::unbounded_channel();
        Self {
            picker: Picker::halfblocks(),
            placeholder_color: Color::Reset,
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
            self.cache.retain(|(url, _), _| on_screen.contains(&url.as_str()));
        }
    }

    /// Take in finished covers, returning whether there were any
    pub fn update(&mut self) -> bool {
        while self.tasks.try_join_next().is_some() {}
        let mut changed = false;
        while let Ok((key, cover)) = self.finished.try_recv() {
            // One that is not awaited belongs to an earlier page
            if let Some(entry @ Cover::Loading) = self.cache.get_mut(&key) {
                *entry = cover;
                changed = true;
            }
        }
        changed
    }

    /// Draw a cover, or a placeholder while it is fetched or scaled, into the cells
    /// of its clip that none of the popups `above` it covers
    pub fn draw(&mut self, screen: &mut Buffer, place: &Placement, above: &[Rect]) {
        let shown = exposed(place.clip.intersection(screen.area), above);
        if shown.is_empty() {
            return;
        }
        // Drawn whole apart from the screen, then copied cell by cell
        let mut whole = Buffer::empty(place.area);
        let color = self.placeholder_color;
        let placeholder = |text: &str, screen: &mut Buffer, mut whole: Buffer| {
            draw_placeholder(&mut whole, place.clip, text, color);
            copy(&whole, screen, &shown);
        };
        let Some(url) = &place.url else {
            return placeholder("[No Cover]", screen, whole);
        };
        let key = (url.clone(), place.layer > 0);
        if !self.cache.contains_key(&key) {
            self.cache.insert(key.clone(), Cover::Loading);
            let disk = self.disk.clone();
            let cover = load(self.client.clone(), url.clone(), disk, self.fetches.clone(), self.picker.clone());
            self.spawn(key.clone(), cover);
        }
        let Some(entry) = self.cache.get_mut(&key) else { return };
        let protocol = match entry {
            Cover::Loading => return placeholder("Loading...", screen, whole),
            Cover::Failed => return placeholder("[No Cover]", screen, whole),
            Cover::Ready(protocol) => protocol,
        };
        if let Some(size) = protocol.needs_resize(&RESIZE, place.area) {
            // Scaling and encoding are too slow to do while drawing
            if let Cover::Ready(protocol) = std::mem::replace(entry, Cover::Loading) {
                self.spawn(key, encode(protocol, size));
            }
            return placeholder("Loading...", screen, whole);
        }
        let size = protocol.size_for(RESIZE, place.area);
        // ratatui-image moves the cursor wrongly after a Kitty image one column wide
        if size.width < 2 {
            return placeholder("[No Cover]", screen, whole);
        }
        let [image] = Layout::horizontal([Constraint::Length(size.width)])
            .flex(Flex::Center)
            .areas(Rect { height: size.height, ..place.area });
        match protocol.protocol_type() {
            StatefulProtocolType::Kitty(state) => {
                let id = state.unique_id;
                let parts: Vec<Rect> = shown.iter().map(|r| r.intersection(image)).filter(|r| r.width >= 2).collect();
                // The first draw sends the image, so it must be one that reaches the screen
                if parts.is_empty() {
                    return;
                }
                let rows = parts.iter().map(|p| kitty::row(id, p.y - image.y, p.x - image.x, p.width));
                let Some(rows) = rows.collect::<Option<Vec<String>>>() else {
                    return placeholder("[No Cover]", screen, whole);
                };
                protocol.render(image, &mut whole);
                // The first draw of a size holds the pixels, ahead of its first row
                let first = whole[(image.x, image.y)].symbol();
                let mut transmit = first.split_once("\x1b[s").map(|(data, _)| data.to_string());
                for (part, row) in parts.iter().zip(rows) {
                    screen[(part.x, part.y)].set_symbol(&(transmit.take().unwrap_or_default() + &row));
                    for x in part.x + 1..part.right() {
                        screen[(x, part.y)].set_skip(true);
                    }
                }
            }
            StatefulProtocolType::Halfblocks(_) => {
                protocol.render(image, &mut whole);
                copy(&whole, screen, &shown);
            }
            // shortcut: Sixel and iTerm2 send an image whole, so a cut one is not
            // drawn; crop the pixels if that gap matters
            _ if shown.iter().map(|r| r.intersection(image).area()).sum::<u32>() < image.area() => {
                placeholder("⋯", screen, whole)
            }
            _ => protocol.render(image, screen),
        }
    }

    /// Run `work` in the background; an error or a panic makes the cover `Failed`
    fn spawn(&mut self, key: Key, work: impl std::future::Future<Output = Result<Cover>> + Send + 'static) {
        let sender = self.sender.clone();
        self.tasks.spawn(async move {
            let cover = work.await.unwrap_or(Cover::Failed);
            // Fails only when the app is quitting
            let _ = sender.send((key, cover));
        });
    }
}

/// The rows of `clip`, cut into what lies outside all of `popups`
fn exposed(clip: Rect, popups: &[Rect]) -> Vec<Rect> {
    let mut parts: Vec<Rect> = clip.rows().filter(|r| !r.is_empty()).collect();
    for popup in popups {
        parts = parts
            .into_iter()
            .flat_map(|row| {
                let hidden = row.intersection(*popup);
                if hidden.is_empty() {
                    return [row, Rect::ZERO];
                }
                let left = Rect { width: hidden.x - row.x, ..row };
                let right = Rect { x: hidden.right(), width: row.right() - hidden.right(), ..row };
                [left, right]
            })
            .filter(|r| !r.is_empty())
            .collect();
    }
    parts
}

/// Copy what was drawn within `parts`; blank cells leave the screen as it is
fn copy(from: &Buffer, screen: &mut Buffer, parts: &[Rect]) {
    for position in parts.iter().flat_map(|part| part.intersection(from.area).positions()) {
        if from[position] != Cell::default() {
            screen[position] = from[position].clone();
        }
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

fn draw_placeholder(buffer: &mut Buffer, area: Rect, text: &str, color: Color) {
    let [middle] = Layout::vertical([Constraint::Length(1)]).flex(Flex::Center).areas(area);
    let text = Paragraph::new(text).centered().style(Style::default().fg(color));
    text.render(middle, buffer);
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

    fn card(area: Rect, url: &str) -> Placement {
        Placement { area, clip: area, url: Some(url.to_string()), layer: 0 }
    }

    fn key(url: &str) -> Key {
        (url.to_string(), false)
    }

    fn draw(covers: &mut Covers, (width, height): (u16, u16), url: &str) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                covers.draw(f.buffer_mut(), &card(area, url), &[])
            })
            .unwrap();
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
            assert!(
                matches!(&covers.cache[&key(&url)], Cover::Ready(p) if p.needs_resize(&RESIZE, Rect::new(0, 0, size.0, size.1)).is_none())
            );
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
        covers.cache.insert(key("old"), Cover::Loading);
        covers.cache.insert(key("bad"), Cover::Failed);
        covers.start_page();
        assert!(covers.cache.is_empty());
        covers.sender.send((key("old"), Cover::Failed)).unwrap();
        assert!(!covers.update() && covers.cache.is_empty());
    }

    #[test]
    fn a_full_cache_keeps_only_what_is_on_screen() {
        let mut covers = covers();
        for i in 0..MAX_CACHED {
            covers.cache.insert(key(&i.to_string()), Cover::Failed);
        }
        covers.trim(&["0"]);
        assert_eq!(covers.cache.len(), MAX_CACHED);
        covers.cache.insert(key("new"), Cover::Failed);
        covers.trim(&["0"]);
        assert_eq!(covers.cache.keys().collect::<Vec<_>>(), [&key("0")]);
    }

    #[test]
    fn popups_cut_covers_around_themselves() {
        let clip = Rect::new(0, 0, 10, 4);
        // A corner: rows 0 and 1 stay whole, 2 and 3 keep their left side
        let parts = exposed(clip, &[Rect::new(6, 2, 20, 20)]);
        assert_eq!(parts.iter().map(|r| r.area()).sum::<u32>(), 40 - 8);
        assert!(parts.iter().all(|r| !r.intersects(Rect::new(6, 2, 20, 20))));
        // Through the middle, both sides stay
        assert_eq!(exposed(Rect::new(0, 0, 10, 1), &[Rect::new(3, 0, 4, 1)]), [Rect::new(0, 0, 3, 1), Rect::new(7, 0, 3, 1)]);
        assert!(exposed(clip, &[Rect::new(0, 0, 10, 4)]).is_empty());
    }

    #[tokio::test]
    async fn two_sizes_of_a_cover_settle_apart() {
        let url = serve("200 OK", png(400, 617)).await;
        let mut covers = covers();
        covers.picker.set_protocol_type(ProtocolType::Kitty);
        let grid = card(Rect::new(0, 0, 24, 14), &url);
        let popup = Placement { layer: 1, ..card(Rect::new(30, 0, 28, 18), &url) };
        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        // A popup over the right half of the card
        let above = [Rect::new(12, 4, 48, 16)];
        let mut frame = |covers: &mut Covers| {
            covers.update();
            terminal
                .draw(|f| {
                    covers.draw(f.buffer_mut(), &grid, &above);
                    covers.draw(f.buffer_mut(), &popup, &[]);
                })
                .unwrap()
                .buffer
                .clone()
        };
        let mut frames = Vec::new();
        tokio::time::timeout(Duration::from_secs(20), async {
            while frames.last().is_none_or(|b: &Buffer| b.content().iter().any(|c| c.symbol() == "L")) {
                frames.push(frame(&mut covers));
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the two sizes keep replacing each other");
        assert_eq!(covers.cache.len(), 2);

        // Sent once each, then the same cells draw after draw
        let (sent, next, last) = (frames.pop().unwrap(), frame(&mut covers), frame(&mut covers));
        let sends = |b: &Buffer| b.content().iter().filter(|c| c.symbol().contains("a=T")).count();
        assert_eq!((sends(&next), sends(&last)), (0, 0));
        assert!(sends(&sent) > 0 && next == last);
        // The card shows left of the popup, in every row of its image
        let rows = (0..14).filter(|&y| (0..12).any(|x| next[(x, y)].symbol().contains(kitty::PLACEHOLDER)));
        assert_eq!(rows.count(), 14);
        assert!(above[0]
            .intersection(grid.area)
            .positions()
            .all(|p| !next[p].skip && !next[p].symbol().contains(kitty::PLACEHOLDER)));
    }

    /// The random ids of many covers include both halves of the top byte
    #[test]
    fn kitty_cells_name_the_image_that_was_sent() {
        let mut covers = covers();
        covers.picker.set_protocol_type(ProtocolType::Kitty);
        let area = Rect::new(0, 0, 24, 14);
        let mut high = 0;
        for i in 0..64 {
            let url = i.to_string();
            let mut protocol = covers.picker.new_resize_protocol(DynamicImage::new_luma8(40, 60));
            if let Some(size) = protocol.needs_resize(&RESIZE, area) {
                protocol.resize_encode(&RESIZE, size);
            }
            covers.cache.insert(key(&url), Cover::Ready(Box::new(protocol)));
            let mut screen = Buffer::empty(area);
            covers.draw(&mut screen, &card(area, &url), &[]);
            let cells: Vec<&str> = screen.content().iter().map(Cell::symbol).filter(|s| s.contains(kitty::PLACEHOLDER)).collect();
            let sent: u32 = cells[0].split("i=").nth(1).unwrap().split(',').next().unwrap().parse().unwrap();
            assert!(cells.iter().all(|cell| kitty::tests::named(cell).0 == sent), "{sent:#x}");
            high += usize::from(sent >> 24 > 127);
        }
        assert!(high > 0);
    }

    #[test]
    fn a_kitty_image_with_too_many_rows_says_so() {
        let mut covers = covers();
        covers.picker.set_protocol_type(ProtocolType::Kitty);
        let area = Rect::new(0, 0, 12, 300);
        let mut protocol = covers.picker.new_resize_protocol(DynamicImage::new_luma8(120, 6000));
        if let Some(size) = protocol.needs_resize(&RESIZE, area) {
            protocol.resize_encode(&RESIZE, size);
        }
        covers.cache.insert(key("tall"), Cover::Ready(Box::new(protocol)));
        let mut screen = Buffer::empty(area);
        covers.draw(&mut screen, &card(area, "tall"), &[]);
        let text: String = screen.content().iter().map(Cell::symbol).collect();
        assert!(text.contains("[No Cover]") && !text.contains(kitty::PLACEHOLDER));
    }

    #[tokio::test]
    async fn a_cut_cover_stays_inside_its_clip_without_rescaling() {
        let url = serve("200 OK", png(400, 617)).await;
        let mut covers = covers();
        settle(&mut covers, (24, 14), &url).await;
        let mut terminal = Terminal::new(TestBackend::new(24, 14)).unwrap();
        let (full, clip) = (Rect::new(0, 0, 24, 14), Rect::new(0, 0, 24, 5));
        let cut = Placement { clip, ..card(full, &url) };
        terminal.draw(|f| covers.draw(f.buffer_mut(), &cut, &[])).unwrap();
        let buffer = terminal.backend().buffer();
        assert!((0..24).any(|x| buffer[(x, 4)] != ratatui::buffer::Cell::default()));
        assert!((5..14).all(|y| (0..24).all(|x| buffer[(x, y)] == ratatui::buffer::Cell::default())));
        assert!(matches!(&covers.cache[&key(&url)], Cover::Ready(p) if p.needs_resize(&RESIZE, full).is_none()));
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
