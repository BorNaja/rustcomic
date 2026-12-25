//! Readline-style editing of a one-line text input. `cursor` is a byte offset
//! that always stays between characters.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Apply an editing or typing key; other keys do nothing
pub(crate) fn edit_text(text: &mut String, cursor: &mut usize, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let at = *cursor;
    let before = at - text[..at].chars().next_back().map_or(0, char::len_utf8);
    let after = at + text[at..].chars().next().map_or(0, char::len_utf8);
    let (back, ahead, end) = (word_start(text, at), word_end(text, at), text.len());
    let mut delete = |from: usize, to: usize| {
        text.replace_range(from..to, "");
        *cursor = from;
    };
    match key.code {
        // Most terminals send Ctrl+H for Ctrl+Backspace
        KeyCode::Char('h' | 'w') if ctrl => delete(back, at),
        KeyCode::Backspace if ctrl || alt => delete(back, at),
        KeyCode::Backspace => delete(before, at),
        KeyCode::Char('d') if alt && !ctrl => delete(at, ahead),
        KeyCode::Delete if ctrl || alt => delete(at, ahead),
        KeyCode::Delete => delete(at, after),
        KeyCode::Char('u') if ctrl => delete(0, at),
        KeyCode::Char('k') if ctrl => delete(at, end),

        KeyCode::Left if ctrl || alt => *cursor = back,
        KeyCode::Char('b') if alt && !ctrl => *cursor = back,
        KeyCode::Right if ctrl || alt => *cursor = ahead,
        KeyCode::Char('f') if alt && !ctrl => *cursor = ahead,
        KeyCode::Left => *cursor = before,
        KeyCode::Right => *cursor = after,
        KeyCode::Home => *cursor = 0,
        KeyCode::Char('a') if ctrl => *cursor = 0,
        KeyCode::End => *cursor = end,
        KeyCode::Char('e') if ctrl => *cursor = end,

        // AltGr arrives as Ctrl+Alt on some systems and types a character
        KeyCode::Char(c) if ctrl == alt => {
            text.insert(at, c);
            *cursor += c.len_utf8();
        }
        _ => {}
    }
}

fn is_separator(c: char) -> bool {
    c.is_whitespace() || c == '/'
}

/// Start of the word before `at`, skipping the separators in between
fn word_start(text: &str, at: usize) -> usize {
    let word = text[..at].trim_end_matches(is_separator);
    word.trim_end_matches(|c| !is_separator(c)).len()
}

/// End of the word after `at`, skipping the separators in between
fn word_end(text: &str, at: usize) -> usize {
    let word = text[at..].trim_start_matches(is_separator);
    text.len() - word.trim_start_matches(|c| !is_separator(c)).len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeyCode::{Backspace, Char, Delete, End, Home, Left, Right};

    const NONE: KeyModifiers = KeyModifiers::NONE;
    const CTRL: KeyModifiers = KeyModifiers::CONTROL;
    const ALT: KeyModifiers = KeyModifiers::ALT;

    /// Press one key with the cursor at `|`
    fn press(line: &str, code: KeyCode, modifiers: KeyModifiers) -> String {
        let mut cursor = line.find('|').unwrap();
        let mut text = line.replacen('|', "", 1);
        edit_text(&mut text, &mut cursor, KeyEvent::new(code, modifiers));
        text.insert(cursor, '|');
        text
    }

    #[test]
    fn cursor_movement() {
        for (code, modifiers, expected) in [
            (Left, NONE, "one t|wo/three"),
            (Right, NONE, "one two|/three"),
            (Home, NONE, "|one two/three"),
            (Char('a'), CTRL, "|one two/three"),
            (End, NONE, "one two/three|"),
            (Char('e'), CTRL, "one two/three|"),
            (Left, CTRL, "one |two/three"),
            (Char('b'), ALT, "one |two/three"),
            (Right, CTRL, "one two|/three"),
            (Char('f'), ALT, "one two|/three"),
        ] {
            assert_eq!(press("one tw|o/three", code, modifiers), expected, "{code:?} {modifiers:?}");
        }
        assert_eq!(press("one| /two", Right, CTRL), "one /two|");
        assert_eq!(press("one /|two", Left, CTRL), "|one /two");
    }

    #[test]
    fn multibyte_characters_stay_whole() {
        assert_eq!(press("é漫|画", Left, NONE), "é|漫画");
        assert_eq!(press("é|漫画", Right, NONE), "é漫|画");
        assert_eq!(press("é漫|画", Backspace, NONE), "é|画");
        assert_eq!(press("é|漫画", Delete, NONE), "é|画");
        assert_eq!(press("é|", Char('😀'), NONE), "é😀|");
        assert_eq!(press("Astérix　Gaulois|", Char('w'), CTRL), "Astérix　|");
        assert_eq!(press("|Astérix　Gaulois", Char('d'), ALT), "|　Gaulois");
    }

    #[test]
    fn word_deletion_stops_at_spaces_and_slashes() {
        let back = [(Char('w'), CTRL), (Char('h'), CTRL), (Backspace, CTRL), (Backspace, ALT)];
        for (code, modifiers) in back {
            assert_eq!(press("one two  |x", code, modifiers), "one |x");
            assert_eq!(press("/home/comics|", code, modifiers), "/home/|");
            assert_eq!(press("/home/comics/|", code, modifiers), "/home/|");
            assert_eq!(press("|one", code, modifiers), "|one");
        }
        for (code, modifiers) in [(Char('d'), ALT), (Delete, CTRL)] {
            assert_eq!(press("x|  one two", code, modifiers), "x| two");
            assert_eq!(press("/a/|bc/d", code, modifiers), "/a/|/d");
            assert_eq!(press("one|", code, modifiers), "one|");
        }
    }

    #[test]
    fn line_kills_and_ends() {
        assert_eq!(press("é漫|画 x", Char('u'), CTRL), "|画 x");
        assert_eq!(press("é漫|画 x", Char('k'), CTRL), "é漫|");
        for (code, modifiers) in [(Backspace, NONE), (Left, NONE), (Char('u'), CTRL)] {
            assert_eq!(press("|a", code, modifiers), "|a");
        }
        for (code, modifiers) in [(Delete, NONE), (Right, NONE), (Char('k'), CTRL)] {
            assert_eq!(press("a|", code, modifiers), "a|");
        }
    }

    #[test]
    fn shortcuts_are_not_typed_but_altgr_is() {
        assert_eq!(press("a|", Char('x'), CTRL), "a|");
        assert_eq!(press("a|", Char('x'), ALT), "a|");
        assert_eq!(press("a|", Char('X'), KeyModifiers::SHIFT), "aX|");
        assert_eq!(press("a|", Char('@'), CTRL | ALT), "a@|");
    }
}
