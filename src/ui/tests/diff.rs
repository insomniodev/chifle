//! The diff screen: loading, reading, reloading, stepping between commits.

use super::*;
use crate::git::DiffLine;
use crate::render::SPLIT_MIN_WIDTH;
use crate::ui::diff::AUTO_SPLIT_WIDTH;

#[test]
fn a_diff_opens_and_reads_file_by_file() {
    let mut ui = open_first(loaded(5));
    assert_eq!(
        ui.rows(),
        [
            "0000001 · 1h · Ana Example",
            "3 files +6 −2",
            "Commit number 1",
            "",
            "A body.",
            "",
            "Ana Example · Mon 15 Jun 2026 11:00",
            "",
            "main.go                            +2 −1",
            "n/p file  t files  q back  ? help",
        ]
    );

    // n puts the first file's header on top. One row further its name is
    // pinned in the second row, with the place among the files.
    ui.press("n");
    assert_eq!(ui.row(2), "main.go                            +2 −1");
    // The totals above a header are coloured apart from it.
    let th = Theme::default();
    let styles = |ui: &Ui| {
        let lines = ui.app.view();
        let style = |i: usize| lines[i].spans.iter().map(|s| s.style).collect::<Vec<_>>();
        (style(1), style(2))
    };
    assert_eq!(styles(&ui), (vec![th.summary], vec![th.sticky]));
    ui.press("j");
    assert!(ui.row(1).starts_with("main.go"), "{}", ui.screen());
    assert!(ui.row(0).ends_with("1/3"), "{}", ui.screen());
    // The pinned name takes over the header's style.
    assert_eq!(styles(&ui).0, [th.sticky]);

    // The second file is a lockfile and starts hidden.
    ui.press("n");
    let hidden = |ui: &Ui| {
        ui.row(2).starts_with("go.sum") && ui.row(3).starts_with("▸ 2 changed lines hidden")
    };
    assert!(hidden(&ui), "at the lockfile:\n{}", ui.screen());
    ui.press("enter");
    assert!(ui.row(3).starts_with("┄ L1"), "{}", ui.screen());
    // With nothing hidden in view, enter hides the file being read.
    ui.press("j j enter");
    assert!(hidden(&ui), "after hiding it again:\n{}", ui.screen());

    // p goes back a file, n past the last one says so, G and g reach the
    // ends.
    ui.press("p");
    assert!(ui.row(2).starts_with("main.go"), "{}", ui.screen());
    ui.press("G n");
    assert!(ui.row(9).contains("last file"), "{}", ui.screen());
    ui.press("g");
    assert_eq!(ui.row(2), "Commit number 1");

    // q goes back to the log with the cursor where it was.
    ui.press("q");
    assert_eq!(ui.app.screen, Screen::Log);
    assert_eq!(ui.cursor(), 0);
}

#[test]
fn a_diff_keeps_its_place_through_layout_changes_and_reloads() {
    // The first hunk of the sample, 40 lines further down its file and with
    // `filler` more lines of context above it.
    let lower = |filler: u32| {
        let mut d = sample_diff(&commit(1));
        let hunk = &mut d.files[0].hunks[0];
        hunk.old_start += 40 - filler;
        hunk.new_start += 40 - filler;
        let lines = (0..filler).map(|i| DiffLine::Context(format!("filler {i}")));
        hunk.lines.splice(0..0, lines);
        d
    };
    let mut ui = loaded(5);
    ui.press("enter");
    ui.answer_diff(Ok(lower(0)));
    ui.press("n j j j j");
    // The row at the top of the diff, with its indentation squeezed out.
    let line = |ui: &Ui| ui.row(2).split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(line(&ui), "- three()");
    let changes = [
        vec![size(100, 10)],
        vec![size(30, 14)],
        keys("#"),
        keys("w"),
        keys("w #"),
        vec![size(40, 10)],
    ];
    for change in changes {
        ui.send_all(change.clone());
        assert!(
            line(&ui).ends_with("- three()"),
            "after {change:?}:\n{}",
            ui.screen()
        );
    }

    // More context reloads the diff and lands on the same line of the same
    // file, however many rows now come before it.
    ui.press("+");
    assert_eq!(ui.last_diff().2, 10);
    ui.answer_diff(Ok(lower(40)));
    assert_eq!(line(&ui), "- three()", "{}", ui.screen());

    ui.press("- - - - -");
    assert_eq!(ui.last_diff().2, 0);
}

#[test]
fn reloading_the_same_diff_keeps_every_kind_of_row_in_place() {
    // Show the lockfile too, and wrap, so that every kind of row exists.
    let mut ui = loaded(5);
    ui.send(size(30, 10));
    let mut ui = open_first(ui);
    ui.press("n n enter g");
    // With each row at the top in turn, the same diff arriving again must
    // not move the view.
    loop {
        let before = ui.rows();
        ui.reload("r", sample_diff(&commit(1)));
        assert_eq!(ui.rows(), before, "a reload moved the view");
        ui.press("j");
        if ui.rows() == before {
            break;
        }
    }
}

#[test]
fn a_failed_reload_shows_the_error_defused() {
    let mut ui = open_first(loaded(5));
    ui.press("n j r");
    ui.answer_diff(Err(error("show", "\x1b[2Jobject is corrupt")));
    assert!(
        ui.row(2).contains("␛[2Jobject is corrupt"),
        "{}",
        ui.screen()
    );
    // Nothing of the old diff is left to act on, and r tries again.
    ui.press("n enter G j");
    ui.reload("r", sample_diff(&commit(1)));
    assert_eq!(ui.row(2), "Commit number 1");
}

#[test]
fn reloaded_files_keep_their_own_state() {
    let mut ui = loaded(3);
    ui.send(dirty(3));
    ui.press("enter");
    let work = Diff {
        files: git::parse_patch(SAMPLE_PATCH.as_bytes()),
        ..Diff::default()
    };
    ui.answer_diff(Ok(work.clone()));
    // Hide main.go, the first file. Then it is committed elsewhere, and the
    // reload has notes.txt in its place.
    ui.press("j enter");
    assert!(
        ui.row(3).starts_with("▸ 3 changed lines hidden"),
        "{}",
        ui.screen()
    );
    let rest = Diff {
        files: work.files[2..].to_vec(),
        ..Diff::default()
    };
    ui.reload("r", rest);
    assert!(ui.row(2).starts_with("new notes.txt"), "{}", ui.screen());
    assert!(ui.row(4).starts_with("+ first note"), "{}", ui.screen());
}

#[test]
fn an_unwrapped_diff_pans_as_far_as_its_longest_line() {
    let mut ui = open_first(loaded(5));
    ui.press("n j j j j j");
    assert!(ui.row(3).contains('↪'), "not wrapped:\n{}", ui.screen());
    // l does nothing while lines wrap.
    let mut wrapped = ui.clone();
    wrapped.press("l");
    assert_eq!(wrapped.rows(), ui.rows());

    ui.press("w");
    let cut = ui.row(2);
    assert!(cut.ends_with('…'), "unwrapped long line {cut:?}");
    ui.press("l l");
    assert!(
        ui.row(2).starts_with("+ ongArgumentList, thatKeepsGoing"),
        "{}",
        ui.screen()
    );
    ui.press("h h h");
    assert_eq!(ui.row(2), cut);

    // Panning stops once the end of the longest line is in view, five
    // steps along.
    for _ in 0..50 {
        ui.press("l");
    }
    assert!(
        ui.row(2).ends_with("pastAnyPhoneScreen)"),
        "{}",
        ui.screen()
    );
    ui.press("h h h h");
    assert_ne!(ui.row(2), cut);
    ui.press("h");
    assert_eq!(ui.row(2), cut);
}

#[test]
fn a_diff_is_matched_to_the_request_it_answers() {
    let mut ui = loaded(5);
    ui.press("enter");
    let (stale, ..) = ui.last_diff();

    // The user goes back and opens another commit before the first diff
    // arrives. The late diff must not be shown in its place.
    ui.press("q j enter");
    ui.send(Msg::Diff {
        request: stale,
        result: Ok(sample_diff(&commit(1))),
    });
    assert!(ui.row(2).contains("Loading"), "{}", ui.screen());
    ui.answer_diff(Ok(sample_diff(&commit(2))));
    assert_eq!(ui.row(2), "Commit number 2");

    // A failed load shows why.
    ui.press("J");
    ui.answer_diff(Err(error("show", "object is corrupt")));
    assert!(ui.screen().contains("object is corrupt"), "{}", ui.screen());
}

#[test]
fn j_and_k_step_between_commits() {
    let mut ui = loaded(3);
    ui.send(dirty(1));
    ui.press("enter"); // the uncommitted changes
    assert_eq!(ui.last_diff().1, Target::Worktree);
    assert!(
        ui.row(0).starts_with("Uncommitted changes"),
        "{}",
        ui.screen()
    );
    ui.answer_diff(Ok(Diff::default()));
    assert_eq!(ui.row(2), "No changes");

    ui.press("K");
    assert!(ui.row(9).contains("first commit"), "{}", ui.screen());
    ui.press("J J J");
    assert_eq!(ui.last_diff().1, Target::Commit(commit(3).hash));
    assert_eq!(ui.cursor(), 3);
    ui.press("J");
    assert!(ui.row(9).contains("last commit"), "{}", ui.screen());
    assert_eq!(ui.cursor(), 3);
}

#[test]
fn stepping_follows_the_rows_when_they_change_under_the_diff() {
    // The uncommitted changes are open when the tree turns out clean, so
    // their row goes away. The next commit down is still the first one.
    let mut ui = loaded(3);
    ui.send(dirty(1));
    ui.press("enter");
    ui.answer_diff(Ok(Diff::default()));
    ui.send(dirty(0));
    ui.press("J");
    assert_eq!(ui.last_diff().1, Target::Commit(commit(1).hash));

    // A commit is opened without the cursor ever moving, and then the tree
    // turns out dirty: the cursor stays on the commit that is open.
    let mut ui = open_first(loaded(3));
    ui.send(dirty(2));
    assert_eq!(ui.selected_subject(), Some(commit(1).subject));
    ui.press("J");
    assert_eq!(ui.last_diff().1, Target::Commit(commit(2).hash));
    ui.press("K K");
    assert_eq!(ui.last_diff().1, Target::Worktree);
}

/// Whether the body of the diff is laid out side by side: its rows of code
/// have the rule between the columns.
fn split(ui: &Ui) -> bool {
    ui.rows()[2..].iter().any(|row| row.contains('│'))
}

/// Opens the first commit in a window of this size, with the first file's
/// header at the top.
fn at_first_file(width: u16, height: u16) -> Ui {
    let mut ui = loaded(5);
    ui.send(size(width, height));
    let mut ui = open_first(ui);
    ui.press("n");
    ui
}

#[test]
fn s_switches_layouts_where_there_is_room_and_says_so_where_there_is_not() {
    // At 40 columns there is no room, and s says so and changes nothing.
    let mut ui = at_first_file(40, 10);
    let before = ui.rows();
    ui.press("s");
    assert!(
        ui.row(9).contains("too narrow for side by side"),
        "{}",
        ui.screen()
    );
    assert_eq!(ui.rows()[..9], before[..9]);

    // At 100 the window starts unified, and s switches to side by side and
    // back.
    let mut ui = at_first_file(100, 12);
    assert!(!split(&ui), "{}", ui.screen());
    ui.press("s");
    assert!(split(&ui), "{}", ui.screen());
    assert!(ui.row(11).contains("side by side"), "{}", ui.screen());
    assert!(ui.row(2).starts_with("main.go"), "{}", ui.screen());
    ui.press("s");
    assert!(!split(&ui), "{}", ui.screen());
    assert!(ui.row(11).contains("unified"), "{}", ui.screen());

    // From 160 the window starts side by side, and s switches to unified.
    let mut ui = at_first_file(170, 12);
    assert!(split(&ui), "{}", ui.screen());
    ui.press("s");
    assert!(!split(&ui), "{}", ui.screen());
    assert!(ui.row(11).contains("unified"), "{}", ui.screen());
}

#[test]
fn the_layout_follows_the_window_until_s_fixes_it() {
    let wide = u16::try_from(AUTO_SPLIT_WIDTH).unwrap();
    let mut ui = at_first_file(100, 12);
    ui.send(size(wide, 12));
    assert!(split(&ui), "at {wide}:\n{}", ui.screen());
    ui.send(size(wide - 1, 12));
    assert!(!split(&ui), "at {}:\n{}", wide - 1, ui.screen());

    // Once s has chosen side by side, it holds at any width it fits, and
    // for the next diff too.
    ui.press("s");
    ui.send(size(wide + 20, 12));
    assert!(split(&ui), "{}", ui.screen());
    let narrowest = u16::try_from(SPLIT_MIN_WIDTH).unwrap();
    ui.send(size(narrowest, 12));
    assert!(split(&ui), "{}", ui.screen());
    ui.send(size(narrowest - 1, 12));
    assert!(!split(&ui), "{}", ui.screen());
    ui.send(size(100, 12));
    ui.press("J");
    ui.answer_diff(Ok(sample_diff(&commit(2))));
    ui.press("n");
    assert!(split(&ui), "the next diff:\n{}", ui.screen());

    // And unified holds in a wide window.
    ui.press("s");
    ui.send(size(wide + 20, 12));
    assert!(!split(&ui), "{}", ui.screen());
}

#[test]
fn switching_layouts_keeps_a_changed_line_on_screen() {
    // The text of a row with the indentation squeezed out.
    let squeezed = |row: String| row.split_whitespace().collect::<Vec<_>>().join(" ");
    for top in [
        "- three()",
        "+ three(withALongArgumentList,",
        "+ four()",
        "five()",
    ] {
        let mut ui = at_first_file(100, 8);
        for _ in 0..12 {
            if squeezed(ui.row(2)).starts_with(top) {
                break;
            }
            ui.press("j");
        }
        assert!(squeezed(ui.row(2)).starts_with(top), "{}", ui.screen());
        // Side by side, the line is in the row at the top. Back in the
        // unified layout, a deleted line beside it may come first, but it
        // stays on screen whatever the wrapping.
        ui.press("s");
        assert!(
            squeezed(ui.row(2)).contains(top),
            "{top:?}:\n{}",
            ui.screen()
        );
        for keys in ["s", "s", "s w", "s", "w"] {
            ui.press(keys);
            let body = ui.rows()[2..7]
                .iter()
                .map(|row| squeezed(row.clone()))
                .collect::<Vec<_>>();
            assert!(
                body.iter().any(|row| row.contains(top)),
                "{top:?} after {keys:?}:\n{}",
                ui.screen()
            );
        }
    }
}

/// A diff of `n` files, each a copy of the first file of the sample under
/// another name.
fn many_files(n: usize) -> Diff {
    let mut d = sample_diff(&commit(1));
    let first = d.files[0].clone();
    d.files = (0..n)
        .map(|i| git::FileDiff {
            old_name: Some(format!("src/file{i}.go")),
            new_name: Some(format!("src/file{i}.go")),
            ..first.clone()
        })
        .collect();
    d
}

#[test]
fn t_lists_the_files_to_jump_to() {
    let mut ui = open_first(loaded(5));
    ui.press("t");
    assert_eq!(
        ui.rows(),
        [
            "3 files +6 −2                        1/3",
            "▸   main.go   +2 −1",
            "    go.sum    +1 −1",
            "  + notes.txt    +3",
            "",
            "",
            "",
            "",
            "",
            "↵ jump  q back  j/k move",
        ]
    );
    // The cursor is one span across the row, and the hidden lockfile is
    // dim.
    let lines = ui.app.view();
    let th = Theme::default();
    assert_eq!(lines[1].spans.len(), 1);
    assert_eq!(lines[1].spans[0].style, th.selected);
    assert!(lines[2].spans.iter().all(|span| span.style == th.dim));

    // Enter jumps to the file under the cursor and leaves it hidden.
    ui.press("j");
    assert!(ui.row(0).ends_with("2/3"), "{}", ui.screen());
    ui.press("enter");
    assert!(ui.row(2).starts_with("go.sum"), "{}", ui.screen());
    assert!(
        ui.row(3).starts_with("▸ 2 changed lines hidden"),
        "{}",
        ui.screen()
    );

    // The list opens on the file the window is in.
    ui.press("t");
    assert!(ui.row(2).starts_with("▸"), "{}", ui.screen());
    ui.send(Msg::Key(Key::Right));
    assert!(ui.row(2).starts_with("go.sum"), "{}", ui.screen());
    ui.press("t k l");
    assert!(ui.row(2).starts_with("main.go"), "{}", ui.screen());

    // Keys that mean nothing in the list do nothing, there or in the diff.
    ui.press("t");
    let list = ui.rows();
    ui.press("x n w s");
    assert_eq!(ui.rows(), list);
}

#[test]
fn a_tap_on_the_pinned_row_opens_the_list_and_a_tap_on_a_file_jumps() {
    let mut ui = open_first(loaded(5));
    let diff = ui.rows();
    ui.send(click(1));
    assert!(ui.row(0).ends_with("1/3"), "{}", ui.screen());
    // Taps on the bar and the footer, and below the files, do nothing.
    for row in [0, 5, 9] {
        let mut tapped = ui.clone();
        tapped.send(click(row));
        assert_eq!(tapped.rows(), ui.rows(), "a tap on row {row}");
    }
    ui.send(click(2));
    assert!(ui.row(2).starts_with("go.sum"), "{}", ui.screen());
    ui.press("g");
    assert_eq!(ui.rows(), diff);
}

#[test]
fn every_way_out_of_the_list_leaves_the_diff_where_it_was() {
    let mut ui = open_first(loaded(5));
    ui.press("n j");
    let diff = ui.rows();
    let ways = [
        keys("q"),
        keys("esc"),
        keys("backspace"),
        keys("t"),
        keys("h"),
        vec![Msg::Key(Key::Left)],
    ];
    for way in ways {
        ui.press("t j j");
        assert!(ui.row(0).ends_with("3/3"), "{}", ui.screen());
        ui.send_all(way.clone());
        assert_eq!(ui.rows(), diff, "after {way:?}");
    }
    // q closes the list, not the diff.
    assert_eq!(ui.app.screen, Screen::Diff);
}

#[test]
fn the_list_moves_and_pages_with_its_cursor_in_view() {
    let mut ui = loaded(5);
    ui.press("enter");
    ui.answer_diff(Ok(many_files(30)));
    ui.press("t");
    // Eight rows of files fit between the bar and the footer.
    let cursor = |ui: &Ui| {
        let row = ui.rows().iter().position(|row| row.starts_with('▸'));
        let row = row.unwrap_or_else(|| panic!("no cursor:\n{}", ui.screen()));
        (ui.row(0).rsplit(' ').next().unwrap().to_owned(), row)
    };
    let steps: &[(Vec<Msg>, &str, usize)] = &[
        (keys("j j"), "3/30", 3),
        (vec![Msg::Key(Key::Down)], "4/30", 4),
        (vec![Msg::Key(Key::Up)], "3/30", 3),
        (keys("space"), "11/30", 8),
        (keys("f"), "19/30", 8),
        (vec![Msg::Key(Key::PageDown)], "27/30", 8),
        (keys("b"), "19/30", 1),
        (vec![Msg::Key(Key::PageUp)], "11/30", 1),
        (keys("d"), "15/30", 5),
        (keys("u"), "11/30", 1),
        (keys("G"), "30/30", 8),
        (keys("g"), "1/30", 1),
        (vec![Msg::Key(Key::End)], "30/30", 8),
        (vec![Msg::Key(Key::Home)], "1/30", 1),
        (vec![wheel(Wheel::Down), wheel(Wheel::Down)], "7/30", 7),
        (vec![wheel(Wheel::Up)], "4/30", 4),
        (keys("k k k k k"), "1/30", 1),
    ];
    for (msgs, position, row) in steps {
        ui.send_all(msgs.clone());
        assert_eq!(
            cursor(&ui),
            ((*position).to_owned(), *row),
            "after {msgs:?}:\n{}",
            ui.screen()
        );
    }
    // A file at the end of the window jumps by a tap too.
    ui.press("G");
    ui.send(click(4));
    assert!(ui.row(2).starts_with("src/file25.go"), "{}", ui.screen());
}

#[test]
fn the_list_fits_a_tiny_window_and_a_single_file() {
    let mut ui = loaded(5);
    ui.send(size(40, 4));
    ui.press("enter");
    ui.answer_diff(Ok(many_files(5)));
    ui.press("t");
    assert_eq!(ui.rows().len(), 4);
    assert!(ui.row(0).ends_with("1/5"), "{}", ui.screen());
    assert!(ui.row(1).starts_with("▸"), "{}", ui.screen());
    ui.press("j j");
    assert!(ui.row(2).starts_with("▸   src/file2.go"), "{}", ui.screen());
    ui.press("G space b g enter");
    assert!(ui.row(2).starts_with("src/file0.go"), "{}", ui.screen());
    // Smaller still, the frame holds whatever is pressed.
    for (width, height) in [(1, 1), (5, 2), (8, 3), (12, 4)] {
        let mut tiny = ui.clone();
        tiny.send(size(width, height));
        tiny.press("t j G k enter t q");
        tiny.send_all([click(0), click(1), click(2)]);
    }

    let mut ui = loaded(5);
    ui.press("enter");
    ui.answer_diff(Ok(many_files(1)));
    ui.press("t j G");
    assert_eq!(ui.row(0), "1 file +2 −1                         1/1");
    assert!(ui.row(1).starts_with("▸   src/file0.go"), "{}", ui.screen());
    ui.press("enter");
    assert!(ui.row(2).starts_with("src/file0.go"), "{}", ui.screen());

    // Without files, or without a diff, there is no list.
    let mut ui = loaded(5);
    ui.press("enter");
    ui.send(click(1));
    ui.press("t");
    assert!(ui.row(2).contains("Loading"), "{}", ui.screen());
    ui.answer_diff(Ok(Diff::default()));
    ui.send(click(1));
    ui.press("t");
    assert_eq!(ui.row(2), "No changes");
}

#[test]
fn a_diff_that_arrives_while_the_list_is_open_closes_it() {
    let mut ui = open_first(loaded(5));
    ui.press("r t");
    assert!(ui.row(0).ends_with("1/3"), "{}", ui.screen());
    ui.answer_diff(Ok(sample_diff(&commit(1))));
    assert_eq!(ui.row(2), "Commit number 1");

    ui.press("r t");
    ui.answer_diff(Err(error("show", "object is corrupt")));
    assert!(ui.row(2).contains("object is corrupt"), "{}", ui.screen());
    ui.press("t");
    assert!(ui.row(2).contains("object is corrupt"), "{}", ui.screen());
}

#[test]
fn brackets_step_between_hunks_across_files() {
    let mut ui = loaded(5);
    ui.send(size(40, 6));
    let mut ui = open_first(ui);
    ui.press("]");
    assert!(ui.row(2).starts_with("┄ L10"), "{}", ui.screen());
    // The lockfile is hidden, so the next hunk is in the last file.
    ui.press("]");
    assert!(ui.row(2).starts_with("┄ L1"), "{}", ui.screen());
    assert_eq!(ui.row(3), "+ first note");
    ui.press("]");
    assert!(ui.row(5).contains("last hunk"), "{}", ui.screen());
    assert_eq!(ui.row(3), "+ first note");
    ui.press("[");
    assert!(ui.row(2).starts_with("┄ L10"), "{}", ui.screen());
    ui.press("[");
    assert!(ui.row(5).contains("first hunk"), "{}", ui.screen());
    assert!(ui.row(2).starts_with("┄ L10"), "{}", ui.screen());

    // Shown, the lockfile's hunk is a stop on the way.
    ui.press("n enter p ]");
    assert!(ui.row(2).starts_with("┄ L10"), "{}", ui.screen());
    ui.press("]");
    assert!(ui.row(2).starts_with("┄ L1"), "{}", ui.screen());
    assert!(ui.row(3).contains("example.com/a"), "{}", ui.screen());
    ui.press("[ [");
    assert!(ui.row(5).contains("first hunk"), "{}", ui.screen());

    // At the end of the diff, the last hunk cannot reach the top.
    let mut ui = open_first(loaded(5));
    ui.press("G ]");
    assert!(ui.row(9).contains("last hunk"), "{}", ui.screen());
}
