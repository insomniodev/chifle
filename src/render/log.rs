use std::collections::HashSet;

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::text::{age, clean, pad, pad_left, plural, truncate};
use super::{Theme, fit, span, spans_width};
use crate::git::{Commit, Ref, RefKind, Stat};

/// Widths at which a log row gains a column. Below the first the size
/// meter gives its cell back to the subject; from the last the author is
/// shown and the columns move in front of the subject.
const METER_TIER: usize = 24;
const HASH_TIER: usize = 50;
const NUMBERS_TIER: usize = 72;
const AUTHOR_TIER: usize = 96;

const AGE_WIDTH: usize = 4;
const AUTHOR_WIDTH: usize = 14;
/// Room for a count of lines and its sign. [`compact`] keeps every count
/// within it.
const NUMBER_WIDTH: usize = 5;
const MAX_CHIP: usize = 20;

/// The size meter: the fewest changed lines that reach each bar.
const METER: [(usize, &str); 8] = [
    (1, "▁"),
    (5, "▂"),
    (15, "▃"),
    (40, "▄"),
    (100, "▅"),
    (250, "▆"),
    (600, "▇"),
    (1500, "█"),
];

/// Draws one commit in `width` cells. `stat` is `None` while the size is
/// not known, which leaves its cells blank so that nothing moves when it
/// arrives. `now` is in seconds since the Unix epoch.
///
/// A narrow row starts with the subject, since that is what gets read, and
/// ends with a one-cell meter of the commit's size and the age, right
/// aligned; wider rows add the short hash and the added and deleted lines.
/// From [`AUTHOR_TIER`] there is room for every column, and they all come
/// before the subject: in a wide window the right edge is a long way from
/// where the subjects end, too far for the eye to match a number to its
/// commit.
pub fn log_row(
    c: &Commit,
    stat: Option<Stat>,
    width: usize,
    selected: bool,
    now: i64,
    th: &Theme,
) -> Line<'static> {
    let gap = || span(" ", Style::new());
    let age = span(pad_left(&age(c.time, now), AGE_WIDTH), th.dim);
    let mut size = Vec::new();
    if width >= METER_TIER {
        size.push(meter(stat, th));
    }
    if width >= NUMBERS_TIER {
        let (added, deleted) = stat.map_or((0, 0), |s| (s.added, s.deleted));
        size.extend([
            gap(),
            number('+', added, th.add),
            gap(),
            number('−', deleted, th.del),
        ]);
    }

    let mut left = vec![span(marker(selected), th.bold)];
    if width >= HASH_TIER {
        left.push(span(format!("{} ", clean(&c.short)), th.hash));
    }
    let mut right = Vec::new();
    if width >= AUTHOR_TIER {
        let author = pad(&truncate(&clean(&c.author), AUTHOR_WIDTH), AUTHOR_WIDTH);
        left.extend([age, gap(), gap(), span(author, th.dim), gap()]);
        left.extend(size);
        left.extend([gap(), gap()]);
    } else {
        if !size.is_empty() {
            right.push(gap());
            right.extend(size);
        }
        right.extend([gap(), age]);
    }
    let mut room = width.saturating_sub(spans_width(&right) + spans_width(&left));

    // Refs may take up to half of what is left, so a subject always shows.
    let mut budget = room / 2;
    for chip in chips(&c.refs, th) {
        let w = spans_width(std::slice::from_ref(&chip)) + 1;
        if w > budget {
            break;
        }
        left.push(chip);
        left.push(span(" ", th.dim));
        budget -= w;
        room -= w;
    }

    left.extend(subject(c, room, th));
    row(left, right, width, selected, th)
}

/// The subject in at most `room` cells. A merge says little of its own and
/// is dim. A conventional-commit prefix such as `feat(web): ` is dim too,
/// so the eye lands on what the commit says.
fn subject(c: &Commit, room: usize, th: &Theme) -> Vec<Span<'static>> {
    let text = clean(&c.subject);
    if c.is_merge() {
        return vec![span(truncate(&text, room), th.dim)];
    }
    match conventional_prefix(&text) {
        // The prefix is ASCII, so its length in bytes is its width.
        Some(n) if n < room => vec![
            span(&text[..n], th.dim),
            span(truncate(&text[n..], room - n), Style::new()),
        ],
        Some(_) => vec![span(truncate(&text, room), th.dim)],
        None => vec![span(truncate(&text, room), Style::new())],
    }
}

/// The length of a conventional-commit prefix that `s` starts with: a type
/// of ASCII letters, an optional `(scope)`, an optional `!`, then `: ` and
/// more text.
pub(super) fn conventional_prefix(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = b.iter().take_while(|c| c.is_ascii_alphabetic()).count();
    if i == 0 {
        return None;
    }
    if b.get(i) == Some(&b'(') {
        let scope = b[i + 1..].iter().position(|&c| c == b')')?;
        if scope == 0 || b[i + 1..i + 1 + scope].contains(&b'(') {
            return None;
        }
        i += scope + 2;
    }
    if b.get(i) == Some(&b'!') {
        i += 1;
    }
    if b.get(i..i + 2) != Some(b": ") || s[i + 2..].trim().is_empty() {
        return None;
    }
    Some(i + 2)
}

/// The cell that shows how large a commit is: a bar that grows with the
/// lines it changed, coloured by whether it mostly added or mostly deleted.
/// A commit that changed only binary files, modes or names gets a dot; one
/// whose size is not known, or that changed nothing, a blank.
fn meter(stat: Option<Stat>, th: &Theme) -> Span<'static> {
    let Some(s) = stat else {
        return span(" ", Style::new());
    };
    let lines = s.added.saturating_add(s.deleted);
    let bar = METER.iter().rev().find(|(least, _)| lines >= *least);
    match bar {
        Some((_, bar)) => {
            // Wide enough that doubling a count cannot overflow.
            let (added, deleted) = (s.added as u128, s.deleted as u128);
            let style = if added >= 2 * deleted {
                th.add
            } else if deleted >= 2 * added {
                th.del
            } else {
                Style::new()
            };
            span(*bar, style)
        }
        None if s.files > 0 => span("·", th.dim),
        None => span(" ", Style::new()),
    }
}

/// A count of lines with its sign, right-aligned in its column, or a blank
/// column when there are none.
fn number(sign: char, n: usize, style: Style) -> Span<'static> {
    if n == 0 {
        return span(" ".repeat(NUMBER_WIDTH), Style::new());
    }
    span(
        pad_left(&format!("{sign}{}", compact(n)), NUMBER_WIDTH),
        style,
    )
}

/// Writes a count in at most four characters: as it is up to 9999, and in
/// thousands, millions and so on above, as in "12k" and "1.2M".
pub(super) fn compact(n: usize) -> String {
    if n <= 9999 {
        return n.to_string();
    }
    let mut unit = 1000usize;
    for suffix in ["k", "M", "G", "T", "P", "E"] {
        let whole = n / unit;
        if whole < 10 {
            let tenth = n % unit / (unit / 10);
            return format!("{whole}.{tenth}{suffix}");
        }
        if whole < 1000 {
            return format!("{whole}{suffix}");
        }
        match unit.checked_mul(1000) {
            Some(next) => unit = next,
            None => return format!("{whole}{suffix}"),
        }
    }
    unreachable!("a usize is below a thousand exa")
}

/// Draws the entry that stands for uncommitted changes.
pub fn dirty_row(files: usize, width: usize, selected: bool, th: &Theme) -> Line<'static> {
    let label = format!("Uncommitted · {}", plural(files, "file"));
    let mut left = vec![span(marker(selected), th.bold), span("● ", th.dirty)];
    let room = width.saturating_sub(spans_width(&left));
    left.push(span(truncate(&label, room), Style::new()));
    row(left, Vec::new(), width, selected, th)
}

/// Draws the row that heads a group of commits, "┄ Today ┄┄┄┄", across
/// the whole width.
pub fn group_row(label: &str, width: usize, th: &Theme) -> Line<'static> {
    // The cells before the fill: "┄ ", the label and a space.
    let fill = width.saturating_sub(2 + super::width(label) + 1);
    let spans = vec![
        span("┄ ", th.dim),
        span(label, th.group),
        span(format!(" {}", "┄".repeat(fill)), th.dim),
    ];
    Line::from(fit(spans, width))
}

/// The stretch of time a commit is filed under in the log: each of the
/// last seven days, and each month before them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateGroup {
    Today,
    Yesterday,
    /// Another day of the past week, or a day after today.
    Day(Date),
    Month {
        year: i16,
        month: i8,
    },
    /// A date outside what can be represented.
    Unknown,
}

impl DateGroup {
    /// "Today", "Yesterday", "Sat 5 Dec", "November 2026".
    pub fn label(self) -> String {
        match self {
            DateGroup::Today => "Today".to_owned(),
            DateGroup::Yesterday => "Yesterday".to_owned(),
            DateGroup::Day(date) => date.strftime("%a %-d %b").to_string(),
            DateGroup::Month { year, month } => match Date::new(year, month, 1) {
                Ok(first) => first.strftime("%B %Y").to_string(),
                Err(_) => "Unknown date".to_owned(),
            },
            DateGroup::Unknown => "Unknown date".to_owned(),
        }
    }
}

/// Files commit times into [`DateGroup`]s as seen at one moment in one
/// time zone. Making one works out what day it is once, so that filing a
/// commit costs a single time zone conversion.
#[derive(Debug, Clone)]
pub struct Calendar<'a> {
    tz: &'a TimeZone,
    today: Date,
    yesterday: Option<Date>,
    /// The earliest day that is still a group of its own.
    week: Date,
}

impl<'a> Calendar<'a> {
    /// The calendar at `now`, in seconds since the Unix epoch, in `tz`.
    pub fn new(now: i64, tz: &'a TimeZone) -> Self {
        let now = Timestamp::from_second(now).unwrap_or(if now < 0 {
            Timestamp::MIN
        } else {
            Timestamp::MAX
        });
        let today = tz.to_datetime(now).date();
        Self {
            tz,
            today,
            yesterday: today.yesterday().ok(),
            week: today.checked_sub(6.days()).unwrap_or(Date::MIN),
        }
    }

    /// The group of a commit made at `time`, in seconds since the Unix
    /// epoch.
    pub fn group(&self, time: i64) -> DateGroup {
        let Ok(time) = Timestamp::from_second(time) else {
            return DateGroup::Unknown;
        };
        let date = self.tz.to_datetime(time).date();
        if date == self.today {
            DateGroup::Today
        } else if Some(date) == self.yesterday {
            DateGroup::Yesterday
        } else if date >= self.week {
            DateGroup::Day(date)
        } else {
            DateGroup::Month {
                year: date.year(),
                month: date.month(),
            }
        }
    }
}

fn marker(selected: bool) -> &'static str {
    if selected { "▸ " } else { "  " }
}

/// Lays left and right spans out in `width` cells. A selected row is drawn
/// in one style across its whole width so the highlight has no gaps.
fn row(
    mut left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    width: usize,
    selected: bool,
    th: &Theme,
) -> Line<'static> {
    let gap = width.saturating_sub(spans_width(&left) + spans_width(&right));
    left.push(span(" ".repeat(gap), Style::new()));
    left.extend(right);
    let mut spans = fit(left, width);
    if selected {
        let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
        spans = vec![span(text, th.selected)];
    }
    Line::from(spans)
}

/// The ref labels of a commit, most useful first.
pub(super) fn chips(refs: &[Ref], th: &Theme) -> Vec<Span<'static>> {
    let local: HashSet<&str> = refs
        .iter()
        .filter(|r| matches!(r.kind, RefKind::Head | RefKind::Branch))
        .map(|r| r.name.as_str())
        .collect();
    let mut ordered: Vec<&Ref> = refs.iter().collect();
    ordered.sort_by_key(|r| r.kind); // stable: git's order within a kind
    let mut out = Vec::new();
    for r in ordered {
        let name = clean(&r.name);
        let name = truncate(&name, MAX_CHIP);
        out.push(match r.kind {
            RefKind::Head => span(format!("[{name}]"), th.head),
            RefKind::Branch => span(format!("[{name}]"), th.branch),
            RefKind::Tag => span(format!("‹{name}›"), th.tag),
            RefKind::Remote => {
                // A remote branch on the same commit as its local branch
                // says nothing new: it shows only when they differ.
                let branch = r.name.split_once('/').map(|(_, branch)| branch);
                if branch.is_some_and(|branch| local.contains(branch)) {
                    continue;
                }
                span(format!("[{name}]"), th.remote)
            }
            RefKind::Other => span(format!("[{name}]"), th.dim),
        });
    }
    out
}
