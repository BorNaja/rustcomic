//! Reads a `.cbz`: its pages in reading order, what each one is, and whether
//! they all decode.

use crate::naming::has_extension;
use anyhow::{bail, Context, Result};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::cmp::Ordering;
use std::fs::File;
use std::io::{BufReader, Cursor, Read};
use std::path::Path;
use zip::ZipArchive;

/// Entries that count as pages
const IMAGE_EXTENSIONS: [&str; 10] = ["jpg", "jpeg", "png", "webp", "gif", "bmp", "avif", "jxl", "tif", "tiff"];
/// Pages in these formats are counted, but cannot be decoded here
const UNDECODABLE: [&str; 4] = ["avif", "jxl", "tif", "tiff"];
/// Most bytes one page may unpack to
const MAX_PAGE: u64 = 256 * 1024 * 1024;

/// A page as the zip lists it
#[derive(Debug, Clone)]
pub struct Page {
    index: usize,
    pub name: String,
    /// Bytes unpacked
    pub size: u64,
    /// Bytes in the archive
    pub compressed: u64,
}

/// What a page holds, as its header says
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageInfo {
    pub width: u32,
    pub height: u32,
    pub format: ImageFormat,
}

pub struct Cbz {
    archive: ZipArchive<BufReader<File>>,
    pages: Vec<Page>,
}

impl Cbz {
    pub fn open(path: &Path) -> Result<Self> {
        let mut archive = ZipArchive::new(BufReader::new(File::open(path)?)).context("not a zip")?;
        let mut pages = Vec::new();
        for index in 0..archive.len() {
            let entry = archive.by_index_raw(index)?;
            let name = entry.name()?.to_string();
            if !entry.is_dir() && is_image(&name) && !is_junk(Path::new(&name)) {
                pages.push(Page { index, name, size: entry.size(), compressed: entry.compressed_size() });
            }
        }
        pages.sort_by(|a, b| natural_cmp(&a.name, &b.name));
        Ok(Self { archive, pages })
    }

    /// In reading order
    pub fn pages(&self) -> &[Page] {
        &self.pages
    }

    /// The bytes of a page, with their checksum checked
    pub fn read(&mut self, page: &Page) -> Result<Vec<u8>> {
        read_entry(&mut self.archive, page)
    }

    #[cfg(test)]
    pub fn info(&mut self, page: &Page) -> Result<PageInfo> {
        header(&self.read(page)?)
    }

    /// Fails unless there is a page and every one decodes. `cancelled` is
    /// asked between pages.
    pub fn verify(&mut self, cancelled: &impl Fn() -> bool) -> Result<()> {
        if self.pages.is_empty() {
            bail!("no images in it");
        }
        for page in &self.pages {
            if cancelled() {
                bail!("cancelled");
            }
            let checked = read_entry(&mut self.archive, page).and_then(|data| {
                // By content too: an AVIF is often named ".jpg"
                let known = image::guess_format(&data).map_or(true, |f| f.reading_enabled());
                if known && !has_extension(&page.name, &UNDECODABLE) {
                    decode(&data)?;
                }
                Ok(())
            });
            checked.with_context(|| page.name.clone())?;
        }
        Ok(())
    }
}

/// Dimensions and format, without decoding the pixels
pub fn header(data: &[u8]) -> Result<PageInfo> {
    let reader = ImageReader::new(Cursor::new(data)).with_guessed_format()?;
    let format = reader.format().context("unknown image format")?;
    let (width, height) = reader.into_dimensions()?;
    Ok(PageInfo { width, height, format })
}

fn read_entry(archive: &mut ZipArchive<BufReader<File>>, page: &Page) -> Result<Vec<u8>> {
    read_page(archive.by_index(page.index)?)
}

/// All of a page's entry, unless it is far larger than any page
pub fn read_page(entry: impl Read) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    entry.take(MAX_PAGE + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_PAGE {
        bail!("page is too large");
    }
    Ok(data)
}

pub struct Decoded {
    pub image: DynamicImage,
    pub icc: Option<Vec<u8>>,
}

/// The whole of an image, turned as its EXIF data says. Fails on damaged and
/// truncated data.
pub fn decode(data: &[u8]) -> Result<Decoded> {
    let reader = ImageReader::new(Cursor::new(data)).with_guessed_format()?;
    let format = reader.format().context("unknown image format")?;
    // The JPEG decoder fills in what is missing without a word
    if format == ImageFormat::Jpeg && !jpeg_is_complete(data) {
        bail!("truncated JPEG");
    }
    let mut decoder = reader.into_decoder()?;
    // A small file can claim a huge picture, and `from_decoder` allocates whatever it claims
    Limits::default().reserve(decoder.total_bytes()).context("picture is too large")?;
    let icc = decoder.icc_profile().ok().flatten();
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder)?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    Ok(Decoded { image, icc })
}

/// Whether the markers of a JPEG lead to its end marker
fn jpeg_is_complete(data: &[u8]) -> bool {
    let mut at = 2;
    loop {
        // The next marker, past stuffed and restart markers within a scan
        let Some(found) = data
            .get(at..)
            .and_then(|rest| rest.windows(2).position(|w| w[0] == 0xFF && !matches!(w[1], 0x00 | 0x01 | 0xD0..=0xD8 | 0xFF)))
        else {
            return false;
        };
        at += found;
        if data[at + 1] == 0xD9 {
            return true;
        }
        // Over the segment, which may hold a thumbnail with an end of its own
        let Some(length) = data.get(at + 2..at + 4) else { return false };
        at += 2 + usize::from(u16::from_be_bytes([length[0], length[1]]));
    }
}

pub fn is_image(name: impl AsRef<Path>) -> bool {
    has_extension(name, &IMAGE_EXTENSIONS)
}

/// Files that systems and archivers add, which no comic needs
pub fn is_junk(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // "._" files are what macOS keeps of a file's attributes
    name.starts_with("._")
        || ["Thumbs.db", ".DS_Store", "desktop.ini"].iter().any(|junk| name.eq_ignore_ascii_case(junk))
        || path.components().any(|c| c.as_os_str() == "__MACOSX")
}

/// Reading order: "page2.jpg" before "page10.jpg". Extensions count last, so
/// that changing one does not move a page.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let split = |name: &str| {
        let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
        // A separator sorts before anything in a name
        (stem.replace(['/', '\\'], "\0").to_lowercase(), extension.to_lowercase())
    };
    let ((a_stem, a_ext), (b_stem, b_ext)) = (split(a), split(b));
    digits_cmp(&a_stem, &b_stem).then_with(|| a_ext.cmp(&b_ext)).then_with(|| a.cmp(b))
}

/// Compare text, taking each run of digits as one number
fn digits_cmp(mut a: &str, mut b: &str) -> Ordering {
    let number = |text: &str| text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    loop {
        let (Some(x), Some(y)) = (a.chars().next(), b.chars().next()) else {
            return a.len().cmp(&b.len());
        };
        let order = if x.is_ascii_digit() && y.is_ascii_digit() {
            let ((m, rest_a), (n, rest_b)) = (a.split_at(number(a)), b.split_at(number(b)));
            (a, b) = (rest_a, rest_b);
            let (m, n) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
            m.len().cmp(&n.len()).then_with(|| m.cmp(n))
        } else {
            (a, b) = (&a[x.len_utf8()..], &b[y.len_utf8()..]);
            x.cmp(&y)
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::archive::tests::zip_of;
    use crate::download::tests::temp_dir;
    use image::{Rgb, RgbImage};
    use std::fs;

    /// A page of noise, so that it has something to compress
    pub fn page(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
        let image = RgbImage::from_fn(width, height, |x, y| {
            let n = x.wrapping_mul(7919) ^ y.wrapping_mul(104_729);
            Rgb([n as u8, (n >> 3) as u8, (n >> 7) as u8])
        });
        let mut out = Cursor::new(Vec::new());
        image.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    #[test]
    fn orders_pages_naturally() {
        let mut names = [
            "page10.jpg",
            "Page2.jpg",
            "page1.png",
            "page02b.jpg",
            "b/1.jpg",
            "a/10.jpg",
            "a/9.jpg",
            "a b/1.jpg",
            "1.5.png",
            "1.png",
        ];
        names.sort_by(|a, b| natural_cmp(a, b));
        let sorted = [
            "1.png",
            "1.5.png",
            "a/9.jpg",
            "a/10.jpg",
            "a b/1.jpg",
            "b/1.jpg",
            "page1.png",
            "Page2.jpg",
            "page02b.jpg",
            "page10.jpg",
        ];
        assert_eq!(names, sorted);
    }

    #[test]
    fn lists_and_verifies_pages() {
        let dir = temp_dir();
        let path = dir.join("a.cbz");
        let (jpg, png) = (page(30, 40, ImageFormat::Jpeg), page(8, 9, ImageFormat::Png));
        let zip = zip_of(&[("10.jpg", &jpg), ("2.png", &png), ("ComicInfo.xml", b"<ComicInfo/>"), ("__MACOSX/._2.png", b"junk")]);
        fs::write(&path, zip).unwrap();
        let mut cbz = Cbz::open(&path).unwrap();
        let pages = cbz.pages().to_vec();
        assert_eq!(pages.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["2.png", "10.jpg"]);
        assert_eq!(pages[1].size, jpg.len() as u64);
        assert!(pages[1].compressed > 0);
        assert_eq!(cbz.info(&pages[1]).unwrap(), PageInfo { width: 30, height: 40, format: ImageFormat::Jpeg });
        cbz.verify(&|| false).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_misnamed_page_that_cannot_be_decoded_here_is_no_corruption() {
        let dir = temp_dir();
        let path = dir.join("a.cbz");
        fs::write(&path, zip_of(&[("1.jpg", b"\0\0\0\x20ftypavif\0\0\0\0")])).unwrap();
        Cbz::open(&path).unwrap().verify(&|| false).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_bad_archives() {
        let dir = temp_dir();
        let path = dir.join("a.cbz");
        let check = |bytes: Vec<u8>| {
            fs::write(&path, bytes).unwrap();
            format!("{:#}", Cbz::open(&path).and_then(|mut c| c.verify(&|| false)).unwrap_err())
        };
        assert!(check(b"Rar!....".to_vec()).contains("not a zip"));
        assert!(check(zip_of(&[("ComicInfo.xml", b"x")])).contains("no images"));
        for format in [ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::WebP] {
            let whole = page(64, 64, format);
            let why = check(zip_of(&[("1.jpg", &whole[..whole.len() / 2])]));
            assert!(why.starts_with("1.jpg"), "{format:?}: {why}");
        }
        // The header of a BMP that would unpack to gigabytes
        let mut bomb = page(2, 2, ImageFormat::Bmp);
        bomb[18..22].copy_from_slice(&60_000_u32.to_le_bytes());
        bomb[22..26].copy_from_slice(&60_000_u32.to_le_bytes());
        assert!(check(zip_of(&[("1.bmp", &bomb)])).contains("too large"));

        // Cut off, though a thumbnail before the picture has an end marker
        let mut jpg = page(64, 64, ImageFormat::Jpeg);
        jpg.splice(2..2, [0xFF, 0xE1, 0, 4, 0xFF, 0xD9]);
        assert!(jpeg_is_complete(&jpg));
        assert!(!jpeg_is_complete(&jpg[..jpg.len() - 40]));
        fs::remove_dir_all(dir).unwrap();
    }
}
