use super::*;

#[test]
fn wrap_splits_text_into_rows_that_join_to_the_input() {
    let cases: &[(&str, &str, usize, usize, &[&str])] = &[
        ("fits", "short", 10, 8, &["short"]),
        ("exact fit", "0123456789", 10, 8, &["0123456789"]),
        ("empty", "", 10, 8, &[""]),
        (
            "breaks inside a word when there is no space",
            "abcdefghijklmnop",
            10,
            4,
            &["abcdefghij", "klmn", "op"],
        ),
        (
            "breaks after a space near the end of the row",
            "call(alpha, beta)",
            14,
            12,
            &["call(alpha, ", "beta)"],
        ),
        (
            "ignores a space early in the row",
            "a bcdefghijklmnop",
            10,
            10,
            &["a bcdefghi", "jklmnop"],
        ),
        (
            "keeps leading indentation",
            "        deep := 1",
            12,
            10,
            &["        deep", " := 1"],
        ),
        (
            "counts wide characters as two cells",
            "日本語のテキスト",
            6,
            4,
            &["日本語", "のテ", "キス", "ト"],
        ),
        (
            "never splits a combining sequence",
            "e\u{301}e\u{301}e\u{301}",
            2,
            2,
            &["e\u{301}e\u{301}", "e\u{301}"],
        ),
        (
            "a wide character in a one-cell row still makes progress",
            "日本",
            1,
            1,
            &["日", "本"],
        ),
    ];
    for &(name, input, first, rest, want) in cases {
        let got = wrap(input, first, rest, false);
        assert_eq!(got, want, "{name}: wrap({input:?}, {first}, {rest})");
        assert_eq!(got.concat(), input, "{name}: rows lose text");
    }
}

#[test]
fn wrapped_rows_fit_their_width() {
    let inputs = [
        "word ".repeat(40),
        "x".repeat(200),
        format!(
            "mixed 日本語 text with 🎉 emoji and   runs   of   spaces {}",
            "ü".repeat(50)
        ),
        "🎉".repeat(30),
    ];
    for input in &inputs {
        for first in 2..=40 {
            let rows = wrap(input, first, first - 1, first % 2 == 0);
            for (i, row) in rows.iter().enumerate() {
                let limit = if i == 0 { first } else { first - 1 };
                assert!(
                    width(row) <= limit || limit < 2,
                    "wrap({input:?}, {first}) row {i} is {} cells: {row:?}",
                    width(row)
                );
            }
            assert_eq!(rows.concat(), *input, "wrap({input:?}, {first}) lost text");
        }
    }
}

#[test]
fn clean_makes_untrusted_text_safe_to_print() {
    let cases = [
        ("plain text is untouched", "x := 1 // ok", "x := 1 // ok"),
        ("tab at the start", "\tx", "    x"),
        ("tab stops depend on the column", "ab\tc\td", "ab  c   d"),
        ("tab after a wide character", "日\tx", "日  x"),
        ("trailing carriage return", "line\r", "line"),
        ("inner carriage return shows", "a\rb", "a␍b"),
        ("escape sequence is defused", "\x1b[31mred", "␛[31mred"),
        ("delete and C1 controls", "a\x7fb\u{9b}c", "a␡b�c"),
        ("bidi override shows", "safe\u{202e}evil", "safe�evil"),
        // Invalid bytes arrive already replaced from the git boundary.
        ("invalid UTF-8", "a\u{fffd}b", "a�b"),
        (
            "non-ASCII text is kept",
            "héllo 日本語 🎉",
            "héllo 日本語 🎉",
        ),
        (
            "line and paragraph separators",
            "a\u{2028}b\u{2029}c",
            "a�b�c",
        ),
    ];
    for (name, input, want) in cases {
        assert_eq!(clean(input), want, "{name}: clean({input:?})");
    }
}

#[test]
fn cut_shows_a_window_of_a_line() {
    let cases = [
        ("fits", "hello", 0, 10, "hello"),
        ("exact fit", "hello", 0, 5, "hello"),
        ("cut on the right", "hello world", 0, 8, "hello w…"),
        ("panned", "hello world", 6, 10, "world"),
        ("panned and cut", "hello world again", 6, 8, "world a…"),
        ("panned past the end", "hello", 9, 5, ""),
        (
            "wide character across the left edge",
            "日本語",
            1,
            10,
            " 本語",
        ),
        (
            "wide character across the right edge",
            "ab日本",
            0,
            3,
            "ab…",
        ),
        ("no room", "hello", 0, 0, ""),
    ];
    for (name, input, off, w, want) in cases {
        let got = cut(input, off, w);
        assert_eq!(got, want, "{name}: cut({input:?}, {off}, {w})");
        assert!(width(&got) <= w, "{name}: {} cells", width(&got));
    }
}

#[test]
fn truncate_ends_in_an_ellipsis_within_the_width() {
    let cases = [
        ("hello", 5, "hello"),
        ("hello world", 8, "hello w…"),
        ("hello", 1, "…"),
        ("hello", 0, ""),
        ("日本語", 5, "日本…"),
        ("日本語", 4, "日…"),
        // A keycap is three code points that take two cells.
        ("ab1\u{fe0f}\u{20e3}cdefgh", 4, "ab…"),
        ("ab1\u{fe0f}\u{20e3}cdefgh", 5, "ab1\u{fe0f}\u{20e3}…"),
    ];
    for (input, w, want) in cases {
        let got = truncate(input, w);
        assert_eq!(got, want, "truncate({input:?}, {w})");
        assert!(width(&got) <= w, "truncate({input:?}, {w}) is too wide");
    }
}

#[test]
fn wrap_prose_breaks_between_words() {
    let cases: &[(&str, &str, usize, &[&str])] = &[
        (
            "between words, wherever the space is",
            "one two three four",
            10,
            &["one two", "three four"],
        ),
        (
            "a word longer than a row is split",
            "see https://example.com/long/link ok",
            12,
            &["see", "https://exam", "ple.com/long", "/link ok"],
        ),
        (
            "indentation is kept",
            "    code();",
            8,
            &["    code", "();"],
        ),
        (
            "a leading space or dash does not add a cell",
            " abcdefghijkl",
            8,
            &[" abcdefg", "hijkl"],
        ),
        ("untrusted text is cleaned", "a\x1b[2Jb", 10, &["a␛[2Jb"]),
        ("empty", "", 10, &[""]),
    ];
    for &(name, input, w, want) in cases {
        assert_eq!(
            wrap_prose(input, w),
            want,
            "{name}: wrap_prose({input:?}, {w})"
        );
    }
}

#[test]
fn trim_last_removes_one_character_as_a_reader_counts_them() {
    let cases = [
        ("", ""),
        ("abc", "ab"),
        ("añ", "a"),
        // An emoji and its skin tone go together.
        ("ok👍🏽", "ok"),
        // As do a letter and its combining accent.
        ("e\u{301}", ""),
    ];
    for (input, want) in cases {
        assert_eq!(trim_last(input), want, "trim_last({input:?})");
    }
}

#[test]
fn truncate_left_keeps_the_end_of_a_path() {
    let cases = [
        ("internal/render/diff.go", 40, "internal/render/diff.go"),
        ("internal/render/diff.go", 14, "…ender/diff.go"),
        ("internal/render/diff.go", 1, "…"),
        ("internal/render/diff.go", 0, ""),
        // The cut falls inside a wide character, which then goes too.
        ("日本語abc", 5, "…abc"),
        ("日本語abc", 6, "…語abc"),
    ];
    for (input, w, want) in cases {
        let got = truncate_left(input, w);
        assert_eq!(got, want, "truncate_left({input:?}, {w})");
        assert!(
            width(&got) <= w,
            "truncate_left({input:?}, {w}) is too wide"
        );
    }
}

#[test]
fn age_fits_in_four_characters() {
    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    let now = 1_781_524_800; // 2026-06-15T12:00:00Z
    let cases = [
        (0, "now"),
        (59, "now"),
        (MINUTE, "1m"),
        (59 * MINUTE, "59m"),
        (HOUR, "1h"),
        (23 * HOUR, "23h"),
        (DAY, "1d"),
        (13 * DAY, "13d"),
        (14 * DAY, "2w"),
        (62 * DAY, "8w"),
        (63 * DAY, "2mo"),
        (364 * DAY, "12mo"),
        (365 * DAY, "1y"),
        (3000 * DAY, "8y"),
        (-HOUR, "now"), // a clock that runs ahead
    ];
    for (ago, want) in cases {
        let got = age(now - ago, now);
        assert_eq!(got, want, "age of {ago}s ago");
        assert!(got.len() <= 4, "{got:?} is longer than the age column");
    }
}

#[test]
fn width_counts_cells_not_bytes() {
    let cases = [
        ("", 0),
        ("abc", 3),
        ("日本語", 6),
        ("e\u{301}", 1),
        ("1\u{fe0f}\u{20e3}", 2),
        ("👨\u{200d}👩\u{200d}👧", 2),
        // The buffer does not draw clusters that hold a control character.
        ("a\x1bb", 2),
        ("a\tb", 2),
    ];
    for (input, want) in cases {
        assert_eq!(width(input), want, "width({input:?})");
    }
}

#[test]
fn split_cells_divides_text_at_cells_counted_from_its_start() {
    // A name, the text, the cell it starts at, the range, and the parts.
    type Case = (
        &'static str,
        &'static str,
        usize,
        Range<usize>,
        [&'static str; 3],
    );
    let cases: &[Case] = &[
        ("inside", "hello world", 0, 6..11, ["hello ", "world", ""]),
        ("in the middle", "abcdef", 0, 2..4, ["ab", "cd", "ef"]),
        ("empty range", "abcdef", 0, 3..3, ["abc", "", "def"]),
        ("all of it", "abc", 0, 0..9, ["", "abc", ""]),
        ("before it", "abc", 10, 0..5, ["", "", "abc"]),
        ("after it", "abc", 0, 5..9, ["abc", "", ""]),
        // A row that starts further along the line, as a wrapped row does.
        (
            "counted from a later cell",
            "world",
            6,
            8..20,
            ["wo", "rld", ""],
        ),
        // A wide character goes with the cell it starts in.
        ("wide characters", "日本語", 0, 2..4, ["日", "本", "語"]),
        (
            "a range inside a wide character",
            "日本語",
            0,
            3..4,
            ["日本", "", "語"],
        ),
        (
            "combining marks",
            "e\u{301}x",
            0,
            1..2,
            ["e\u{301}", "x", ""],
        ),
    ];
    for (name, input, start, range, want) in cases {
        let got = split_cells(input, *start, range.clone());
        assert_eq!(
            &got, want,
            "{name}: split_cells({input:?}, {start}, {range:?})"
        );
        assert_eq!(got.concat(), *input, "{name}: lost text");
    }
}
