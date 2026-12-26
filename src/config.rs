//! Settings of the Options screen, and the file that keeps them between sessions.

use crate::app::ViewMode;
use crate::Args;
use anyhow::{Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Download destination; may start with `~`
    pub output_dir: String,
    /// Where to work before moving to `output_dir`; empty means `rustcomic/staging` in the cache directory
    pub staging_dir: String,
    pub clean_filenames: bool,
    pub auto_unzip: bool,
    pub convert_cbr: bool,
    pub group_by_series: bool,
    /// Save to `<output_dir>/<Title (Year)>/`, both taken from ComicVine
    pub organize_series_folders: bool,
    pub use_local_staging: bool,
    /// How many comics download at once
    pub max_concurrent_downloads: usize,
    /// Decode every page of a downloaded `.cbz`, check that a `.cbr` or `.cb7` is
    /// whole, and fail the download on a bad one. Off, a comic archive is still
    /// renamed after its contents, but a damaged or unknown one is kept.
    pub verify_archives: bool,
    /// Remove `__MACOSX`, `Thumbs.db` and the like from downloaded `.cbz` files
    pub strip_junk_files: bool,
    /// Resize and re-encode the pages of downloaded `.cbz` files
    pub optimize_images: bool,
    pub optimize_format: PageFormat,
    /// The longest side a page may keep
    pub optimize_max_dimension: u32,
    pub optimize_quality: u8,
    /// Search filters
    pub date: Option<u32>,
    pub min: Option<u32>,
    pub max: Option<u32>,
    /// The view that results open in; without one, the terminal width decides
    pub view: Option<ViewMode>,
    /// Results on one page of the grid, also the batch the scroll view adds
    pub grid_results: usize,
    /// Results on one page of the list
    pub list_results: usize,
    /// The most columns the grid gets, however wide the terminal is
    pub max_grid_columns: usize,
    /// One of `THEMES`
    #[serde(deserialize_with = "theme_name")]
    pub theme: String,
    /// Size cap of the cover cache on disk, in MiB
    pub max_cover_cache_mb: u64,
    /// Experimental: look comics up on ComicVine
    pub comicvine_enabled: bool,
    /// Blank falls back to `COMICVINE_API_KEY`
    pub comicvine_api_key: String,
    /// Add `ComicInfo.xml` to downloaded `.cbz` files that have none
    pub embed_comicinfo_xml: bool,
    /// A Komga server, whose books are marked as owned
    pub komga_url: Option<String>,
    pub komga_api_key: Option<String>,
    /// Where `rsync` pushes downloads, as `host:path` or a directory; empty is off
    pub rsync_destination: String,
    /// Sync each download as it completes
    pub rsync_auto_sync: bool,
    /// Remove the local files once they are synced
    pub rsync_delete_local: bool,
    /// More arguments for `rsync`, quoted as for a shell
    pub rsync_extra_args: String,
    /// Say when downloads are done
    pub notifications: bool,
    pub notify_mode: NotifyMode,
    /// Notify with the terminal's bell and OSC 9, not through the desktop
    pub notify_terminal: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            output_dir: "~/Downloads/Comics".into(),
            staging_dir: String::new(),
            clean_filenames: true,
            auto_unzip: true,
            convert_cbr: false,
            group_by_series: false,
            organize_series_folders: true,
            use_local_staging: true,
            max_concurrent_downloads: 2,
            verify_archives: true,
            strip_junk_files: true,
            optimize_images: false,
            optimize_format: PageFormat::Jpeg,
            optimize_max_dimension: 2048,
            optimize_quality: 85,
            date: None,
            min: None,
            max: None,
            view: None,
            grid_results: 12,
            list_results: 24,
            max_grid_columns: 8,
            theme: THEMES[0].into(),
            max_cover_cache_mb: 100,
            comicvine_enabled: false,
            comicvine_api_key: String::new(),
            embed_comicinfo_xml: false,
            komga_url: None,
            komga_api_key: None,
            rsync_destination: String::new(),
            rsync_auto_sync: false,
            rsync_delete_local: false,
            rsync_extra_args: String::new(),
            notifications: true,
            notify_mode: NotifyMode::QueueComplete,
            notify_terminal: false,
        }
    }
}

/// What optimized pages are encoded as
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PageFormat {
    Jpeg,
    Webp,
}

/// When a notification is sent
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifyMode {
    /// Once, when nothing is left to download or sync
    QueueComplete,
    PerDownload,
}

/// The names of the color presets, in the order they are cycled through. The first is the default.
pub const THEMES: [&str; 10] =
    ["terminal", "catppuccin", "gruvbox", "tokyo-night", "nord", "rose-pine", "dracula", "silver-age", "halftone", "newsprint"];

/// Anything but a known name is the default: a typo here must not cost the other settings
fn theme_name<'de, D: serde::Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    let value = toml::Value::deserialize(input)?;
    let name = value.as_str().unwrap_or_default().trim();
    Ok(THEMES.into_iter().find(|t| t.eq_ignore_ascii_case(name)).unwrap_or(THEMES[0]).into())
}

/// Bounds and step of the result counts
pub const MIN_RESULTS: usize = 6;
pub const MAX_RESULTS: usize = 96;
pub const RESULTS_STEP: usize = 6;
pub const MIN_COLUMNS: usize = 1;
pub const MAX_COLUMNS: usize = 16;
pub const MIN_CONCURRENT: usize = 1;
pub const MAX_CONCURRENT: usize = 5;
pub const MIN_DIMENSION: u32 = 512;
pub const MAX_DIMENSION: u32 = 8192;
pub const MIN_QUALITY: u8 = 50;
pub const MAX_QUALITY: u8 = 98;

impl AppConfig {
    /// The column cap, within bounds whatever the file says
    pub fn grid_columns(&self) -> usize {
        self.max_grid_columns.clamp(MIN_COLUMNS, MAX_COLUMNS)
    }

    /// Go to the next theme, or the one before, around the ends
    pub fn cycle_theme(&mut self, forward: bool) {
        let at = THEMES.iter().position(|t| *t == self.theme).unwrap_or(0);
        let step = if forward { 1 } else { THEMES.len() - 1 };
        self.theme = THEMES[(at + step) % THEMES.len()].into();
    }

    /// The download limit, within bounds whatever the file says
    pub fn concurrent_downloads(&self) -> usize {
        self.max_concurrent_downloads.clamp(MIN_CONCURRENT, MAX_CONCURRENT)
    }

    /// The page size limit, within bounds whatever the file says
    pub fn max_dimension(&self) -> u32 {
        self.optimize_max_dimension.clamp(MIN_DIMENSION, MAX_DIMENSION)
    }

    /// The encoding quality, within bounds whatever the file says
    pub fn quality(&self) -> u8 {
        self.optimize_quality.clamp(MIN_QUALITY, MAX_QUALITY)
    }

    /// The results on one page of `view`, within bounds whatever the file says
    pub fn page_size(&self, view: ViewMode) -> usize {
        let size = if view == ViewMode::List { self.list_results } else { self.grid_results };
        size.clamp(MIN_RESULTS, MAX_RESULTS)
    }

    /// Flags given on the command line win over the loaded settings
    pub fn apply(&mut self, args: &Args) {
        if let Some(output) = &args.output {
            self.output_dir = absolute(output).to_string_lossy().into_owned();
        }
        self.date = args.date.or(self.date);
        self.min = args.min.or(self.min);
        self.max = args.max.or(self.max);
    }

    /// The API key from the settings, or else the environment; empty without one
    pub fn comicvine_key(&self) -> String {
        match self.comicvine_api_key.trim() {
            "" => std::env::var("COMICVINE_API_KEY").unwrap_or_default().trim().to_string(),
            key => key.to_string(),
        }
    }

    /// The URL, without trailing slashes, and the key, if both are set
    pub fn komga(&self) -> Option<(String, String)> {
        let url = self.komga_url.as_deref()?.trim().trim_end_matches('/');
        let key = self.komga_api_key.as_deref()?.trim();
        (!url.is_empty() && !key.is_empty()).then(|| (url.into(), key.into()))
    }

    pub fn output_path(&self) -> PathBuf {
        if self.output_dir.trim().is_empty() {
            absolute(&Self::default().output_dir)
        } else {
            absolute(&self.output_dir)
        }
    }

    /// The directory that staging work goes into
    pub fn staging_root(&self) -> PathBuf {
        if self.staging_dir.trim().is_empty() {
            default_staging(std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from), dirs::home_dir())
        } else {
            absolute(&self.staging_dir)
        }
    }
}

/// `path` with `~` expanded, from the current directory if it is relative
pub fn absolute(path: &str) -> PathBuf {
    let expanded = shellexpand(path);
    std::path::absolute(&expanded).unwrap_or(expanded)
}

/// Simple shell expansion for ~ in paths
pub fn shellexpand(path: &str) -> PathBuf {
    let rest = if path == "~" { Some("") } else { path.strip_prefix("~/") };
    match (rest, dirs::home_dir()) {
        // Trim so that "~//x" stays inside home: joining "/x" would replace it.
        (Some(rest), Some(home)) => home.join(rest.trim_start_matches('/')),
        _ => PathBuf::from(path),
    }
}

/// `path` with the home directory written as `~`
pub fn short(path: &Path) -> String {
    match dirs::home_dir().and_then(|home| path.strip_prefix(home).ok().map(Path::to_path_buf)) {
        Some(rest) => Path::new("~").join(rest).display().to_string(),
        None => path.display().to_string(),
    }
}

/// `$XDG_CACHE_HOME/rustcomic/<name>`, or the same under `~/.cache`
pub fn cache_dir(name: &str) -> Option<PathBuf> {
    let xdg = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from);
    Some(base_dir(xdg, dirs::home_dir(), ".cache")?.join("rustcomic").join(name))
}

/// `$XDG_CACHE_HOME/rustcomic/staging`, or the same under `~/.cache`. On disk,
/// as the temp directory is often held in memory.
fn default_staging(xdg: Option<PathBuf>, home: Option<PathBuf>) -> PathBuf {
    match base_dir(xdg, home, ".cache") {
        Some(base) => base.join("rustcomic/staging"),
        None => std::env::temp_dir().join("rustcomic-staging"),
    }
}

/// `$XDG_CONFIG_HOME/rustcomic/config.toml`, or the same under `~/.config`
pub fn path() -> Option<PathBuf> {
    path_in(std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from), dirs::home_dir())
}

fn path_in(xdg: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    Some(base_dir(xdg, home, ".config")?.join("rustcomic/config.toml"))
}

/// An XDG base directory: the variable's value, or `fallback` under `home`
fn base_dir(xdg: Option<PathBuf>, home: Option<PathBuf>, fallback: &str) -> Option<PathBuf> {
    // The XDG specification says to ignore a relative path
    xdg.filter(|p| p.is_absolute()).or_else(|| Some(home?.join(fallback)))
}

/// The saved settings, or None if there is no file yet
pub fn load(path: &Path) -> Result<Option<AppConfig>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).context("Cannot read the file"),
    };
    Ok(Some(toml::from_str(&text)?))
}

/// Replace the file as a whole, so that it is never left half written
pub fn save(path: &Path, config: &AppConfig) -> Result<()> {
    Ok(write_atomic(path, toml::to_string_pretty(config)?.as_bytes())?)
}

/// Write to a file beside `path`, then rename it over `path`
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // A symlinked file, as dotfile managers make, stays a link
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut temp = target.clone().into_os_string();
    temp.push(".tmp");
    let temp = PathBuf::from(temp);
    // The file may hold an API key, so only its owner may read it
    let mut options = File::options();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    // A leftover of a killed run would keep its own permissions
    let _ = fs::remove_file(&temp);
    let write = || {
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        // On disk before the rename, so that a crash leaves the old or the new
        file.sync_all()
    };
    // The file is closed by now
    write().and_then(|()| replace(&temp, &target)).inspect_err(|_| {
        let _ = fs::remove_file(&temp);
    })
}

/// Rename the finished file `from` to `to`, over what is there. Both must be closed:
/// SMB, FUSE and the like may refuse to replace or move a file that is open.
pub fn replace(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(test)]
    tests::assert_closed(&[from, to]);
    fs::rename(from, to)
}

/// Wait until `file` is on disk. A network mount may only now say that it is full.
pub fn sync(file: &File) -> io::Result<()> {
    match file.sync_all() {
        // The file system cannot tell, which is no failed write
        Err(e) if matches!(e.kind(), io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput) => Ok(()),
        other => other,
    }
}

/// Bumped when an older version could not read `history.json` or
/// `comicvine_overrides.json` any more
const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Contents<T> {
    schema_version: u32,
    items: T,
}

/// The items of a JSON file, none without one. A broken file is moved aside,
/// with a warning; an error means the file must not be written over.
pub fn read_items<T: DeserializeOwned>(path: &Path) -> Result<(Vec<T>, Option<String>), String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), None)),
        Err(e) => return Err(e.to_string()),
    };
    match serde_json::from_slice::<Contents<Vec<T>>>(&bytes) {
        Ok(contents) if contents.schema_version <= SCHEMA_VERSION => Ok((contents.items, None)),
        Ok(_) => Err("written by a newer version".into()),
        Err(e) => {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
            let backup = path.with_extension(format!("corrupt-{now}.json"));
            fs::rename(path, &backup).map_err(|e| format!("broken, and cannot be moved aside: {e}"))?;
            Ok((Vec::new(), Some(format!("{} was broken ({e}); kept as {}", short(path), short(&backup)))))
        }
    }
}

pub fn write_items<T: Serialize>(path: &Path, items: &[T]) -> io::Result<()> {
    write_atomic(path, &serde_json::to_vec_pretty(&Contents { schema_version: SCHEMA_VERSION, items })?)
}

/// The file whose lock guards `path`, not locked yet
pub fn lock_file(path: &Path) -> io::Result<File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    File::options().create(true).truncate(false).write(true).open(path.with_extension("lock"))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::download::tests::temp_dir;
    use clap::Parser;

    fn changed() -> AppConfig {
        AppConfig {
            output_dir: "~/Comics é".into(),
            staging_dir: "/tmp/stage".into(),
            clean_filenames: false,
            auto_unzip: false,
            convert_cbr: true,
            group_by_series: true,
            organize_series_folders: false,
            use_local_staging: false,
            max_concurrent_downloads: 4,
            verify_archives: false,
            strip_junk_files: false,
            optimize_images: true,
            optimize_format: PageFormat::Webp,
            optimize_max_dimension: 1600,
            optimize_quality: 70,
            date: Some(2020),
            min: Some(2),
            max: None,
            view: Some(ViewMode::Scroll),
            grid_results: 30,
            list_results: 48,
            max_grid_columns: 3,
            theme: "nord".into(),
            max_cover_cache_mb: 5,
            comicvine_enabled: true,
            komga_url: Some("http://nas:25600".into()),
            komga_api_key: Some("key".into()),
            comicvine_api_key: "k".into(),
            embed_comicinfo_xml: true,
            rsync_destination: "host:/c".into(),
            rsync_auto_sync: true,
            rsync_delete_local: true,
            rsync_extra_args: r#"-e "ssh -p 2222""#.into(),
            notifications: false,
            notify_mode: NotifyMode::PerDownload,
            notify_terminal: true,
        }
    }

    #[test]
    fn round_trip() {
        let dir = temp_dir();
        let path = dir.join("new/config.toml");
        assert_eq!(load(&path).unwrap(), None);
        for config in [changed(), AppConfig::default()] {
            save(&path, &config).unwrap();
            assert_eq!(load(&path).unwrap(), Some(config));
        }
        // Missing keys keep their defaults
        fs::write(&path, "auto_unzip = false\n").unwrap();
        let old = load(&path).unwrap().unwrap();
        assert!(old.notifications && !old.notify_terminal);
        assert_eq!(old.notify_mode, NotifyMode::QueueComplete);
        assert_eq!(load(&path).unwrap(), Some(AppConfig { auto_unzip: false, ..AppConfig::default() }));
        assert_eq!(load(&path).unwrap().unwrap().max_grid_columns, 8);
        assert!(load(&path).unwrap().unwrap().organize_series_folders);
        for broken in ["auto_unzip = \"yes\"", "not toml ["] {
            fs::write(&path, broken).unwrap();
            assert!(load(&path).is_err(), "{broken}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// Fails if this process has one of `paths` open. Checks nothing without /proc, as on macOS.
    pub fn assert_closed(paths: &[&Path]) {
        let Ok(open) = fs::read_dir("/proc/self/fd") else { return };
        let open: Vec<PathBuf> = open.flatten().filter_map(|fd| fs::read_link(fd.path()).ok()).collect();
        for path in paths.iter().filter_map(|p| fs::canonicalize(p).ok()) {
            assert!(!open.contains(&path), "{} is still open", path.display());
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn finds_open_files() {
        let dir = temp_dir();
        let (from, to) = (dir.join("a"), dir.join("b"));
        fs::write(&from, "new").unwrap();
        fs::write(&to, "old").unwrap();
        for path in [&from, &to] {
            let held = File::open(path).unwrap();
            assert!(std::panic::catch_unwind(|| assert_closed(&[&from, &to])).is_err());
            drop(held);
        }
        replace(&from, &to).unwrap();
        assert_eq!(fs::read(&to).unwrap(), b"new");
        assert!(!from.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn themes_round_trip_and_unknown_ones_fall_back() {
        let dir = temp_dir();
        let path = dir.join("config.toml");
        for theme in THEMES {
            save(&path, &AppConfig { theme: theme.into(), ..AppConfig::default() }).unwrap();
            assert!(fs::read_to_string(&path).unwrap().contains(&format!("theme = \"{theme}\"")));
            assert_eq!(load(&path).unwrap().unwrap().theme, theme);
        }
        for (written, theme) in [
            ("\"gruvbocks\"", "terminal"),
            ("\"\"", "terminal"),
            ("3", "terminal"),
            ("[\"nord\"]", "terminal"),
            ("\" Nord \"", "nord"),
        ] {
            fs::write(&path, format!("theme = {written}\nauto_unzip = false\n")).unwrap();
            let config = load(&path).unwrap().unwrap();
            assert_eq!((config.theme.as_str(), config.auto_unzip), (theme, false), "{written}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn themes_cycle_around_both_ends() {
        let mut config = AppConfig::default();
        for theme in THEMES[1..].iter().chain(&THEMES[..1]) {
            config.cycle_theme(true);
            assert_eq!(config.theme, *theme);
        }
        for theme in THEMES.iter().rev() {
            config.cycle_theme(false);
            assert_eq!(config.theme, *theme);
        }
    }

    #[test]
    fn a_failed_write_leaves_no_temporary_file() {
        let dir = temp_dir();
        // Nothing can be renamed over a directory
        fs::create_dir(dir.join("taken")).unwrap();
        assert!(write_atomic(&dir.join("taken"), b"secret").is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn optimization_is_off_and_clamped() {
        let config: AppConfig = toml::from_str("").unwrap();
        assert!(config.verify_archives && config.strip_junk_files && !config.optimize_images);
        assert_eq!((config.optimize_format, config.max_dimension(), config.quality()), (PageFormat::Jpeg, 2048, 85));
        let out = |optimize_max_dimension, optimize_quality| {
            let config = AppConfig { optimize_max_dimension, optimize_quality, ..AppConfig::default() };
            (config.max_dimension(), config.quality())
        };
        assert_eq!((out(0, 0), out(u32::MAX, u8::MAX)), ((512, 50), (8192, 98)));
    }

    #[test]
    fn result_counts_are_clamped() {
        let config = AppConfig { grid_results: 0, list_results: 5000, ..AppConfig::default() };
        assert_eq!(config.page_size(ViewMode::Grid), MIN_RESULTS);
        assert_eq!(config.page_size(ViewMode::Scroll), MIN_RESULTS);
        assert_eq!(config.page_size(ViewMode::List), MAX_RESULTS);
        let columns = |max_grid_columns| AppConfig { max_grid_columns, ..AppConfig::default() }.grid_columns();
        assert_eq!((columns(0), columns(99)), (MIN_COLUMNS, MAX_COLUMNS));
    }

    #[test]
    fn concurrent_downloads_default_and_clamp() {
        assert_eq!(AppConfig::default().max_concurrent_downloads, 2);
        // A file from before the setting
        assert_eq!(toml::from_str::<AppConfig>("").unwrap().concurrent_downloads(), 2);
        let clamped =
            |max_concurrent_downloads| AppConfig { max_concurrent_downloads, ..AppConfig::default() }.concurrent_downloads();
        assert_eq!([0, 1, 3, 5, 99].map(clamped), [1, 1, 3, 5, 5]);
    }

    #[test]
    fn flags_override_only_when_given() {
        let mut config = changed();
        config.apply(&Args::parse_from(["x"]));
        assert_eq!(config, changed());
        config.apply(&Args::parse_from(["x", "--output", "/o", "--min", "7", "--max", "9"]));
        let expected = AppConfig { output_dir: "/o".into(), min: Some(7), max: Some(9), ..changed() };
        assert_eq!(config, expected);
    }

    #[test]
    fn file_location_follows_xdg() {
        let path = |xdg: &str| path_in(Some(xdg.into()), Some("/h".into())).unwrap();
        assert_eq!(path("/x"), PathBuf::from("/x/rustcomic/config.toml"));
        for ignored in ["", "relative"] {
            assert_eq!(path(ignored), PathBuf::from("/h/.config/rustcomic/config.toml"));
        }
        assert_eq!(path_in(None, None), None);
    }

    #[test]
    fn default_staging_is_in_the_cache() {
        let root = |xdg: &str| default_staging(Some(xdg.into()), Some("/h".into()));
        assert_eq!(root("/c"), PathBuf::from("/c/rustcomic/staging"));
        for ignored in ["", "relative"] {
            assert_eq!(root(ignored), PathBuf::from("/h/.cache/rustcomic/staging"));
        }
        assert_eq!(default_staging(None, None), std::env::temp_dir().join("rustcomic-staging"));
        assert!(AppConfig::default().staging_root().ends_with("rustcomic/staging"));
    }

    #[test]
    fn expands_home() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(shellexpand("~"), home);
        assert_eq!(shellexpand("~/Comics"), home.join("Comics"));
        assert_eq!(shellexpand("~//Comics"), home.join("Comics"));
        assert_eq!(shellexpand("/tmp/~"), PathBuf::from("/tmp/~"));
        assert_eq!(shellexpand("~other/x"), PathBuf::from("~other/x"));
    }
}
