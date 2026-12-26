//! What a comic archive is, told by its first bytes, and whether a RAR or 7z is
//! all there. A zip is checked page by page instead, in `postprocess`.

use crate::naming::has_extension;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// The extensions that name an archive of pages
pub const COMIC_ARCHIVES: [&str; 3] = ["cbz", "cbr", "cb7"];

const ZIP: [&[u8]; 3] = [b"PK\x03\x04", b"PK\x05\x06", b"PK\x07\x08"];
const RAR4: &[u8] = b"Rar!\x1a\x07\x00";
const RAR5: &[u8] = b"Rar!\x1a\x07\x01\x00";
const PDF: &[u8] = b"%PDF-";
const SEVEN_ZIP: &[u8] = b"7z\xbc\xaf\x27\x1c";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Container {
    Zip,
    Rar4,
    Rar5,
    SevenZip,
    /// No archive, but some servers call one `.cbz`
    Pdf,
}

impl Container {
    /// What a comic in such a container is called
    pub fn extension(self) -> &'static str {
        match self {
            Container::Zip => "cbz",
            Container::Rar4 | Container::Rar5 => "cbr",
            Container::SevenZip => "cb7",
            Container::Pdf => "pdf",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Container::Zip => "zip",
            Container::Rar4 | Container::Rar5 => "RAR",
            Container::SevenZip => "7z",
            Container::Pdf => "PDF",
        }
    }
}

/// The container the first bytes of the file at `path` announce
pub fn sniff(path: &Path) -> io::Result<Option<Container>> {
    let head = read_at(&mut File::open(path)?, 0, RAR5.len() as u64)?;
    Ok(if ZIP.iter().any(|magic| head.starts_with(magic)) {
        Some(Container::Zip)
    } else if head.starts_with(RAR4) {
        Some(Container::Rar4)
    } else if head.starts_with(RAR5) {
        Some(Container::Rar5)
    } else if head.starts_with(SEVEN_ZIP) {
        Some(Container::SevenZip)
    } else if head.starts_with(PDF) {
        Some(Container::Pdf)
    } else {
        None
    })
}

/// `path` with the extension of what it holds, if it is named as a comic archive
pub fn proper_name(path: &Path) -> PathBuf {
    match sniff(path) {
        Ok(Some(found)) if has_extension(path, &COMIC_ARCHIVES) && !has_extension(path, &[found.extension()]) => {
            path.with_extension(found.extension())
        }
        _ => path.to_path_buf(),
    }
}

/// Fails with `InvalidData` unless the headers of a RAR or 7z lead to its end
/// within the file. Nothing is unpacked, so damaged contents pass. A zip or PDF
/// is not looked at.
pub fn check_complete(path: &Path, container: Container) -> io::Result<()> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    match container {
        Container::Zip | Container::Pdf => Ok(()),
        Container::Rar4 => rar4(&mut file, len),
        Container::Rar5 => rar5(&mut file, len),
        Container::SevenZip => seven_zip(&mut file, len),
    }
}

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

fn cut_off() -> io::Error {
    bad("cut off")
}

/// Up to `most` bytes at `at`
fn read_at(file: &mut File, at: u64, most: u64) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(at))?;
    let mut data = Vec::new();
    file.take(most).read_to_end(&mut data)?;
    Ok(data)
}

/// The little-endian number in these bytes of `data`, if it has them
fn number(data: &[u8], bytes: std::ops::Range<usize>) -> io::Result<u64> {
    let bytes = data.get(bytes).ok_or_else(cut_off)?;
    Ok(bytes.iter().rev().fold(0, |n, &byte| n << 8 | u64::from(byte)))
}

/// Where a block of `header` and `data` bytes from `at` ends, if the file holds it
fn end_of(at: u64, header: u64, data: u64, len: u64) -> io::Result<u64> {
    at.checked_add(header).and_then(|end| end.checked_add(data)).filter(|&end| end <= len).ok_or_else(cut_off)
}

/// RAR 1.5 to 4: blocks of CRC, type, flags and size, up to the end block or,
/// in old archives without one, the end of the file
fn rar4(file: &mut File, len: u64) -> io::Result<()> {
    const ARCHIVE: u8 = 0x73;
    const FILE: u8 = 0x74;
    const SERVICE: u8 = 0x7A;
    const END: u8 = 0x7B;
    let mut at = RAR4.len() as u64;
    let mut first = true;
    while at < len {
        // As far as the high half of a large file's size
        let head = read_at(file, at, 36)?;
        let (kind, flags, size) = (number(&head, 2..3)? as u8, number(&head, 3..5)?, number(&head, 5..7)?);
        if first && kind != ARCHIVE {
            return Err(bad("no archive header"));
        }
        if kind == ARCHIVE && flags & 0x0080 != 0 {
            return Err(bad("encrypted headers"));
        }
        // Data follows the header
        let mut data = 0;
        if flags & 0x8000 != 0 {
            data = number(&head, 7..11)?;
            if matches!(kind, FILE | SERVICE) && flags & 0x0100 != 0 {
                data |= number(&head, 32..36)? << 32;
            }
        }
        if size < 7 {
            return Err(bad("damaged block header"));
        }
        at = end_of(at, size, data, len)?;
        if kind == END {
            return Ok(());
        }
        first = false;
    }
    if first {
        return Err(cut_off());
    }
    Ok(())
}

/// A RAR 5 variable-length integer: 7 bits a byte, lowest first
fn vint(data: &mut &[u8]) -> io::Result<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = data.split_first().ok_or_else(cut_off)?;
        *data = rest;
        value |= u64::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(bad("damaged block header"))
}

/// RAR 5: headers of CRC, size, type and flags, each with data of a length it
/// states, up to the end header or the end of the file
fn rar5(file: &mut File, len: u64) -> io::Result<()> {
    const ARCHIVE: u64 = 1;
    const ENCRYPTION: u64 = 4;
    const END: u64 = 5;
    let mut at = RAR5.len() as u64;
    let mut first = true;
    while at < len {
        // More than the CRC and the five numbers read here can take
        let head = read_at(file, at, 64)?;
        let mut rest = head.get(4..).ok_or_else(cut_off)?;
        let before = rest.len();
        let size = vint(&mut rest)?;
        // Where the part that `size` counts begins
        let start = at + 4 + (before - rest.len()) as u64;
        let mut fields = &rest[..rest.len().min(usize::try_from(size).unwrap_or(usize::MAX))];
        let (kind, flags) = (vint(&mut fields)?, vint(&mut fields)?);
        if flags & 1 != 0 {
            vint(&mut fields)?;
        }
        let data = if flags & 2 != 0 { vint(&mut fields)? } else { 0 };
        if kind == ENCRYPTION {
            return Err(bad("encrypted headers"));
        }
        if first && kind != ARCHIVE {
            return Err(bad("no archive header"));
        }
        at = end_of(start, size, data, len)?;
        if kind == END {
            return Ok(());
        }
        first = false;
    }
    if first {
        return Err(cut_off());
    }
    Ok(())
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |crc, _| (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1)))
    })
}

/// 7z: the 32 bytes at the start say where the header at the end is
fn seven_zip(file: &mut File, len: u64) -> io::Result<()> {
    let head = read_at(file, 0, 32)?;
    if head.len() < 32 {
        return Err(cut_off());
    }
    if u64::from(crc32(&head[12..32])) != number(&head, 8..12)? {
        return Err(bad("damaged start header"));
    }
    end_of(32, number(&head, 12..20)?, number(&head, 20..28)?, len).map(|_| ())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::download::tests::temp_dir;
    use std::fs;

    /// A RAR 4 with an archive header, a file of 5 bytes and the end block.
    /// CRCs are zero: they are not checked.
    pub fn rar4_of(content: &[u8; 5]) -> Vec<u8> {
        let mut out = RAR4.to_vec();
        out.extend([0, 0, 0x73, 0, 0, 13, 0, 0, 0, 0, 0, 0, 0]);
        // LONG_BLOCK, so the packed size follows
        out.extend([0, 0, 0x74, 0, 0x80, 32, 0, 5, 0, 0, 0]);
        out.extend([0; 21]);
        out.extend(content);
        out.extend([0, 0, 0x7B, 0, 0x40, 7, 0]);
        out
    }

    /// The same as a RAR 5
    pub fn rar5_of(content: &[u8; 5]) -> Vec<u8> {
        let mut out = RAR5.to_vec();
        // CRC, size, then type, flags and what they announce
        out.extend([0, 0, 0, 0, 3, 1, 0, 0]);
        out.extend([0, 0, 0, 0, 3, 2, 2, 5]);
        out.extend(content);
        out.extend([0, 0, 0, 0, 3, 5, 0, 0]);
        out
    }

    /// A 7z with 5 packed bytes and a header of 3
    pub fn seven_zip_of(content: &[u8; 5]) -> Vec<u8> {
        let mut start = 5u64.to_le_bytes().to_vec();
        start.extend(3u64.to_le_bytes());
        start.extend([0; 4]);
        let mut out = SEVEN_ZIP.to_vec();
        out.extend([0, 4]);
        out.extend(crc32(&start).to_le_bytes());
        out.extend(start);
        out.extend(content);
        out.extend([1, 0, 0]);
        out
    }

    fn check(bytes: &[u8]) -> Result<Container, String> {
        let dir = temp_dir();
        let path = dir.join("a");
        fs::write(&path, bytes).unwrap();
        let found = sniff(&path).unwrap();
        let checked = found.map(|found| check_complete(&path, found).map(|()| found));
        fs::remove_dir_all(dir).unwrap();
        checked.ok_or("unknown")?.map_err(|e| e.to_string())
    }

    #[test]
    fn knows_containers_by_their_first_bytes() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        for zip in ZIP {
            assert_eq!(check(zip), Ok(Container::Zip));
        }
        for other in [&b""[..], b"PK", b"Rar!", b"Rar!....", b"<!DOCTYPE html>", b"7z"] {
            assert_eq!(check(other), Err("unknown".into()), "{other:?}");
        }
    }

    #[test]
    fn accepts_whole_archives_only() {
        for (whole, found, end) in [
            (rar4_of(b"pages"), Container::Rar4, 7),
            (rar5_of(b"pages"), Container::Rar5, 8),
            (seven_zip_of(b"pages"), Container::SevenZip, 0),
        ] {
            assert_eq!(check(&whole), Ok(found));
            // Old RARs have no end block
            if end > 0 {
                assert_eq!(check(&whole[..whole.len() - end]), Ok(found), "{found:?}");
            }
            // Cut anywhere but at the end of a block
            let boundaries: &[usize] = match found {
                Container::Rar4 => &[20, 57],
                Container::Rar5 => &[16, 29],
                _ => &[],
            };
            for length in (8..whole.len()).filter(|n| !boundaries.contains(n)) {
                assert!(check(&whole[..length]).is_err(), "{found:?} cut to {length}");
            }
        }
    }

    #[test]
    fn rejects_damaged_headers() {
        let mut encrypted = rar4_of(b"pages");
        encrypted[10] = 0x80;
        assert_eq!(check(&encrypted), Err("encrypted headers".into()));
        let mut headless = rar4_of(b"pages");
        headless[9] = 0x74;
        assert_eq!(check(&headless), Err("no archive header".into()));
        let mut encrypted = rar5_of(b"pages");
        encrypted[13] = 4;
        assert_eq!(check(&encrypted), Err("encrypted headers".into()));

        // A data size beyond the file, and one that overflows
        let mut huge = rar5_of(b"pages");
        huge[23] = 0x7F;
        assert_eq!(check(&huge), Err("cut off".into()));
        // The high half of a RAR 4 file's size: 4 GiB more than there is
        let mut large = rar4_of(b"pages");
        large[24] |= 0x01;
        large[52] = 1;
        assert_eq!(check(&large), Err("cut off".into()));
        let mut damaged = seven_zip_of(b"pages");
        damaged[12] ^= 1;
        assert_eq!(check(&damaged), Err("damaged start header".into()));
        let mut far = seven_zip_of(b"pages");
        far[12..20].copy_from_slice(&u64::MAX.to_le_bytes());
        let crc = crc32(&far[12..32]).to_le_bytes();
        far[8..12].copy_from_slice(&crc);
        assert_eq!(check(&far), Err("cut off".into()));
    }

    /// The fixtures above are made by hand, so this holds them against `7z`
    #[test]
    fn accepts_a_real_7z_if_the_tool_is_there() {
        let dir = temp_dir();
        fs::write(dir.join("1.jpg"), [7; 3000]).unwrap();
        let made = std::process::Command::new("7z").current_dir(&dir).args(["a", "-bso0", "a.7z", "1.jpg"]).status();
        if made.is_ok_and(|s| s.success()) {
            let whole = fs::read(dir.join("a.7z")).unwrap();
            assert_eq!(check(&whole), Ok(Container::SevenZip));
            assert_eq!(check(&whole[..whole.len() - 1]), Err("cut off".into()));
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
