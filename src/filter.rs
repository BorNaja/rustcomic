use regex::Regex;
use std::sync::LazyLock;

// "(1995)" or "(2006-2007)"
static YEARS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\((\d{4})(?:\s*[-–]\s*(\d{4}))?\)").unwrap());
// "#16" or "#1 – 6"
static ISSUES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"#(\d+)(?:\s*[-–]\s*#?(\d+))?").unwrap());

/// Whether a result title passes the filters. All bounds are inclusive, and a
/// range such as "#1 – 6" passes if any part of it does. A title that does not
/// state a year or issue number fails any filter on it.
pub fn matches(title: &str, from_year: Option<u32>, min: Option<u32>, max: Option<u32>) -> bool {
    let year_ok = from_year.is_none_or(|from| {
        // The last match: the year follows other bracketed text
        let years = YEARS.captures_iter(title).last();
        years.and_then(range).is_some_and(|(_, last)| last >= from)
    });
    let issue_ok = (min.is_none() && max.is_none())
        || ISSUES
            .captures(title)
            .and_then(range)
            .is_some_and(|(first, last)| min.is_none_or(|min| last >= min) && max.is_none_or(|max| first <= max));
    year_ok && issue_ok
}

fn range(captures: regex::Captures) -> Option<(u32, u32)> {
    let first = captures[1].parse().ok()?;
    let last = captures.get(2).and_then(|m| m.as_str().parse().ok());
    Some((first, last.unwrap_or(first).max(first)))
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn year() {
        assert!(matches("Batman #16 (2026)", Some(2026), None, None));
        assert!(!matches("Batman – Faces (TPB) (1995)", Some(2023), None, None));
        assert!(matches("Batman and the Mad Monk #1 – 6 (2006-2007)", Some(2007), None, None));
        assert!(!matches("Batman", Some(1990), None, None));
        assert!(matches("Batman", None, None, None));
    }

    #[test]
    fn issue() {
        assert!(matches("Batman #16 (2026)", None, Some(16), Some(16)));
        assert!(!matches("Batman #16 (2026)", None, Some(17), None));
        assert!(!matches("Batman #16 (2026)", None, None, Some(15)));
        assert!(matches("Dark Detective #1 – 6 (2005)", None, Some(5), Some(9)));
        assert!(!matches("Batman – Faces (TPB) (1995)", None, Some(1), None));
    }
}
