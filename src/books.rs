//! The checklist of the books on one page, opened from a download that waits for
//! the choice.

use crate::app::{App, Modal};
use crate::download::{DownloadOptions, DownloadStatus, DownloadTask};
use crate::scraper::DownloadGroup;
use crossterm::event::KeyCode;
use std::sync::Arc;

pub struct BookPicker {
    /// The download that waits
    id: u64,
    pub title: String,
    pub groups: Vec<DownloadGroup>,
    /// For each group
    pub ticked: Vec<bool>,
    pub cursor: usize,
}

impl BookPicker {
    /// Nothing is ticked: pages list the same story in several formats
    pub fn new(task: &DownloadTask) -> Self {
        let groups = task.groups.clone();
        Self { id: task.id, title: task.title.clone(), ticked: vec![false; groups.len()], groups, cursor: 0 }
    }
}

impl App {
    /// Open the checklist of the download at `index`, if it waits for one
    pub(crate) fn open_books(&mut self, index: usize) {
        let Some(task) = self.downloads.get(index).filter(|t| t.status == DownloadStatus::Choosing) else { return };
        self.active_modal = Some(Modal::Books(BookPicker::new(task)));
    }

    pub(crate) fn handle_books(&mut self, code: KeyCode) {
        let Some(Modal::Books(picker)) = &mut self.active_modal else { return };
        match code {
            // The download goes on waiting
            KeyCode::Esc => self.close_modal(),
            KeyCode::Up | KeyCode::Char('k') => picker.cursor = picker.cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => picker.cursor = (picker.cursor + 1).min(picker.groups.len() - 1),
            KeyCode::Char(' ') => picker.ticked[picker.cursor] ^= true,
            KeyCode::Char('a') => {
                let all = picker.ticked.iter().all(|t| *t);
                picker.ticked.fill(!all);
            }
            KeyCode::Enter => {
                if !picker.ticked.contains(&true) {
                    picker.ticked[picker.cursor] = true;
                }
                let chosen = picker.groups.iter().zip(&picker.ticked).filter(|(_, t)| **t).map(|(g, _)| g.title.clone());
                let (id, chosen) = (picker.id, chosen.collect());
                self.active_modal = None;
                self.download_books(id, chosen);
            }
            _ => {}
        }
    }

    /// Put a download for each of `books` in the place of the one that waited
    fn download_books(&mut self, id: u64, books: Vec<String>) {
        let waiting = |t: &DownloadTask| t.id == id && t.status == DownloadStatus::Choosing;
        let Some(at) = self.downloads.iter().position(waiting) else { return };
        let page = self.downloads.remove(at);
        let vine = self.vine_client();
        for (n, book) in books.into_iter().enumerate() {
            // The first takes over the entry in the history
            let id = if n == 0 {
                id
            } else {
                self.last_id += 1;
                self.last_id
            };
            // The settings it was queued with, but cancelled and resumed on its own
            let mut options =
                DownloadOptions { book: Some(book.clone()), keep_partial: Arc::default(), resume: None, ..page.options.clone() };
            for lookup in [&mut options.tag, &mut options.series].into_iter().flatten() {
                lookup.picked = None;
            }
            self.downloads.insert(at + n, DownloadTask::queued(id, book, page.url.clone(), options, vine.as_ref()));
        }
        self.update_downloads();
        self.record_history(&[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::ActiveTab;
    use crate::archive::tests::files_in;
    use crate::download::tests::{into_dir, temp_dir, two_books};
    use crate::scraper::ComicResult;
    use clap::Parser;
    use crossterm::event::KeyEvent;
    use std::time::Duration;

    fn app(dir: &std::path::Path) -> App {
        let mut app = App::new(crate::Args::parse_from(["x"]), None).unwrap();
        app.config = into_dir(dir).config;
        app
    }

    fn comic(url: &str) -> ComicResult {
        ComicResult { title: "Saga".into(), page_url: url.into(), ..ComicResult::default() }
    }

    fn keys(app: &mut App, codes: &[KeyCode]) {
        codes.iter().for_each(|code| app.handle_key(KeyEvent::from(*code)));
    }

    fn picker(app: &App) -> &BookPicker {
        let Some(Modal::Books(picker)) = &app.active_modal else { panic!("no checklist") };
        picker
    }

    fn list(app: &App) -> Vec<(u64, &str, DownloadStatus)> {
        app.downloads.iter().map(|t| (t.id, t.title.as_str(), t.status.clone())).collect()
    }

    /// Run what is queued until each download has ended or waits
    async fn settle(app: &mut App) {
        use DownloadStatus::{Downloading, Extracting, Pending};
        while app.downloads.iter().any(|t| matches!(t.status, Pending | Downloading | Extracting)) {
            let message = tokio::time::timeout(Duration::from_secs(10), app.messages.recv()).await;
            app.handle_message(message.expect("a download hangs").unwrap());
            app.update_downloads();
        }
    }

    #[tokio::test]
    async fn one_comic_asks_and_downloads_what_is_ticked() {
        let (dir, base) = (temp_dir(), two_books(false).await);
        let mut app = app(&dir);
        app.download(vec![comic(&base)], app.config.output_dir.clone());
        settle(&mut app).await;
        assert_eq!((picker(&app).ticked.clone(), picker(&app).cursor), (vec![false, false], 0));
        assert_eq!(files_in(&dir), []);

        keys(&mut app, &[KeyCode::Char(' '), KeyCode::Down, KeyCode::Char('j')]);
        assert_eq!((picker(&app).ticked.clone(), picker(&app).cursor), (vec![true, false], 1));
        keys(&mut app, &[KeyCode::Char('k'), KeyCode::Up, KeyCode::Char(' ')]);
        assert_eq!((picker(&app).ticked.clone(), picker(&app).cursor), (vec![false, false], 0));
        // The rest is ticked before all are cleared
        keys(&mut app, &[KeyCode::Char(' '), KeyCode::Char('a')]);
        assert_eq!(picker(&app).ticked, [true, true]);
        keys(&mut app, &[KeyCode::Char('a')]);
        assert_eq!(picker(&app).ticked, [false, false]);

        keys(&mut app, &[KeyCode::Char('a'), KeyCode::Enter]);
        assert!(app.active_modal.is_none());
        settle(&mut app).await;
        let done = DownloadStatus::Completed;
        assert_eq!(list(&app), [(1, "Saga Book 1 (2014)", done.clone()), (2, "Saga Book 3 (2019)", done)]);
        assert_eq!(files_in(&dir).len(), 2);
        assert!(!Arc::ptr_eq(&app.downloads[0].options.keep_partial, &app.downloads[1].options.keep_partial));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn enter_takes_the_highlighted_book_and_escape_none() {
        let (dir, base) = (temp_dir(), two_books(false).await);
        let mut app = app(&dir);
        app.download(vec![comic(&base)], app.config.output_dir.clone());
        settle(&mut app).await;
        keys(&mut app, &[KeyCode::Char(' '), KeyCode::Esc]);
        assert!(app.active_modal.is_none());
        assert_eq!(list(&app), [(1, "Saga", DownloadStatus::Choosing)]);

        // Asked again, nothing is ticked any more
        keys(&mut app, &[KeyCode::Enter]);
        assert_eq!(picker(&app).ticked, [false, false]);
        keys(&mut app, &[KeyCode::Down, KeyCode::Enter]);
        settle(&mut app).await;
        assert_eq!(list(&app), [(1, "Saga Book 3 (2019)", DownloadStatus::Completed)]);
        assert_eq!(files_in(&dir).into_iter().map(|(_, content)| content).collect::<Vec<_>>(), [b"three"]);

        // Later, another book of the same page
        app.download(vec![comic(&base)], app.config.output_dir.clone());
        settle(&mut app).await;
        keys(&mut app, &[KeyCode::Enter]);
        settle(&mut app).await;
        assert_eq!(list(&app).last(), Some(&(2, "Saga Book 1 (2014)", DownloadStatus::Completed)));
        assert_eq!(files_in(&dir).len(), 2);

        // One that waits is not cleared, but can be cancelled
        app.download(vec![comic(&base)], app.config.output_dir.clone());
        settle(&mut app).await;
        keys(&mut app, &[KeyCode::Esc, KeyCode::Char('d')]);
        assert_eq!(list(&app), [(3, "Saga", DownloadStatus::Choosing)]);
        keys(&mut app, &[KeyCode::Char('c'), KeyCode::Enter]);
        assert_eq!(list(&app), [(3, "Saga", DownloadStatus::Cancelled)]);
        assert!(app.active_modal.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn several_comics_wait_in_the_list_without_a_popup() {
        let (dir, base) = (temp_dir(), two_books(false).await);
        let mut app = app(&dir);
        app.download(vec![comic(&base), comic(&base)], app.config.output_dir.clone());
        settle(&mut app).await;
        assert!(app.active_modal.is_none() && app.active_tab == ActiveTab::Downloads);
        assert_eq!(list(&app), [(1, "Saga", DownloadStatus::Choosing), (2, "Saga", DownloadStatus::Choosing)]);
        assert_eq!(app.downloads[0].error.as_deref(), Some("2 books on this page"));
        assert_eq!(files_in(&dir), []);

        // The books take the place of their page
        keys(&mut app, &[KeyCode::Enter, KeyCode::Char('a'), KeyCode::Enter]);
        settle(&mut app).await;
        let ids: Vec<u64> = app.downloads.iter().map(|t| t.id).collect();
        assert_eq!((ids, app.downloads[2].status.clone()), (vec![1, 3, 2], DownloadStatus::Choosing));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn the_checklist_never_takes_keys_meant_for_another_screen() {
        let (dir, base) = (temp_dir(), two_books(false).await);
        let mut app = app(&dir);
        app.download(vec![comic(&base)], app.config.output_dir.clone());
        app.switch_tab(ActiveTab::Browse);
        settle(&mut app).await;
        assert!(app.active_modal.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
