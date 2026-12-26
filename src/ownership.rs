//! Whether a GetComics post is already owned: in the Komga library, or else in
//! the download history. It only informs, so when in doubt the answer is no.

use crate::comicvine::{self, BRACKETS, YEAR};
use crate::history::{Entry, State};
use crate::naming;
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Source {
    Komga,
    Local,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Owned {
    pub source: Source,
    /// Which book or download it is, in a few words
    pub reason: String,
}

/// What of a series a title names
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Item {
    Issue(String),
    /// A collected edition, one-shot or pack, by its whole name
    Edition(String),
}

#[derive(Debug, PartialEq)]
struct Comic {
    series: String,
    item: Item,
    year: Option<u32>,
}

static VOLUME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:volume|vol\.?|v)\s*0*(\d+)\b").unwrap());
static RANGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"#\s*(\d+)\s*[-–]\s*#?(\d+)").unwrap());
static COLLECTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(tpb|hc|omnibus|compendium|collection|collected|pack|deluxe)\b").unwrap());

/// Lower case words, without punctuation or a leading "the"
pub fn normalize(name: &str) -> String {
    let lower = name.to_lowercase().replace('&', " and ").replace(['\'', '’'], "");
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let from = usize::from(words.len() > 1 && words[0] == "the");
    words[from..].join(" ")
}

/// "001" and "1.0" are "1"
fn number(text: &str) -> String {
    let text = text.trim().trim_start_matches('#').to_lowercase();
    let text = match text.split_once('.') {
        Some((whole, rest)) if rest.chars().all(|c| c == '0') => whole,
        _ => &text,
    };
    match text.trim_start_matches('0') {
        "" => "0".into(),
        rest if rest.starts_with('.') => format!("0{rest}"),
        rest => rest.into(),
    }
}

/// An edition's name: "Saga Volume 02 (TPB) (2013)" is "saga vol 2"
fn edition(title: &str) -> String {
    let plain = BRACKETS.replace_all(title, " ");
    let plain = VOLUME.replace_all(&plain, "vol $1");
    let words = normalize(&plain);
    words.split(' ').filter(|w| !matches!(*w, "tpb" | "hc")).collect::<Vec<_>>().join(" ")
}

/// None for a weekly pack, which belongs to no series
fn parse(title: &str) -> Option<Comic> {
    if naming::is_weekly_pack(title) {
        return None;
    }
    let parsed = comicvine::parse_title(title);
    let series = normalize(&parsed.series);
    let item = match parsed.issue {
        Some(issue) if !COLLECTED.is_match(title) => Item::Issue(number(&issue)),
        _ => {
            let range = RANGE.captures(title).map(|c| format!(" {}-{}", number(&c[1]), number(&c[2])));
            Item::Edition(edition(title) + if range.is_some() { " pack" } else { "" })
        }
    };
    (!series.is_empty()).then_some(Comic { series, item, year: parsed.year })
}

pub struct Series {
    pub id: String,
    pub title: String,
    /// The folder's name, often `Title (Year)`
    pub folder: String,
    /// Of its earliest book, as Komga has it
    pub release_year: Option<u32>,
}

#[derive(Debug)]
pub struct Book {
    pub series_id: String,
    pub name: String,
    pub title: String,
    pub number: String,
    pub year: Option<u32>,
}

impl Book {
    /// Such as "Venom Vol. 1", which is numbered 1 without being issue 1
    fn collected(&self) -> bool {
        let texts = [&self.name, &self.title];
        let volume = |t: &str| VOLUME.captures(t).is_some_and(|c| number(&c[1]) == number(&self.number));
        texts.iter().any(|t| COLLECTED.is_match(t)) || (!texts.iter().any(|t| t.contains('#')) && texts.iter().any(|t| volume(t)))
    }
}

#[derive(Debug)]
struct Shelf {
    /// As shown in a match reason
    title: String,
    key: String,
    start: Option<u32>,
    books: Vec<Book>,
}

/// The Komga library, by normalized series name
#[derive(Debug, Default)]
pub struct Library {
    shelves: HashMap<String, Vec<Shelf>>,
}

impl Library {
    pub fn new(series: impl Iterator<Item = Series>, books: impl Iterator<Item = Book>) -> Self {
        let mut by_series: HashMap<String, Vec<Book>> = HashMap::new();
        for book in books {
            by_series.entry(book.series_id.clone()).or_default().push(book);
        }
        let mut library = Self::default();
        for series in series {
            // The folder's year first: the earliest book here may not be the first one
            let start = YEAR.captures_iter(&series.folder).last().and_then(|c| c[1].parse().ok());
            let start = start.or(series.release_year);
            let key = normalize(&BRACKETS.replace_all(&series.title, " "));
            let mut books = by_series.remove(&series.id).unwrap_or_default();
            let shown = match start {
                Some(year) => format!("{} ({year})", BRACKETS.replace_all(&series.title, "").trim()),
                None => series.title.clone(),
            };
            // An annual filed with its series is still not one of its issues
            if !key.split(' ').any(|w| w == "annual") {
                let annual = |b: &Book| [&b.name, &b.title].iter().any(|t| normalize(t).split(' ').any(|w| w == "annual"));
                let (annuals, rest): (Vec<Book>, Vec<Book>) = books.into_iter().partition(annual);
                books = rest;
                if !annuals.is_empty() {
                    let key = format!("{key} annual");
                    let shelf = Shelf { title: shown.clone(), key: key.clone(), start, books: annuals };
                    library.shelves.entry(key).or_default().push(shelf);
                }
            }
            library.shelves.entry(key.clone()).or_default().push(Shelf { title: shown, key, start, books });
        }
        library
    }

    pub fn find(&self, title: &str) -> Option<Owned> {
        let wanted = parse(title)?;
        let found = match &wanted.item {
            Item::Issue(issue) => self.issue(&wanted, issue),
            Item::Edition(name) => self.edition(&wanted, name),
        };
        found.map(|reason| Owned { source: Source::Komga, reason })
    }

    /// The issue year is that of the post, the start year that of the series
    fn issue(&self, wanted: &Comic, issue: &str) -> Option<String> {
        let shelves = self.shelves.get(&wanted.series)?;
        let is_issue = |b: &&Book| number(&b.number) == issue && !b.collected();
        let book = |shelf: &Shelf| shelf.books.iter().position(|b| is_issue(&b));
        let reason = |shelf: &Shelf| format!("{} #{issue}", shelf.title);
        let Some(year) = wanted.year else {
            // Nothing tells reboots apart
            let [only] = &shelves[..] else { return None };
            return book(only).map(|_| reason(only));
        };
        let released = |s: &&Shelf| s.books.iter().filter(is_issue).any(|b| b.year == Some(year));
        if let Some(shelf) = shelves.iter().find(released) {
            return Some(reason(shelf));
        }
        // Else the newest series that had started, so that reboots stay apart
        let shelf = shelves.iter().filter(|s| s.start.is_some_and(|start| start <= year)).max_by_key(|s| s.start)?;
        let fits = match shelf.books[book(shelf)?].year {
            // A cover date may be a year off the post's
            Some(released) => released.abs_diff(year) <= 1,
            // A first issue comes out the year its series starts
            None => issue != "1" || shelf.start.is_some_and(|start| year <= start + 1),
        };
        fits.then(|| reason(shelf))
    }

    fn edition(&self, wanted: &Comic, name: &str) -> Option<String> {
        // Filed under the series, or under the edition's own name
        let without_volume = name.rsplit_once(" vol ").map(|(base, _)| base);
        let keys = [Some(wanted.series.as_str()), Some(name), without_volume];
        let shelves = keys.iter().enumerate().filter(|(i, k)| !keys[..*i].contains(k));
        for shelf in shelves.filter_map(|(_, key)| self.shelves.get((*key)?)).flatten() {
            for book in &shelf.books {
                let named = edition(&book.title) == name || edition(&book.name) == name;
                // As in "Saga Omnibus", book 1, for "Saga Omnibus Vol. 1"
                let filed = COLLECTED.is_match(&shelf.key) && name == format!("{} vol {}", shelf.key, number(&book.number));
                let years = match (wanted.year, book.year) {
                    (Some(wanted), Some(released)) => wanted.abs_diff(released) <= 1,
                    (Some(wanted), None) => shelf.start.is_some_and(|start| start == wanted),
                    (None, _) => true,
                };
                if (named || filed) && years {
                    return Some(format!("{}: {}", shelf.title, book.title));
                }
            }
        }
        None
    }
}

/// One finished download
struct Download {
    /// The page, if this is only one of the books there
    part_of: Option<String>,
    comic: Comic,
    /// Of the series, if known
    start: Option<u32>,
    reason: String,
}

/// The finished downloads of the history, also those cleared from the list
#[derive(Default)]
pub struct Ledger {
    urls: HashMap<String, String>,
    series: HashMap<String, Vec<Download>>,
}

impl Ledger {
    pub fn new(entries: &[Entry]) -> Self {
        let mut ledger = Self::default();
        for entry in entries.iter().filter(|e| e.state == State::Finished) {
            let when = entry.completed_at.map(|at| format!(" on {}", date(at))).unwrap_or_default();
            let reason = format!("Downloaded{when}: {}", entry.title);
            // One book of a page does not make the page owned
            let part_of = entry.book.as_ref().map(|_| entry.url.clone());
            if part_of.is_none() {
                ledger.urls.insert(entry.url.clone(), reason.clone());
            }
            if let Some(comic) = parse(&entry.title) {
                let start = entry.meta.volume_year;
                ledger.series.entry(comic.series.clone()).or_default().push(Download { part_of, comic, start, reason });
            }
        }
        ledger
    }

    pub fn find(&self, title: &str, url: &str) -> Option<Owned> {
        let owned = |reason: &String| Owned { source: Source::Local, reason: reason.clone() };
        if let Some(reason) = self.urls.get(url) {
            return Some(owned(reason));
        }
        let wanted = parse(title)?;
        let same = |d: &&Download| {
            d.part_of.as_deref() != Some(url)
                && d.comic.item == wanted.item
                && match (wanted.year, d.comic.year) {
                    (Some(a), Some(b)) => a == b,
                    (None, None) => true,
                    (Some(year), None) => d.start.is_some_and(|start| start <= year),
                    (None, Some(_)) => false,
                }
        };
        self.series.get(&wanted.series)?.iter().find(same).map(|d| owned(&d.reason))
    }
}

/// `YYYY-MM-DD` in UTC, from seconds since 1970
fn date(seconds: u64) -> String {
    // Howard Hinnant's civil_from_days
    let z = seconds / 86400 + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!("{year}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Number, title and release year
    type Books<'a> = &'a [(&'a str, &'a str, Option<u32>)];

    fn library(shelves: &[(&str, &str, Books)]) -> Library {
        let series = shelves.iter().enumerate().map(|(i, (title, folder, _))| Series {
            id: i.to_string(),
            title: title.to_string(),
            folder: folder.to_string(),
            release_year: None,
        });
        let books = shelves.iter().enumerate().flat_map(|(i, (_, _, books))| {
            books.iter().map(move |(number, title, year)| Book {
                series_id: i.to_string(),
                name: title.to_string(),
                title: title.to_string(),
                number: number.to_string(),
                year: *year,
            })
        });
        Library::new(series, books)
    }

    #[test]
    fn normalizes_titles() {
        assert_eq!(normalize("The Amazing Spider-Man: Blue"), "amazing spider man blue");
        assert_eq!(normalize("Marvel's  Cloak & Dagger"), "marvels cloak and dagger");
        assert_eq!(edition("Saga Volume 02 (TPB) (2013)"), "saga vol 2");
        assert_eq!(
            (number("001"), number("1.0"), number("0"), number("0.5")),
            ("1".into(), "1".into(), "0".into(), "0.5".into())
        );
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(1_798_243_200), "2026-12-26");
    }

    #[test]
    fn one_book_does_not_make_its_page_owned() {
        let entry = |title: &str, book: Option<&str>| Entry {
            title: title.into(),
            url: "page".into(),
            book: book.map(String::from),
            state: State::Finished,
            ..Entry::default()
        };
        let part = "Batman Vol. 3 #1 + 1 – 20 (2016)";
        let ledger = Ledger::new(&[entry(part, Some(part))]);
        assert_eq!(ledger.find("Batman Vol. 3 #1 + 1 – 126 (2016)", "page"), None);
        // A post of just that book is
        assert!(ledger.find(part, "other").is_some());
        assert!(Ledger::new(&[entry(part, None)]).find("Batman", "page").is_some());
    }

    #[test]
    fn an_ongoing_series_matches_in_later_years() {
        for year in [Some(2022), None] {
            let owned = library(&[("Saga", "Saga (2012)", &[("60", "Saga #60", year), ("1", "Saga #1", year.map(|_| 2012))])]);
            assert_eq!(owned.find("Saga #60 (2022)").unwrap().reason, "Saga (2012) #60");
            assert!(owned.find("Saga #61 (2022)").is_none());
            assert!(owned.find("Saga #60 (2010)").is_none());
        }
    }

    #[test]
    fn reboots_do_not_collide() {
        for released in [true, false] {
            let old: Books = &[("1", "Batman #1", released.then_some(1940))];
            let new: Books = &[("1", "Batman #1", released.then_some(2016))];
            let only_old = library(&[("Batman", "Batman (1940)", old)]);
            assert!(only_old.find("Batman #1 (1940)").is_some());
            assert!(only_old.find("Batman #1 (2016)").is_none());
            let both = library(&[("Batman", "Batman (1940)", old), ("Batman", "Batman (2016)", new)]);
            assert_eq!(both.find("Batman #1 (2016)").unwrap().reason, "Batman (2016) #1");
            assert_eq!(both.find("Batman #1 (1940)").unwrap().reason, "Batman (1940) #1");
            assert!(both.find("Batman #1").is_none());
        }
    }

    #[test]
    fn issues_annuals_and_editions_stay_apart() {
        let owned = library(&[
            ("Saga", "Saga (2012)", &[("1", "Saga #1", Some(2012)), ("2", "Saga Annual #2", Some(2013))]),
            ("Venom", "Venom (2018)", &[("1", "Venom Vol. 1", Some(2018))]),
            ("Invincible Compendium", "Invincible Compendium (2011)", &[("1", "Book One", Some(2011))]),
        ]);
        assert!(owned.find("Saga #1 (2012)").is_some());
        for title in [
            "Saga #10 (2012)",
            "Saga #2 (2013)",
            "Saga Annual #1 (2012)",
            "Saga #1 – 5 (2012)",
            "Saga Vol. 1 (TPB) (2012)",
            "Saga Omnibus Vol. 1 (2012)",
            "Saga Compendium (2012)",
            "Venom #1 (2018)",
            "Invincible #1 (2011)",
        ] {
            assert!(owned.find(title).is_none(), "{title}");
        }
        for title in ["Saga Annual #2 (2013)", "Venom Vol. 1 (TPB) (2018)", "Invincible Compendium Vol. 1 (2011)"] {
            assert!(owned.find(title).is_some(), "{title}");
        }
    }

    #[test]
    fn the_history_matches_by_url_then_by_name_also_once_cleared() {
        let entry = |title: &str, url: &str, state| Entry {
            title: title.into(),
            url: url.into(),
            state,
            cleared_from_ui: true,
            completed_at: Some(0),
            ..Entry::default()
        };
        let ledger = Ledger::new(&[
            entry("Saga #1 (2012)", "https://a/", State::Finished),
            entry("Venom #1 (2018)", "https://b/", State::Failed),
        ]);
        assert_eq!(ledger.find("Renamed post", "https://a/").unwrap().reason, "Downloaded on 1970-01-01: Saga #1 (2012)");
        assert!(ledger.find("Saga #001 (2012)", "https://other/").is_some());
        for title in ["Saga #10 (2012)", "Saga #1 (2022)", "Saga #1 – 5 (2012)", "Saga Vol. 1 (2012)", "Venom #1 (2018)"] {
            assert!(ledger.find(title, "https://other/").is_none(), "{title}");
        }
    }
}
