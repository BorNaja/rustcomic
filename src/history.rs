//! Downloads and syncs that outlive the session, in `history.json`. Entries
//! cleared from the Downloads tab stay, as the record of what is already owned.

use crate::comicvine::{self, ComicVineMatch};
use crate::config;
use crate::download::{DownloadStatus, DownloadTask, Resume, Saved};
use crate::naming;
use crate::rsync::SyncState;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// What is known of the comic itself, for matching it later
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Metadata {
    pub series: Option<String>,
    /// The year the ComicVine volume started
    pub volume_year: Option<u32>,
    pub issue: Option<String>,
    /// ComicVine IDs
    pub volume_id: Option<u64>,
    pub issue_id: Option<u64>,
    /// The user chose the volume in the Info pane
    pub picked: bool,
}

impl Metadata {
    /// What the title of a page says
    pub fn from_title(title: &str) -> Self {
        if naming::is_weekly_pack(title) {
            return Self::default();
        }
        let parsed = comicvine::parse_title(title);
        Self { series: Some(parsed.series), issue: parsed.issue, ..Self::default() }
    }

    pub fn matched(&mut self, found: &ComicVineMatch) {
        self.series = Some(found.name.clone());
        self.volume_year = found.start_year.or(self.volume_year);
        self.volume_id = Some(found.volume_id);
    }

    /// The volume the user chose, to look the comic up as they did
    pub fn choice(&self) -> Option<ComicVineMatch> {
        Some(ComicVineMatch {
            volume_id: self.volume_id.filter(|_| self.picked)?,
            name: self.series.clone()?,
            start_year: self.volume_year,
            publisher: None,
            issue_count: 0,
            url: String::new(),
            score: 1.0,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub enum State {
    #[default]
    Queued,
    Downloading,
    Finished,
    Failed,
    Cancelled,
}

/// One download. Times are in seconds since 1970.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub id: u64,
    pub title: String,
    /// The comic's page
    pub url: String,
    /// The mirror it is, or was, downloaded from
    pub download_url: Option<String>,
    pub meta: Metadata,
    /// The download directory
    pub destination: String,
    /// The folder typed for it, under `destination`
    pub subfolder: Option<String>,
    /// Which book of the page it is, if there are several
    pub book: Option<String>,
    /// Where it ended up, and the files there
    pub folder: Option<PathBuf>,
    pub files: Vec<PathBuf>,
    /// How many files a zip pack was unpacked into
    pub unpacked: Option<usize>,
    pub links_file: Option<PathBuf>,
    pub part: Option<PathBuf>,
    pub bytes_downloaded: u64,
    pub total_bytes: u64,
    pub state: State,
    pub sync: SyncState,
    pub error: Option<String>,
    pub created_at: u64,
    pub completed_at: Option<u64>,
    pub synced_at: Option<u64>,
    pub cleared_from_ui: bool,
}

impl Entry {
    /// Take over what `task` knows
    fn update(&mut self, task: &DownloadTask, now: u64) {
        let partial = task.options.resume.as_ref();
        self.state = match task.status {
            // The page is read again next time, and asks again
            DownloadStatus::Pending | DownloadStatus::Choosing => State::Queued,
            DownloadStatus::Downloading | DownloadStatus::Extracting => State::Downloading,
            DownloadStatus::Completed => State::Finished,
            // Such as with no network: what is left is resumed next time
            DownloadStatus::Failed if partial.is_some_and(|r| r.part.is_file()) => State::Downloading,
            DownloadStatus::Failed | DownloadStatus::LinksSaved => State::Failed,
            DownloadStatus::Cancelled => State::Cancelled,
        };
        self.id = task.id;
        self.title.clone_from(&task.title);
        self.url.clone_from(&task.url);
        self.meta.clone_from(&task.meta);
        self.destination.clone_from(&task.options.config.output_dir);
        self.subfolder.clone_from(&task.options.folder);
        self.book.clone_from(&task.options.book);
        if let Some(saved) = &task.saved {
            self.folder = Some(saved.folder.clone());
            self.files.clone_from(&saved.paths);
            self.unpacked = saved.files;
        }
        self.links_file.clone_from(&task.links_file);
        if let Some(resume) = partial {
            self.download_url = Some(resume.url.clone());
        }
        self.part = partial.map(|r| r.part.clone());
        self.bytes_downloaded = task.bytes_downloaded;
        // The size a partial file is checked against outlasts the progress of an attempt
        self.total_bytes = partial.map_or(task.total_bytes, |r| r.total);
        self.sync.clone_from(&task.sync);
        self.error.clone_from(&task.error);
        if self.state == State::Finished {
            self.completed_at.get_or_insert(now);
        }
        if self.sync == SyncState::Synced {
            self.synced_at.get_or_insert(now);
        }
    }

    /// The task as it was. What was under way is queued again; the caller decides
    /// about syncs. Of the options, only where it goes is known.
    pub fn task(&self) -> DownloadTask {
        let mut task = DownloadTask::new(self.id, self.title.clone(), self.url.clone());
        task.status = match self.state {
            State::Queued | State::Downloading => DownloadStatus::Pending,
            State::Finished => DownloadStatus::Completed,
            State::Failed if self.links_file.is_some() => DownloadStatus::LinksSaved,
            State::Failed => DownloadStatus::Failed,
            State::Cancelled => DownloadStatus::Cancelled,
        };
        task.options.config.output_dir.clone_from(&self.destination);
        task.options.folder.clone_from(&self.subfolder);
        task.options.book.clone_from(&self.book);
        task.meta = self.meta.clone();
        task.links_file.clone_from(&self.links_file);
        task.saved = self.folder.clone().map(|folder| Saved {
            size: self.total_bytes,
            folder,
            files: self.unpacked,
            note: None,
            paths: self.files.clone(),
        });
        task.bytes_downloaded = self.bytes_downloaded;
        task.total_bytes = self.total_bytes;
        task.sync = self.sync.clone();
        task.error.clone_from(&self.error);
        task
    }

    /// The partial file to go on with, if it is still there
    pub fn resume(&self) -> Option<Resume> {
        let part = self.part.clone().filter(|p| p.is_file())?;
        Some(Resume { part, url: self.download_url.clone().unwrap_or_default(), total: self.total_bytes })
    }
}

/// Without a path, nothing is read or written
#[derive(Debug, Default)]
pub struct History {
    path: Option<PathBuf>,
    pub entries: Vec<Entry>,
    /// The last write failed, so the file lacks what `entries` has
    unwritten: bool,
    /// Held while the app runs, so that two do not overwrite each other
    _lock: Option<Lock>,
}

/// `$XDG_DATA_HOME/rustcomic/history.json` on Linux
pub fn path() -> Option<PathBuf> {
    Some(dirs::data_dir()?.join("rustcomic/history.json"))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// A locked file, unlocked when dropped. Closing it is not enough: a program being
/// started, such as rsync, has a copy of it for a moment, which would keep the lock.
#[derive(Debug)]
struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn lock(path: &Path) -> io::Result<Lock> {
    let file = config::lock_file(path)?;
    file.try_lock().map_err(io::Error::from)?;
    Ok(Lock(file))
}

impl History {
    /// What the file holds, and why it could not be used, if so. A file that is
    /// not understood is never written over.
    pub fn load(path: PathBuf) -> (Self, Option<String>) {
        let name = config::short(&path);
        let unrecorded = |why: String| (Self::default(), Some(format!("Downloads are not recorded, {name}: {why}")));
        let held = match lock(&path) {
            Ok(held) => held,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return unrecorded("in use by another rustcomic".into()),
            Err(e) => return unrecorded(e.to_string()),
        };
        match config::read_items(&path) {
            Ok((entries, warning)) => (Self { path: Some(path), entries, unwritten: false, _lock: Some(held) }, warning),
            Err(why) => unrecorded(why),
        }
    }

    /// Whether `record` has a file to write to
    pub fn is_recorded(&self) -> bool {
        self.path.is_some()
    }

    /// The highest id given so far
    pub fn last_id(&self) -> u64 {
        self.entries.iter().map(|e| e.id).max().unwrap_or(0)
    }

    /// Record the tasks as they are now, and write the file if that changed it
    pub fn record(&mut self, tasks: &[DownloadTask], cleared: &[u64]) -> io::Result<()> {
        let Some(path) = &self.path else { return Ok(()) };
        let before = self.entries.clone();
        let now = now();
        for task in tasks {
            match self.entries.iter_mut().find(|e| e.id == task.id) {
                Some(entry) => entry.update(task, now),
                None => {
                    let mut entry = Entry { created_at: now, ..Entry::default() };
                    entry.update(task, now);
                    self.entries.push(entry);
                }
            }
        }
        for entry in self.entries.iter_mut().filter(|e| cleared.contains(&e.id)) {
            entry.cleared_from_ui = true;
            entry.part = None;
        }
        if self.entries == before && !self.unwritten {
            return Ok(());
        }
        self.unwritten = true;
        config::write_items(path, &self.entries)?;
        self.unwritten = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::tests::temp_dir;
    use std::fs;

    #[test]
    fn books_of_one_page_are_apart() {
        let dir = temp_dir();
        let path = dir.join("history.json");
        let (mut history, _) = History::load(path.clone());
        let books = [(1, "Saga Book 1", DownloadStatus::Completed), (2, "Saga Book 3", DownloadStatus::Pending)];
        let mut tasks: Vec<DownloadTask> = books
            .into_iter()
            .map(|(id, book, status)| {
                let mut task = DownloadTask::new(id, book.into(), "https://page/".into());
                task.options.book = Some(book.into());
                task.status = status;
                task
            })
            .collect();
        history.record(&tasks, &[]).unwrap();
        tasks[1].status = DownloadStatus::Failed;
        history.record(&tasks, &[]).unwrap();
        // Not chosen yet is asked again next time
        let mut asking = task(3, DownloadStatus::Choosing);
        asking.error = Some("2 books on this page".into());
        history.record(&[asking], &[]).unwrap();
        drop(history);

        let (history, _) = History::load(path);
        let found: Vec<_> = history.entries.iter().map(|e| (e.id, e.task().options.book, e.task().status)).collect();
        let expected = [
            (1, Some("Saga Book 1".into()), DownloadStatus::Completed),
            (2, Some("Saga Book 3".into()), DownloadStatus::Failed),
            (3, None, DownloadStatus::Pending),
        ];
        assert_eq!(found, expected);
        fs::remove_dir_all(dir).unwrap();
    }

    fn task(id: u64, status: DownloadStatus) -> DownloadTask {
        let mut task = DownloadTask::new(id, format!("Saga #{id} (2012)"), "https://page/".into());
        task.meta = Metadata::from_title(&task.title);
        task.status = status;
        task
    }

    #[test]
    fn round_trip() {
        let dir = temp_dir();
        let path = dir.join("new/history.json");
        let (mut history, warning) = History::load(path.clone());
        assert!(warning.is_none() && history.entries.is_empty());
        let mut done = task(1, DownloadStatus::Completed);
        done.sync = SyncState::Failed("no route".into());
        done.saved = Some(Saved { size: 3, folder: "/c/S".into(), files: Some(1), note: None, paths: vec!["/c/S/a.cbz".into()] });
        history.record(&[done, task(2, DownloadStatus::Extracting)], &[]).unwrap();
        let written = history.entries.clone();

        // A second app must not overwrite the first one's file
        let (other, warning) = History::load(path.clone());
        assert!(other.entries.is_empty() && warning.unwrap().contains("another"));
        drop(history);

        let (history, warning) = History::load(path.clone());
        assert_eq!((history.entries.clone(), warning), (written, None));
        let [done, running] = &history.entries[..] else { panic!() };
        assert_eq!((done.state, done.meta.issue.as_deref()), (State::Finished, Some("1")));
        assert_eq!(done.meta.series.as_deref(), Some("Saga"));
        assert!(done.completed_at.is_some() && done.synced_at.is_none());
        assert_eq!((running.state, running.task().status), (State::Downloading, DownloadStatus::Pending));
        assert!(!path.with_extension("json.tmp").exists());
        drop(history);

        // Missing keys keep their defaults
        fs::write(&path, r#"{"items":[{"id":7}]}"#).unwrap();
        assert_eq!(History::load(path).0.entries, [Entry { id: 7, ..Entry::default() }]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_copy_of_the_lock_does_not_keep_it() {
        let dir = temp_dir();
        let path = dir.join("history.json");
        let (history, _) = History::load(path.clone());
        // As a child process has it between fork and exec
        let copy = history._lock.as_ref().unwrap().0.try_clone().unwrap();
        drop(history);
        assert_eq!(History::load(path).1, None);
        drop(copy);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_write_is_tried_again() {
        let dir = temp_dir();
        let path = dir.join("history.json");
        let (mut history, _) = History::load(path.clone());
        // Nothing can be renamed over a directory
        fs::create_dir(&path).unwrap();
        let tasks = [task(1, DownloadStatus::Completed)];
        assert!(history.record(&tasks, &[]).is_err());
        fs::remove_dir(&path).unwrap();
        // Nothing changed since, but the file still lacks it
        history.record(&tasks, &[]).unwrap();
        drop(history);
        assert_eq!(History::load(path).0.entries.len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_broken_file_is_kept_aside() {
        let dir = temp_dir();
        let path = dir.join("history.json");
        fs::write(&path, "{ cut off").unwrap();
        let (mut history, warning) = History::load(path.clone());
        assert!(history.entries.is_empty() && warning.unwrap().contains("broken"));
        let kept = fs::read_dir(&dir).unwrap().flatten().find(|e| e.file_name().to_string_lossy().contains("corrupt"));
        assert_eq!(fs::read_to_string(kept.unwrap().path()).unwrap(), "{ cut off");
        history.record(&[task(1, DownloadStatus::Pending)], &[]).unwrap();
        drop(history);
        assert_eq!(History::load(path.clone()).0.entries.len(), 1);

        // A newer file is left as it is
        let newer = r#"{"schema_version":99,"items":[]}"#;
        fs::write(&path, newer).unwrap();
        let (mut history, warning) = History::load(path.clone());
        history.record(&[task(1, DownloadStatus::Pending)], &[]).unwrap();
        assert!(warning.unwrap().contains("newer"));
        assert_eq!(fs::read_to_string(&path).unwrap(), newer);
        fs::remove_dir_all(dir).unwrap();
    }
}
