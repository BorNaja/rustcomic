//! The Info pane: details of one comic, fetched when asked for, and the picker
//! of its ComicVine volume.

use crate::app::{directory, App, Message, Modal};
use crate::comicvine::{self, ComicVineMatch, MergedMetadata};
use crate::input::edit_text;
use crate::scraper::{self, ComicDetails, ComicResult};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent};

/// A folder being typed for one download
pub struct FolderPrompt {
    pub text: String,
    pub cursor: usize,
    pub error: Option<String>,
    /// What goes into it
    pub comics: Vec<ComicResult>,
    /// The Info pane it was opened from
    pub back: Option<InfoPane>,
    /// Set when series folders are looked up for it
    pub series: Option<SeriesPrefill>,
}

pub struct SeriesPrefill {
    pub id: u64,
    /// The text before the answer, which alone the answer may replace
    pub root: String,
    /// The text was replaced by the series folder
    pub filled: bool,
}

impl FolderPrompt {
    pub fn new(text: String, comics: Vec<ComicResult>, back: Option<InfoPane>) -> Self {
        Self { cursor: text.len(), text, error: None, comics, back, series: None }
    }
}

/// What is known from ComicVine about one page, kept for the session
#[derive(Default)]
pub struct VineState {
    /// The chosen or best one first
    pub matches: Vec<ComicVineMatch>,
    /// Of the first match
    pub meta: Option<MergedMetadata>,
    pub loading: bool,
    /// Why there is nothing, in a few words
    pub note: Option<String>,
    /// Only the answer to the last request counts
    pub request: u64,
}

pub struct VineAnswer {
    pub matches: Vec<ComicVineMatch>,
    pub meta: Option<MergedMetadata>,
}

/// The candidates of the Info pane's comic, to choose its volume from
pub struct MatchPicker {
    pub back: InfoPane,
    pub cursor: usize,
}

pub struct InfoPane {
    pub comic: ComicResult,
    pub scroll: u16,
    /// Why the details could not be loaded
    pub error: Option<String>,
}

impl App {
    /// The Info pane, also while the folder prompt is over it
    fn info_mut(&mut self) -> Option<&mut InfoPane> {
        match &mut self.active_modal {
            Some(Modal::Info(info)) => Some(info),
            Some(Modal::Folder(prompt)) => prompt.back.as_mut(),
            Some(Modal::Matches(picker)) => Some(&mut picker.back),
            _ => None,
        }
    }

    pub(crate) fn open_info(&mut self, index: usize) {
        let Some(comic) = self.comics.get(index) else { return };
        self.results_state.select(Some(index));
        self.active_modal = Some(Modal::Info(InfoPane { comic: comic.clone(), scroll: 0, error: None }));
        let url = comic.page_url.clone();
        // Again after a failure, not after an answer
        if !self.vine_states.get(&url).is_some_and(|s| s.loading || s.meta.is_some()) {
            self.ask_vine();
        }
        if self.details.contains_key(&url) || !self.fetching_details.insert(url.clone()) {
            return;
        }
        let (client, sender) = (self.client.clone(), self.sender.clone());
        tokio::spawn(async move {
            let result = scraper::get_details(&client, &url).await;
            // Fails only when the app is quitting
            let _ = sender.send(Message::Details { url, result });
        });
    }

    /// The comic of the Info pane, also while the picker is over it
    fn vine_comic(&self) -> Option<&ComicResult> {
        match &self.active_modal {
            Some(Modal::Info(info)) => Some(&info.comic),
            Some(Modal::Matches(picker)) => Some(&picker.back.comic),
            _ => None,
        }
    }

    /// Fetch the matches of the shown comic, and the details of the first
    fn ask_vine(&mut self) {
        let Some(vine) = self.vine_client() else { return };
        let Some(comic) = self.vine_comic() else { return };
        let (url, title) = (comic.page_url.clone(), comic.title.clone());
        self.last_id += 1;
        let request = self.last_id;
        let state = self.vine_states.entry(url.clone()).or_default();
        *state = VineState { matches: std::mem::take(&mut state.matches), loading: true, request, meta: None, note: None };
        let sender = self.sender.clone();
        tokio::spawn(async move {
            let result = async {
                let parsed = comicvine::parse_title(&title);
                let matches = vine.ranked(&parsed, comicvine::publisher_hint(&url)).await?;
                let meta = match matches.first() {
                    Some(found) => Some(vine.metadata(&parsed, found).await?),
                    None => None,
                };
                Ok(VineAnswer { matches, meta })
            }
            .await;
            let _ = sender.send(Message::Vine { url, request, result });
        });
    }

    pub(crate) fn show_vine(&mut self, url: String, request: u64, result: Result<VineAnswer>) {
        // Not one asked for before the last
        let Some(state) = self.vine_states.get_mut(&url).filter(|s| s.request == request) else { return };
        state.loading = false;
        match result {
            Ok(answer) => {
                state.note = answer.matches.is_empty().then(|| "No ComicVine match".to_string());
                state.matches = answer.matches;
                state.meta = answer.meta;
            }
            Err(e) => state.note = Some(format!("{e:#}")),
        }
    }

    /// `m`: choose the volume; also another try after a failure
    fn open_matches(&mut self) {
        if self.vine_client().is_none() {
            return;
        }
        let Some(Modal::Info(info)) = self.active_modal.take() else { return };
        let answered = self.vine_states.get(&info.comic.page_url).is_some_and(|s| s.loading || s.meta.is_some());
        self.active_modal = Some(Modal::Matches(MatchPicker { back: info, cursor: 0 }));
        if !answered {
            self.ask_vine();
        }
    }

    pub(crate) fn handle_matches(&mut self, code: KeyCode) {
        let Some(Modal::Matches(picker)) = &mut self.active_modal else { return };
        let state = self.vine_states.get(&picker.back.comic.page_url).filter(|s| !s.loading);
        let count = state.map_or(0, |s| s.matches.len());
        let parsed = comicvine::parse_title(&picker.back.comic.title);
        match code {
            KeyCode::Esc | KeyCode::Char('m') => self.close_modal(),
            KeyCode::Up | KeyCode::Char('k') => picker.cursor = picker.cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => picker.cursor = (picker.cursor + 1).min(count.saturating_sub(1)),
            KeyCode::Enter => {
                let Some(found) = state.and_then(|s| s.matches.get(picker.cursor)).cloned() else { return };
                let saved = self.vine.overrides.lock().unwrap_or_else(|e| e.into_inner()).set(&parsed, &found);
                self.refresh_vine(saved);
                self.close_modal();
            }
            KeyCode::Char('x') | KeyCode::Backspace if self.vine.chosen(&parsed).is_some() => {
                picker.cursor = 0;
                let saved = self.vine.overrides.lock().unwrap_or_else(|e| e.into_inner()).clear(&parsed);
                self.refresh_vine(saved);
            }
            _ => {}
        }
    }

    /// After a choice: what was known of any page may be of the wrong volume
    fn refresh_vine(&mut self, saved: Result<(), String>) {
        self.error_message = saved.err();
        self.vine_states.clear();
        self.ask_vine();
    }

    pub(crate) fn show_details(&mut self, url: String, result: Result<ComicDetails>) {
        self.fetching_details.remove(&url);
        match result {
            Ok(details) => {
                self.details.insert(url, details);
            }
            Err(e) => {
                if let Some(info) = self.info_mut().filter(|i| i.comic.page_url == url) {
                    info.error = Some(format!("{e:#}"));
                }
            }
        }
    }

    pub(crate) fn handle_info(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc | KeyCode::Char('i') => self.close_modal(),
            // The draw keeps this within the text
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(info) = self.info_mut() {
                    info.scroll = info.scroll.saturating_sub(1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(info) = self.info_mut() {
                    info.scroll = info.scroll.saturating_add(1);
                }
            }
            KeyCode::Char('m') => self.open_matches(),
            KeyCode::Enter => {
                if let Some(Modal::Info(info)) = self.active_modal.take() {
                    self.download(vec![info.comic], self.config.output_dir.clone());
                }
            }
            KeyCode::Char('D') => {
                if let Some(Modal::Info(info)) = self.active_modal.take() {
                    self.open_folder(vec![info.comic.clone()], Some(info));
                }
            }
            _ => {}
        }
    }

    /// Ask for a folder for `comics`, and look up their series folder to fill in
    pub(crate) fn open_folder(&mut self, comics: Vec<ComicResult>, back: Option<InfoPane>) {
        let root = self.config.output_dir.clone();
        let mut prompt = FolderPrompt::new(root.clone(), comics, back);
        let lookups: Vec<_> = prompt
            .comics
            .iter()
            .filter(|_| self.config.organize_series_folders)
            .filter_map(|c| Some((self.lookup(&c.page_url)?, c.title.clone())))
            .collect();
        if !lookups.is_empty() {
            self.last_id += 1;
            let (id, sender) = (self.last_id, self.sender.clone());
            prompt.series = Some(SeriesPrefill { id, root, filled: false });
            tokio::spawn(async move {
                let mut folders = Vec::new();
                for (lookup, title) in lookups {
                    folders.push(lookup.folder(&title).await);
                }
                let _ = sender.send(Message::Folders { id, folders });
            });
        }
        self.active_modal = Some(Modal::Folder(prompt));
    }

    /// Fill in the series folder, if all comics share one and the text is untouched
    pub(crate) fn show_folders(&mut self, id: u64, folders: Vec<Option<String>>) {
        let Some(Modal::Folder(prompt)) = &mut self.active_modal else { return };
        let Some(series) = prompt.series.as_mut().filter(|s| s.id == id && s.root == prompt.text) else {
            return;
        };
        let Some(Some(folder)) = folders.first() else { return };
        if folders.iter().all(|f| f.as_ref() == Some(folder)) {
            prompt.text = format!("{}/{folder}", series.root.trim_end_matches('/'));
            prompt.cursor = prompt.text.len();
            series.filled = true;
        }
    }

    pub(crate) fn handle_folder(&mut self, key: KeyEvent) {
        let Some(Modal::Folder(prompt)) = &mut self.active_modal else { return };
        match key.code {
            KeyCode::Esc => self.close_modal(),
            KeyCode::Enter => match directory(&prompt.text, false) {
                Ok(dir) => {
                    let comics = std::mem::take(&mut prompt.comics);
                    // From the results, the selection has been used up
                    if prompt.back.is_none() {
                        self.selected_indices.clear();
                    }
                    // A filled in series folder is where the files go, not their parent
                    let folder = prompt.series.as_ref().filter(|s| s.filled).map(|_| String::new());
                    self.active_modal = None;
                    self.download_to(comics, dir, folder);
                }
                Err(why) => prompt.error = Some(why),
            },
            _ => {
                edit_text(&mut prompt.text, &mut prompt.cursor, key);
                prompt.error = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Load, Target};
    use crate::scraper::{Batch, FeedSource};
    use clap::Parser;
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use ratatui::{backend::TestBackend, Terminal};

    fn fresh() -> Load {
        Load { feed: FeedSource::Latest, page: 1, fresh: true, keep: false, filters: Default::default() }
    }

    fn screen(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| crate::ui::draw(f, app)).unwrap();
        terminal.backend().buffer().content().iter().map(|c| c.symbol()).collect()
    }

    #[tokio::test]
    async fn merges_comicvine_and_picks_a_match() {
        let (vine, requests) = crate::comicvine::tests::mock("200 OK").await;
        let mut app = App::new(crate::Args::parse_from(["x"]), None).unwrap();
        app.vine = vine;
        app.config.comicvine_enabled = true;
        app.config.comicvine_api_key = "secretkey1234".into();
        let comic = ComicResult {
            title: "Saga #3 (2012)".into(),
            page_url: "http://127.0.0.1:1/".into(),
            thumbnail_url: None,
            ..ComicResult::default()
        };
        // Browsing asks ComicVine nothing
        app.show_page(fresh(), Ok(Batch { comics: vec![comic], next: 2, end: true }));
        screen(&mut app, 100, 30);
        assert!(requests.lock().unwrap().is_empty());

        app.handle_key(KeyEvent::from(KeyCode::Char('i')));
        app.details.insert("http://127.0.0.1:1/".into(), ComicDetails { title: "Saga #3".into(), ..ComicDetails::default() });
        let wait = |app: &mut App| {
            while let Ok(message) = app.messages.try_recv() {
                app.handle_message(message);
            }
            app.vine_states["http://127.0.0.1:1/"].meta.is_some()
        };
        while !wait(&mut app) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let shown = screen(&mut app, 100, 40);
        for part in ["GetComics + ComicVine [Experimental]", "Match: Saga (2012)", "High", "BKV", "[m] Match volume"] {
            assert!(shown.contains(part), "{part} is not shown");
        }
        app.handle_key(KeyEvent::from(KeyCode::Char('m')));
        let shown = screen(&mut app, 100, 40);
        for part in ["Saga (2012) · Image · 70 issues", "Swamp Thing (1982) · ? · 45 issues", "auto", "[Enter] Use"] {
            assert!(shown.contains(part), "{part} is not shown");
        }
        // The second becomes the match, and tags and names the download
        app.handle_key(KeyEvent::from(KeyCode::Down));
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert!(matches!(app.active_modal, Some(Modal::Info(_))));
        while !wait(&mut app) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(screen(&mut app, 100, 40).contains("Match: Saga of the Swamp Thing (1982) - chosen by you"));
        app.handle_key(KeyEvent::from(KeyCode::Char('m')));
        let shown = screen(&mut app, 100, 40);
        assert!(shown.contains("saved") && shown.contains("[x] Auto-match"));
        app.handle_key(KeyEvent::from(KeyCode::Char('x')));
        while !wait(&mut app) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(app.vine_states["http://127.0.0.1:1/"].matches[0].volume_id, 1);
        app.handle_key(KeyEvent::from(KeyCode::Esc));
        assert!(matches!(app.active_modal, Some(Modal::Info(_))));
    }

    #[tokio::test]
    async fn folder_prompt_fills_in_the_series_folder() {
        let (vine, _) = crate::comicvine::tests::mock("200 OK").await;
        let mut app = App::new(crate::Args::parse_from(["x"]), None).unwrap();
        app.vine = vine;
        app.config.comicvine_enabled = true;
        app.config.comicvine_api_key = "secretkey1234".into();
        app.config.output_dir = "~/C".into();
        let comic = ComicResult {
            title: "Saga #3 (2012)".into(),
            page_url: String::new(),
            thumbnail_url: None,
            ..ComicResult::default()
        };
        app.open_folder(vec![comic], None);
        let answer = app.messages.recv().await.unwrap();
        app.handle_message(answer);
        assert!(matches!(&app.active_modal, Some(Modal::Folder(p)) if p.text == "~/C/Saga (2012)"));
    }

    #[tokio::test]
    async fn pane_loads_scrolls_and_closes() {
        let mut app = App::new(crate::Args::parse_from(["x"]), None).unwrap();
        let comic = ComicResult {
            title: "Venom".into(),
            page_url: "http://127.0.0.1:1/".into(),
            thumbnail_url: None,
            ..ComicResult::default()
        };
        app.show_page(fresh(), Ok(Batch { comics: vec![comic], next: 2, end: true }));
        app.handle_key(KeyEvent::from(KeyCode::Char('i')));
        assert!(screen(&mut app, 100, 30).contains("Loading details..."));

        let details = ComicDetails {
            title: "Venom Vol. 1".into(),
            file_size: Some("422 MB".into()),
            synopsis: "word ".repeat(400),
            contained_issues: vec!["Venom #250".into()],
            ..ComicDetails::default()
        };
        app.handle_message(Message::Details { url: "http://127.0.0.1:1/".into(), result: Ok(details) });
        assert!(screen(&mut app, 100, 20).contains("422 MB"));
        for _ in 0..500 {
            app.handle_key(KeyEvent::from(KeyCode::Down));
            screen(&mut app, 100, 20);
        }
        // Bounded: the end of the text stays on screen
        assert!(app.info_mut().unwrap().scroll < 500);
        assert!(screen(&mut app, 100, 20).contains("Venom #250"));
        for size in [(1, 1), (10, 5), (30, 9), (200, 60)] {
            screen(&mut app, size.0, size.1);
        }

        // As tall as the cover or the text needs, not the terminal
        let short = ComicDetails { title: "Venom".into(), ..ComicDetails::default() };
        app.details.insert("http://127.0.0.1:1/".into(), short);
        screen(&mut app, 200, 60);
        assert!(app.areas.popup.width == 90 && app.areas.popup.height < 15, "{:?}", app.areas.popup);

        // Nothing under the pane reacts, and a click outside closes it
        let long = ComicDetails { title: "Venom".into(), file_size: Some("422 MB".into()), ..ComicDetails::default() };
        app.details.insert("http://127.0.0.1:1/".into(), long);
        screen(&mut app, 100, 30);
        assert!(app.areas.targets.iter().all(|(_, t)| matches!(t, Target::Key(_))));
        let click =
            MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: 0, row: 0, modifiers: KeyModifiers::NONE };
        app.handle_mouse(click, std::time::Instant::now());
        assert!(app.active_modal.is_none());

        // Cached: reopening needs no fetch
        app.handle_key(KeyEvent::from(KeyCode::Char('i')));
        assert!(app.fetching_details.is_empty() && screen(&mut app, 100, 30).contains("422 MB"));
        app.handle_key(KeyEvent::from(KeyCode::Char('D')));
        app.handle_key(KeyEvent::from(KeyCode::Char('?')));
        assert!(matches!(&app.active_modal, Some(Modal::Folder(p)) if p.text.ends_with('?')));
        app.handle_key(KeyEvent::from(KeyCode::Esc));
        app.handle_key(KeyEvent::from(KeyCode::Esc));
        assert!(app.active_modal.is_none());
    }
}
