//! What the snapshots and properties of both screens share, and the tests
//! of the helpers in this module. `tests/` holds the tests by screen.

mod diff;
mod log;

use std::path::PathBuf;

use proptest::prelude::*;
use unicode_segmentation::UnicodeSegmentation;

use super::text::{cut, wrap};
use super::*;
use crate::git::{Commit, Diff, Ref, RefKind};

/// 2026-06-15T12:00:00Z, the moment the snapshots were taken.
const NOW: i64 = 1_781_524_800;
const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// Text that is hard to measure or dangerous to print: every piece has
/// either broken a width calculation somewhere or would steer a terminal.
/// The properties below run on each of them on every `cargo test`. Bytes
/// that are not UTF-8 appear as git hands them over, already replaced.
const NASTY: &[&str] = &[
    "plain ASCII text, long enough to need cutting at most widths",
    "日本語のテキストを追加しました",
    // One cluster of three code points, two cells.
    "1\u{fe0f}\u{20e3} keycap, #\u{fe0f}\u{20e3} another",
    // Joiners, variation selectors, a lone regional indicator.
    "👨\u{200d}👩\u{200d}👧 family 🏳\u{fe0f}\u{200d}🌈 flag 🇯🇵 🇦 ☺\u{fe0f} ☺",
    "é\u{302} combining กำ ｗide 가",
    "\ttabs\tand   runs   of   spaces   ",
    " leading space",
    "-leading-dash-and-no-spaces-at-all-for-a-long-while",
    "\x1b[31mred\x1b[0m \x1b]0;title\x07 \u{fffd}31m",
    "safe\u{202e}evil \u{2066}isolate\u{2069} \u{200e}\u{200f}",
    "line\u{2028}separator\u{2029} zero\u{200b}width soft\u{ad}hyphen",
    "nul\0 del\x7f cr\r invalid\u{fffd}\u{fffd}",
    "",
];

fn testdata(name: &str) -> PathBuf {
    [
        env!("CARGO_MANIFEST_DIR"),
        "src",
        "render",
        "testdata",
        name,
    ]
    .iter()
    .collect()
}

/// Compares `got` with a file in testdata, or rewrites the file when the
/// tests run with UPDATE_GOLDEN=1.
fn golden(name: &str, got: &str) {
    let path = testdata(name);
    if std::env::var_os("UPDATE_GOLDEN").is_some_and(|v| v == "1") {
        std::fs::write(&path, got).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "{}: {e} (run with UPDATE_GOLDEN=1 to create it)",
            path.display()
        )
    });
    assert_eq!(got, want, "{name} differs from the golden file");
}

/// Asserts that a row could not steer the terminal.
fn assert_inert(what: &str, text: &str) {
    if let Some(c) = text.chars().find(|&c| c.is_control() || is_bidi_control(c)) {
        panic!("{what} lets {c:?} through: {text:?}");
    }
}

fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

#[test]
fn clip_cuts_a_row_and_drops_what_lies_right_of_the_cut() {
    let row = || Line::from(vec![Span::raw("abc"), Span::raw("日本"), Span::raw("x")]);
    let cases = [
        (10, "abc日本x"),
        (8, "abc日本x"),
        (7, "abc日本"),
        // Half a wide character is no character, and the "x" that would
        // fit after it must not move left into its place.
        (4, "abc"),
        (5, "abc日"),
        (0, ""),
    ];
    for (w, want) in cases {
        let got = clip(row(), w);
        assert_eq!(plain(&got), want, "clip at {w}");
        assert!(line_width(&got) <= w);
    }
}

#[test]
fn fit_shortens_the_spans_on_the_right_first() {
    let spans = || vec![Span::raw("hello"), Span::raw("world")];
    let cases = [
        (10, "helloworld"),
        (7, "hellow…"),
        (6, "hello…"),
        (3, "he…"),
        (0, ""),
    ];
    for (w, want) in cases {
        let got = Line::from(fit(spans(), w));
        assert_eq!(plain(&got), want, "fit at {w}");
    }
}

/// Asserts the promises the text helpers make for any input.
fn check_text(s: &str) {
    let c = clean(s);
    assert_inert("clean", &c);
    assert_eq!(clean(&c), c, "clean is not stable for {s:?}");

    // A cluster wider than a row cannot fit it, so widths below the widest
    // cluster carry no promise; for ordinary text that means below 2.
    let widest = c.graphemes(true).map(width).max().unwrap_or(0).max(2);
    for w in widest..=40 {
        let fits = |what: &str, row: &str, limit: usize| {
            assert!(
                width(row) <= limit,
                "{what} at {w} is {} cells, wider than {limit}: {row:?}",
                width(row)
            );
        };
        fits("truncate", &truncate(&c, w), w);
        fits("truncate_left", &truncate_left(&c, w), w);
        fits("cut", &cut(&c, w / 3, w), w);
        let rest = w.saturating_sub(2).max(widest);
        for prose in [false, true] {
            let rows = wrap(&c, w, rest, prose);
            assert_eq!(rows.concat(), *c, "wrap({c:?}, {w}) lost text");
            for (i, row) in rows.iter().enumerate() {
                fits("wrapped row", row, if i == 0 { w } else { rest });
            }
        }
    }

    let got = trim_last(&c);
    assert!(
        c.starts_with(got) && (c.is_empty() || got != c),
        "trim_last({c:?}) = {got:?}"
    );
}

/// Draws everything that holds repository text and checks the rule that
/// nothing is wider than the window.
fn check_rows(a: &str, b: &str, c: &str, w: usize) {
    let commit = Commit {
        short: "abc1234".to_owned(),
        subject: a.to_owned(),
        author: b.to_owned(),
        time: NOW,
        parents: 1,
        refs: vec![
            Ref::new(RefKind::Head, c),
            Ref::new(RefKind::Tag, a),
            Ref::new(RefKind::Remote, b),
        ],
        ..Commit::default()
    };
    log::check_rows(&commit, w);
    diff::check_rows(commit, a, b, c, w);
}

#[test]
fn nasty_text_keeps_the_promises_of_the_text_helpers() {
    for s in NASTY {
        check_text(s);
    }
}

#[test]
fn rows_of_nasty_text_fit_the_window() {
    for (i, a) in NASTY.iter().enumerate() {
        let b = NASTY[(i + 1) % NASTY.len()];
        let c = NASTY[(i + 2) % NASTY.len()];
        for w in [8, 9, 17, 28, 40, 41, 60, 100, 130] {
            check_rows(a, b, c, w);
        }
    }
}

/// Arbitrary text, with pieces of the nasty list mixed in so the rare
/// clusters turn up more often than chance would have them.
fn text() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        proptest::sample::select(NASTY).prop_map(str::to_owned),
        any::<String>(),
    ];
    proptest::collection::vec(piece, 0..4).prop_map(|pieces| pieces.concat())
}

proptest! {
    #[test]
    fn any_text_keeps_the_promises_of_the_text_helpers(s in text()) {
        check_text(&s);
    }

    #[test]
    fn rows_of_any_text_fit_the_window(a in text(), b in text(), c in text(), w in 8usize..=130) {
        check_rows(&a, &b, &c, w);
    }
}
