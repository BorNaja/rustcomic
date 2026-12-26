//! Page Peek: the pages of a finished download's `.cbz` files, one at a time.
//! They are decoded and scaled in the background, and only those around the
//! one shown are kept.

use crate::app::{App, Message, Modal};
use crate::cbz::{self, Cbz, Page, PageInfo};
use crate::download::DownloadStatus;
use crate::naming::has_extension;
use crossterm::event::KeyCode;
use image::imageops::FilterType;
use ratatui::layout::Rect;
use ratatui_image::{
    picker::{Picker, ProtocolType},
    protocol::StatefulProtocol,
    Resize, ResizeEncodeRender,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

pub const RESIZE: Resize = Resize::Fit(Some(FilterType::Triangle));

type Book = Arc<Mutex<Cbz>>;

/// A page ready to be shown
pub struct Shown {
    /// None if not even the header can be read
    pub info: Option<PageInfo>,
    /// Why the page does not decode
    pub error: Option<String>,
    /// None without a graphics protocol, or after an error
    pub image: Option<Box<StatefulProtocol>>,
}

/// What a background job sends back
pub enum Answer {
    Opened(Result<(Book, Vec<Page>), String>),
    Page { index: usize, area: Rect, shown: Shown },
}

pub struct Peek {
    pub title: String,
    /// The `.cbz` files of the download
    pub files: Vec<PathBuf>,
    pub file: usize,
    /// Of the file being shown; an answer with another is stale
    id: u64,
    book: Option<Book>,
    pub pages: Vec<Page>,
    pub page: usize,
    /// Why the file has no pages to show
    pub error: Option<String>,
    pub cache: HashMap<usize, Shown>,
    /// The cells that pages are scaled to, known once drawn
    area: Rect,
}

impl Peek {
    fn new(title: String, files: Vec<PathBuf>, id: u64) -> Self {
        Self {
            title,
            files,
            file: 0,
            id,
            book: None,
            pages: Vec::new(),
            page: 0,
            error: None,
            cache: HashMap::new(),
            area: Rect::ZERO,
        }
    }

    /// Scale pages to `area`; those of another size are done again
    pub fn fit(&mut self, area: Rect) {
        if self.area != area {
            self.area = area;
            self.cache.clear();
        }
    }

    /// The page shown and those to have ready, the most urgent first
    fn wanted(&self) -> impl Iterator<Item = usize> + '_ {
        let page = Some(self.page);
        let around = [page, page.map(|p| p + 1), self.page.checked_sub(1), page.map(|p| p + 2)];
        around.into_iter().flatten().filter(|&p| p < self.pages.len())
    }

    fn turn(&mut self, page: usize) {
        self.page = page.min(self.pages.len().saturating_sub(1));
        let keep: Vec<usize> = self.wanted().collect();
        self.cache.retain(|page, _| keep.contains(page));
    }

    fn switch(&mut self, file: usize, id: u64) {
        *self = Self { area: self.area, file, ..Self::new(std::mem::take(&mut self.title), std::mem::take(&mut self.files), id) };
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

impl App {
    /// Open Page Peek on the download at `index`, or say why there is nothing to see
    pub(crate) fn open_peek(&mut self, index: usize) {
        let Some(task) = self.downloads.get(index) else { return };
        let saved = task.saved.as_ref().filter(|_| task.status == DownloadStatus::Completed);
        let Some(saved) = saved else {
            self.error_message = Some("Page Peek needs a completed download".into());
            return;
        };
        let is_cbz = |p: &&PathBuf| has_extension(p, &["cbz"]);
        let mut files: Vec<PathBuf> = saved.paths.iter().filter(is_cbz).cloned().collect();
        if files.is_empty() {
            self.error_message = Some("Page Peek only reads .cbz files, and this download has none".into());
            return;
        }
        files.retain(|f| f.is_file());
        if files.is_empty() {
            self.error_message = Some("The files are no longer here (moved, or deleted after a sync)".into());
            return;
        }
        files.sort_by(|a, b| cbz::natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
        let title = task.title.clone();
        self.last_id += 1;
        self.active_modal = Some(Modal::Peek(Box::new(Peek::new(title, files, self.last_id))));
    }

    pub(crate) fn handle_peek(&mut self, code: KeyCode) {
        let Some(Modal::Peek(peek)) = &mut self.active_modal else { return };
        let file = match code {
            KeyCode::Esc | KeyCode::Char('q' | 'p') => return self.close_modal(),
            // Up and Down are what the wheel sends
            KeyCode::Left | KeyCode::Up | KeyCode::Char('h') => return peek.turn(peek.page.saturating_sub(1)),
            KeyCode::Right | KeyCode::Down | KeyCode::Char('l') => return peek.turn(peek.page + 1),
            KeyCode::Home | KeyCode::Char('g') => return peek.turn(0),
            KeyCode::End | KeyCode::Char('G') => return peek.turn(usize::MAX),
            KeyCode::Char('[') => peek.file.saturating_sub(1),
            KeyCode::Char(']') => (peek.file + 1).min(peek.files.len() - 1),
            _ => return,
        };
        if file != peek.file {
            self.last_id += 1;
            peek.switch(file, self.last_id);
        }
    }

    /// Start the next job of Page Peek. One runs at a time, so that quick steps
    /// never pile up decodes of pages already passed.
    pub(crate) fn pump_peek(&mut self) {
        if self.peek_busy {
            return;
        }
        let Some(Modal::Peek(peek)) = &self.active_modal else { return };
        let (id, sender) = (peek.id, self.sender.clone());
        let job: Box<dyn FnOnce() -> Answer + Send> = match &peek.book {
            None if peek.error.is_none() => {
                let path = peek.files[peek.file].clone();
                Box::new(move || Answer::Opened(open(&path)))
            }
            Some(book) if !peek.area.is_empty() => {
                let Some(index) = peek.wanted().find(|p| !peek.cache.contains_key(p)) else { return };
                let (book, page, area) = (book.clone(), peek.pages[index].clone(), peek.area);
                let picker = self.covers.picker.clone();
                Box::new(move || Answer::Page { index, area, shown: render(&book, &page, area, &picker) })
            }
            _ => return,
        };
        // What a panic in the decoder leaves to say
        let index = peek.wanted().find(|p| !peek.cache.contains_key(p));
        let (area, opening) = (peek.area, peek.book.is_none());
        self.peek_busy = true;
        tokio::spawn(async move {
            let answer = tokio::task::spawn_blocking(job).await.unwrap_or_else(|_| {
                let why = "decoding crashed".to_string();
                match index.filter(|_| !opening) {
                    Some(index) => Answer::Page { index, area, shown: Shown { info: None, error: Some(why), image: None } },
                    None => Answer::Opened(Err(why)),
                }
            });
            // Fails only when the app is quitting
            let _ = sender.send(Message::Peek { id, answer });
        });
    }

    pub(crate) fn show_peek(&mut self, id: u64, answer: Answer) {
        self.peek_busy = false;
        let Some(Modal::Peek(peek)) = &mut self.active_modal else { return };
        if peek.id != id {
            return;
        }
        match answer {
            Answer::Opened(opened) => {
                let opened = opened.and_then(|(book, pages)| match pages.is_empty() {
                    true => Err("no images in it".into()),
                    false => Ok((book, pages)),
                });
                match opened {
                    Ok((book, pages)) => (peek.book, peek.pages) = (Some(book), pages),
                    Err(why) => {
                        let why = format!("{}: {why}", file_name(&peek.files[peek.file]));
                        // With no other file to go to, there is nothing to show
                        if peek.files.len() == 1 {
                            self.close_modal();
                            self.error_message = Some(why);
                        } else {
                            peek.error = Some(why);
                        }
                    }
                }
            }
            Answer::Page { index, area, shown } => {
                if area == peek.area && peek.wanted().any(|p| p == index) {
                    peek.cache.insert(index, shown);
                }
            }
        }
    }
}

fn open(path: &Path) -> Result<(Book, Vec<Page>), String> {
    let book = Cbz::open(path).map_err(|e| format!("{e:#}"))?;
    let pages = book.pages().to_vec();
    Ok((Arc::new(Mutex::new(book)), pages))
}

/// Read, check and scale one page. Blocks.
fn render(book: &Book, page: &Page, area: Rect, picker: &Picker) -> Shown {
    let mut shown = Shown { info: None, error: None, image: None };
    let data = book.lock().unwrap_or_else(PoisonError::into_inner).read(page);
    let decoded = data.and_then(|data| {
        shown.info = cbz::header(&data).ok();
        cbz::decode(&data)
    });
    let mut image = match decoded {
        Ok(decoded) => decoded.image,
        Err(e) => {
            shown.error = Some(format!("{e:#}"));
            return shown;
        }
    };
    // As turned by its EXIF data
    if let Some(info) = &mut shown.info {
        (info.width, info.height) = (image.width(), image.height());
    }
    // Half blocks are too coarse to judge a scan by
    if picker.protocol_type() == ProtocolType::Halfblocks {
        return shown;
    }
    // Only what the screen can show is kept in memory
    let (font_width, font_height) = picker.font_size();
    let width = u32::from(area.width) * u32::from(font_width);
    let height = u32::from(area.height) * u32::from(font_height);
    if image.width() > width || image.height() > height {
        image = image.resize(width, height, FilterType::Triangle);
    }
    let mut protocol = picker.new_resize_protocol(image);
    if let Some(size) = protocol.needs_resize(&RESIZE, area) {
        protocol.resize_encode(&RESIZE, size);
    }
    match protocol.last_encoding_result() {
        Some(Err(e)) => shown.error = Some(format!("cannot show it: {e}")),
        _ => shown.image = Some(Box::new(protocol)),
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::tests::zip_of;
    use crate::cbz::tests::page;
    use crate::download::{tests::temp_dir, DownloadTask, Saved};
    use crate::ui;
    use clap::Parser;
    use crossterm::event::KeyEvent;
    use image::ImageFormat;
    use ratatui::{backend::TestBackend, Terminal};
    use std::fs;

    /// An app on the Downloads tab, with one completed download of these files
    fn app(dir: &Path, files: &[(&str, Vec<u8>)]) -> App {
        let mut app = App::new(crate::Args::parse_from(["x"]), None).unwrap();
        app.active_tab = crate::app::ActiveTab::Downloads;
        let paths = files.iter().map(|(name, bytes)| {
            fs::write(dir.join(name), bytes).unwrap();
            dir.join(name)
        });
        let saved = Saved { size: 1, folder: dir.into(), files: None, note: None, paths: paths.collect() };
        let mut task = DownloadTask::new(1, "Saga".into(), "u".into());
        (task.status, task.saved) = (DownloadStatus::Completed, Some(saved));
        app.downloads.push(task);
        app
    }

    /// A book of `count` pages, listed out of order
    fn book(count: usize) -> Vec<u8> {
        let jpg = page(40, 60, ImageFormat::Jpeg);
        let names: Vec<String> = (1..=count).rev().map(|n| format!("p{n}.jpg")).collect();
        zip_of(&names.iter().map(|n| (n.as_str(), jpg.as_slice())).collect::<Vec<_>>())
    }

    fn key(app: &mut App, code: KeyCode) {
        app.handle_key(KeyEvent::from(code));
    }

    fn peek(app: &App) -> &Peek {
        match &app.active_modal {
            Some(Modal::Peek(peek)) => peek,
            _ => panic!("no Page Peek"),
        }
    }

    fn screen(app: &mut App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|f| ui::draw(f, app)).unwrap();
        terminal.backend().buffer().content().iter().map(|c| c.symbol()).collect()
    }

    /// Run the jobs until there are none left
    async fn settle(app: &mut App) {
        loop {
            app.pump_peek();
            if !app.peek_busy {
                return;
            }
            let message = app.messages.recv().await.unwrap();
            app.handle_message(message);
        }
    }

    /// Open the peek, and wait for its first pages
    async fn open(app: &mut App) {
        key(app, KeyCode::Char('p'));
        settle(app).await;
        screen(app);
        settle(app).await;
    }

    fn cached(app: &App) -> Vec<usize> {
        let mut pages: Vec<usize> = peek(app).cache.keys().copied().collect();
        pages.sort();
        pages
    }

    #[tokio::test]
    async fn steps_through_pages_within_bounds_keeping_few() {
        let dir = temp_dir();
        let mut app = app(&dir, &[("a.cbz", book(12))]);
        open(&mut app).await;
        assert_eq!(peek(&app).pages[1].name, "p2.jpg");
        assert_eq!(cached(&app), [0, 1, 2]);
        for (code, page) in [
            (KeyCode::Char('h'), 0),
            (KeyCode::Left, 0),
            (KeyCode::Char('l'), 1),
            (KeyCode::Right, 2),
            (KeyCode::Char('G'), 11),
            (KeyCode::Char('l'), 11),
            (KeyCode::Char('g'), 0),
            (KeyCode::End, 11),
            (KeyCode::Home, 0),
        ] {
            key(&mut app, code);
            assert_eq!(peek(&app).page, page, "{code:?}");
            assert!(cached(&app).len() <= 4);
        }
        for _ in 0..5 {
            key(&mut app, KeyCode::Char('l'));
        }
        settle(&mut app).await;
        assert_eq!(cached(&app), [4, 5, 6, 7]);
        let shown = screen(&mut app);
        for part in ["a.cbz", "Page 6 / 12", "p6.jpg", "40×60", "JPEG", "[Esc] Close"] {
            assert!(shown.contains(part), "{part}: {shown}");
        }
        assert!(!shown.contains("file 1/") && !shown.contains("Loading..."), "{shown}");
        for close in [KeyCode::Esc, KeyCode::Char('q'), KeyCode::Char('p')] {
            if app.active_modal.is_none() {
                key(&mut app, KeyCode::Char('p'));
                assert!(app.active_modal.is_some());
            }
            key(&mut app, close);
            assert!(app.active_modal.is_none() && !app.should_quit, "{close:?}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn switches_files_and_discards_stale_answers() {
        let dir = temp_dir();
        let mut app = app(&dir, &[("v10.cbz", book(2)), ("v2.cbz", book(3)), ("v3.cbz", b"junk".to_vec())]);
        open(&mut app).await;
        assert!(screen(&mut app).contains("v2.cbz  (file 1/3)"));
        key(&mut app, KeyCode::Char('['));
        assert_eq!(peek(&app).file, 0);
        key(&mut app, KeyCode::Char('l'));

        // A page asked for, then the file changed before it arrived
        let Some(Modal::Peek(shown)) = &mut app.active_modal else { panic!() };
        shown.cache.clear();
        app.pump_peek();
        assert!(app.peek_busy);
        key(&mut app, KeyCode::Char(']'));
        // Nothing else starts while it runs
        app.pump_peek();
        let message = app.messages.recv().await.unwrap();
        app.handle_message(message);
        assert!(peek(&app).cache.is_empty() && peek(&app).pages.is_empty() && !app.peek_busy);
        assert_eq!((peek(&app).file, peek(&app).page), (1, 0));

        // The broken one says so and can be left again
        settle(&mut app).await;
        assert!(screen(&mut app).contains("v3.cbz: not a zip"));
        key(&mut app, KeyCode::Char(']'));
        settle(&mut app).await;
        screen(&mut app);
        settle(&mut app).await;
        key(&mut app, KeyCode::Char(']'));
        assert_eq!(peek(&app).file, 2);
        assert!(screen(&mut app).contains("v10.cbz  (file 3/3)"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn says_why_there_is_nothing_to_see() {
        let dir = temp_dir();
        let message = |app: &mut App| {
            key(app, KeyCode::Char('p'));
            let why = app.error_message.take().unwrap_or_default();
            assert!(app.active_modal.is_none(), "{why}");
            why
        };
        let mut cbr = app(&dir, &[("a.cbr", b"Rar!".to_vec())]);
        assert!(message(&mut cbr).contains("only reads .cbz"));
        let mut cb7 = app(&dir, &[("a.cb7", b"7z".to_vec())]);
        assert!(message(&mut cb7).contains("only reads .cbz"));
        let mut gone = app(&dir, &[("a.cbz", book(1))]);
        fs::remove_file(dir.join("a.cbz")).unwrap();
        assert!(message(&mut gone).contains("no longer here"));
        gone.downloads[0].status = DownloadStatus::Failed;
        assert!(message(&mut gone).contains("completed"));

        for bytes in [b"junk".to_vec(), zip_of(&[("ComicInfo.xml", b"x")])] {
            let mut broken = app(&dir, &[("b.cbz", bytes)]);
            key(&mut broken, KeyCode::Char('p'));
            settle(&mut broken).await;
            assert!(broken.active_modal.is_none());
            assert!(broken.error_message.as_ref().is_some_and(|w| w.starts_with("b.cbz:")), "{:?}", broken.error_message);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn draws_the_image_or_says_what_the_page_is() {
        let dir = temp_dir();
        let jpg = page(900, 1400, ImageFormat::Jpeg);
        let zip = zip_of(&[("1.jpg", &jpg), ("2.jpg", &jpg[..jpg.len() / 2])]);
        for protocol in [ProtocolType::Kitty, ProtocolType::Halfblocks] {
            let mut app = app(&dir, &[("a.cbz", zip.clone())]);
            app.covers.picker.set_protocol_type(protocol);
            open(&mut app).await;
            let graphics = protocol == ProtocolType::Kitty;
            assert_eq!(peek(&app).cache[&0].image.is_some(), graphics);
            let shown = screen(&mut app);
            assert!(shown.contains("900×1400"), "{shown}");
            assert_eq!(shown.contains(crate::kitty::PLACEHOLDER), graphics);
            assert_eq!(shown.contains("no image protocol"), !graphics);

            key(&mut app, KeyCode::Char('l'));
            let shown = screen(&mut app);
            assert!(shown.contains("truncated JPEG") && shown.contains("900×1400"), "{shown}");
            assert!(!shown.contains(crate::kitty::PLACEHOLDER));
            // Another size: the pages are done again
            let mut terminal = Terminal::new(TestBackend::new(40, 12)).unwrap();
            terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
            assert!(peek(&app).cache.is_empty());
            for (width, height) in [(1, 1), (10, 4), (200, 60)] {
                let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
                terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
                settle(&mut app).await;
                terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
