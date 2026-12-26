//! `ComicInfo.xml`, the metadata file that comic readers look for in a `.cbz`.

use crate::comicvine::MergedMetadata;
use crate::config;
use anyhow::{Context, Result};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

const NAME: &str = "ComicInfo.xml";

fn escape(text: &str) -> String {
    text.chars()
        // Control characters are not allowed in XML at all
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
        .fold(String::new(), |mut out, c| {
            match c {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                c => out.push(c),
            }
            out
        })
}

pub fn xml(meta: &MergedMetadata) -> String {
    let mut date = meta.date.as_deref().unwrap_or("").split('-').map(|p| p.parse::<u32>().ok());
    let number = |n: Option<u32>| n.map(|n| n.to_string()).unwrap_or_default();
    let (year, month, day) = (date.next().flatten(), date.next().flatten(), date.next().flatten());
    let fields = [
        ("Title", meta.title.clone().unwrap_or_default()),
        ("Series", meta.series.clone()),
        ("Number", meta.number.clone().unwrap_or_default()),
        ("Volume", number(meta.volume)),
        ("Year", number(year)),
        ("Month", number(month)),
        ("Day", number(day)),
        ("Publisher", meta.publisher.clone().unwrap_or_default()),
        ("Summary", meta.summary.clone()),
        ("Writer", meta.writers.join(", ")),
        ("Penciller", meta.pencillers.join(", ")),
        ("Inker", meta.inkers.join(", ")),
        ("Colorist", meta.colorists.join(", ")),
        ("CoverArtist", meta.cover_artists.join(", ")),
        ("Characters", meta.characters.join(", ")),
        ("StoryArc", meta.story_arcs.join(", ")),
        ("Web", meta.url.clone()),
    ];
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<ComicInfo>\n");
    for (name, value) in fields {
        if !value.is_empty() {
            xml += &format!("  <{name}>{}</{name}>\n", escape(&value));
        }
    }
    xml + "</ComicInfo>\n"
}

/// Add `xml` to the `.cbz` at `path`, unless it has a `ComicInfo.xml` already.
/// Returns whether it was added. The file is replaced as a whole or left alone.
pub fn inject(path: &Path, xml: &str) -> Result<bool> {
    let mut archive = ZipArchive::new(File::open(path)?).context("Not a zip")?;
    for index in 0..archive.len() {
        let entry = archive.by_index_raw(index)?;
        let name = entry.name()?;
        let file = name.rsplit(['/', '\\']).next().unwrap_or_default();
        if file.eq_ignore_ascii_case(NAME) {
            return Ok(false);
        }
    }
    let temp = path.with_extension("tagging");
    let mut write = || -> Result<()> {
        let mut zip = ZipWriter::new(File::create(&temp)?);
        for index in 0..archive.len() {
            // Copied as compressed, byte for byte
            zip.raw_copy_file(archive.by_index_raw(index)?)?;
        }
        zip.start_file(NAME, SimpleFileOptions::default().compression_method(CompressionMethod::Deflated))?;
        zip.write_all(xml.as_bytes())?;
        Ok(config::sync(&zip.finish()?)?)
    };
    let written = write();
    drop(archive);
    let written = written.and_then(|()| Ok(config::replace(&temp, path)?));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written.map(|()| true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::tests::zip_of;
    use crate::download::tests::temp_dir;
    use std::io::Read;

    fn read(path: &Path, name: &str) -> Option<String> {
        let mut archive = ZipArchive::new(File::open(path).unwrap()).unwrap();
        let mut text = String::new();
        archive.by_name(name).ok()?.read_to_string(&mut text).unwrap();
        Some(text)
    }

    #[test]
    fn escapes_xml() {
        let meta = MergedMetadata {
            series: "Tom & Jerry <2>\u{1}".into(),
            date: Some("2012-05-01".into()),
            ..MergedMetadata::default()
        };
        let xml = xml(&meta);
        assert!(xml.contains("<Series>Tom &amp; Jerry &lt;2&gt;</Series>"), "{xml}");
        assert!(xml.contains("<Year>2012</Year>\n  <Month>5</Month>\n  <Day>1</Day>"));
        assert!(!xml.contains("<Writer>"));
    }

    #[test]
    fn adds_the_file_once_and_keeps_an_existing_one() {
        let dir = temp_dir();
        let path = dir.join("a.cbz");
        fs::write(&path, zip_of(&[("1.jpg", b"page")])).unwrap();
        assert!(inject(&path, "<ComicInfo/>").unwrap());
        assert_eq!(read(&path, NAME).unwrap(), "<ComicInfo/>");
        assert_eq!(read(&path, "1.jpg").unwrap(), "page");

        let before = fs::read(&path).unwrap();
        assert!(!inject(&path, "other").unwrap());
        assert_eq!(fs::read(&path).unwrap(), before);

        fs::write(&path, "not a zip").unwrap();
        assert!(inject(&path, "x").is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failure_leaves_the_archive_whole() {
        let dir = temp_dir();
        let path = dir.join("a.cbz");
        let zip = zip_of(&[("1.jpg", b"page")]);
        fs::write(&path, &zip).unwrap();
        // In the way of the temporary file, which is made beside the archive
        fs::create_dir(dir.join("a.tagging")).unwrap();
        assert!(inject(&path, "x").is_err());
        assert_eq!(fs::read(&path).unwrap(), zip);
        fs::remove_dir_all(dir).unwrap();
    }
}
