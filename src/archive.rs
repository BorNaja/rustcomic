//! Puts a finished download in a folder of its own, unpacking zip packs, naming
//! comics by what they hold and repacking `.cbr` files as asked.

use crate::cbz::{is_image, is_junk};
use crate::config;
use crate::container;
use crate::naming::{self, has_extension};
use anyhow::{anyhow, Context};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use zip::{result::ZipError, write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

/// Most bytes a zip may unpack to
const MAX_UNPACKED: u64 = 8 * 1024 * 1024 * 1024;
/// Files that comic books carry beside their pages
const METADATA_EXTENSIONS: [&str; 4] = ["xml", "nfo", "txt", "sfv"];
/// Files in a pack whose names get cleaned
const BOOK_EXTENSIONS: [&str; 4] = ["cbz", "cbr", "cb7", "pdf"];

/// Outside programs that can open a RAR
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Extractor {
    Unrar,
    SevenZip,
    Bsdtar,
}

impl Extractor {
    pub fn name(self) -> &'static str {
        match self {
            Extractor::Unrar => "unrar",
            Extractor::SevenZip => "7z",
            Extractor::Bsdtar => "bsdtar",
        }
    }

    /// The first one on the `PATH`
    pub fn find() -> Option<Self> {
        let path = std::env::var_os("PATH")?;
        [Extractor::Unrar, Extractor::SevenZip, Extractor::Bsdtar]
            .into_iter()
            .find(|e| std::env::split_paths(&path).any(|dir| dir.join(e.name()).is_file()))
    }

    /// Extract `file` into `dir`. Both paths are absolute, so neither reads as a switch.
    fn command(self, file: &Path, dir: &Path) -> Command {
        let mut command = Command::new(self.name());
        match self {
            // "-p-" and no input, so that an encrypted file fails instead of asking
            Extractor::Unrar => command.args(["x", "-idq", "-o+", "-p-", "-y", "--"]).arg(file).arg(dir.join("")),
            Extractor::SevenZip => {
                let mut to = std::ffi::OsString::from("-o");
                to.push(dir);
                command.args(["x", "-y", "-p-"]).arg(to).arg("--").arg(file)
            }
            Extractor::Bsdtar => command.arg("-xf").arg(file).arg("-C").arg(dir),
        };
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        command
    }
}

/// How a download is to be treated
#[derive(Debug, Clone, Copy)]
pub struct Rules<'a> {
    pub unzip: bool,
    pub convert_cbr: bool,
    pub extractor: Option<Extractor>,
    /// Clean the names of the comics in a pack
    pub clean: bool,
    /// Refuse a comic that is no archive, or not all of one
    pub verify: bool,
    /// Where the download goes when it was cancelled, unpacked or converted,
    /// instead of being removed
    pub spare: Option<&'a Path>,
}

#[derive(Debug)]
pub struct Placed {
    pub folder: PathBuf,
    /// How many files a zip pack was unpacked into
    pub extracted: Option<usize>,
    /// Why a comic has another name, or a `.cbr` was not converted
    pub note: Option<String>,
    /// The name of the comic in `folder`, when the download was a single file
    pub book: Option<std::ffi::OsString>,
    /// The files this download put into `folder`, relative to it
    pub files: Vec<PathBuf>,
}

#[derive(Debug)]
pub enum Failure {
    /// The download is broken or unsafe and was removed; another mirror may serve a good one
    Invalid(String),
    /// The download was removed
    Cancelled,
    /// Local trouble; the download is kept
    Local(anyhow::Error),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Failure::Local(error.into())
    }
}

pub fn is_zip(file: &Path) -> bool {
    has_extension(file, &["zip"])
}

/// Whether `file` is a zip with whole comics in it, not the pages of one
pub fn is_pack(file: &Path) -> bool {
    let archive = File::open(file).ok().and_then(|f| ZipArchive::new(BufReader::new(f)).ok());
    archive.is_some_and(|mut archive| {
        (0..archive.len()).any(|index| {
            let entry = archive.by_index_raw(index).ok();
            entry.is_some_and(|e| e.name().is_ok_and(|name| has_extension(&*name, &BOOK_EXTENSIONS)))
        })
    })
}

/// Move `file` into `folder`, unpacking and converting it as `rules` say.
/// `stem` names a zip of pages. `cancelled` is asked while working. Blocks.
pub fn place(file: &Path, folder: &Path, stem: &str, rules: Rules, cancelled: impl Fn() -> bool) -> Result<Placed, Failure> {
    place_within(file, folder, stem, rules, MAX_UNPACKED, cancelled)
}

fn place_within(
    file: &Path,
    folder: &Path,
    stem: &str,
    rules: Rules,
    limit: u64,
    cancelled: impl Fn() -> bool,
) -> Result<Placed, Failure> {
    let placed = if is_zip(file) && rules.unzip {
        unpack(file, folder, stem, rules, limit, &cancelled)
    } else {
        convert_and_move(file, folder, rules, limit, &cancelled)
    };
    placed.inspect_err(|failure| {
        let _ = match failure {
            Failure::Local(_) => Ok(()),
            Failure::Cancelled => retire(file, rules.spare),
            Failure::Invalid(_) => fs::remove_file(file),
        };
    })
}

/// Move a download that is no longer needed to `spare`, or remove it without one
fn retire(file: &Path, spare: Option<&Path>) -> io::Result<()> {
    match spare {
        Some(spare) => config::replace(file, spare),
        None => fs::remove_file(file),
    }
}

fn convert_and_move(
    file: &Path,
    folder: &Path,
    rules: Rules,
    limit: u64,
    cancelled: &impl Fn() -> bool,
) -> Result<Placed, Failure> {
    let (file, note) = prepare(file, rules, limit, cancelled)?;
    let placed = move_into(&file, folder, file.file_name().unwrap_or_default().as_ref())?;
    Ok(Placed { note, ..placed })
}

/// Name a comic by what it holds, and repack it if that is a `.cbr` and asked
/// for. Returns where it is, and what to say about it.
fn prepare(file: &Path, rules: Rules, limit: u64, cancelled: &impl Fn() -> bool) -> Result<(PathBuf, Option<String>), Failure> {
    let (found, renamed) = identify(file, rules.verify)?;
    if !(rules.convert_cbr && has_extension(&found, &["cbr"])) {
        return Ok((found, renamed));
    }
    convert_cbr(&found, rules, limit, cancelled).inspect_err(|_| {
        // It is looked for under the name it came with
        let _ = fs::rename(&found, file);
    })
}

/// Give a comic archive the extension of what it holds, once that is known to
/// be all there if `verify` is set. The note is for one that is no `.cbz`.
fn identify(file: &Path, verify: bool) -> Result<(PathBuf, Option<String>), Failure> {
    let kept = Ok((file.to_path_buf(), None));
    if !has_extension(file, &container::COMIC_ARCHIVES) {
        return kept;
    }
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let corrupt = |why: String| Failure::Invalid(format!("corrupt archive {name}: {why}"));
    let Some(found) = container::sniff(file)? else {
        return if verify { Err(corrupt("not a zip, RAR or 7z".into())) } else { kept };
    };
    if verify {
        container::check_complete(file, found).map_err(|e| match e.kind() {
            io::ErrorKind::InvalidData => corrupt(format!("{} {e}", found.name())),
            _ => e.into(),
        })?;
    }
    let extension = found.extension();
    if has_extension(file, &[extension]) {
        return kept;
    }
    let moved = move_unique(file, &file.with_extension(extension))?;
    let note = (extension != "cbz").then(|| format!("saved as .{extension}: it is a {}", found.name()));
    Ok((moved, note))
}

/// Repack a `.cbr` as a `.cbz` beside it. Returns the file to keep, and why if
/// that is still the `.cbr`.
fn convert_cbr(
    file: &Path,
    rules: Rules,
    limit: u64,
    cancelled: &impl Fn() -> bool,
) -> Result<(PathBuf, Option<String>), Failure> {
    let kept = |why: String| Ok((file.to_path_buf(), Some(format!("kept .cbr: {why}"))));
    let cbz = file.with_extension("cbz");
    if cbz.exists() {
        return kept("a .cbz of that name exists".into());
    }
    let Some(extractor) = rules.extractor else {
        return kept("no unrar/7z/bsdtar found".into());
    };

    let name = file.file_stem().unwrap_or_default().to_string_lossy();
    let pages = file.with_file_name(format!(".{name}.converting"));
    let part = file.with_file_name(format!(".{name}.cbz.part"));
    if pages.exists() {
        fs::remove_dir_all(&pages)?;
    }
    fs::create_dir(&pages)?;
    let repacked = run(extractor, file, &pages, limit, cancelled).and_then(|problem| match problem {
        Some(problem) => Ok(Some(problem)),
        None => pack(&pages, &part, cancelled),
    });
    let _ = fs::remove_dir_all(&pages);
    match repacked {
        Ok(None) => {
            config::replace(&part, &cbz).inspect_err(|_| {
                let _ = fs::remove_file(&part);
            })?;
            retire(file, rules.spare)?;
            Ok((cbz, None))
        }
        other => {
            let _ = fs::remove_file(&part);
            kept(other?.unwrap_or_default())
        }
    }
}

/// Run the extractor, stopping it on cancel or when it writes more than `limit`.
/// Returns what went wrong with the file, if anything did.
fn run(
    extractor: Extractor,
    file: &Path,
    dir: &Path,
    limit: u64,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<String>, Failure> {
    let mut child = extractor
        .command(file, dir)
        .spawn()
        .with_context(|| format!("Cannot start {}", extractor.name()))
        .map_err(Failure::Local)?;
    loop {
        let status = child.try_wait()?;
        let problem = if cancelled() {
            Some(Err(Failure::Cancelled))
        } else if size_of(dir) > limit {
            Some(Ok(Some("unpacks to too much".to_string())))
        } else {
            status.map(|s| Ok((!s.success()).then(|| format!("{} could not extract it", extractor.name()))))
        };
        if let Some(problem) = problem {
            let _ = child.kill();
            let _ = child.wait();
            return problem;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Every plain file under `dir`, sorted. Symlinks are left out, so nothing
/// outside `dir` is ever read.
fn files_under(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        // Of the entry itself, not of what a link points at
        let kind = fs::symlink_metadata(&path)?.file_type();
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            files.extend(files_under(&path)?);
        } else if kind.is_file() {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn size_of(dir: &Path) -> u64 {
    // Files come and go while the extractor runs
    let files = files_under(dir).unwrap_or_default();
    files.iter().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum()
}

/// Zip the files under `dir` into `to`
fn pack(dir: &Path, to: &Path, cancelled: &impl Fn() -> bool) -> Result<Option<String>, Failure> {
    let mut files = files_under(dir)?;
    files.retain(|f| f.strip_prefix(dir).is_ok_and(|relative| !is_junk(relative)));
    if files.is_empty() {
        return Ok(Some("nothing in it".into()));
    }
    let local = |e: ZipError| Failure::Local(e.into());
    // Pages are compressed images already
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored).large_file(true);
    let root = dir.canonicalize()?;
    let mut zip = ZipWriter::new(File::create(to)?);
    for file in files {
        if cancelled() {
            return Err(Failure::Cancelled);
        }
        let name = file.strip_prefix(dir).unwrap_or(&file).to_string_lossy().replace('\\', "/");
        // Nothing from outside `dir` goes into the archive
        let real = file.canonicalize()?;
        if !real.starts_with(&root) {
            continue;
        }
        zip.start_file(name, options).map_err(local)?;
        io::copy(&mut File::open(&real)?, &mut zip)?;
    }
    // The `.cbr` is removed next
    config::sync(&zip.finish().map_err(local)?)?;
    Ok(None)
}

fn move_into(file: &Path, folder: &Path, name: &Path) -> Result<Placed, Failure> {
    fs::create_dir_all(folder)?;
    let moved = move_unique(file, &folder.join(name))?;
    let name = moved.file_name().unwrap_or_default();
    Ok(Placed { folder: folder.to_path_buf(), extracted: None, note: None, book: Some(name.into()), files: vec![name.into()] })
}

fn unpack(
    file: &Path,
    folder: &Path,
    stem: &str,
    rules: Rules,
    limit: u64,
    cancelled: &impl Fn() -> bool,
) -> Result<Placed, Failure> {
    let mut archive = ZipArchive::new(BufReader::new(File::open(file)?)).map_err(invalid)?;

    // Every entry is checked before anything is written
    let mut entries = Vec::new();
    let mut declared: u64 = 0;
    for index in 0..archive.len() {
        if cancelled() {
            return Err(Failure::Cancelled);
        }
        let entry = archive.by_index_raw(index).map_err(invalid)?;
        let name = entry.name().map_err(invalid)?;
        // `enclosed_name` resolves ".." and drops a leading "/"; neither belongs in a comic pack
        let unsafe_name = name.starts_with(['/', '\\'])
            || name.get(1..3).is_some_and(|s| s == ":/" || s == ":\\")
            || name.split(['/', '\\']).any(|part| part == "..");
        let path = entry
            .enclosed_name()
            .filter(|p| !unsafe_name && p.components().all(|c| matches!(c, Component::Normal(_))))
            .ok_or_else(|| Failure::Invalid(format!("unsafe path in zip: {name}")))?;
        if entry.is_dir() || entry.is_symlink() || path.as_os_str().is_empty() || is_junk(&path) {
            continue;
        }
        declared = declared.saturating_add(entry.size());
        entries.push((index, path));
    }
    if entries.is_empty() {
        return Err(Failure::Invalid("empty zip".into()));
    }

    // Pages and no comics inside: this is a comic book under the wrong extension
    if entries.iter().any(|(_, p)| is_image(p))
        && entries.iter().all(|(_, p)| is_image(p) || has_extension(p, &METADATA_EXTENSIONS))
    {
        drop(archive);
        return move_into(file, folder, format!("{stem}.cbz").as_ref());
    }
    if declared > limit {
        return Err(too_big(limit));
    }

    // Beside the download, as `folder` may be the directory that holds it
    let staging = file.with_file_name(format!(".{stem}.extracting"));
    // Left over if the app was killed while unpacking
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir(&staging)?;
    let unpacked = extract(&mut archive, &entries, &staging, rules.clean, limit, cancelled)
        .and_then(|()| prepare_all(&staging, rules, limit, cancelled))
        .and_then(|note| Ok((note, merge(&staging, folder)?)));
    drop(archive);
    // Gone already when it was renamed to `folder`
    let _ = fs::remove_dir_all(&staging);
    let (note, files) = unpacked?;
    // The comics are in place, so a zip that cannot be removed is no failure
    let _ = retire(file, rules.spare);
    Ok(Placed { folder: folder.to_path_buf(), extracted: Some(entries.len()), note, book: None, files })
}

/// `prepare` every comic of a pack. Returns the first thing to say.
fn prepare_all(dir: &Path, rules: Rules, limit: u64, cancelled: &impl Fn() -> bool) -> Result<Option<String>, Failure> {
    // The pack itself is what is kept
    let rules = Rules { spare: None, ..rules };
    let mut note = None;
    for file in files_under(dir)? {
        if cancelled() {
            return Err(Failure::Cancelled);
        }
        let why = prepare(&file, rules, limit, cancelled)?.1;
        note = note.or(why);
    }
    Ok(note)
}

fn extract(
    archive: &mut ZipArchive<BufReader<File>>,
    entries: &[(usize, PathBuf)],
    staging: &Path,
    clean: bool,
    limit: u64,
    cancelled: &impl Fn() -> bool,
) -> Result<(), Failure> {
    // A single folder around everything adds nothing
    let wrapper = entries[0]
        .1
        .components()
        .next()
        .filter(|first| entries.iter().all(|(_, p)| p.components().count() > 1 && p.components().next() == Some(*first)));
    let relative_to_wrapper = |path: &Path| match wrapper {
        Some(w) => path.strip_prefix(w).unwrap_or(path).to_path_buf(),
        None => path.to_path_buf(),
    };
    // A cleaned name must not take the place of another entry
    let names: HashSet<PathBuf> = entries.iter().map(|(_, p)| relative_to_wrapper(p)).collect();
    let mut buffer = vec![0; 64 * 1024];
    // Counted here too, as the sizes in the zip may lie
    let mut left = limit;
    for (index, path) in entries {
        let mut relative = relative_to_wrapper(path);
        if clean && has_extension(&relative, &BOOK_EXTENSIONS) {
            let name = relative.file_name().unwrap_or_default().to_string_lossy();
            let cleaned = relative.with_file_name(naming::clean_name(&name));
            if !names.contains(&cleaned) && !staging.join(&cleaned).exists() {
                relative = cleaned;
            }
        }
        let target = staging.join(relative);
        if target == staging || !target.starts_with(staging) {
            return Err(Failure::Invalid("unsafe path in zip".into()));
        }
        let mut entry = archive.by_index(*index).map_err(|e| match e {
            // A good zip that this app cannot read is worth keeping
            ZipError::UnsupportedArchive(_) | ZipError::CompressionMethodNotSupported(_) => {
                Failure::Local(anyhow!("Cannot unpack: {e}"))
            }
            e => invalid(e),
        })?;
        fs::create_dir_all(target.parent().unwrap_or(staging))?;
        let mut out = File::create(&target)?;
        loop {
            if cancelled() {
                return Err(Failure::Cancelled);
            }
            // A read error means damaged data, a write error local trouble
            let n = match entry.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(Failure::Invalid(format!("corrupt zip: {e}"))),
            };
            left = left.checked_sub(n as u64).ok_or_else(|| too_big(limit))?;
            out.write_all(&buffer[..n])?;
        }
        // The zip is removed once all is unpacked
        config::sync(&out)?;
    }
    Ok(())
}

/// Held while a free name is found and taken, as downloads share folders
static NAMING: Mutex<()> = Mutex::new(());

/// Move what is in `from` into `to`, never over a file there. The two may be on
/// different file systems. Returns where each file is, relative to `to`.
pub fn merge(from: &Path, to: &Path) -> io::Result<Vec<PathBuf>> {
    let _turn = NAMING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut files = Vec::new();
    merge_in(from, to, Path::new(""), &mut files)?;
    files.sort();
    Ok(files)
}

fn merge_in(from: &Path, to: &Path, relative: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    if !to.exists() && fs::rename(from, to).is_ok() {
        for file in files_under(to)? {
            files.extend(file.strip_prefix(to).ok().map(|f| relative.join(f)));
        }
        return Ok(());
    }
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            merge_in(&entry.path(), &target, &relative.join(entry.file_name()), files)?;
        } else {
            let moved = settle(&entry.path(), &target)?;
            files.extend(moved.file_name().map(|name| relative.join(name)));
        }
    }
    Ok(())
}

/// Move a file to `to`, never over another. Returns where it is.
pub fn move_unique(from: &Path, to: &Path) -> io::Result<PathBuf> {
    let _turn = NAMING.lock().unwrap_or_else(PoisonError::into_inner);
    settle(from, to)
}

/// `to`, or else "name (2).ext" and so on: the first that is free, or that
/// holds these very bytes, in which case `from` is only removed
fn settle(from: &Path, to: &Path) -> io::Result<PathBuf> {
    let mut candidate = to.to_path_buf();
    for number in 2.. {
        // Also true of a link that leads nowhere
        if candidate.symlink_metadata().is_err() {
            break;
        }
        if same_content(from, &candidate)? {
            fs::remove_file(from)?;
            return Ok(candidate);
        }
        let mut name = to.file_stem().unwrap_or_default().to_os_string();
        name.push(format!(" ({number})"));
        if let Some(extension) = to.extension() {
            name.push(".");
            name.push(extension);
        }
        candidate = to.with_file_name(name);
    }
    move_file(from, &candidate)?;
    Ok(candidate)
}

/// Whether `other` is a plain file with the bytes of `file`
fn same_content(file: &Path, other: &Path) -> io::Result<bool> {
    let other_data = other.symlink_metadata()?;
    if !other_data.is_file() || other_data.len() != file.metadata()?.len() {
        return Ok(false);
    }
    let open = |path| Ok::<_, io::Error>(BufReader::with_capacity(64 * 1024, File::open(path)?));
    let (mut a, mut b) = (open(file)?, open(other)?);
    loop {
        let (x, y) = (a.fill_buf()?, b.fill_buf()?);
        let n = x.len().min(y.len());
        if n == 0 {
            return Ok(x.len() == y.len());
        }
        if x[..n] != y[..n] {
            return Ok(false);
        }
        a.consume(n);
        b.consume(n);
    }
}

/// Rename, or copy where a rename cannot go
fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    match config::replace(from, to) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => copy_over(from, to),
        other => other,
    }
}

/// Copy under a temporary name first, so that a finished name means a finished file
fn copy_over(from: &Path, to: &Path) -> io::Result<()> {
    // Its own, as two downloads may bring a file of the same name at once
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut name = std::ffi::OsString::from(".");
    name.push(to.file_name().unwrap_or_default());
    name.push(format!(".{}-{}.part", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let part = to.with_file_name(name);
    // `from` is removed next, and closing a copy hides that it could not be written
    let copied = fs::copy(from, &part).and_then(|_| config::sync(&File::open(&part)?));
    if let Err(e) = copied.and_then(|()| config::replace(&part, to)) {
        let _ = fs::remove_file(&part);
        return Err(e);
    }
    fs::remove_file(from)
}

fn invalid(error: ZipError) -> Failure {
    Failure::Invalid(format!("corrupt zip: {error}"))
}

fn too_big(limit: u64) -> Failure {
    Failure::Local(anyhow!("Zip unpacks to more than {}", crate::download::format_bytes(limit)))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::cell::Cell;
    use std::io::Cursor;
    use zip::{write::SimpleFileOptions, ZipWriter};

    /// A zip holding these files
    pub fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, content) in files {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(content).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    /// Every file under `dir`, by its path from there, sorted
    pub fn files_in(dir: &Path) -> Vec<(String, Vec<u8>)> {
        fn walk(root: &Path, dir: &Path, files: &mut Vec<(String, Vec<u8>)>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(root, &path, files);
                } else {
                    let name = path.strip_prefix(root).unwrap().to_str().unwrap().replace('\\', "/");
                    files.push((name, fs::read(&path).unwrap()));
                }
            }
        }
        let mut files = Vec::new();
        walk(dir, dir, &mut files);
        files.sort();
        files
    }

    fn names(dir: &Path) -> Vec<String> {
        files_in(dir).into_iter().map(|(name, _)| name).collect()
    }

    /// An empty download folder, inside one that must stay otherwise empty
    fn folders() -> (PathBuf, PathBuf) {
        let root = crate::download::tests::temp_dir();
        let dir = root.join("out");
        fs::create_dir(&dir).unwrap();
        (root, dir)
    }

    const RULES: Rules = Rules { unzip: true, convert_cbr: false, extractor: None, clean: true, verify: false, spare: None };

    /// Place a download into the folder `stem` beside it
    fn put(file: &Path, stem: &str, rules: Rules, cancelled: impl Fn() -> bool) -> Result<Placed, Failure> {
        place(file, &file.with_file_name(stem), stem, rules, cancelled)
    }

    fn download(dir: &Path, name: &str, content: &[u8]) -> PathBuf {
        let file = dir.join(name);
        fs::write(&file, content).unwrap();
        file
    }

    #[test]
    fn unpacks_pack_without_junk_and_wrapper() {
        let (root, dir) = folders();
        let zip = zip_of(&[
            ("Wrap/One.cbz", b"1"),
            ("Wrap/extra/Two.cbr", b"2"),
            ("Wrap/.DS_Store", b"x"),
            ("Wrap/._One.cbz", b"x"),
            ("__MACOSX/Wrap/._One.cbz", b"x"),
        ]);
        let file = download(&dir, "Pack.ZIP", &zip);
        // What the folder already holds stays
        fs::create_dir(dir.join("Pack")).unwrap();
        fs::write(dir.join("Pack/old.cbz"), "0").unwrap();

        let placed = put(&file, "Pack", RULES, || false).unwrap();
        // Only the pack's own files, which are all that a sync may send or remove
        assert_eq!(placed.files, [PathBuf::from("One.cbz"), PathBuf::from("extra/Two.cbr")]);
        assert_eq!((placed.folder, placed.extracted), (dir.join("Pack"), Some(2)));
        assert_eq!(names(&dir), ["Pack/One.cbz", "Pack/extra/Two.cbr", "Pack/old.cbz"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_failed_copy_leaves_no_part_and_keeps_the_file() {
        let (root, dir) = folders();
        let from = download(&root, "a.cbz", b"1");
        // Nothing can be renamed over a directory
        fs::create_dir(dir.join("taken")).unwrap();
        assert!(copy_over(&from, &dir.join("taken")).is_err());
        assert_eq!(fs::read(&from).unwrap(), b"1");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn page_zip_becomes_a_cbz() {
        let (root, dir) = folders();
        let zip = zip_of(&[("p/01.JPG", b"a"), ("p/02.png", b"b"), ("p/ComicInfo.xml", b"c")]);
        let file = download(&dir, "Book.zip", &zip);
        assert_eq!(put(&file, "Book", RULES, || false).unwrap().extracted, None);
        assert_eq!(files_in(&dir), [("Book/Book.cbz".to_string(), zip)]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn page_zip_may_hold_any_kind_of_image() {
        for page in ["02.gif", "02.avif", "02.TIF", "02.jxl", "02.bmp"] {
            let (root, dir) = folders();
            let file = download(&dir, "Book.zip", &zip_of(&[("01.jpg", b"a"), (page, b"b")]));
            put(&file, "Book", RULES, || false).unwrap();
            assert_eq!(names(&dir), ["Book/Book.cbz"], "{page}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn cbz_is_not_unpacked() {
        let (root, dir) = folders();
        let zip = zip_of(&[("01.jpg", b"a")]);
        let file = download(&dir, "Book.cbz", &zip);
        put(&file, "Book", RULES, || false).unwrap();
        assert_eq!(files_in(&dir), [("Book/Book.cbz".to_string(), zip)]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unsafe_paths_write_nothing() {
        for name in ["../escape.cbz", "a/../../escape.cbz", "a/../b.cbz", "/escape.cbz", "..\\escape.cbz", "C:\\x.cbz"] {
            let (root, dir) = folders();
            let file = download(&dir, "Bad.zip", &zip_of(&[("ok.cbz", b"1"), (name, b"2")]));
            let failure = put(&file, "Bad", RULES, || false).unwrap_err();
            assert!(matches!(&failure, Failure::Invalid(r) if r.contains("unsafe path")), "{name}: {failure:?}");
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 0, "{name}");
            assert_eq!(fs::read_dir(&root).unwrap().count(), 1, "{name}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn size_limit_keeps_the_zip() {
        let (root, dir) = folders();
        let zip = zip_of(&[("a.cbz", &[0; 600]), ("b.cbz", &[0; 600])]);
        let file = download(&dir, "Big.zip", &zip);
        let failure = place_within(&file, &dir.join("Big"), "Big", RULES, 1000, || false).unwrap_err();
        assert!(matches!(failure, Failure::Local(_)), "{failure:?}");
        assert_eq!(names(&dir), ["Big.zip"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cancel_while_unpacking_removes_everything() {
        let (root, dir) = folders();
        let file = download(&dir, "Pack.zip", &zip_of(&[("a.cbz", b"1"), ("b.cbz", b"2")]));
        let staged = dir.join(".Pack.extracting/a.cbz");
        let seen = Cell::new(false);
        let failure = put(&file, "Pack", RULES, || {
            seen.set(seen.get() || staged.exists());
            seen.get()
        })
        .unwrap_err();
        assert!(matches!(failure, Failure::Cancelled) && seen.get(), "{failure:?}");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn zip_stays_whole_without_unzipping() {
        let (root, dir) = folders();
        let zip = zip_of(&[("One.cbz", b"1")]);
        let file = download(&dir, "Pack.zip", &zip);
        let placed = put(&file, "Pack", Rules { unzip: false, ..RULES }, || false).unwrap();
        assert_eq!(placed.extracted, None);
        assert_eq!(files_in(&dir), [("Pack/Pack.zip".to_string(), zip)]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pack_names_are_cleaned_without_collisions() {
        let (root, dir) = folders();
        let zip = zip_of(&[
            ("A (2020) (Digital) (x-Empire).cbz", b"1"),
            ("A (2020) (Webrip).cbz", b"2"),
            ("B (Digital).cbz", b"3"),
            ("B.cbz", b"4"),
        ]);
        let file = download(&dir, "Pack.zip", &zip);
        put(&file, "Pack", RULES, || false).unwrap();
        assert_eq!(names(&dir), ["Pack/A (2020) (Webrip).cbz", "Pack/A (2020).cbz", "Pack/B (Digital).cbz", "Pack/B.cbz"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cbr_is_repacked() {
        let (root, dir) = folders();
        let rules = Rules { convert_cbr: true, ..RULES };
        // A zip under the wrong name needs no tool
        let zip = zip_of(&[("01.jpg", b"a")]);
        let file = download(&dir, "Zipped.cbr", &zip);
        assert_eq!(put(&file, "Zipped", rules, || false).unwrap().note, None);
        assert_eq!(files_in(&dir), [("Zipped/Zipped.cbz".to_string(), zip)]);

        // Anything else needs one, and is kept without it
        let file = download(&dir, "Real.cbr", b"Rar!....");
        let note = put(&file, "Real", rules, || false).unwrap().note.unwrap();
        assert!(note.contains("no unrar/7z/bsdtar"), "{note}");
        assert!(dir.join("Real/Real.cbr").exists());

        // bsdtar reads tar too, which stands in for a RAR here
        let bsdtar = Extractor::Bsdtar;
        if Command::new(bsdtar.name()).arg("--version").output().is_ok() {
            let pages = root.join("pages");
            fs::create_dir(&pages).unwrap();
            fs::write(pages.join("01.jpg"), "a").unwrap();
            let tar = dir.join("Tar.cbr");
            let mut packed = Command::new("bsdtar");
            packed.arg("-cf").arg(&tar).arg("-C").arg(&pages).arg("01.jpg");
            assert!(packed.status().unwrap().success());
            let rules = Rules { extractor: Some(bsdtar), ..rules };
            assert_eq!(put(&tar, "Tar", rules, || false).unwrap().note, None);
            let mut cbz = ZipArchive::new(File::open(dir.join("Tar/Tar.cbz")).unwrap()).unwrap();
            assert_eq!(cbz.len(), 1);
            assert_eq!(cbz.by_index(0).unwrap().name().unwrap(), "01.jpg");
            assert!(!dir.join("Tar.cbr").exists() && !dir.join(".Tar.converting").exists());

            // The original can be kept aside
            let (kept, spare) = (dir.join("Kept.cbr"), root.join("Kept.part"));
            assert!(Command::new("bsdtar").arg("-cf").arg(&kept).arg("-C").arg(&pages).arg("01.jpg").status().unwrap().success());
            let original = fs::read(&kept).unwrap();
            put(&kept, "Kept", Rules { spare: Some(&spare), ..rules }, || false).unwrap();
            assert!(dir.join("Kept/Kept.cbz").exists() && fs::read(&spare).unwrap() == original);

            let broken = download(&dir, "Broken.cbr", b"Rar!not really");
            assert!(put(&broken, "Broken", rules, || false).unwrap().note.unwrap().contains("could not extract"));
            assert!(dir.join("Broken/Broken.cbr").exists());

            let file = download(&dir, "Stop.cbr", b"Rar!....");
            let failure = put(&file, "Stop", rules, || true).unwrap_err();
            assert!(matches!(failure, Failure::Cancelled), "{failure:?}");
            assert!(!file.exists() && !dir.join(".Stop.converting").exists());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn symlinks_are_not_packed() {
        use std::os::unix::fs::symlink;
        let (root, dir) = folders();
        let (pages, outside) = (dir.join("pages"), dir.join("outside"));
        fs::create_dir(&pages).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(pages.join("01.jpg"), "a").unwrap();
        fs::write(outside.join("secret"), "s").unwrap();
        symlink(outside.join("secret"), pages.join("02.jpg")).unwrap();
        symlink(&outside, pages.join("more")).unwrap();

        let cbz = dir.join("out.cbz");
        assert_eq!(pack(&pages, &cbz, &|| false).unwrap(), None);
        let mut zip = ZipArchive::new(File::open(cbz).unwrap()).unwrap();
        assert_eq!(zip.len(), 1);
        assert_eq!(zip.by_index(0).unwrap().name().unwrap(), "01.jpg");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_taken_name_is_never_overwritten() {
        let (root, dir) = folders();
        fs::create_dir(dir.join("Pack")).unwrap();
        fs::write(dir.join("Pack/A.cbz"), "old").unwrap();
        fs::write(dir.join("Pack/B.cbz"), "same").unwrap();
        for content in ["new", "new", "newer"] {
            let file = download(&dir, "Pack.zip", &zip_of(&[("A.cbz", content.as_bytes()), ("B.cbz", b"same")]));
            let placed = put(&file, "Pack", RULES, || false).unwrap();
            // Another download of the same bytes adds nothing
            let a = if content == "new" { "A (2).cbz" } else { "A (3).cbz" };
            assert_eq!(placed.files, [PathBuf::from(a), PathBuf::from("B.cbz")]);
        }
        let found = files_in(&dir.join("Pack"));
        let found: Vec<_> = found.iter().map(|(n, c)| (n.as_str(), std::str::from_utf8(c).unwrap())).collect();
        assert_eq!(found, [("A (2).cbz", "new"), ("A (3).cbz", "newer"), ("A.cbz", "old"), ("B.cbz", "same")]);

        // A single file, too
        let file = download(&dir, "A.cbz", b"other");
        let placed = put(&file, "Pack", RULES, || false).unwrap();
        assert_eq!(placed.book.unwrap(), "A (4).cbz");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn copy_over_moves_the_file() {
        let (root, dir) = folders();
        let file = download(&dir, "a", b"1");
        copy_over(&file, &dir.join("b")).unwrap();
        assert_eq!(files_in(&dir), [("b".to_string(), b"1".to_vec())]);
        fs::remove_dir_all(root).unwrap();
    }
}
