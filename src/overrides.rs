//! ComicVine volumes the user chose, in `comicvine_overrides.json`.

use crate::comicvine::{ComicVineMatch, ParsedTitle};
use crate::config;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Override {
    /// The series as normalized by [`key`]
    series: String,
    year: Option<u32>,
    volume_id: u64,
    name: String,
    start_year: Option<u32>,
    publisher: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Contents {
    schema_version: u32,
    items: Vec<Override>,
}

/// Without a path, the choices last as long as the session
#[derive(Debug, Default)]
pub struct Overrides {
    path: Option<PathBuf>,
    items: Vec<Override>,
}

/// Lower case words, so that punctuation and spacing do not matter
fn key(series: &str) -> String {
    let lower = series.to_lowercase();
    lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// The one for this year, or else the one for any year
fn position(items: &[Override], parsed: &ParsedTitle) -> Option<usize> {
    let series = key(&parsed.series);
    let of = |year| items.iter().position(|o| o.series == series && o.year == year);
    of(parsed.year).or_else(|| of(None))
}

/// The entries of the file. A broken file is moved aside, with a warning; an
/// error means the file must not be written over.
fn read(path: &PathBuf) -> Result<(Vec<Override>, Option<String>), String> {
    let name = config::short(path);
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), None)),
        Err(e) => return Err(format!("{name}: {e}")),
    };
    match serde_json::from_slice::<Contents>(&bytes) {
        Ok(contents) if contents.schema_version <= SCHEMA_VERSION => Ok((contents.items, None)),
        Ok(_) => Err(format!("{name}: written by a newer version")),
        Err(e) => {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
            let backup = path.with_extension(format!("corrupt-{now}.json"));
            fs::rename(path, &backup).map_err(|e| format!("{name} is broken, and cannot be moved aside: {e}"))?;
            Ok((Vec::new(), Some(format!("{name} was broken ({e}); kept as {}", config::short(&backup)))))
        }
    }
}

/// Wait for a turn to change the file, which lasts until the result is dropped
fn lock(path: &Path) -> io::Result<File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = File::options().create(true).truncate(false).write(true).open(path.with_extension("lock"))?;
    match file.lock() {
        // Not every file system can lock; going on without is better than losing the choice
        Err(e) if e.kind() != io::ErrorKind::Unsupported => Err(e),
        _ => Ok(file),
    }
}

impl Overrides {
    /// What the file holds, and what is wrong with it, if anything
    pub fn load(path: PathBuf) -> (Self, Option<String>) {
        let (items, warning) = match read(&path) {
            Ok(found) => found,
            Err(why) => (Vec::new(), Some(format!("Matches are not saved, {why}"))),
        };
        (Self { path: Some(path), items }, warning)
    }

    pub fn find(&self, parsed: &ParsedTitle) -> Option<ComicVineMatch> {
        let found = &self.items[position(&self.items, parsed)?];
        Some(ComicVineMatch {
            volume_id: found.volume_id,
            name: found.name.clone(),
            start_year: found.start_year,
            publisher: found.publisher.clone(),
            issue_count: 0,
            url: String::new(),
            score: 1.0,
        })
    }

    pub fn set(&mut self, parsed: &ParsedTitle, found: &ComicVineMatch) -> Result<(), String> {
        let chosen = Override {
            series: key(&parsed.series),
            year: parsed.year,
            volume_id: found.volume_id,
            name: found.name.clone(),
            start_year: found.start_year,
            publisher: found.publisher.clone(),
        };
        self.change(|items| {
            items.retain(|o| (&o.series, o.year) != (&chosen.series, chosen.year));
            items.push(chosen.clone());
        })
    }

    /// Forget every choice that applies to this title
    pub fn clear(&mut self, parsed: &ParsedTitle) -> Result<(), String> {
        self.change(|items| {
            while let Some(at) = position(items, parsed) {
                items.remove(at);
            }
        })
    }

    /// Apply to this session, and to the file as it is now, which another
    /// rustcomic may have written since
    fn change(&mut self, apply: impl Fn(&mut Vec<Override>)) -> Result<(), String> {
        apply(&mut self.items);
        let Some(path) = &self.path else { return Ok(()) };
        // Two that read the same file would each write it without the other's choice
        let _turn = lock(path).map_err(|e| format!("Match not saved, {}: {e}", config::short(path)))?;
        let (mut items, _) = read(path).map_err(|why| format!("Match not saved, {why}"))?;
        apply(&mut items);
        let contents = Contents { schema_version: SCHEMA_VERSION, items };
        let written = serde_json::to_vec_pretty(&contents)
            .map_err(io::Error::from)
            .and_then(|bytes| config::write_atomic(path, &bytes));
        written.map_err(|e| format!("Match not saved, {}: {e}", config::short(path)))?;
        self.items = contents.items;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::comicvine::parse_title;
    use crate::download::tests::temp_dir;

    fn volume(id: u64) -> ComicVineMatch {
        ComicVineMatch {
            volume_id: id,
            name: "Saga".into(),
            start_year: Some(2012),
            publisher: Some("Image".into()),
            issue_count: 0,
            url: String::new(),
            score: 1.0,
        }
    }

    #[test]
    fn saves_loads_and_clears() {
        let dir = temp_dir();
        let path = dir.join("new/comicvine_overrides.json");
        let (mut overrides, warning) = Overrides::load(path.clone());
        assert!(warning.is_none());
        let (dated, undated) = (parse_title("The Saga! #3 (2012)"), parse_title("the saga #4"));
        overrides.set(&dated, &volume(1)).unwrap();
        overrides.set(&undated, &volume(2)).unwrap();
        assert!(!path.with_extension("json.tmp").exists());

        let (mut loaded, warning) = Overrides::load(path.clone());
        assert!(warning.is_none());
        assert_eq!(loaded.items, overrides.items);
        assert_eq!(loaded.find(&dated), Some(volume(1)));
        // Another year falls back to the choice without one
        assert_eq!(loaded.find(&parse_title("The Saga #60 (2022)")), Some(volume(2)));
        assert_eq!(loaded.find(&parse_title("Venom #1")), None);

        loaded.clear(&dated).unwrap();
        assert_eq!(loaded.find(&dated), None);
        assert!(Overrides::load(path).0.items.is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn choices_of_two_apps_at_once_are_all_kept() {
        let dir = temp_dir();
        let path = dir.join("comicvine_overrides.json");
        std::thread::scope(|s| {
            for app in ["A", "B", "C"] {
                let path = path.clone();
                s.spawn(move || {
                    let mut overrides = Overrides::load(path).0;
                    for n in 0..20 {
                        let series = format!("{app} {}", "x".repeat(n + 1));
                        overrides.set(&parse_title(&series), &volume(1)).unwrap();
                    }
                });
            }
        });
        assert_eq!(Overrides::load(path).0.items.len(), 60);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_broken_file_is_kept_aside_and_a_newer_one_left_alone() {
        let dir = temp_dir();
        let path = dir.join("comicvine_overrides.json");
        fs::write(&path, "{ cut off").unwrap();
        let (mut overrides, warning) = Overrides::load(path.clone());
        assert!(overrides.items.is_empty() && warning.unwrap().contains("broken"));
        let kept = fs::read_dir(&dir).unwrap().flatten().find(|e| e.file_name().to_string_lossy().contains("corrupt"));
        assert_eq!(fs::read_to_string(kept.unwrap().path()).unwrap(), "{ cut off");

        let newer = r#"{"schema_version":99,"items":[]}"#;
        fs::write(&path, newer).unwrap();
        let parsed = parse_title("Saga #1");
        assert!(overrides.set(&parsed, &volume(1)).unwrap_err().contains("newer"));
        // Still used for this session
        assert_eq!(overrides.find(&parsed), Some(volume(1)));
        assert_eq!(fs::read_to_string(&path).unwrap(), newer);
        fs::remove_dir_all(dir).unwrap();
    }
}
