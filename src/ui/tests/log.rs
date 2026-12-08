//! The log screen: loading, moving, reloading, filtering, date groups and
//! the sizes of commits.

use super::*;
use crate::git::Stat;

/// The body of the log as an outline: a header as "┄ " and its label, a
/// row as its marker and the text before its first gap.
fn outline(ui: &Ui) -> Vec<String> {
    let rows = ui.rows();
    let body = &rows[1..rows.len() - 1];
    body.iter()
        .map(|row| match row.strip_prefix("┄ ") {
            Some(label) => format!("┄ {}", label.trim_end_matches('┄').trim_end()),
            None => {
                let marker: String = row.chars().take(2).collect();
                let rest: String = row.chars().skip(2).collect();
                format!("{marker}{}", rest.split("  ").next().unwrap_or_default())
            }
        })
        .collect()
}

/// The outline of rows for commits `from` to `to`, with the cursor on
/// `selected`.
fn subjects(from: usize, to: usize, selected: usize) -> Vec<String> {
    (from..=to)
        .map(|n| {
            let marker = if n == selected { "▸ " } else { "  " };
            format!("{marker}{}", commit(n).subject)
        })
        .collect()
}

/// Joins pieces of an outline.
fn lines(parts: &[&[String]]) -> Vec<String> {
    parts.concat()
}

fn header(label: &str) -> Vec<String> {
    vec![format!("┄ {label}")]
}

/// The hashes of every request for sizes, in the order they were made.
fn stats_asked(ui: &Ui) -> Vec<Vec<String>> {
    let asked = ui.requests.iter().filter_map(|r| match r {
        Request::Stats { hashes } => Some(hashes.clone()),
        _ => None,
    });
    asked.collect()
}

fn hashes(ns: impl IntoIterator<Item = usize>) -> Vec<String> {
    ns.into_iter().map(|n| commit(n).hash).collect()
}

/// Answers the last request for sizes, giving every commit asked about
/// `stat`.
fn answer_stats(ui: &mut Ui, stat: Stat) -> Vec<Effect> {
    let hashes = stats_asked(ui).pop().expect("no sizes were asked for");
    let result = Ok(hashes.iter().map(|h| (h.clone(), stat)).collect());
    ui.send(Msg::Stats { hashes, result })
}

#[test]
fn nothing_is_drawn_before_the_window_size_arrives() {
    let mut ui = Ui::new();
    assert_eq!(
        ui.requests,
        [
            Request::StartLog { generation: 0 },
            Request::Head,
            Request::Dirty
        ]
    );
    assert!(ui.app.view().is_empty());
    // Data can arrive before the window size does.
    ui.answer_log(done(&commits(3)));
    ui.send_all([dirty(1), branch("main")]);
    assert!(ui.app.view().is_empty());
}

#[test]
fn size_and_data_draw_the_same_screen_in_either_order() {
    let data = || {
        [
            branch("main"),
            Msg::Log {
                generation: 0,
                batch: done(&commits(3)),
            },
            dirty(2),
        ]
    };
    let mut size_first = Ui::new();
    size_first.send(size(40, 8));
    size_first.send_all(data());
    let mut size_last = Ui::new();
    size_last.send_all(data());
    size_last.send(size(40, 8));
    assert_eq!(size_first.rows(), size_last.rows());
    assert_eq!(
        size_first.rows()[..6],
        [
            "chifle · main                          3",
            "▸ ● Uncommitted · 2 files",
            "┄ Today ┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄",
            "  Commit number 1                     1h",
            "  Commit number 2                     2h",
            "  Fix the parser                      3h",
        ]
    );
}

#[test]
fn the_log_says_when_it_is_loading_empty_or_failed() {
    let mut ui = Ui::new();
    ui.send(size(40, 6));
    assert!(ui.row(1).contains("Loading"), "{}", ui.screen());

    let mut empty = ui.clone();
    empty.answer_log(done(&[]));
    assert!(
        empty.row(1).contains("No commits yet"),
        "{}",
        empty.screen()
    );
    // Enter on an empty list has nothing to open.
    assert_eq!(empty.press("enter"), []);
    assert_eq!(empty.app.screen, Screen::Log);

    let failed = Batch {
        commits: Vec::new(),
        tail: Tail::Failed(error("log", "bad revision 'nope'")),
    };
    ui.answer_log(failed);
    assert!(
        ui.screen().contains("bad revision 'nope'"),
        "{}",
        ui.screen()
    );
}

#[test]
fn keys_move_the_cursor_and_the_window_follows() {
    // Commits 1 to 12 are from today and 13 to 30 from yesterday. A window
    // of 10 rows has 8 for the list, one of which is the pinned header.
    let mut ui = loaded(30);
    // Each step: the key, then the cursor and the first row of the list.
    let steps = [
        ("j", 1, 0),
        ("k", 0, 0),
        ("k", 0, 0),
        // A page is the rows that were on screen: the next one starts
        // right below them.
        ("space", 7, 7),
        ("space", 13, 13),
        ("G", 29, 23),
        ("j", 29, 23),
        // Up, the page ends right above the rows that were on screen.
        ("b", 22, 16),
        ("u", 19, 13),
        ("d", 22, 16),
        ("g", 0, 0),
    ];
    for (key, cursor, top) in steps {
        ui.press(key);
        assert_eq!(
            (ui.cursor(), ui.app.log.top),
            (cursor, top),
            "after {key}:\n{}",
            ui.screen()
        );
    }
    ui.press("j j");
    assert!(ui.row(4).starts_with("▸ Fix the parser"), "{}", ui.screen());
    // A shorter window keeps the cursor in view, under its header.
    ui.press("G");
    ui.send(size(40, 5));
    assert_eq!(
        outline(&ui),
        lines(&[&header("Yesterday"), &subjects(29, 30, 30)])
    );
}

#[test]
fn each_day_has_a_header_and_the_one_in_view_is_pinned() {
    let mut ui = loaded(30);
    assert_eq!(outline(&ui), lines(&[&header("Today"), &subjects(1, 7, 1)]));

    // Down to the last commit of today: the header of today stays first
    // although its first commit has scrolled away.
    for _ in 0..11 {
        ui.press("j");
    }
    assert_eq!(
        outline(&ui),
        lines(&[&header("Today"), &subjects(6, 12, 12)])
    );

    // The first commit of yesterday comes in under its own header.
    ui.press("j");
    assert_eq!(
        outline(&ui),
        lines(&[
            &header("Today"),
            &subjects(8, 12, 13),
            &header("Yesterday"),
            &subjects(13, 13, 13),
        ])
    );

    // Once today has scrolled off, yesterday's header is the one pinned.
    for _ in 0..5 {
        ui.press("j");
    }
    assert_eq!(
        outline(&ui),
        lines(&[&header("Yesterday"), &subjects(13, 19, 18)])
    );
    // And back up, today's returns above the cursor.
    for _ in 0..6 {
        ui.press("k");
    }
    assert_eq!(
        outline(&ui),
        lines(&[
            &header("Today"),
            &subjects(12, 12, 12),
            &header("Yesterday"),
            &subjects(13, 17, 12),
        ])
    );
}

#[test]
fn the_uncommitted_row_comes_before_the_first_header() {
    let mut ui = loaded(30);
    ui.send(dirty(2));
    let mut want = vec!["▸ ● Uncommitted · 2 files".to_owned()];
    want.extend(lines(&[&header("Today"), &subjects(1, 6, 0)]));
    assert_eq!(outline(&ui), want);

    // Scrolled past, it leaves the header pinned in its place.
    for _ in 0..8 {
        ui.press("j");
    }
    assert_eq!(outline(&ui), lines(&[&header("Today"), &subjects(2, 8, 8)]));
}

#[test]
fn a_filter_keeps_the_headers_of_what_it_shows() {
    let mut ui = loaded(30);
    ui.send(dirty(1));
    // "number 1" is commits 1, 10 to 12 from today and 13 to 19 from
    // yesterday; there is no uncommitted row under a filter.
    ui.press("/ n u m b e r space 1 enter");
    let want = [
        "┄ Today",
        "▸ Commit number 1",
        "  Commit number 10",
        "  Commit number 11",
        "  Commit number 12",
        "┄ Yesterday",
        "  Commit number 13",
        "  Commit number 14",
    ];
    assert_eq!(outline(&ui), want);
    ui.press("G");
    assert_eq!(
        outline(&ui),
        lines(&[&header("Yesterday"), &subjects(13, 19, 19)])
    );
}

#[test]
fn a_log_out_of_date_order_repeats_its_headers() {
    let mut ui = Ui::new();
    ui.send(size(40, 10));
    ui.answer_log(done(&[commit(1), commit(30), commit(2)]));
    let want = [
        "┄ Today",
        "▸ Commit number 1",
        "┄ Yesterday",
        "  Commit number 30",
        "┄ Today",
        "  Commit number 2",
        "",
        "",
    ];
    assert_eq!(outline(&ui), want);
}

#[test]
fn taps_land_on_rows_and_headers_take_none() {
    let mut ui = loaded(30);
    // Row 1 of the screen is the header of today.
    let mut tapped = ui.clone();
    assert_eq!(tapped.send(click(1)), []);
    assert_eq!(tapped.app.screen, Screen::Log);
    let mut tapped = ui.clone();
    tapped.send(click(3));
    assert_eq!(tapped.last_diff().1, Target::Commit(commit(2).hash));

    // With today's last commits and yesterday's first on screen, the
    // header between them takes no taps and the row under it opens.
    for _ in 0..12 {
        ui.press("j");
    }
    assert_eq!(ui.row(7), format!("┄ Yesterday {}", "┄".repeat(28)));
    let mut tapped = ui.clone();
    assert_eq!(tapped.send(click(7)), []);
    assert_eq!(tapped.cursor(), 12);
    ui.send(click(6));
    assert_eq!(ui.last_diff().1, Target::Commit(commit(12).hash));
}

#[test]
fn g_puts_the_last_commit_on_the_last_line() {
    // Today's header and yesterday's both fit above the last commit.
    let mut ui = loaded(16);
    ui.press("G");
    assert_eq!(
        outline(&ui),
        lines(&[
            &header("Today"),
            &subjects(11, 12, 16),
            &header("Yesterday"),
            &subjects(13, 16, 16),
        ])
    );
    // A window resized taller shows more rows above, not blank ones below.
    ui.send(size(40, 12));
    assert_eq!(
        outline(&ui),
        lines(&[
            &header("Today"),
            &subjects(9, 12, 16),
            &header("Yesterday"),
            &subjects(13, 16, 16),
        ])
    );
}

#[test]
fn paging_shows_every_row_and_always_moves() {
    for dirty_files in [0, 3] {
        let mut ui = loaded(100);
        ui.send(dirty(dirty_files));
        let mut seen = std::collections::BTreeSet::new();
        let mut last = None;
        // Down to the end and back, a page at a time.
        for key in ["space"; 30].into_iter().chain(["b"; 30]) {
            for row in outline(&ui) {
                seen.insert(row.trim_start_matches(['▸', ' ']).to_owned());
            }
            let before = ui.cursor();
            ui.press(key);
            let at_end = if key == "space" {
                100 + usize::from(dirty_files > 0) - 1
            } else {
                0
            };
            if before != at_end {
                assert_ne!(ui.cursor(), before, "{key} did not move from {before}");
            }
            last = Some(ui.cursor());
        }
        assert_eq!(last, Some(0));
        for n in 1..=100 {
            let subject = commit(n).subject;
            assert!(seen.contains(&subject), "{subject} was never on screen");
        }
    }
    // Half pages go a few rows at a time and also never stand still.
    let mut ui = loaded(30);
    for key in ["d", "d", "d", "u"] {
        let before = ui.cursor();
        ui.press(key);
        assert!(ui.cursor() != before, "{key} stood still at {before}");
    }
    // In a body of one line the row has it, not its header.
    let mut ui = loaded(30);
    ui.send(size(40, 3));
    assert_eq!(outline(&ui), subjects(1, 1, 1));
    ui.press("space space");
    assert_eq!(outline(&ui), subjects(3, 3, 3));
}

#[test]
fn the_wheel_moves_the_cursor_and_the_window_follows_it() {
    let mut ui = loaded(30);
    ui.send_all([wheel(Wheel::Down), wheel(Wheel::Down)]);
    assert_eq!(ui.cursor(), 6);
    assert_eq!(outline(&ui), lines(&[&header("Today"), &subjects(1, 7, 7)]));
    ui.send_all([(); 3].map(|()| wheel(Wheel::Down)));
    assert_eq!(
        outline(&ui),
        lines(&[
            &header("Today"),
            &subjects(11, 12, 16),
            &header("Yesterday"),
            &subjects(13, 16, 16),
        ])
    );
    ui.send(wheel(Wheel::Up));
    assert_eq!(ui.cursor(), 12);
}

#[test]
fn midnight_regroups_the_list_and_keeps_the_cursor_in_view() {
    let mut ui = loaded(30);
    ui.press("j j");
    ui.send(Msg::Now(NOW + 12 * HOUR - 1));
    assert_eq!(ui.row(1), format!("┄ Today {}", "┄".repeat(32)));
    // Monday has turned into Tuesday: today's commits are yesterday's,
    // and yesterday's are Sunday's.
    ui.send(Msg::Now(NOW + 12 * HOUR));
    assert_eq!(
        outline(&ui),
        lines(&[&header("Yesterday"), &subjects(1, 7, 3)])
    );
    ui.press("G");
    assert_eq!(
        outline(&ui),
        lines(&[&header("Sun 14 Jun"), &subjects(24, 30, 30)])
    );

    // A clock set back splits a month into days, one header each, and the
    // window moves to keep the cursor's row on screen.
    let mut ui = Ui::new();
    ui.send(size(40, 10));
    let base = NOW - 40 * 24 * HOUR;
    let daily: Vec<Commit> = (1..=10)
        .rev()
        .map(|n| Commit {
            time: base + i64::try_from(n).unwrap() * 24 * HOUR,
            ..commit(n)
        })
        .collect();
    ui.answer_log(done(&daily));
    ui.press("G");
    assert_eq!(outline(&ui)[0], "┄ May 2026");
    assert_eq!(outline(&ui)[7], "▸ Commit number 1");
    ui.send(Msg::Now(base + 10 * 24 * HOUR));
    // Sunday 10 May to Saturday 16 May are days of their own now.
    let want = [
        "┄ Mon 11 May",
        "  Commit number 5",
        "┄ Sun 10 May",
        "  Commit number 4",
        "┄ May 2026",
        "  Fix the parser",
        "  Commit number 2",
        "▸ Commit number 1",
    ];
    assert_eq!(outline(&ui), want);
}

#[test]
fn sizes_are_asked_for_the_rows_in_view_and_a_window_below() {
    let mut ui = Ui::new();
    ui.send(size(40, 10));
    assert_eq!(stats_asked(&ui), Vec::<Vec<String>>::new());
    ui.answer_log(more(&commits(500)));
    // Two bodies of eight lines, counted from the top row.
    assert_eq!(stats_asked(&ui), [hashes(1..=16)]);

    // One request at a time: moving on asks for nothing more until it is
    // answered.
    ui.press("space space");
    assert_eq!(stats_asked(&ui).len(), 1);
    let effects = answer_stats(&mut ui, Stat::default());
    assert_eq!(
        effects,
        [Effect::Git(Request::Stats {
            hashes: hashes(17..=29)
        })]
    );
    answer_stats(&mut ui, Stat::default());

    // A scroll asks for what it brings within reach.
    ui.press("space");
    assert_eq!(stats_asked(&ui).last(), Some(&hashes(30..=36)));
    answer_stats(&mut ui, Stat::default());

    // So does a taller window, at most 64 at a time.
    ui.send(size(40, 100));
    assert_eq!(stats_asked(&ui).last(), Some(&hashes(37..=100)));
    answer_stats(&mut ui, Stat::default());
    assert_eq!(stats_asked(&ui).last(), Some(&hashes(101..=164)));
    answer_stats(&mut ui, Stat::default());
    // The top row is still commit 21, and two bodies of 98 lines from it
    // end at commit 216.
    assert_eq!(stats_asked(&ui).last(), Some(&hashes(165..=216)));
    answer_stats(&mut ui, Stat::default());
    assert_eq!(stats_asked(&ui).len(), 6);
}

#[test]
fn sizes_are_drawn_once_they_arrive() {
    let mut ui = loaded(3);
    let asked = stats_asked(&ui).pop().unwrap();
    assert_eq!(asked, hashes(1..=3));
    let before = ui.rows();
    // git leaves out a commit that changed nothing.
    let result = Ok(vec![
        (
            commit(1).hash,
            Stat {
                files: 2,
                added: 30,
                deleted: 1,
            },
        ),
        (
            commit(2).hash,
            Stat {
                files: 1,
                added: 0,
                deleted: 0,
            },
        ),
    ]);
    ui.send(Msg::Stats {
        hashes: asked,
        result,
    });
    assert!(ui.row(2).ends_with("▃   1h"), "{}", ui.screen());
    assert!(ui.row(3).ends_with("·   2h"), "{}", ui.screen());
    assert_eq!(ui.row(4), before[4], "a commit that changed nothing");
}

#[test]
fn sizes_outlive_a_reload_and_only_new_commits_are_measured() {
    let mut ui = loaded(5);
    answer_stats(
        &mut ui,
        Stat {
            files: 1,
            added: 1,
            deleted: 0,
        },
    );
    ui.press("r");
    let fresh: Vec<_> = (601..=602).map(commit).chain(commits(5)).collect();
    ui.answer_log(done(&fresh));
    assert_eq!(stats_asked(&ui).last(), Some(&hashes(601..=602)));
    assert!(ui.row(5).ends_with("▁   1h"), "{}", ui.screen());

    // A request still out when the log is reloaded is answered all the
    // same, and nothing is asked twice meanwhile.
    let mut ui = loaded(5);
    ui.press("r");
    ui.answer_log(done(&commits(5)));
    assert_eq!(stats_asked(&ui).len(), 1);
    answer_stats(
        &mut ui,
        Stat {
            files: 1,
            added: 1,
            deleted: 0,
        },
    );
    assert!(ui.row(2).ends_with("▁   1h"), "{}", ui.screen());
    assert_eq!(stats_asked(&ui).len(), 1);
}

#[test]
fn sizes_git_could_not_read_are_not_asked_for_again() {
    let mut ui = loaded(20);
    let hashes = stats_asked(&ui).pop().unwrap();
    let effects = ui.send(Msg::Stats {
        hashes,
        result: Err(error("show", "bad object")),
    });
    assert_eq!(effects, []);
    assert!(ui.row(2).ends_with("   1h"), "no size: {}", ui.screen());
    assert!(!ui.screen().contains("bad object"), "{}", ui.screen());
    // The rows that come within reach later are asked about as usual.
    ui.press("G");
    assert_eq!(stats_asked(&ui).last(), Some(&super::log::hashes(17..=20)));
}

#[test]
fn the_diff_screen_asks_for_no_sizes() {
    let mut ui = loaded(200);
    answer_stats(&mut ui, Stat::default());
    let mut diff = open_first(ui);
    diff.send(size(40, 60));
    diff.press("J J J");
    assert_eq!(stats_asked(&diff).len(), 1, "asked from the diff screen");
    // Back on the log, what the taller window shows is measured.
    diff.press("q");
    assert_eq!(stats_asked(&diff).last(), Some(&hashes(17..=80)));
}

#[test]
fn the_uncommitted_row_does_not_steal_the_selection() {
    // Untouched, the cursor starts on the uncommitted changes.
    let mut ui = loaded(5);
    ui.send(dirty(2));
    assert_eq!((ui.cursor(), ui.selected_subject()), (0, None));

    // Once moved, it stays on its commit when the row appears above it and
    // when a reload finds the tree clean again.
    let mut ui = loaded(5);
    ui.press("j j");
    ui.send(dirty(2));
    assert_eq!(ui.selected_subject().as_deref(), Some("Fix the parser"));
    ui.send(dirty(0));
    assert_eq!(ui.selected_subject().as_deref(), Some("Fix the parser"));

    ui.send(Msg::Dirty(Err(error("status", "boom"))));
    assert!(ui.row(9).contains("boom"), "{}", ui.screen());
}

#[test]
fn the_log_is_read_only_as_far_as_it_is_needed() {
    let mut ui = Ui::new();
    ui.send(size(40, 10));
    assert!(ui.reading, "the first batch was not asked for");
    ui.answer_log(more(&commits(500)));
    assert!(
        !ui.reading,
        "read on although the cursor is far from the end"
    );
    assert!(ui.row(0).ends_with("500+"), "title {:?}", ui.row(0));

    for _ in 0..30 {
        ui.press("space");
    }
    assert!(
        ui.reading,
        "no read with the cursor near the end of what is loaded"
    );

    // G wants the real end: it keeps reading and keeps the cursor last.
    ui.press("G");
    ui.answer_log(more(&commits(500)));
    assert!(ui.reading);
    assert_eq!(ui.cursor(), 999);
    ui.answer_log(done(&commits(3)));
    assert!(!ui.reading);
    assert_eq!(ui.cursor(), 1002);
}

#[test]
fn moving_away_from_the_end_stops_following_it() {
    let mut ui = Ui::new();
    ui.send(size(40, 10));
    ui.answer_log(more(&commits(500)));
    ui.press("G k");
    ui.answer_log(more(&commits(500)));
    assert_eq!(ui.cursor(), 498);
}

#[test]
fn the_log_is_read_to_its_end_only_while_something_needs_it() {
    let mut ui = Ui::new();
    ui.send(size(40, 10));
    ui.answer_log(more(&commits(500)));

    // A filter needs every commit; one that is given up no longer does.
    ui.press("/ x");
    assert!(
        ui.reading,
        "typing a filter did not read the rest of the log"
    );
    ui.press("esc");
    ui.answer_log(more(&commits(500)));
    assert!(!ui.reading, "still reading after the filter was given up");

    // A filter typed while G is on its way to the end selects its first
    // match, and later batches leave the cursor there.
    ui.press("G / f i x enter");
    ui.answer_log(more(&commits(500)));
    assert_eq!(ui.cursor(), 0);
}

#[test]
fn a_reload_drops_the_old_log() {
    let mut ui = loaded(5);
    let effects = ui.press("j r");
    assert_eq!(
        effects,
        [
            Request::StartLog { generation: 1 },
            Request::Head,
            Request::Dirty
        ]
        .map(Effect::Git)
    );
    assert!(ui.row(1).contains("Loading"), "{}", ui.screen());
    // A batch from before the reload arrives late.
    ui.send(Msg::Log {
        generation: 0,
        batch: done(&commits(5)),
    });
    assert!(ui.row(1).contains("Loading"), "{}", ui.screen());
}

#[test]
fn a_reload_keeps_the_selected_commit_whatever_order_the_replies_come_in() {
    // The reloaded log has two new commits above the old ones, and the work
    // tree has become dirty.
    let old = commits(600);
    let fresh: Vec<_> = (601..=602).map(commit).chain(old.iter().cloned()).collect();
    let replies = [
        dirty(1),
        size(40, 12),
        Msg::Log {
            generation: 1,
            batch: more(&fresh[..500]),
        },
    ];
    for first in 0..replies.len() {
        let mut ui = Ui::new();
        ui.send(size(40, 10));
        ui.answer_log(more(&old[..500]));
        ui.press("j j r");
        ui.send(replies[first].clone());
        for (i, reply) in replies.iter().enumerate() {
            if i != first {
                ui.send(reply.clone());
            }
        }
        assert_eq!(
            ui.selected_subject().as_deref(),
            Some("Fix the parser"),
            "with reply {first} first"
        );
    }
}

#[test]
fn a_reload_reads_up_to_a_selected_commit_deep_in_the_log() {
    let old = commits(600);
    let fresh: Vec<_> = (601..=602).map(commit).chain(old.iter().cloned()).collect();
    let mut ui = Ui::new();
    ui.send(size(40, 10));
    ui.answer_log(more(&old[..500]));
    ui.answer_log(more(&old[500..]));
    while ui.cursor() < 500 {
        ui.press("space");
    }
    assert!(
        ui.cursor() >= 500,
        "cursor {}, want it past the first batch",
        ui.cursor()
    );
    let want = ui.selected_subject();

    ui.press("r");
    ui.answer_log(more(&fresh[..500]));
    assert!(ui.reading, "the reload stopped before the selected commit");
    ui.answer_log(more(&fresh[500..]));
    assert_eq!(ui.selected_subject(), want);
}

#[test]
fn a_reload_leaves_a_cursor_that_moved_since_or_never_moved() {
    // Moving while the reload is on its way wins over going back.
    let mut ui = loaded(5);
    ui.press("j j r j");
    ui.answer_log(done(&commits(5)));
    assert_eq!(ui.cursor(), 0);

    // An untouched cursor stays at the top, where new commits show up.
    let mut ui = loaded(5);
    ui.press("r");
    let fresh: Vec<_> = (601..=602).map(commit).chain(commits(3)).collect();
    ui.answer_log(done(&fresh));
    assert_eq!(ui.cursor(), 0);
}

#[test]
fn a_reload_that_overtakes_a_reload_keeps_the_selected_commit() {
    // The second reload finds the list emptied by the first.
    let mut ui = loaded(5);
    ui.press("j j r r");
    ui.answer_log(done(&commits(5)));
    assert_eq!(ui.cursor(), 2);
}

#[test]
fn a_log_that_ends_in_an_error_stays_usable() {
    let mut ui = Ui::new();
    ui.send(size(40, 8));
    let failed = Batch {
        commits: commits(20),
        tail: Tail::Failed(error("log", "object 1234 is corrupt and cannot be read")),
    };
    ui.answer_log(failed);
    let rows = ui.rows();
    assert!(
        (rows[1].clone() + &rows[2]).contains("is corrupt")
            && rows[3].starts_with("┄ Today")
            && rows[4].starts_with("▸ Commit number 1"),
        "{}",
        ui.screen()
    );
    // The error takes two rows, which leaves four for the header and three
    // commits. The cursor stays in view and a tap lands on the row under
    // it, not on the header.
    ui.press("j j j j");
    assert!(
        ui.row(6).starts_with("▸ Commit number 5"),
        "{}",
        ui.screen()
    );
    assert_eq!(ui.send(click(3)), []);
    ui.send(click(4));
    assert_eq!(ui.last_diff().1, Target::Commit(commit(3).hash));
}

#[test]
fn a_filter_narrows_the_list_while_it_is_typed() {
    let mut ui = loaded(12);
    ui.send(dirty(1));
    ui.press("/ P a r s");
    assert!(ui.app.log.typing);
    let rows = ui.rows();
    assert!(rows[1].starts_with("┄ Today"), "{}", ui.screen());
    assert!(rows[2].starts_with("▸ Fix the parser"), "{}", ui.screen());
    assert!(rows[9].starts_with("/Pars"), "{}", ui.screen());
    assert!(rows[0].ends_with("1/12"), "title {:?}", rows[0]);

    // While typing, letters are text, not commands.
    ui.press("backspace backspace backspace backspace q");
    assert_eq!(ui.app.screen, Screen::Log);
    assert!(ui.row(9).starts_with("/q"), "{}", ui.screen());
    assert!(ui.row(1).contains("No commits match"), "{}", ui.screen());

    // The author and the start of the hash match too.
    ui.press("backspace b j ö");
    assert!(ui.row(0).ends_with("1/12"), "{}", ui.screen());
    assert!(ui.row(2).starts_with("▸ Fix the parser"), "{}", ui.screen());
    ui.press("esc / 0 0");
    assert!(ui.row(0).ends_with("12/12"), "{}", ui.screen());
}

#[test]
fn an_entered_filter_holds_until_it_is_cleared() {
    let mut ui = loaded(12);
    ui.send(dirty(1));
    // Enter keeps the filter and gives the keys back; commits that load
    // later are filtered as they arrive.
    ui.press("/ f i x enter");
    ui.send(Msg::Log {
        generation: 0,
        batch: done(&commits(3)),
    });
    assert!(!ui.app.log.typing);
    assert!(ui.row(0).ends_with("2/15"), "{}", ui.screen());

    // Esc clears the filter and keeps the selected commit, which now has
    // the uncommitted row and its neighbours above it.
    ui.press("j esc");
    assert_eq!(ui.cursor(), 15);
    assert!(ui.row(0).ends_with(" 15"), "{}", ui.screen());

    // Giving a filter up while typing it goes back to where it started,
    // whatever it matched meanwhile.
    ui.press("/ f i x esc");
    assert!(!ui.app.log.typing);
    assert_eq!(ui.cursor(), 15);
    ui.press("/ f backspace");
    assert!(ui.app.log.typing);
    assert_eq!(ui.cursor(), 15);

    // Pasted text is typed text, minus anything that is not text. A
    // character is deleted whole.
    ui.send_all([
        Msg::Paste("pars\n\x1b".to_owned()),
        Msg::Key(Key::Char('👍')),
        Msg::Key(Key::Char('🏽')),
    ]);
    assert!(ui.row(9).starts_with("/pars👍🏽"), "{}", ui.screen());
    ui.press("backspace");
    assert!(ui.row(9).starts_with("/pars"), "{}", ui.screen());
    assert!(!ui.row(9).contains('👍'), "{}", ui.screen());
    assert!(ui.row(0).ends_with("2/15"), "{}", ui.screen());

    // A tap opens a match and ends the typing, so that keys are keys again.
    ui.send(click(2));
    assert_eq!(ui.app.screen, Screen::Diff);
    assert!(!ui.app.log.typing);
    ui.press("q q");
    assert_eq!(ui.app.screen, Screen::Log);
    assert!(ui.row(0).ends_with(" 15"), "{}", ui.screen());
}

#[test]
fn q_clears_a_filter_before_it_quits() {
    // q does what esc does, which a phone keyboard may not have.
    let mut ui = loaded(12);
    ui.send(dirty(1));
    ui.send(Msg::Log {
        generation: 0,
        batch: done(&commits(3)),
    });
    ui.press("/ f i x enter j");
    assert!(ui.row(9).contains("q clears"), "footer {:?}", ui.row(9));
    assert_eq!(ui.press("q"), []);
    assert_eq!(ui.cursor(), 15);
    assert!(ui.row(0).ends_with(" 15"), "{}", ui.screen());
    assert_eq!(ui.press("q"), [Effect::Quit]);
}
