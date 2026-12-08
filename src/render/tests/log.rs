//! Log rows: snapshots at several widths, the styles that carry meaning,
//! date groups, and the rows that hold repository text at any width.

use jiff::civil::{DateTime, date};
use jiff::tz::TimeZone;
use ratatui::style::Style;

use super::super::log::{compact, conventional_prefix};
use super::*;
use crate::git::Stat;

fn commit(short: &str, subject: &str, author: &str, ago: i64, parents: usize) -> Commit {
    Commit {
        short: short.to_owned(),
        subject: subject.to_owned(),
        author: author.to_owned(),
        time: NOW - ago,
        parents,
        ..Commit::default()
    }
}

fn stat(files: usize, added: usize, deleted: usize) -> Stat {
    Stat {
        files,
        added,
        deleted,
    }
}

/// Commits with the size each is drawn with: sizes of every magnitude, one
/// of binary files only, and one that is not known yet.
fn sample_commits() -> Vec<(Commit, Option<Stat>)> {
    vec![
        (
            Commit {
                refs: vec![
                    Ref::new(RefKind::Head, "main"),
                    Ref::new(RefKind::Remote, "origin/main"),
                ],
                ..commit(
                    "1763806",
                    "Say hello to the world",
                    "Ana Example",
                    10 * MINUTE,
                    1,
                )
            },
            Some(stat(1, 3, 0)),
        ),
        (
            commit(
                "2834de2",
                "Merge branch 'feature'",
                "Ana Example",
                5 * HOUR,
                2,
            ),
            Some(stat(4, 120, 80)),
        ),
        (
            commit(
                "1feb68d",
                "Add lockfile and ünïcode 日本語のテキストを追加しました 🎉",
                "Björn Ünïcode-Långnamn",
                26 * HOUR,
                1,
            ),
            Some(stat(12, 1389, 691)),
        ),
        (
            Commit {
                refs: vec![
                    Ref::new(RefKind::Branch, "feature/a-branch-with-a-very-long-name"),
                    Ref::new(RefKind::Remote, "origin/other"),
                ],
                ..commit(
                    "dd4e5ab",
                    "Rename the notes file, and explain at length why it had to move",
                    "Ana Example",
                    3 * DAY,
                    1,
                )
            },
            Some(stat(1, 0, 0)),
        ),
        (
            commit(
                "0c0ffee",
                "feat(web)!: drop the old renderer",
                "Ana Example",
                4 * DAY,
                1,
            ),
            Some(stat(9, 1_234_567, 45_000)),
        ),
        (
            Commit {
                refs: vec![
                    Ref::new(RefKind::Tag, "v0.1.0"),
                    Ref::new(RefKind::Tag, "v0.1"),
                    Ref::new(RefKind::Other, "stash"),
                ],
                ..commit(
                    "9547751",
                    "tab\tand \x1b[31mescape",
                    "Ana Example",
                    70 * DAY,
                    1,
                )
            },
            None,
        ),
        (
            commit("9b8a9b8", "Initial commit", "Ana Example", 800 * DAY, 0),
            Some(stat(300, 123_456, 0)),
        ),
    ]
}

/// The cell of a row at column `col`, counted in cells, and its style.
fn cell(row: &Line<'_>, col: usize) -> (String, Style) {
    let mut at = 0;
    for s in &row.spans {
        for g in s.content.graphemes(true) {
            if at == col {
                return (g.to_owned(), s.style);
            }
            at += width(g);
        }
    }
    panic!("no cell {col} in {:?}", plain(row));
}

/// The span of a row whose text, without its padding, is `text`.
fn span_of<'a>(row: &'a Line<'_>, text: &str) -> &'a Span<'a> {
    let found = row.spans.iter().find(|s| s.content.trim() == text);
    found.unwrap_or_else(|| panic!("no {text:?} in {:?}", row.spans))
}

#[test]
fn log_rows_match_their_snapshots() {
    let th = Theme::default();
    for width in [28, 40, 60, 80, 100, 130] {
        let mut rows = vec![
            group_row("Today", width, &th),
            dirty_row(3, width, false, &th),
        ];
        for (i, (c, size)) in sample_commits().iter().enumerate() {
            if i == 5 {
                rows.push(group_row("November 2026", width, &th));
            }
            rows.push(log_row(c, *size, width, i == 1, NOW, &th));
        }
        let mut text = String::new();
        for row in &rows {
            let plain = plain(row);
            assert_eq!(line_width(row), width, "row {plain:?}");
            assert_inert("log row", &plain);
            text.push_str(&plain);
            text.push_str("|\n");
        }
        golden(&format!("log_{width}.golden"), &text);
    }
}

#[test]
fn log_rows_drawn_with_the_plain_theme_have_no_styling() {
    let th = Theme::plain();
    let mut rows = vec![group_row("Today", 60, &th)];
    for (c, size) in sample_commits() {
        for selected in [false, true] {
            rows.push(log_row(&c, size, 100, selected, NOW, &th));
        }
    }
    for row in rows {
        assert!(
            row.style == Style::default() && row.spans.iter().all(|s| s.style == Style::default()),
            "{:?} is styled",
            plain(&row)
        );
    }
}

#[test]
fn a_selected_row_is_one_span_in_the_selected_style() {
    let th = Theme::default();
    for (c, size) in sample_commits() {
        let row = log_row(&c, size, 100, true, NOW, &th);
        assert_eq!(row.spans.len(), 1, "{:?}", plain(&row));
        assert_eq!(row.spans[0].style, th.selected);
    }
}

#[test]
fn a_conventional_prefix_is_found_only_where_one_is() {
    let cases = [
        ("feat(web): add X", Some("feat(web): ")),
        ("fix!: drop Y", Some("fix!: ")),
        ("refactor(ui/log)!: move it", Some("refactor(ui/log)!: ")),
        ("WIP: try", Some("WIP: ")),
        ("feat(日本): x", Some("feat(日本): ")),
        ("feat: ", None),
        ("feat:   ", None),
        ("feat:x", None),
        ("feat : x", None),
        ("feat(): x", None),
        ("feat(a(b)): x", None),
        ("feat(open: x", None),
        ("feat!!: x", None),
        ("v2: x", None),
        ("ünï: x", None),
        ("Merge branch 'a': x", None),
        (": x", None),
        ("", None),
    ];
    for (subject, want) in cases {
        let got = conventional_prefix(subject).map(|n| &subject[..n]);
        assert_eq!(got, want, "{subject:?}");
    }
}

#[test]
fn a_conventional_prefix_is_dim_and_the_rest_is_not() {
    let th = Theme::default();
    let c = commit("abc1234", "feat(web): add a dark mode", "Ana", HOUR, 1);
    let row = log_row(&c, None, 60, false, NOW, &th);
    assert_eq!(span_of(&row, "feat(web):").style, th.dim);
    assert_eq!(span_of(&row, "add a dark mode").style, Style::new());

    // Too narrow for more than the prefix, what shows of it is dim.
    let row = log_row(&c, None, 16, false, NOW, &th);
    assert_eq!(plain(&row).trim_end(), "  feat(web…   1h");
    assert_eq!(span_of(&row, "feat(web…").style, th.dim);

    // A merge is dim as a whole, and no subject's text changes.
    let merge = commit("abc1234", "fix: merge the fix", "Ana", HOUR, 2);
    let row = log_row(&merge, None, 60, false, NOW, &th);
    assert_eq!(span_of(&row, "fix: merge the fix").style, th.dim);
    let plain_text = plain(&log_row(&c, None, 60, false, NOW, &Theme::plain()));
    assert!(
        plain_text.contains("feat(web): add a dark mode"),
        "{plain_text:?}"
    );
}

#[test]
fn the_meter_grows_with_the_lines_and_takes_the_colour_of_the_change() {
    let th = Theme::default();
    let add = |lines| Some(stat(1, lines, 0));
    let cases = [
        (None, " ", Style::new()),
        (Some(stat(0, 0, 0)), " ", Style::new()),
        (Some(stat(2, 0, 0)), "·", th.dim),
        (add(1), "▁", th.add),
        (add(4), "▁", th.add),
        (add(5), "▂", th.add),
        (add(14), "▂", th.add),
        (add(15), "▃", th.add),
        (add(39), "▃", th.add),
        (add(40), "▄", th.add),
        (add(99), "▄", th.add),
        (add(100), "▅", th.add),
        (add(249), "▅", th.add),
        (add(250), "▆", th.add),
        (add(599), "▆", th.add),
        (add(600), "▇", th.add),
        (add(1499), "▇", th.add),
        (add(1500), "█", th.add),
        (add(usize::MAX), "█", th.add),
        (Some(stat(1, usize::MAX, usize::MAX)), "█", Style::new()),
        // Added and deleted lines both count; the colour goes to the side
        // that has at least twice the other.
        (Some(stat(1, 10, 5)), "▃", th.add),
        (Some(stat(1, 5, 10)), "▃", th.del),
        (Some(stat(1, 6, 4)), "▂", Style::new()),
        (Some(stat(1, 0, 3)), "▁", th.del),
    ];
    let c = commit("abc1234", "Change things", "Ana", HOUR, 1);
    for (size, bar, style) in cases {
        for width in [24, 60] {
            // The meter is the cell before a space and the age.
            let row = log_row(&c, size, width, false, NOW, &th);
            assert_eq!(
                cell(&row, width - 6),
                (bar.to_owned(), style),
                "{size:?} at {width}"
            );
        }
    }
    // Narrower rows give the meter's cell to the subject.
    let row = log_row(&c, add(3), 23, false, NOW, &th);
    assert!(!plain(&row).contains('▁'), "{:?}", plain(&row));
}

#[test]
fn the_numbers_have_their_colours_and_columns() {
    let th = Theme::default();
    let c = commit("abc1234", "Change things", "Ana", HOUR, 1);
    let row = log_row(&c, Some(stat(3, 1389, 691)), 80, false, NOW, &th);
    assert_eq!(span_of(&row, "+1389").style, th.add);
    assert_eq!(span_of(&row, "−691").style, th.del);
    assert!(
        plain(&row).ends_with(" █ +1389  −691   1h"),
        "{:?}",
        plain(&row)
    );

    // Each count has a column of its own, blank when it is zero or not
    // known, so the rest of the row stays where it is.
    for (size, want) in [
        (Some(stat(1, 0, 7)), " ▂          −7   1h"),
        (Some(stat(1, 12, 0)), " ▂   +12         1h"),
        (Some(stat(1, 0, 0)), " ·               1h"),
        (Some(stat(1, 1_234_567, 99_999)), " █ +1.2M  −99k   1h"),
    ] {
        let row = log_row(&c, size, 80, false, NOW, &th);
        assert!(plain(&row).ends_with(want), "{size:?}: {:?}", plain(&row));
    }
    let unknown = log_row(&c, None, 80, false, NOW, &th);
    assert_eq!(plain(&unknown).replace(' ', ""), "abc1234Changethings1h");
    // Below the tier there are no numbers.
    let row = log_row(&c, Some(stat(3, 1389, 691)), 71, false, NOW, &th);
    assert!(!plain(&row).contains("1389"), "{:?}", plain(&row));
}

#[test]
fn large_counts_are_compact() {
    let cases = [
        (0, "0"),
        (9999, "9999"),
        (10_000, "10k"),
        (12_345, "12k"),
        (999_999, "999k"),
        (1_000_000, "1.0M"),
        (1_234_567, "1.2M"),
        (9_999_999, "9.9M"),
        (12_345_678, "12M"),
        (999_999_999, "999M"),
        (1_500_000_000, "1.5G"),
        (usize::MAX, "18E"),
    ];
    for (n, want) in cases {
        assert_eq!(compact(n), want, "{n}");
        assert!(width(&compact(n)) <= 4, "{n}");
    }
}

#[test]
fn a_group_row_fills_the_width_in_the_shape_of_a_hunk_header() {
    let th = Theme::default();
    let row = group_row("Today", 20, &th);
    assert_eq!(plain(&row), "┄ Today ┄┄┄┄┄┄┄┄┄┄┄┄");
    assert_eq!(span_of(&row, "Today").style, th.group);
    assert_eq!(row.spans[0].style, th.dim);
    assert_eq!(row.spans[2].style, th.dim);
    for width in 0..=40 {
        for label in ["Today", "Wed 30 Sep", "November 2026"] {
            let row = group_row(label, width, &th);
            assert_eq!(
                line_width(&row),
                width,
                "{label} at {width}: {:?}",
                plain(&row)
            );
        }
    }
}

/// New Zealand, whose midnight is far from UTC's and which changes its
/// clocks in the southern spring.
fn new_zealand() -> TimeZone {
    TimeZone::posix("NZST-12NZDT,M9.5.0,M4.1.0/3").unwrap()
}

/// Seconds since the epoch of a time on the clocks of `tz`.
fn local(tz: &TimeZone, when: DateTime) -> i64 {
    tz.to_zoned_datetime(when).unwrap().timestamp().as_second()
}

#[test]
fn commits_are_grouped_by_the_day_in_the_time_zone() {
    let tz = new_zealand();
    // Just after midnight on Monday 7 December.
    let now = local(&tz, date(2026, 12, 7).at(0, 30, 0, 0));
    let calendar = Calendar::new(now, &tz);
    let label = |y, m, d, h, min| {
        calendar
            .group(local(&tz, date(y, m, d).at(h, min, 0, 0)))
            .label()
    };
    let cases = [
        (label(2026, 12, 7, 0, 0), "Today"),
        (label(2026, 12, 6, 23, 59), "Yesterday"),
        (label(2026, 12, 6, 0, 0), "Yesterday"),
        (label(2026, 12, 5, 23, 59), "Sat 5 Dec"),
        (label(2026, 12, 1, 0, 0), "Tue 1 Dec"),
        (label(2026, 11, 30, 23, 59), "November 2026"),
        (label(2026, 11, 1, 0, 0), "November 2026"),
        (label(2025, 11, 30, 12, 0), "November 2025"),
        // A commit from later than now is on a day of its own.
        (label(2026, 12, 8, 9, 0), "Tue 8 Dec"),
        (label(2027, 3, 1, 9, 0), "Mon 1 Mar"),
    ];
    for (got, want) in cases {
        assert_eq!(got, want);
    }
    // The same moment falls on another day in UTC, where it is still
    // Sunday.
    let sunday_afternoon = local(&tz, date(2026, 12, 6).at(14, 0, 0, 0));
    assert_eq!(calendar.group(sunday_afternoon), DateGroup::Yesterday);
    let utc = TimeZone::UTC;
    let utc = Calendar::new(now, &utc);
    assert_eq!(utc.group(sunday_afternoon), DateGroup::Today);
}

#[test]
fn groups_across_the_turn_of_a_year() {
    let tz = new_zealand();
    // Saturday 2 January 2027, at noon.
    let now = local(&tz, date(2027, 1, 2).at(12, 0, 0, 0));
    let calendar = Calendar::new(now, &tz);
    let group = |y, m, d| calendar.group(local(&tz, date(y, m, d).at(12, 0, 0, 0)));
    assert_eq!(group(2027, 1, 1), DateGroup::Yesterday);
    assert_eq!(group(2026, 12, 31).label(), "Thu 31 Dec");
    assert_eq!(group(2026, 12, 27).label(), "Sun 27 Dec");
    assert_eq!(group(2026, 12, 26).label(), "December 2026");
    assert_eq!(group(2026, 12, 1), group(2026, 12, 26));
    assert_ne!(group(2025, 12, 26), group(2026, 12, 26));
    assert_eq!(group(2025, 12, 26).label(), "December 2025");
}

#[test]
fn dates_out_of_range_do_not_panic() {
    let tz = new_zealand();
    for now in [i64::MIN, -1, 0, NOW, i64::MAX] {
        let calendar = Calendar::new(now, &tz);
        for time in [i64::MIN, 0, NOW, i64::MAX] {
            let group = calendar.group(time);
            assert!(!group.label().is_empty(), "{time} at {now}");
        }
    }
    let calendar = Calendar::new(NOW, &tz);
    assert_eq!(calendar.group(i64::MAX).label(), "Unknown date");
}

/// Draws the rows of the log that hold repository text and checks the rule
/// that nothing is wider than the window.
pub(super) fn check_rows(commit: &Commit, w: usize) {
    let th = Theme::default();
    let sizes = [
        None,
        Some(Stat::default()),
        Some(stat(1, 0, 0)),
        Some(stat(7, 12_345, 99)),
        Some(stat(usize::MAX, usize::MAX, usize::MAX)),
    ];
    for selected in [false, true] {
        for size in sizes {
            let row = log_row(commit, size, w, selected, NOW, &th);
            assert_eq!(line_width(&row), w, "log row: {:?}", plain(&row));
            assert_inert("log row", &plain(&row));
        }
        let row = dirty_row(3, w, selected, &th);
        assert_eq!(line_width(&row), w, "dirty row: {:?}", plain(&row));
    }
    for label in [
        DateGroup::Today.label(),
        DateGroup::Day(date(2026, 9, 30)).label(),
        DateGroup::Unknown.label(),
    ] {
        let row = group_row(&label, w, &th);
        assert_eq!(line_width(&row), w, "group row: {:?}", plain(&row));
    }
}
