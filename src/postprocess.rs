//! What is done to a `.cbz` before it is tagged and synced: junk stripped,
//! pages optionally made smaller, and all of it verified.

use crate::archive::Failure;
use crate::cbz::{self, Cbz};
use crate::config::{self, AppConfig, PageFormat};
use anyhow::{bail, Result};
use image::{codecs::jpeg::JpegEncoder, imageops::FilterType, DynamicImage, ImageEncoder, ImageFormat};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, Write};
use std::path::Path;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

/// Treat the `.cbz` at `path` as `config` says. Returns why it was left as it
/// was, or fails if it does not pass verification. Before it is replaced, the
/// original is moved to `spare`, if given.
pub fn process(
    path: &Path,
    config: &AppConfig,
    spare: Option<&Path>,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<String>, Failure> {
    let optimize = config.optimize_images.then(|| Optimize {
        format: config.optimize_format,
        max_dimension: config.max_dimension(),
        quality: config.quality(),
    });
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut note = None;
    if config.strip_junk_files || optimize.is_some() {
        if let Err(e) = rewrite(path, config.strip_junk_files, optimize, spare, cancelled) {
            note = Some(format!("{name} kept as downloaded: {e:#}"));
        }
    }
    let verified = match config.verify_archives {
        true => Cbz::open(path).and_then(|mut cbz| cbz.verify(cancelled)),
        false => Ok(()),
    };
    if cancelled() {
        return Err(Failure::Cancelled);
    }
    match verified {
        Ok(()) => Ok(note),
        Err(e) => Err(Failure::Invalid(format!("corrupt archive {name}: {e:#}"))),
    }
}

#[derive(Debug, Clone, Copy)]
struct Optimize {
    format: PageFormat,
    max_dimension: u32,
    quality: u8,
}

impl Optimize {
    /// The page made smaller, or None to keep it as it is
    fn shrink(&self, data: &[u8]) -> Result<Option<Vec<u8>>> {
        // Others, such as animations, are left alone
        if !matches!(image::guess_format(data), Ok(ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP)) {
            return Ok(None);
        }
        let cbz::Decoded { mut image, icc } = cbz::decode(data)?;
        let max = self.max_dimension;
        let resized = image.width() > max || image.height() > max;
        if resized {
            image = image.resize(max, max, FilterType::Lanczos3);
        }
        let encoded = match self.format {
            PageFormat::Jpeg => jpeg(&image, icc, self.quality)?,
            PageFormat::Webp => webp(&image, icc, self.quality)?,
        };
        Ok((resized || encoded.len() < data.len()).then_some(encoded))
    }
}

/// An ICC profile only if it is for the colors that are written
fn matching(icc: Option<Vec<u8>>, space: &[u8; 4]) -> Option<Vec<u8>> {
    icc.filter(|profile| profile.get(16..20) == Some(space.as_slice()))
}

fn jpeg(image: &DynamicImage, icc: Option<Vec<u8>>, quality: u8) -> Result<Vec<u8>> {
    // JPEG has no transparency, so what shows through is paper
    let image = match image.color().has_alpha() {
        true => {
            let mut rgba = image.to_rgba8();
            for pixel in rgba.pixels_mut() {
                let alpha = u32::from(pixel[3]);
                for channel in &mut pixel.0[..3] {
                    *channel = ((u32::from(*channel) * alpha + 255 * (255 - alpha)) / 255) as u8;
                }
            }
            Cow::Owned(DynamicImage::ImageRgba8(rgba))
        }
        false => Cow::Borrowed(image),
    };
    let gray = !image.color().has_color();
    let pixels = match gray {
        true => DynamicImage::ImageLuma8(image.to_luma8()),
        false => DynamicImage::ImageRgb8(image.to_rgb8()),
    };
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
    if let Some(icc) = matching(icc, if gray { b"GRAY" } else { b"RGB " }) {
        encoder.set_icc_profile(icc)?;
    }
    pixels.write_with_encoder(encoder)?;
    Ok(out)
}

fn webp(image: &DynamicImage, icc: Option<Vec<u8>>, quality: u8) -> Result<Vec<u8>> {
    let mut encoder = webp_lossy::Encoder::new(webp_lossy::Config::new(f32::from(quality)));
    if let Some(icc) = matching(icc, b"RGB ") {
        encoder.set_icc_profile(icc);
    }
    let (width, height) = (image.width(), image.height());
    Ok(match image.color().has_alpha() {
        true => encoder.encode_rgba(width, height, &image.to_rgba8())?,
        false => encoder.encode_rgb(width, height, &image.to_rgb8())?,
    })
}

/// Strip junk and shrink pages, replacing the file as a whole or leaving it alone
fn rewrite(
    path: &Path,
    strip: bool,
    optimize: Option<Optimize>,
    spare: Option<&Path>,
    cancelled: &impl Fn() -> bool,
) -> Result<()> {
    let mut archive = ZipArchive::new(BufReader::new(File::open(path)?))?;
    let mut entries = Vec::new();
    // Pages that share a name but for the extension
    let mut stems: HashMap<String, usize> = HashMap::new();
    for index in 0..archive.len() {
        let entry = archive.by_index_raw(index)?;
        let name = entry.name()?.to_string();
        let info = name.rsplit(['/', '\\']).next().is_some_and(|f| f.eq_ignore_ascii_case("ComicInfo.xml"));
        let empty = !entry.is_dir() && entry.size() == 0 && !cbz::is_image(&name) && !info;
        let junk = cbz::is_junk(Path::new(&name)) || empty;
        let page = !junk && !entry.is_dir() && cbz::is_image(&name);
        if page {
            *stems.entry(stem(&name).to_lowercase()).or_default() += 1;
        }
        entries.push((name, strip && junk, page));
    }
    if optimize.is_none() && !entries.iter().any(|(_, junk, _)| *junk) {
        return Ok(());
    }

    let temp = path.with_extension("rewriting");
    let mut write = || -> Result<bool> {
        let mut zip = ZipWriter::new(File::create(&temp)?);
        let mut changed = false;
        for (index, (name, junk, page)) in entries.iter().enumerate() {
            if cancelled() {
                bail!("cancelled");
            }
            if *junk {
                changed = true;
                continue;
            }
            if let Some(optimize) = optimize.filter(|_| *page) {
                let data = cbz::read_page(archive.by_index(index)?)?;
                let extension = match optimize.format {
                    PageFormat::Jpeg => "jpg",
                    PageFormat::Webp => "webp",
                };
                let current = name.rsplit_once('.').map_or("", |(_, e)| e);
                let fits =
                    current.eq_ignore_ascii_case(extension) || (extension == "jpg" && current.eq_ignore_ascii_case("jpeg"));
                // A new name must not be that of another page
                if fits || stems[&stem(name).to_lowercase()] == 1 {
                    if let Some(smaller) = optimize.shrink(&data).map_err(|e| e.context(name.clone()))? {
                        let name = if fits { name.clone() } else { format!("{}.{extension}", stem(name)) };
                        // Compressed already
                        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
                        zip.start_file(name, options)?;
                        zip.write_all(&smaller)?;
                        changed = true;
                        continue;
                    }
                }
            }
            // Copied as compressed, byte for byte
            zip.raw_copy_file(archive.by_index_raw(index)?)?;
        }
        if changed {
            config::sync(&zip.finish()?)?;
        }
        Ok(changed)
    };
    let written = write();
    drop(archive);
    let replace = || {
        let Some(spare) = spare else { return config::replace(&temp, path) };
        config::replace(path, spare)?;
        config::replace(&temp, path).inspect_err(|_| {
            let _ = config::replace(spare, path);
        })
    };
    let replaced = written.and_then(|changed| if changed { Ok(replace()?) } else { Ok(()) });
    // Gone already when it replaced the file
    let _ = fs::remove_file(&temp);
    replaced
}

fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::tests::zip_of;
    use crate::cbz::tests::page;
    use crate::download::tests::temp_dir;
    use std::io::Read;

    fn entries(path: &Path) -> Vec<(String, Vec<u8>)> {
        let mut archive = ZipArchive::new(File::open(path).unwrap()).unwrap();
        (0..archive.len())
            .map(|i| {
                let mut entry = archive.by_index(i).unwrap();
                let mut data = Vec::new();
                entry.read_to_end(&mut data).unwrap();
                (entry.name().unwrap().to_string(), data)
            })
            .collect()
    }

    fn names(path: &Path) -> Vec<String> {
        entries(path).into_iter().map(|(name, _)| name).collect()
    }

    #[test]
    fn strips_junk_only() {
        let dir = temp_dir();
        let path = dir.join("a.cbz");
        let jpg = page(10, 10, ImageFormat::Jpeg);
        let zip = zip_of(&[
            ("p/1.jpg", &jpg),
            ("p/ComicInfo.xml", b""),
            ("p/notes.txt", b"kept"),
            ("p/empty", b""),
            ("p/Thumbs.db", b"x"),
            ("p/.DS_Store", b"x"),
            ("p/desktop.ini", b"x"),
            ("__MACOSX/p/._1.jpg", b"x"),
        ]);
        fs::write(&path, &zip).unwrap();
        let off = AppConfig { strip_junk_files: false, ..AppConfig::default() };
        assert_eq!(process(&path, &off, None, &|| false).unwrap(), None);
        assert_eq!(fs::read(&path).unwrap(), zip);

        assert_eq!(process(&path, &AppConfig::default(), None, &|| false).unwrap(), None);
        assert_eq!(names(&path), ["p/1.jpg", "p/ComicInfo.xml", "p/notes.txt"]);
        assert_eq!(entries(&path)[0].1, jpg);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn resizes_and_recompresses_without_upscaling() {
        for (format, extension, expected) in
            [(PageFormat::Jpeg, "jpg", ImageFormat::Jpeg), (PageFormat::Webp, "webp", ImageFormat::WebP)]
        {
            let dir = temp_dir();
            let path = dir.join("a.cbz");
            let (large, small) = (page(900, 600, ImageFormat::Png), page(40, 60, ImageFormat::Png));
            let zip = zip_of(&[("2.png", &large), ("10.png", &small), ("ComicInfo.xml", b"<ComicInfo/>")]);
            fs::write(&path, zip).unwrap();
            let config =
                AppConfig { optimize_images: true, optimize_format: format, optimize_max_dimension: 600, ..AppConfig::default() };
            assert_eq!(process(&path, &config, None, &|| false).unwrap(), None);

            let (first, second) = (format!("2.{extension}"), format!("10.{extension}"));
            assert_eq!(names(&path), [first.as_str(), &second, "ComicInfo.xml"]);
            let mut cbz = Cbz::open(&path).unwrap();
            let pages = cbz.pages().to_vec();
            let found: Vec<_> = pages.iter().map(|p| cbz.info(p).unwrap()).map(|i| (i.width, i.height, i.format)).collect();
            assert_eq!(found, [(600, 400, expected), (40, 60, expected)]);
            assert!(pages[0].size < large.len() as u64);
            assert_eq!(entries(&path)[2].1, b"<ComicInfo/>");
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn keeps_bytes_that_would_not_shrink() {
        let dir = temp_dir();
        let path = dir.join("a.cbz");
        // A flat PNG is far smaller than any JPEG of it
        let mut flat = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(64, 64).write_to(&mut flat, ImageFormat::Png).unwrap();
        let zip = zip_of(&[("1.png", flat.get_ref())]);
        fs::write(&path, &zip).unwrap();
        let config = AppConfig { optimize_images: true, ..AppConfig::default() };
        assert_eq!(process(&path, &config, None, &|| false).unwrap(), None);
        assert_eq!(fs::read(&path).unwrap(), zip);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failure_leaves_the_archive_whole() {
        let dir = temp_dir();
        let path = dir.join("a.cbz");
        let good = page(900, 600, ImageFormat::Png);
        let cut = page(64, 64, ImageFormat::Jpeg);
        let zip = zip_of(&[("1.png", &good), ("2.jpg", &cut[..cut.len() / 2])]);
        fs::write(&path, &zip).unwrap();
        let mut config = AppConfig { optimize_images: true, ..AppConfig::default() };
        let failure = process(&path, &config, None, &|| false).unwrap_err();
        assert!(matches!(&failure, Failure::Invalid(why) if why.contains("2.jpg: truncated")), "{failure:?}");

        // Unverified, the broken page is not re-encoded into a whole-looking one
        config.verify_archives = false;
        assert!(process(&path, &config, None, &|| false).unwrap().unwrap().contains("kept as downloaded"));
        assert_eq!(fs::read(&path).unwrap(), zip);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        // Cancelled once the first page is written
        let asked = std::cell::Cell::new(0);
        let cancelled = || asked.replace(asked.get() + 1) > 0;
        assert!(matches!(process(&path, &config, None, &cancelled), Err(Failure::Cancelled)));
        assert_eq!(fs::read(&path).unwrap(), zip);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}
