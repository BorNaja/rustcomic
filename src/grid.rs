//! Cursor and scroll arithmetic of the cover grid

/// The card width aimed for; wider terminals get more cards, not wider ones
const CARD_WIDTH: u16 = 29;

pub enum Step {
    Left,
    Right,
    Up,
    Down,
}

/// As many columns of about `CARD_WIDTH` as fit, at most `max`
pub fn columns(width: u16, max: usize) -> usize {
    // To the nearest, so that 80 columns still hold three
    usize::from(width.saturating_add(CARD_WIDTH / 2) / CARD_WIDTH).clamp(1, max.max(1))
}

/// Where the cursor goes from `cursor` in a grid of `len` items
pub fn step(cursor: usize, len: usize, columns: usize, step: Step) -> usize {
    let last = len.saturating_sub(1);
    match step {
        Step::Left => cursor.saturating_sub(1),
        Step::Right => (cursor + 1).min(last),
        Step::Up if cursor >= columns => cursor - columns,
        // The last row may be too short to have this column
        Step::Down if cursor / columns < last / columns => (cursor + columns).min(last),
        Step::Up | Step::Down => cursor,
    }
}

/// The first row to show, moved from `top` no more than needed to show `row`
pub fn scroll(top: usize, row: usize, rows: usize, visible_rows: usize) -> usize {
    top.clamp((row + 1).saturating_sub(visible_rows), row)
        .min(rows.saturating_sub(visible_rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_follow_width_up_to_the_cap() {
        // 78 is the inside of an 80 column terminal
        for (width, expected) in [(0, 1), (42, 1), (48, 2), (78, 3), (98, 3), (119, 4), (240, 8), (318, 8), (u16::MAX, 8)] {
            assert_eq!(columns(width, 8), expected, "{width}");
        }
        for (max, expected) in [(0, 1), (1, 1), (5, 5), (16, 11)] {
            assert_eq!(columns(318, max), expected, "{max}");
        }
        // The cap never adds columns
        assert_eq!(columns(78, 16), 3);
    }

    #[test]
    fn steps_stay_in_the_grid() {
        use Step::*;
        // 0 1 2
        // 3 4 5
        // 6
        let go = |from, to| step(from, 7, 3, to);
        assert_eq!([go(0, Left), go(3, Left), go(2, Right), go(6, Right)], [0, 2, 3, 6]);
        assert_eq!([go(1, Up), go(4, Up), go(6, Up)], [1, 1, 3]);
        assert_eq!([go(0, Down), go(3, Down), go(5, Down), go(6, Down)], [3, 6, 6, 6]);
        for to in [Left, Right, Up, Down] {
            assert_eq!(step(0, 0, 3, to), 0);
        }
    }

    #[test]
    fn scroll_keeps_the_row_in_view() {
        assert_eq!(scroll(0, 1, 10, 2), 0);
        assert_eq!(scroll(0, 2, 10, 2), 1);
        assert_eq!(scroll(5, 3, 10, 2), 3);
        // The window grew: no empty rows at the end
        assert_eq!(scroll(8, 9, 10, 4), 6);
        assert_eq!(scroll(3, 0, 1, 4), 0);
        for (top, row, visible) in (0..9).flat_map(|t| (0..9).flat_map(move |r| (1..12).map(move |v| (t, r, v)))) {
            let top = scroll(top, row, 9, visible);
            assert!((top..top + visible).contains(&row));
        }
    }
}
