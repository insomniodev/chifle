//! Diff layouts: snapshots at several widths and settings, what a layout
//! promises at any width, and the rules for hiding files.

use std::collections::HashMap;

use jiff::tz::TimeZone;
use ratatui::style::Style;

use std::ops::Range;

use super::*;
use crate::git::{DiffLine, FileDiff, Hunk, Status, parse_patch};
use crate::render::diff::{bar, changed_cells};

fn sample_diff() -> Diff {
    let patch = std::fs::read(testdata("sample.patch")).unwrap();
    Diff {
        commit: Some(Commit {
            short: "a1b2c3d".to_owned(),
            author: "Ana Example".to_owned(),
            time: NOW - 2 * HOUR,
            refs: vec![Ref::new(RefKind::Head, "main")],
            ..Commit::default()
        }),
        message: "Wrap long lines instead of cutting them\n\n\
                  Cut lines hid the end of exactly the changes that needed reading. \
                  See https://example.com/a/very/long/link/that/cannot/be/broken/at/a/space/anywhere/in/it \
                  for the discussion."
            .to_owned(),
        files: parse_patch(&patch),
    }
}

fn layout(d: &Diff, view: &DiffView) -> Layout {
    layout_diff(d, view, &Theme::default(), &TimeZone::UTC)
}

fn wrapped(width: usize) -> DiffView {
    DiffView {
        width,
        wrap: true,
        ..DiffView::default()
    }
}

fn split(view: DiffView) -> DiffView {
    DiffView {
        side_by_side: true,
        ..view
    }
}

/// Asserts what every layout promises, whatever it contains.
fn check_layout(l: &Layout, d: &Diff, view: &DiffView) {
    let width = view.width;
    assert_eq!(l.file_start.len(), d.files.len(), "file starts");
    // Side by side, every row of code has the rule between its columns in
    // the same cell.
    if view.side_by_side && width >= SPLIT_MIN_WIDTH {
        let th = Theme::default();
        for (i, row) in l.rows.iter().enumerate() {
            if !matches!(row.kind, RowKind::Code { .. }) {
                continue;
            }
            let mut col = 0;
            let rule = row.line.spans.iter().find_map(|span| {
                let at = col;
                col += line_width(&Line::from(span.clone()));
                (span.content == "│" && span.style == th.dim).then_some(at)
            });
            assert_eq!(
                rule,
                Some((width - 1) / 2),
                "row {i} at {width}: {:?}",
                plain(&row.line)
            );
        }
    }
    for (i, row) in l.rows.iter().enumerate() {
        let text = plain(&row.line);
        assert!(
            line_width(&row.line) <= width,
            "row {i} is {} cells, wider than {width}: {text:?}",
            line_width(&row.line)
        );
        assert_inert(&format!("row {i}"), &text);
        if i > 0 {
            let prev = &l.rows[i - 1];
            assert!(row.seq >= prev.seq, "row {i}: seq goes backwards");
            assert!(row.file >= prev.file, "row {i}: file goes backwards");
        }
    }
    for (f, &start) in l.file_start.iter().enumerate() {
        let row = &l.rows[start];
        assert!(
            row.kind == RowKind::FileHeader && row.file == Some(f),
            "file_start[{f}] = row {start}, which is {row:?}"
        );
        // A header is a bar of one style across the whole width.
        let th = Theme::default();
        assert!(
            row.line.spans.len() == 1
                && row.line.spans[0].style == th.sticky
                && line_width(&row.line) == width.max(1),
            "file header {f} at {width} is not a full bar: {:?}",
            row.line
        );
    }
}

fn layout_text(l: &Layout) -> String {
    l.rows
        .iter()
        .map(|row| format!("{}|\n", plain(&row.line)))
        .collect()
}

#[test]
fn diff_layouts_match_their_snapshots() {
    let d = sample_diff();
    let cases = [
        ("diff_40.golden", wrapped(40)),
        ("diff_80.golden", wrapped(80)),
        ("diff_120.golden", wrapped(120)),
        (
            "diff_40_numbers.golden",
            DiffView {
                line_numbers: true,
                ..wrapped(40)
            },
        ),
        (
            "diff_40_nowrap.golden",
            DiffView {
                width: 40,
                ..DiffView::default()
            },
        ),
        (
            "diff_40_nowrap_panned.golden",
            DiffView {
                width: 40,
                x_offset: 16,
                line_numbers: true,
                ..DiffView::default()
            },
        ),
        (
            "diff_60_all_shown.golden",
            DiffView {
                collapse: HashMap::from([("package-lock.json".to_owned(), false)]),
                ..wrapped(60)
            },
        ),
        (
            "diff_60_first_hidden.golden",
            DiffView {
                collapse: HashMap::from([("internal/ui/diff.go".to_owned(), true)]),
                ..wrapped(60)
            },
        ),
        ("diff_80_split.golden", split(wrapped(80))),
        ("diff_120_split.golden", split(wrapped(120))),
        (
            "diff_120_split_numbers.golden",
            split(DiffView {
                line_numbers: true,
                ..wrapped(120)
            }),
        ),
        (
            "diff_120_split_nowrap_panned.golden",
            split(DiffView {
                width: 120,
                x_offset: 12,
                ..DiffView::default()
            }),
        ),
    ];
    for (name, view) in cases {
        let l = layout(&d, &view);
        check_layout(&l, &d, &view);
        golden(name, &layout_text(&l));
    }
}

#[test]
fn file_list_rows_match_their_snapshots() {
    let d = sample_diff();
    let th = Theme::default();
    let scale = ListScale::new(&d);
    for width in [40, 72, 120] {
        let rows: String = d
            .files
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let hidden = is_collapsed(&HashMap::new(), f);
                let row = file_row(f, scale, width, i == 2, hidden, &th);
                assert!(line_width(&row) <= width, "{:?}", plain(&row));
                format!("{}|\n", plain(&row))
            })
            .collect();
        golden(&format!("diff_files_{width}.golden"), &rows);
    }
}

#[test]
fn file_list_rows_are_styled_by_what_happened_to_the_file() {
    let d = sample_diff();
    let th = Theme::default();
    let scale = ListScale::new(&d);
    let row = |i: usize, selected, hidden| file_row(&d.files[i], scale, 120, selected, hidden, &th);

    // The row under the cursor is one span across the whole row, and so is
    // a hidden file's. A row is as wide as the longest path needs, however
    // wide the window: the marker and status, the path, the bar, the counts.
    let longest = "docs/a rather long directory name/new-name.md".len();
    for (line, style) in [
        (row(0, true, false), th.selected),
        (row(1, false, true), th.dim),
    ] {
        assert_eq!(line.spans.len(), 1, "{line:?}");
        assert_eq!(line.spans[0].style, style);
        assert_eq!(line_width(&line), 4 + longest + 11 + " binary".len());
    }
    assert_eq!(
        line_width(&row(0, false, false)),
        line_width(&row(0, true, false))
    );
    // The status is coloured like the lines of its kind, and so is the
    // bar, whose length follows the size of the change.
    let added = row(3, false, false);
    assert!(
        added
            .spans
            .iter()
            .any(|s| s.content == "+" && s.style == th.add)
    );
    let deleted = row(4, false, false);
    assert!(
        deleted
            .spans
            .iter()
            .any(|s| s.content == "−" && s.style == th.del)
    );
    // Two lines of the ten of the largest file.
    assert!(
        deleted
            .spans
            .iter()
            .any(|s| s.content == "--" && s.style == th.del)
    );
    let largest = row(0, false, false);
    let cells: usize = largest
        .spans
        .iter()
        .filter(|s| s.content.chars().all(|c| c == '+' || c == '-'))
        .filter(|s| s.style == th.add || s.style == th.del)
        .map(|s| s.content.len())
        .sum();
    assert_eq!(cells, 10, "{:?}", plain(&largest));
    let binary = row(3, false, false);
    assert!(
        binary
            .spans
            .iter()
            .any(|s| s.content == " binary" && s.style == th.dim)
    );
}

#[test]
fn file_list_bars_scale_to_the_largest_file() {
    // (added, deleted, largest) -> (plus cells, minus cells)
    let cases = [
        ((0, 0, 10), (0, 0)),
        ((10, 0, 10), (10, 0)),
        ((5, 5, 10), (5, 5)),
        ((1, 0, 1000), (1, 0)),
        ((0, 1, 1000), (0, 1)),
        ((1, 1, 1000), (1, 0)),
        ((1, 99, 100), (1, 9)),
        ((99, 1, 100), (9, 1)),
        ((500, 0, 1000), (5, 0)),
    ];
    for ((added, deleted, largest), want) in cases {
        assert_eq!(
            bar(added, deleted, largest),
            want,
            "bar({added}, {deleted}, {largest})"
        );
    }
}

/// The views the width properties lay a diff out in.
fn views(width: usize) -> [DiffView; 6] {
    let unwrapped = DiffView {
        width,
        x_offset: 5,
        line_numbers: true,
        ..DiffView::default()
    };
    let numbers = DiffView {
        line_numbers: true,
        ..wrapped(width)
    };
    [
        wrapped(width),
        numbers.clone(),
        unwrapped.clone(),
        split(wrapped(width)),
        split(numbers),
        split(unwrapped),
    ]
}

#[test]
fn a_diff_layout_fits_any_width() {
    let d = sample_diff();
    for width in 0..=130 {
        for view in views(width) {
            // Below a handful of cells a wide character cannot fit at all;
            // there the only promise is not to hang or panic.
            let l = layout(&d, &view);
            if width >= 8 {
                check_layout(&l, &d, &view);
            }
        }
    }
}

#[test]
fn a_diff_without_files_says_so() {
    let l = layout(&Diff::default(), &wrapped(40));
    assert_eq!(layout_text(&l), "No changes|\n");
}

#[test]
fn uncommitted_changes_start_with_the_first_file() {
    let d = Diff {
        commit: None,
        message: String::new(),
        ..sample_diff()
    };
    let l = layout(&d, &wrapped(40));
    check_layout(&l, &d, &wrapped(40));
    assert_eq!(l.file_start[0], 0);
}

#[test]
fn rows_are_found_again_after_a_relayout() {
    let d = sample_diff();
    let narrow = layout(&d, &wrapped(40));
    let wide = layout(&d, &wrapped(120));

    // The same source line is found again after the width changes.
    let row = narrow.row_at_line(0, LineRef::New(50));
    assert_eq!(narrow.rows[row].kind.line_ref(), Some(LineRef::New(50)));
    let again = wide.row_at_seq(narrow.rows[row].seq);
    assert_eq!(wide.rows[again].kind.line_ref(), Some(LineRef::New(50)));
    assert_eq!(wide.rows[again].file, Some(0));
    assert_eq!(
        plain(&wide.rows[again].line),
        "+         名前 := \"日本語のテキスト 🎉\""
    );

    // A line past the end of a file's hunks falls back to its header, as
    // does a file with nothing to show.
    assert_eq!(
        narrow.row_at_line(0, LineRef::New(9999)),
        narrow.file_start[0]
    );
    assert_eq!(narrow.row_at_line(7, LineRef::New(1)), 0);

    // A deleted line is found by its number in the old file, and the added
    // line that replaced it by its number in the new one, though they sit
    // at the same place.
    let del = plain(&narrow.rows[narrow.row_at_line(0, LineRef::Old(48))].line);
    assert!(
        del.starts_with("-         line = truncate"),
        "old line 48 = {del:?}"
    );
    let add = plain(&narrow.rows[narrow.row_at_line(0, LineRef::New(48))].line);
    assert!(
        add.starts_with("+         line = wrap"),
        "new line 48 = {add:?}"
    );

    assert_eq!(narrow.row_at_seq(1 << 30), narrow.rows.len() - 1);
}

fn file(
    old: Option<&str>,
    new: Option<&str>,
    status: Status,
    added: usize,
    deleted: usize,
) -> FileDiff {
    FileDiff {
        old_name: old.map(str::to_owned),
        new_name: new.map(str::to_owned),
        status,
        added,
        deleted,
        hunks: vec![Hunk::default()],
        ..FileDiff::default()
    }
}

#[test]
fn large_and_generated_files_start_collapsed() {
    let big = file(None, Some("big.go"), Status::Modified, 300, 1);
    let edge = file(None, Some("edge.go"), Status::Modified, 300, 0);
    let lock = file(None, Some("web/package-lock.json"), Status::Modified, 1, 0);
    let gone = file(Some("go.sum"), None, Status::Deleted, 0, 2);
    for (f, want) in [(&big, true), (&edge, false), (&lock, true), (&gone, true)] {
        assert_eq!(
            default_collapsed(f),
            want,
            "default_collapsed({})",
            f.name()
        );
    }

    // A few lines can still be megabytes, as in a minified file.
    let minified = FileDiff {
        hunks: vec![Hunk {
            lines: vec![DiffLine::Add("x".repeat((256 << 10) + 1))],
            ..Hunk::default()
        }],
        ..file(None, Some("app.min.js"), Status::Modified, 1, 0)
    };
    assert!(default_collapsed(&minified), "one enormous line");

    let overrides = HashMap::from([("big.go".to_owned(), false), ("edge.go".to_owned(), true)]);
    assert!(!is_collapsed(&overrides, &big));
    assert!(is_collapsed(&overrides, &edge));
    assert!(is_collapsed(&overrides, &lock));

    let binary = FileDiff {
        binary: true,
        ..FileDiff::default()
    };
    assert!(!can_collapse(&binary), "a file without hunks");
}

/// Lays out a diff in which every piece of text comes from the repository,
/// and checks the rule that nothing is wider than the window.
pub(super) fn check_rows(commit: Commit, a: &str, b: &str, c: &str, w: usize) {
    let th = Theme::default();
    let d = Diff {
        message: format!("{a}\n\n{b}\n{c}"),
        files: vec![
            FileDiff {
                mode_change: Some("100644 → 100755".to_owned()),
                hunks: vec![Hunk {
                    old_start: 99998,
                    new_start: 7,
                    section: c.to_owned(),
                    lines: vec![
                        DiffLine::Context(a.to_owned()),
                        DiffLine::Del(b.to_owned()),
                        DiffLine::Add(c.to_owned()),
                        DiffLine::NoNewline,
                        // Alike enough that what changed between them is
                        // set apart.
                        DiffLine::Del(format!("{a} {b} {a}")),
                        DiffLine::Add(format!("{a} {c} {a}")),
                    ],
                }],
                ..file(Some(b), Some(a), Status::Renamed, 12345, 678)
            },
            FileDiff {
                note: Some("untracked, too large to show"),
                hunks: Vec::new(),
                ..file(Some(c), None, Status::Deleted, 0, 0)
            },
            FileDiff {
                binary: true,
                hunks: Vec::new(),
                ..file(None, Some(b), Status::Added, 0, 0)
            },
        ],
        commit: Some(commit),
    };
    for f in &d.files {
        let title = file_title(f, w, &th);
        assert!(line_width(&title) <= w, "file title: {:?}", plain(&title));
        assert_inert("file title", &plain(&title));
    }
    let scale = ListScale::new(&d);
    for (i, f) in d.files.iter().enumerate() {
        let row = file_row(f, scale, w, i == 0, i == 1, &th);
        assert!(line_width(&row) <= w, "file row: {:?}", plain(&row));
        assert_inert("file row", &plain(&row));
    }
    for view in views(w) {
        check_layout(&layout(&d, &view), &d, &view);
    }
}

/// The text of a row's spans in one style.
fn in_style(rows: &[&DiffRow], style: Style) -> String {
    let spans = rows.iter().flat_map(|row| &row.line.spans);
    spans
        .filter(|span| span.style == style)
        .map(|span| span.content.as_ref())
        .collect()
}

/// The rows of a layout that show a line of code with these numbers.
fn rows_of(l: &Layout, old: Option<u32>, new: Option<u32>) -> Vec<&DiffRow> {
    let rows = l.rows.iter().filter(|row| row.file == Some(0));
    let rows: Vec<_> = rows
        .filter(|row| row.kind == RowKind::Code { old, new })
        .collect();
    assert!(!rows.is_empty(), "no row shows old {old:?} and new {new:?}");
    rows
}

#[test]
fn the_part_of_an_edited_line_that_changed_is_set_apart_as_it_wraps() {
    let th = Theme::default();
    let d = sample_diff();
    let l = layout(&d, &wrapped(40));
    // The second deleted and the second added line of the second hunk pair
    // up. What changed between them wraps over several rows.
    let old = rows_of(&l, Some(82), None);
    let new = rows_of(&l, None, Some(84));
    assert!(old.len() > 2 && new.len() > 2, "short rows");
    assert_eq!(
        in_style(&old, th.del_emph),
        "insertions(+), %d deletions(-)"
    );
    assert_eq!(in_style(&new, th.add_emph), "lines added, %d lines deleted");
    // The continuation marker and indentation keep their own style.
    for row in old.iter().skip(1).chain(new.iter().skip(1)) {
        let first = &row.line.spans[0];
        assert!(
            first.content.ends_with("↪ ") && first.style == th.dim,
            "{row:?}"
        );
    }
    // The first pair changed one word.
    assert_eq!(in_style(&rows_of(&l, Some(81), None), th.del_emph), "name");
    assert_eq!(in_style(&rows_of(&l, None, Some(83)), th.add_emph), "path");
}

#[test]
fn the_changed_part_is_set_apart_when_panned_and_side_by_side() {
    let th = Theme::default();
    let d = sample_diff();

    // Panned past the start of the change, which runs on past the right
    // edge.
    let view = DiffView {
        width: 40,
        x_offset: 49,
        ..DiffView::default()
    };
    let l = layout(&d, &view);
    let old = rows_of(&l, Some(82), None);
    assert_eq!(
        plain(&old[0].line),
        "- rtions(+), %d deletions(-)\", len(file…"
    );
    assert_eq!(in_style(&old, th.del_emph), "rtions(+), %d deletions(-)");
    assert_eq!(
        in_style(&rows_of(&l, None, Some(84)), th.add_emph),
        "s added, %d lines deleted"
    );

    // Side by side, each of the pair has its part in its own column, and
    // with line numbers too.
    for view in [
        split(wrapped(80)),
        split(DiffView {
            line_numbers: true,
            ..wrapped(120)
        }),
    ] {
        let l = layout(&d, &view);
        let pair = rows_of(&l, Some(82), Some(84));
        assert_eq!(
            in_style(&pair, th.del_emph),
            "insertions(+), %d deletions(-)"
        );
        assert_eq!(
            in_style(&pair, th.add_emph),
            "lines added, %d lines deleted"
        );
        let pair = rows_of(&l, Some(81), Some(83));
        assert_eq!(in_style(&pair, th.del_emph), "name");
        assert_eq!(in_style(&pair, th.add_emph), "path");
    }
}

#[test]
fn a_wide_character_across_the_left_edge_keeps_the_style_of_its_part() {
    let th = Theme::default();
    let d = Diff {
        files: vec![FileDiff {
            hunks: vec![Hunk {
                old_start: 1,
                new_start: 1,
                lines: vec![
                    DiffLine::Del("let name = 日本語 + suffix".to_owned()),
                    DiffLine::Add("let name = 中国語 + suffix".to_owned()),
                ],
                ..Hunk::default()
            }],
            ..file(None, Some("a.rs"), Status::Modified, 1, 1)
        }],
        ..Diff::default()
    };
    // The change starts at cell 11, and the window at cell 12, half way
    // into 日. The window is four cells wide, so 語 gives way to the
    // ellipsis, which stands in for changed text.
    let view = DiffView {
        width: 6,
        x_offset: 12,
        ..DiffView::default()
    };
    let l = layout(&d, &view);
    let old = rows_of(&l, Some(1), None);
    assert_eq!(plain(&old[0].line), "-  本…");
    assert_eq!(in_style(&old, th.del_emph), " 本…");
    assert_eq!(in_style(&rows_of(&l, None, Some(1)), th.add_emph), " 国…");
}

#[test]
fn unlike_and_unpaired_lines_are_not_set_apart() {
    let th = Theme::default();
    let d = sample_diff();
    for view in [wrapped(40), split(wrapped(120))] {
        let l = layout(&d, &view);
        let emphasized =
            |rows: &[&DiffRow]| in_style(rows, th.del_emph) + &in_style(rows, th.add_emph);
        // "line = truncate(line, w)" became a line that has little else in
        // common with it, and two lines were added after it.
        let (pair, extra) = if view.side_by_side {
            (rows_of(&l, Some(48), Some(48)), rows_of(&l, None, Some(49)))
        } else {
            let mut pair = rows_of(&l, Some(48), None);
            pair.extend(rows_of(&l, None, Some(48)));
            (pair, rows_of(&l, None, Some(49)))
        };
        assert_eq!(emphasized(&pair), "", "{view:?}");
        assert_eq!(emphasized(&extra), "", "{view:?}");
    }

    // Without a theme nothing is styled at all.
    let l = layout_diff(&d, &split(wrapped(120)), &Theme::plain(), &TimeZone::UTC);
    let spans = l.rows.iter().flat_map(|row| &row.line.spans);
    assert!(spans.clone().all(|span| span.style == Style::new()));
    let l = layout_diff(&d, &wrapped(40), &Theme::plain(), &TimeZone::UTC);
    let spans = l.rows.iter().flat_map(|row| &row.line.spans);
    assert!(spans.clone().all(|span| span.style == Style::new()));
}

#[test]
fn changed_parts_are_found_between_common_beginnings_and_ends() {
    type Changed = Option<(Range<usize>, Range<usize>)>;
    let cases: &[(&str, &str, Changed)] = &[
        ("old tail", "new tail", Some((0..3, 0..3))),
        // A pure insertion leaves nothing changed on the other side.
        ("call(a)", "call(a, b)", Some((6..6, 6..9))),
        // Words are compared whole: "name" is not "names" with an s.
        ("self.name", "self.names", Some((5..9, 5..10))),
        // Too little in common.
        ("let a = b", "return c(d)", None),
        // Only whitespace in common is nothing in common.
        ("a b", "c d", None),
        ("same", "same", Some((4..4, 4..4))),
        ("", "", None),
        // The ends do not overlap, though both lines are all "a".
        ("a a", "a a a", Some((3..3, 3..5))),
        ("日本 x", "日本 y", Some((5..6, 5..6))),
    ];
    for (old, new, want) in cases {
        assert_eq!(&changed_cells(old, new), want, "{old:?} -> {new:?}");
    }
}

#[test]
fn the_two_layouts_find_each_others_rows() {
    let d = sample_diff();
    let shown = HashMap::from([("package-lock.json".to_owned(), false)]);
    let views = [
        wrapped(80),
        DiffView {
            line_numbers: true,
            ..wrapped(120)
        },
        DiffView {
            width: 100,
            ..DiffView::default()
        },
    ];
    for view in views {
        let view = DiffView {
            collapse: shown.clone(),
            ..view
        };
        let unified = layout(&d, &view);
        let sides = layout(&d, &split(view.clone()));
        check_layout(&sides, &d, &split(view.clone()));

        // A row side by side has the number of the line the unified layout
        // shows at that number: its deleted line when it has one.
        for row in &sides.rows {
            let other = &unified.rows[unified.row_at_seq(row.seq)];
            assert_eq!(other.file, row.file, "{row:?}");
            match (row.kind, other.kind) {
                (RowKind::Code { old: Some(o), .. }, RowKind::Code { old, .. }) => {
                    assert_eq!(old, Some(o), "{row:?} found {other:?}");
                }
                (RowKind::Code { new, .. }, RowKind::Code { new: n, .. }) => {
                    assert_eq!(new, n, "{row:?} found {other:?}");
                }
                (kind, other_kind) => assert_eq!(kind, other_kind),
            }
        }

        // Every line of the unified layout is found side by side by its
        // number.
        for row in &unified.rows {
            let (Some(file), Some(line)) = (row.file, row.kind.line_ref()) else {
                continue;
            };
            let found = &sides.rows[sides.row_at_line(file, line)];
            let RowKind::Code { old, new } = found.kind else {
                panic!("{line:?} found {found:?}");
            };
            match line {
                LineRef::Old(n) => assert_eq!(old, Some(n)),
                LineRef::New(n) => assert_eq!(new, Some(n)),
            }
        }
        // After the last line, both are numbered alike.
        assert_eq!(
            unified.rows.last().map(|row| row.seq),
            sides.rows.last().map(|row| row.seq)
        );
    }
}
