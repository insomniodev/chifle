//! Measuring and cutting text in terminal cells. Everything walks grapheme
//! clusters and measures each the way ratatui's buffer does when it draws,
//! so a row that fits here fits on screen.

use std::borrow::Cow;
use std::ops::Range;

use ratatui::buffer::CellWidth;
use unicode_segmentation::UnicodeSegmentation;

/// Narrower than the usual eight so indented code keeps some room on a phone
/// screen.
const TAB_WIDTH: usize = 4;

const ELLIPSIS: &str = "…";

/// The cells one grapheme cluster takes when drawn. The buffer leaves out
/// clusters that hold a control character, so those take none.
fn cells(cluster: &str) -> usize {
    if cluster.contains(char::is_control) {
        0
    } else {
        usize::from(cluster.cell_width())
    }
}

/// The number of terminal cells `s` occupies.
pub fn width(s: &str) -> usize {
    if s.is_ascii() {
        return s.bytes().filter(|b| !b.is_ascii_control()).count();
    }
    s.graphemes(true).map(cells).sum()
}

/// Makes one line of file or commit text safe to print: tabs become spaces
/// up to the next tab stop, a trailing carriage return is dropped, and
/// control characters, which could move the cursor or reorder text, become
/// visible placeholders.
pub fn clean(s: &str) -> Cow<'_, str> {
    if s.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return Cow::Borrowed(s);
    }
    let s = s.strip_suffix('\r').unwrap_or(s);
    let mut out = String::with_capacity(s.len() + 8);
    let mut col = 0;
    for cluster in s.graphemes(true) {
        if cluster == "\t" {
            let n = TAB_WIDTH - col % TAB_WIDTH;
            out.extend(std::iter::repeat_n(' ', n));
            col += n;
        } else if cluster.chars().any(|c| visible(c) != c) {
            for c in cluster.chars() {
                out.push(visible(c));
                col += 1;
            }
        } else {
            out.push_str(cluster);
            col += cells(cluster);
        }
    }
    Cow::Owned(out)
}

/// Maps a character that would not print as itself to a placeholder.
fn visible(c: char) -> char {
    match c {
        // The Unicode "control pictures" block mirrors the C0 controls.
        '\0'..='\x1f' => {
            char::from_u32(0x2400 + u32::from(c)).unwrap_or(char::REPLACEMENT_CHARACTER)
        }
        '\x7f' => '\u{2421}',
        // The C1 controls, the bidirectional controls, and the line and
        // paragraph separators.
        '\u{80}'..='\u{9f}'
        | '\u{061c}'
        | '\u{200e}'
        | '\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2066}'..='\u{2069}'
        | '\u{2028}'
        | '\u{2029}' => char::REPLACEMENT_CHARACTER,
        _ => c,
    }
}

/// The longest beginning of `s` that fits in `w` cells.
pub(super) fn prefix(s: &str, w: usize) -> &str {
    let mut col = 0;
    for (pos, cluster) in s.grapheme_indices(true) {
        col += cells(cluster);
        if col > w {
            return &s[..pos];
        }
    }
    s
}

/// Shortens plain text to at most `w` cells, ending in an ellipsis when
/// something was cut.
pub fn truncate(s: &str, w: usize) -> Cow<'_, str> {
    if w == 0 {
        return Cow::Borrowed("");
    }
    if s.len() <= w && s.is_ascii() {
        return Cow::Borrowed(s);
    }
    let mut col = 0;
    // Bytes that fit with a cell to spare for the ellipsis.
    let mut keep = 0;
    for (pos, cluster) in s.grapheme_indices(true) {
        col += cells(cluster);
        if col > w {
            return Cow::Owned(format!("{}{ELLIPSIS}", &s[..keep]));
        }
        if col < w {
            keep = pos + cluster.len();
        }
    }
    Cow::Borrowed(s)
}

/// Shortens plain text to at most `w` cells by dropping its beginning, which
/// keeps the file name of a long path.
pub fn truncate_left(s: &str, w: usize) -> Cow<'_, str> {
    let mut over = width(s);
    if over <= w {
        return Cow::Borrowed(s);
    }
    if w <= 1 {
        return truncate(s, w);
    }
    let mut start = 0;
    for cluster in s.graphemes(true) {
        if over < w {
            break;
        }
        start += cluster.len();
        over -= cells(cluster);
    }
    Cow::Owned(format!("{ELLIPSIS}{}", &s[start..]))
}

/// Extends `s` with spaces to `w` cells.
pub fn pad(s: &str, w: usize) -> String {
    format!("{s}{}", " ".repeat(w.saturating_sub(width(s))))
}

/// Right-aligns `s` in `w` cells.
pub fn pad_left(s: &str, w: usize) -> String {
    format!("{}{s}", " ".repeat(w.saturating_sub(width(s))))
}

/// Makes one line of untrusted prose safe to print and splits it into rows
/// of at most `w` cells, between words where it can.
pub fn wrap_prose(s: &str, w: usize) -> Vec<String> {
    wrap(&clean(s), w, w, true)
        .into_iter()
        .map(|row| row.trim_end_matches(' ').to_owned())
        .collect()
}

/// Splits plain text into rows of at most `first` cells for the first row
/// and `rest` cells for those after it. Every character is kept, so the rows
/// joined together are the input.
///
/// Prose breaks after the last space of a row. Code does so only when that
/// space falls in the last third of the row, and inside a word otherwise: a
/// break far to the left would waste most of a narrow row. Either way the
/// spaces a row starts with are indentation and never a place to break,
/// since that would leave a row of nothing but spaces.
///
/// A single cluster wider than a row cannot be split and gets a row to
/// itself, which is the one case where a row is wider than asked.
pub fn wrap(s: &str, first: usize, rest: usize, prose: bool) -> Vec<&str> {
    let (first, rest) = (first.max(1), rest.max(1));
    if s.len() <= first && s.is_ascii() {
        return vec![s];
    }
    let mut rows = Vec::new();
    let mut limit = first;
    let mut start = 0; // byte offset where the current row begins
    let mut col = 0; // cells used in the current row
    // Where the current row could break: the byte offset and the column just
    // after its last space that follows text.
    let mut gap: Option<(usize, usize)> = None;
    let mut in_text = false;
    for (pos, cluster) in s.grapheme_indices(true) {
        let w = cells(cluster);
        if col + w > limit && col > 0 {
            // Breaking at the gap carries what follows it to the next row,
            // which has to have the room.
            let cut = match gap {
                Some((at, gap_col))
                    if (prose || gap_col * 3 >= limit * 2) && col - gap_col + w <= rest =>
                {
                    at
                }
                _ => pos,
            };
            rows.push(&s[start..cut]);
            let carried = &s[cut..pos];
            col = width(carried);
            in_text = !carried.trim().is_empty();
            (start, gap, limit) = (cut, None, rest);
        }
        col += w;
        if cluster != " " {
            in_text = true;
        } else if in_text {
            gap = Some((pos + cluster.len(), col));
        }
    }
    rows.push(&s[start..]);
    rows
}

/// Returns the part of plain text `s` that starts `off` cells in and is at
/// most `w` cells wide, ending in an ellipsis when more follows.
pub fn cut(s: &str, off: usize, w: usize) -> Cow<'_, str> {
    if w == 0 {
        return Cow::Borrowed("");
    }
    if off == 0 && s.len() <= w && s.is_ascii() {
        return Cow::Borrowed(s);
    }
    let mut out = String::new();
    let mut col = 0;
    for cluster in s.graphemes(true) {
        let end = col + cells(cluster);
        if end <= off {
            // Before the window.
        } else if col < off {
            // A wide character straddles the left edge.
            out.extend(std::iter::repeat_n(' ', end - off));
        } else if end - off > w {
            out.push_str(cluster);
            return Cow::Owned(truncate(&out, w).into_owned());
        } else {
            out.push_str(cluster);
        }
        col = end;
    }
    Cow::Owned(out)
}

/// Splits plain text into what lies before, within and after the cells
/// `range`, counting the first cell of `s` as cell `start`. A cluster goes
/// with the cell it starts in, so a wide character is never split.
///
/// This is how a part of a line keeps its own style through wrapping and
/// panning: each row of the line knows the cell it starts at.
pub(super) fn split_cells(s: &str, start: usize, range: Range<usize>) -> [&str; 3] {
    let (mut from, mut to) = (s.len(), s.len());
    let mut col = start;
    for (pos, cluster) in s.grapheme_indices(true) {
        if col >= range.start && from == s.len() {
            from = pos;
        }
        if col >= range.end {
            to = pos;
            break;
        }
        col += cells(cluster);
    }
    let to = to.max(from);
    [&s[..from], &s[from..to], &s[to..]]
}

/// Removes the last character of `s` as a reader counts them, which can be
/// several code points: an emoji with a skin tone, a letter with a combining
/// accent.
pub fn trim_last(s: &str) -> &str {
    match s.grapheme_indices(true).next_back() {
        Some((start, _)) => &s[..start],
        None => s,
    }
}

/// Formats how long before `now` the time `t` was in at most four
/// characters: "now", "5m", "3h", "2d", "6w", "4mo", "2y". Both are seconds
/// since the Unix epoch.
pub fn age(t: i64, now: i64) -> String {
    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    let d = now.saturating_sub(t);
    match d {
        _ if d < MINUTE => "now".to_owned(),
        _ if d < HOUR => format!("{}m", d / MINUTE),
        _ if d < DAY => format!("{}h", d / HOUR),
        _ if d < 14 * DAY => format!("{}d", d / DAY),
        _ if d < 63 * DAY => format!("{}w", d / (7 * DAY)),
        _ if d < 365 * DAY => format!("{}mo", d / (30 * DAY)),
        _ => format!("{}y", d / (365 * DAY)),
    }
}

/// "1 file", "3 files".
pub(super) fn plural(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

#[cfg(test)]
mod tests;
