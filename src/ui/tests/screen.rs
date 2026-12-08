//! What both screens share: help, quitting, copying, the mouse, and windows
//! too small for anything.

use super::*;

#[test]
fn help_opens_and_any_key_closes_it() {
    let mut ui = loaded(5);
    ui.send(size(40, 16));
    ui.press("?");
    assert_eq!(ui.row(0), "Keys · log");
    assert_eq!(ui.row(1), "Move");
    assert_eq!(ui.row(2), " j k ↑ ↓  move");
    assert!(ui.row(15).contains("any key closes"), "{}", ui.screen());
    // The key that closes the help does nothing else.
    assert_eq!(ui.press("q"), []);
    assert!(ui.app.help.is_none());
}

#[test]
fn q_and_ctrl_c_quit_from_the_log_and_ctrl_c_from_a_diff() {
    let ui = loaded(5);
    for key in ["q", "ctrl+c"] {
        assert_eq!(ui.clone().press(key), [Effect::Quit], "{key}");
    }
    let mut diff = open_first(ui);
    assert_eq!(diff.clone().press("q"), []);
    assert_eq!(diff.press("ctrl+c"), [Effect::Quit]);
}

#[test]
fn help_scrolls_in_a_short_window() {
    // Six rows: five of the fourteen lines of the list, and the way out.
    let mut ui = loaded(5);
    ui.send(size(40, 6));
    ui.press("?");
    assert_eq!(ui.row(0), "Keys · log");
    assert!(ui.row(5).contains("j/k scroll"), "{}", ui.screen());
    for _ in 0..20 {
        ui.press("j");
    }
    assert!(ui.app.help.is_some());
    assert!(ui.row(4).contains("quit"), "{}", ui.screen());
    ui.send_all([wheel(Wheel::Up), wheel(Wheel::Up), wheel(Wheel::Up)]);
    assert_eq!(ui.row(0), "Keys · log");

    // A taller window has nothing left to scroll to, and j closes again.
    ui.press("j");
    ui.send(size(40, 20));
    assert_eq!(ui.row(0), "Keys · log");
    ui.press("j");
    assert!(
        ui.app.help.is_none(),
        "j did not close a help screen that fits"
    );
}

#[test]
fn help_is_in_two_columns_in_a_wide_window() {
    // The diff has more keys than a short window has rows; side by side its
    // groups fit one that a single column would overflow.
    let mut ui = open_first(loaded(5));
    ui.send(size(100, 14));
    ui.press("?");
    assert_eq!(ui.row(0), "Keys · diff");
    let heads: Vec<_> = ui.row(1).split_whitespace().map(str::to_owned).collect();
    assert_eq!(heads, ["Move", "View"], "{}", ui.screen());
    assert!(ui.row(13).starts_with("any key closes"), "{}", ui.screen());
    let screen = ui.screen();
    for what in [
        "next, previous hunk",
        "side by side",
        "list of files",
        "back",
    ] {
        assert!(screen.contains(what), "{what} is missing:\n{screen}");
    }
    // The right column starts four cells past the longest row of the left
    // one, on every row.
    let column = " J K      next, previous commit".chars().count() + 4;
    let right = |row: &str| row.chars().skip(column).collect::<String>();
    assert_eq!(right(&ui.row(2)), " enter    show or hide a file");
    assert_eq!(right(&ui.row(8)), "Other");

    // In one column the same list has to scroll.
    ui.send(size(60, 14));
    assert!(ui.row(13).starts_with("j/k scroll"), "{}", ui.screen());
    assert_eq!(ui.row(1), "Move");
    assert_eq!(ui.row(2), " j k ↑ ↓  scroll");
}

#[test]
fn y_copies_the_hash_of_a_commit() {
    let mut ui = loaded(3);
    ui.send(dirty(1));
    assert_eq!(ui.press("y"), [], "y on the uncommitted row");
    ui.press("j");
    assert_eq!(ui.press("y"), [Effect::Copy(commit(1).hash)]);
    assert!(ui.row(9).contains("copied 0000001"), "{}", ui.screen());
    // The note gives way to the hints at the next key.
    ui.press("k");
    assert!(!ui.row(9).contains("copied"), "{}", ui.screen());

    let mut diff = open_first(loaded(3));
    assert_eq!(diff.press("y"), [Effect::Copy(commit(1).hash)]);
}

#[test]
fn the_wheel_scrolls_and_taps_open_and_fold() {
    let mut ui = loaded(30);
    assert!(ui.app.mouse(), "mouse reporting is off by default");
    ui.send_all([wheel(Wheel::Down), wheel(Wheel::Down)]);
    assert_eq!(ui.cursor(), 6);

    // Taps on the title, the date that heads the list and the footer do
    // nothing; a tap on a row opens it.
    assert_eq!(ui.row(1), "┄ Today ┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄");
    for row in [0, 1, 9] {
        let mut tapped = ui.clone();
        assert_eq!(tapped.send(click(row)), [], "a tap on row {row}");
        assert_eq!(tapped.app.screen, Screen::Log);
    }
    ui.send(click(4));
    assert_eq!(ui.app.screen, Screen::Diff);
    assert_eq!(ui.last_diff().1, Target::Commit(commit(3).hash));
    ui.answer_diff(Ok(sample_diff(&commit(3))));
    ui.send_all([wheel(Wheel::Down), wheel(Wheel::Down)]);

    // The header of the first file is now the first row of the body. A tap
    // on it hides the file, a tap on the placeholder shows it again.
    assert!(ui.row(2).starts_with("main.go"), "{}", ui.screen());
    ui.send(click(2));
    assert!(
        ui.row(3).starts_with("▸ 3 changed lines hidden"),
        "{}",
        ui.screen()
    );
    ui.send(click(3));
    assert!(ui.row(3).starts_with("┄ L10"), "{}", ui.screen());
    // Taps on the title, on code and on the footer do nothing.
    for row in [0, 4, 9] {
        let mut tapped = ui.clone();
        assert_eq!(tapped.send(click(row)), []);
        assert_eq!(tapped.rows(), ui.rows(), "a tap on row {row}");
    }

    ui.press("m");
    assert!(!ui.app.mouse(), "m did not turn mouse reporting off");
}

#[test]
fn the_footer_shows_as_many_hints_as_fit() {
    let mut ui = open_first(loaded(3));
    assert_eq!(ui.row(9), "n/p file  t files  q back  ? help");
    // Not wrapped, panning is what the reader needs to be told first.
    ui.press("w");
    assert_eq!(ui.row(9), "h/l pan  n/p file  t files  q back");
    ui.press("w");

    // A wider window has room for more, and for the layout it can show.
    ui.send(size(72, 10));
    assert_eq!(
        ui.row(9),
        "n/p file  t files  q back  ? help  s split  w wrap  ]/[ hunk  J/K commit"
    );
    // Too narrow for even the first, it is cut short.
    ui.send(size(6, 10));
    assert_eq!(ui.row(9), "n/p f…");
}

#[test]
fn tiny_windows_break_nothing() {
    // Nothing useful fits, but the frame must hold whatever is pressed.
    for (width, height) in [(1, 1), (2, 2), (5, 3), (12, 4), (200, 2)] {
        let mut ui = Ui::new();
        ui.send(size(width, height));
        ui.answer_log(done(&commits(5)));
        ui.send(dirty(1));
        ui.press("j ? x / a esc G g j enter");
        ui.answer_diff(Ok(sample_diff(&commit(1))));
        ui.press("j n enter n p w l # G space b ? x q");
    }
}
