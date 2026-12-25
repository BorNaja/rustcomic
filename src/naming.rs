//! File and folder names, made from what servers and page titles say.

use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;

static INVALID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[\\/:*?"<>|\x00-\x1f]"#).unwrap());
// "(Digital)" or "[GetComics]", with the space before it
static GROUP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*[(\[{]([^()\[\]{}]*)[)\]}]").unwrap());
/// What a release was made from; the scanner's name follows it
static SOURCE_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(digital([ -]?(rip|hd))?|web[ -]?rip|c2c|hd|hybrid|no ?ads|scan(ned)?)$").unwrap());
/// Scanner and site tags that show up without a source tag
static SCANNER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(digital|web-?rip|getcomics|-empire$|-dcp$|^dcp$|minutemen)").unwrap());
/// Parts of a title that must survive cleaning, also after a source tag
static KEPT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(\d{4}([-–]\d{4})?|of \d+)$").unwrap());
// "#16" and all that follows
static ISSUE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*#\s*\d.*$").unwrap());
// "Vol. 2", "v02" or a bare issue number at the end
static NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s+((vol\.?|volume|v)\s*\d+|\d{1,3}|0\d+|1[01]\d\d|of \d+)$").unwrap());

/// A release holding a week's comics, which belong to no one series
static WEEKLY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bweekly\s+pack\b|\bweek\+?\s*[(\[]?\s*(\d{1,4}[./-]\d|(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec))")
        .unwrap()
});
/// Most bytes of a name, which file systems cap at 255: leaves room for what
/// staging, a year or a number adds
const MAX_TITLE: usize = 200;

/// Whether the extension of `path` is one of these, in any case
pub fn has_extension(path: impl AsRef<Path>, extensions: &[&str]) -> bool {
    path.as_ref().extension().is_some_and(|e| extensions.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

pub fn is_weekly_pack(title: &str) -> bool {
    WEEKLY.is_match(title)
}

/// `Title (Year)` as a folder name that every file system takes, or None if
/// nothing of the title is left
pub fn series_folder(title: &str, year: Option<u32>) -> Option<String> {
    let title = title.replace(": ", " - ").replace([':', '/', '\\'], "-");
    let title = INVALID.replace_all(&title, " ");
    let mut title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    title.truncate(title.floor_char_boundary(MAX_TITLE));
    // Windows drops trailing dots and spaces, which also leaves nothing of ".."
    let title = title.trim().trim_end_matches(['.', ' ']);
    if title.chars().all(|c| matches!(c, '.' | '-' | ' ')) {
        return None;
    }
    let reserved = ["CON", "PRN", "AUX", "NUL"].iter().any(|r| title.eq_ignore_ascii_case(r));
    Some(match year {
        Some(year) => format!("{title} ({year})"),
        None if reserved => format!("{title}_"),
        None => title.to_string(),
    })
}

/// Sanitize a filename by removing invalid characters, and shorten it if it is
/// too long, keeping the extension
pub fn safe_filename(name: &str) -> String {
    let sanitized = INVALID.replace_all(name, "").to_string();
    if sanitized.is_empty() {
        return "download".to_string();
    }
    if sanitized.len() <= MAX_TITLE {
        return sanitized;
    }
    let extension = sanitized.rfind('.').map_or("", |at| &sanitized[at..]);
    let extension = if extension.len() <= 5 { extension } else { "" };
    let stem = &sanitized[..sanitized.floor_char_boundary(MAX_TITLE - extension.len())];
    format!("{}{extension}", stem.trim_end())
}

/// A filename without scanner tags and leftover URL encoding. The extension stays.
pub fn clean_name(name: &str) -> String {
    let (stem, extension) = name.rsplit_once('.').map_or((name, None), |(s, e)| (s, Some(e)));
    let mut stem = urlencoding::decode(stem).map_or_else(|_| stem.to_string(), |s| s.into_owned());
    // "+" stands for a space only in a name that has none
    if !stem.contains(' ') {
        stem = stem.replace('+', " ");
    }
    let mut released = false;
    let stem = GROUP.replace_all(&stem, |group: &regex::Captures| {
        let inside = group[1].trim();
        released |= SOURCE_TAG.is_match(inside);
        let noise = !KEPT.is_match(inside) && (released || SCANNER.is_match(inside));
        if noise {
            String::new()
        } else {
            group[0].to_string()
        }
    });
    // Decoding may have brought back separators
    let stem = INVALID.replace_all(&stem, "").split_whitespace().collect::<Vec<_>>().join(" ");
    match extension {
        _ if stem.is_empty() => name.to_string(),
        Some(extension) => format!("{stem}.{extension}"),
        None => stem,
    }
}

/// The series a comic belongs to, from its title: "Saga #3 (2012)" is "Saga"
pub fn series_name(title: &str) -> Option<String> {
    let plain = GROUP.replace_all(title, "");
    let mut series = ISSUE.replace(&plain, "").into_owned();
    loop {
        let trimmed = series.trim().trim_end_matches(['-', '–', '_', ':', ',']).trim_end();
        let shorter = NUMBER.replace(trimmed, "").into_owned();
        if shorter == series {
            break;
        }
        series = shorter;
    }
    let series = INVALID.replace_all(&series, "").trim().to_string();
    (!matches!(series.as_str(), "" | "." | "..")).then_some(series)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_release_noise_and_encoding() {
        for (name, clean) in [
            ("Saga 001 (2012) (Digital) (Zone-Empire).cbr", "Saga 001 (2012).cbr"),
            ("Batman%20016%20(2026)%20(Webrip)%20(The Last Kryptonian-DCP).cbz", "Batman 016 (2026).cbz"),
            ("X-Men+01+(of+06)+(digital)+(2019).cbr", "X-Men 01 (of 06) (2019).cbr"),
            ("Saga (Deluxe Edition) [GetComics].pdf", "Saga (Deluxe Edition).pdf"),
            ("Batman + Robin (TPB).cbz", "Batman + Robin (TPB).cbz"),
            ("(Digital).cbz", "(Digital).cbz"),
            ("..%2F..%2Fevil.cbz", "....evil.cbz"),
        ] {
            assert_eq!(clean_name(name), clean, "{name}");
        }
    }

    #[test]
    fn long_filenames_are_cut_before_the_extension() {
        assert_eq!(safe_filename("a: b?.cbz"), "a b.cbz");
        assert_eq!(safe_filename("?"), "download");
        let cut = safe_filename(&format!("{}.cbz", "漫".repeat(90)));
        assert!(cut.len() <= MAX_TITLE && cut.starts_with("漫漫") && cut.ends_with("漫.cbz"), "{cut}");
        // The tail of a title is no extension
        assert_eq!(safe_filename(&format!("Dr. {}", "x".repeat(300))).len(), MAX_TITLE);
    }

    #[test]
    fn formats_series_folders() {
        for (title, year, folder) in [
            ("Void Rivals", Some(2023), "Void Rivals (2023)"),
            ("Batman: Year One", Some(1987), "Batman - Year One (1987)"),
            ("Void Rivals", None, "Void Rivals"),
            ("S.H.I.E.L.D.", None, "S.H.I.E.L.D"),
            ("S.H.I.E.L.D. ", Some(2010), "S.H.I.E.L.D (2010)"),
            ("Fate/Stay \\ Night:Zero", None, "Fate-Stay - Night-Zero"),
            (" What*  If?\t\"X\" <|> ", None, "What If X"),
            ("Astérix 漫画", Some(1961), "Astérix 漫画 (1961)"),
            ("../../etc", None, "..-..-etc"),
            ("con", None, "con_"),
        ] {
            assert_eq!(series_folder(title, year).as_deref(), Some(folder), "{title}");
        }
        for none in ["", "..", ".", " . . ", "/", "?*"] {
            assert_eq!(series_folder(none, Some(2000)), None, "{none:?}");
        }
        assert!(series_folder(&"é".repeat(300), Some(2000)).unwrap().len() < 255);
    }

    #[test]
    fn spots_weekly_packs() {
        for title in ["DC Week (12.24.2025)", "Marvel Week+ 12.24.2025", "2025.12.24 Weekly Pack", "Image Week Dec 24"] {
            assert!(is_weekly_pack(title), "{title}");
        }
        for title in ["52 Week Five #1", "Saga #3 (2012)", "Week of Wonders"] {
            assert!(!is_weekly_pack(title), "{title}");
        }
    }

    #[test]
    fn finds_the_series() {
        for (title, series) in [
            ("Saga #3 (2012)", "Saga"),
            ("Batman and the Mad Monk #1 – 6 (2006-2007)", "Batman and the Mad Monk"),
            ("Saga Vol. 2 (TPB) (2013)", "Saga"),
            ("Saga 001 (2012) (Digital)", "Saga"),
            ("Spider-Man 2099 #4", "Spider-Man 2099"),
            ("Batman – Faces (TPB) (1995)", "Batman – Faces"),
            ("100 Bullets", "100 Bullets"),
        ] {
            assert_eq!(series_name(title).as_deref(), Some(series), "{title}");
        }
        for none in ["#1", "(2012)", "..", "/"] {
            assert_eq!(series_name(none), None, "{none}");
        }
    }
}
