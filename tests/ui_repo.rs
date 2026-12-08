//! The interface driven against real repositories: every request it makes
//! is carried out by the [`Worker`], so these tests show that it asks git for
//! the right things. The tests in `src/ui` cover the rest with constructed
//! messages.

mod common;

use std::ffi::OsString;
use std::fs;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

use chifle::render::{self, Theme};
use chifle::ui::{App, Effect, Key, Msg, Options, Request};
use chifle::worker::Worker;
use common::TestRepo;
use jiff::Timestamp;
use jiff::tz::TimeZone;

/// How long a reply may take before the test gives up on it.
const PATIENCE: Duration = Duration::from_secs(10);

/// The moment every screen is drawn at, in seconds since the epoch.
fn now() -> i64 {
    let now: Timestamp = "2026-06-15T12:00:00Z".parse().expect("a valid timestamp");
    now.as_second()
}

/// The interface and its worker, run the way `terminal::run` runs them but
/// one message at a time and without a terminal.
struct Session {
    app: App,
    worker: Worker,
    replies: Receiver<Msg>,
    /// Requests other than log reads that have not been answered.
    owed: usize,
    /// The generation of the log being read, and how many of its reads have
    /// not been answered. Reads of a log that has been replaced are not
    /// counted: the worker may drop them.
    log: Option<(u64, usize)>,
    copied: Vec<String>,
    quit: bool,
}

impl Session {
    /// Opens the interface on `repo` with `args` for `git log`, and runs it
    /// until its first screen at 40x12 is complete.
    fn start(repo: &TestRepo, args: &[&str]) -> Self {
        let (send, replies) = mpsc::channel();
        let args = args.iter().map(OsString::from).collect();
        let worker = Worker::new(repo.open(), args, move |msg| {
            // The test may have ended, and with it the receiver.
            let _ = send.send(msg);
        });
        let app = App::new(Options {
            theme: Theme::default(),
            tz: TimeZone::UTC,
            now: now(),
        });
        let mut session = Self {
            app,
            worker,
            replies,
            owed: 0,
            log: None,
            copied: Vec::new(),
            quit: false,
        };
        let effects = session.app.start();
        session.carry_out(effects);
        session.settle();
        session.send(Msg::Resize {
            width: 40,
            height: 12,
        });
        session
    }

    /// Hands a message to the interface and runs everything it leads to.
    fn send(&mut self, msg: Msg) {
        let effects = self.app.update(msg);
        self.check_frame();
        self.carry_out(effects);
        self.settle();
    }

    fn press(&mut self, keys: &[Key]) {
        for &key in keys {
            self.send(Msg::Key(key));
        }
    }

    /// Presses keys faster than git answers: what each starts is still in
    /// flight when the next arrives.
    fn press_at_once(&mut self, keys: &[Key]) {
        for &key in keys {
            let effects = self.app.update(Msg::Key(key));
            self.check_frame();
            self.carry_out(effects);
        }
        self.settle();
    }

    fn carry_out(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Git(request) => {
                    match request {
                        Request::StartLog { generation } => self.log = Some((generation, 1)),
                        Request::NextLog { generation } => match &mut self.log {
                            Some((current, reads)) if *current == generation => *reads += 1,
                            _ => {}
                        },
                        Request::Head
                        | Request::Dirty
                        | Request::Stats { .. }
                        | Request::Diff { .. } => self.owed += 1,
                    }
                    self.worker.run(request);
                }
                Effect::Copy(text) => self.copied.push(text),
                Effect::Quit => self.quit = true,
            }
        }
    }

    /// Feeds replies to the interface until every request it is owed an
    /// answer for has one, including requests made along the way.
    fn settle(&mut self) {
        while self.owed > 0 || self.log.is_some_and(|(_, reads)| reads > 0) {
            let msg = match self.replies.recv_timeout(PATIENCE) {
                Ok(msg) => msg,
                Err(RecvTimeoutError::Timeout) => panic!(
                    "no reply from the worker in {PATIENCE:?}; owed {} replies and log reads {:?}",
                    self.owed, self.log
                ),
                Err(RecvTimeoutError::Disconnected) => panic!("the worker has gone"),
            };
            match &msg {
                Msg::Log { generation, .. } => {
                    if let Some((current, reads)) = &mut self.log
                        && current == generation
                    {
                        *reads = reads.checked_sub(1).expect("a log read answered twice");
                    }
                }
                _ => self.owed = self.owed.checked_sub(1).expect("a request answered twice"),
            }
            let effects = self.app.update(msg);
            self.check_frame();
            self.carry_out(effects);
        }
    }

    /// Asserts what every frame promises: it fills the window exactly and no
    /// row is wider than it.
    fn check_frame(&self) {
        let (width, height) = self.app.size();
        if height == 0 {
            return;
        }
        let lines = self.app.view();
        assert_eq!(lines.len(), height, "rows in the frame:\n{}", self.screen());
        for (i, line) in lines.iter().enumerate() {
            let w = render::line_width(line);
            assert!(
                w <= width,
                "row {i} is {w} cells in a window of {width}:\n{}",
                self.screen()
            );
        }
    }

    /// What the interface draws, without styling or trailing spaces.
    fn rows(&self) -> Vec<String> {
        let lines = self.app.view();
        let plain = lines
            .iter()
            .map(|line| render::plain(line).trim_end().to_owned());
        plain.collect()
    }

    fn screen(&self) -> String {
        self.rows().join("\n")
    }

    /// Asserts the rows of the screen from row `from` on.
    #[track_caller]
    fn want_rows(&self, from: usize, want: &[&str]) {
        let rows = self.rows();
        for (i, want) in want.iter().enumerate() {
            assert_eq!(
                rows.get(from + i).map(String::as_str),
                Some(*want),
                "row {}:\n{}",
                from + i,
                rows.join("\n")
            );
        }
    }
}

#[test]
fn the_interface_reads_the_log_and_the_diffs_of_a_repository() {
    let repo = TestRepo::new();
    repo.write("a.txt", "one\ntwo\nthree\n");
    repo.commit("First");
    repo.write("a.txt", "one\n2\nthree\n");
    repo.write("b.txt", "b\n");
    repo.commit("Second");
    repo.write("a.txt", "one\n2\nthree\nfour\n");

    let mut s = Session::start(&repo, &[]);
    s.want_rows(
        0,
        &[
            "chifle · main                          2",
            "▸ ● Uncommitted · 1 file",
            "┄ January 2026 ┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄",
            "  [main] Second                   ▁  5mo",
            "  First                           ▁  5mo",
        ],
    );

    s.press(&[Key::Enter]);
    s.want_rows(
        0,
        &[
            "Uncommitted changes                  1/1",
            "1 file +1",
            "a.txt                                 +1",
            "┄ L1 ┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄",
            "  one",
            "  2",
            "  three",
            "+ four",
        ],
    );

    // J steps to the commit below, and less context reloads its diff.
    s.press(&[Key::Char('J'), Key::Char('-'), Key::Char('-')]);
    let title = &s.rows()[0];
    assert!(
        title.ends_with(" · 5mo · Ana Example"),
        "title of the second commit: {title:?}"
    );
    s.want_rows(
        1,
        &[
            "2 files +2 −1",
            "Second",
            "",
            "Ana Example · Fri 2 Jan 2026 03:04",
            "[main]",
            "",
            "a.txt                              +1 −1",
            "┄ L2 · one ┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄",
            "- two",
            "+ 2",
            "0 lines of context",
        ],
    );

    // The work is committed elsewhere. A reload shows the new commit, drops
    // the row for uncommitted changes, and stays on the commit it was on.
    s.press(&[Key::Char('q')]);
    repo.commit("Third");
    s.press(&[Key::Char('r')]);
    s.want_rows(
        0,
        &[
            "chifle · main                          3",
            "┄ January 2026 ┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄",
            "  [main] Third                    ▁  5mo",
            "▸ Second                          ▁  5mo",
            "  First                           ▁  5mo",
        ],
    );

    s.press(&[Key::Char('y')]);
    assert_eq!(s.copied, [repo.git(&["rev-parse", "HEAD~1"])]);
    s.press(&[Key::Char('q')]);
    assert!(s.quit, "q on the log quits");
}

#[test]
fn paths_limit_the_log_the_diffs_and_the_count_of_changes() {
    let repo = TestRepo::new();
    repo.write("a.txt", "a\n");
    repo.commit("First");
    repo.write("a.txt", "A\n");
    repo.write("b.txt", "b\n");
    repo.commit("Second");
    repo.write("a.txt", "changed, but not asked about\n");

    let mut s = Session::start(&repo, &["--", "b.txt"]);
    s.want_rows(
        0,
        &[
            "chifle · main                          1",
            "┄ January 2026 ┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄",
            "▸ [main] Second                   ▁  5mo",
            "",
        ],
    );
    s.press(&[Key::Enter]);
    s.want_rows(1, &["1 file +1"]);
}

#[test]
fn a_revision_git_does_not_know_is_shown_as_the_error_git_gave() {
    let repo = TestRepo::new();
    repo.write("a.txt", "a\n");
    repo.commit("First");

    let s = Session::start(&repo, &["no-such-branch"]);
    s.want_rows(1, &["git log: bad revision 'no-such-branch'"]);
}

#[test]
fn a_repository_without_commits_still_shows_what_is_uncommitted() {
    let repo = TestRepo::new();
    let mut s = Session::start(&repo, &[]);
    s.want_rows(
        0,
        &[
            "chifle · main                          0",
            "  No commits yet",
        ],
    );

    // What is staged or lying around can be read all the same.
    repo.write("new.txt", "hello\n");
    s.press(&[Key::Char('r'), Key::Enter]);
    s.want_rows(
        0,
        &[
            "Uncommitted changes                  1/1",
            "1 file +1",
            "new new.txt                           +1",
            "┄ L1 ┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄",
            "+ hello",
        ],
    );
}

#[test]
fn reloads_that_overtake_each_other_end_on_the_last_one() {
    let repo = TestRepo::new();
    repo.write("a.txt", "a\n");
    repo.commit("First");
    repo.commit("Second");

    let mut s = Session::start(&repo, &[]);
    repo.commit("Third");
    s.press_at_once(&[Key::Char('r'), Key::Char('r'), Key::Char('r')]);
    s.want_rows(
        0,
        &[
            "chifle · main                          3",
            "┄ January 2026 ┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄",
            "▸ [main] Third                       5mo",
            "  Second                             5mo",
            "  First                           ▁  5mo",
            "",
        ],
    );
}

#[test]
fn a_reload_that_overtakes_a_reload_keeps_the_selected_commit() {
    let repo = TestRepo::new();
    repo.write("a.txt", "a\n");
    repo.commit("First");
    repo.commit("Second");

    let mut s = Session::start(&repo, &[]);
    s.press(&[Key::Char('j')]);
    s.press_at_once(&[Key::Char('r'), Key::Char('r')]);
    s.want_rows(
        0,
        &[
            "chifle · main                          2",
            "┄ January 2026 ┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄",
            "  [main] Second                      5mo",
            "▸ First                           ▁  5mo",
        ],
    );
}

#[test]
fn a_log_longer_than_one_read_is_pulled_as_the_cursor_nears_its_end() {
    let repo = TestRepo::new();
    // More commits than the worker reads at once, made in one go, since a
    // commit at a time would be slow.
    let script: String = (1..=700)
        .map(|i| {
            format!(
                "commit refs/heads/main\n\
                 committer Ana Example <ana@example.com> 1767323045 +0000\n\
                 data <<END\nCommit {i}\nEND\n\n"
            )
        })
        .collect();
    let script_file = repo.outside().join("history");
    fs::write(&script_file, script).expect("write the history");
    let status = Command::new("git")
        .args(["fast-import", "--quiet"])
        .current_dir(repo.dir())
        .envs(repo.env())
        .stdin(fs::File::open(&script_file).expect("open the history"))
        .status()
        .expect("git is installed");
    assert!(status.success(), "git fast-import: {status}");

    let mut s = Session::start(&repo, &[]);
    let title = &s.rows()[0];
    assert!(title.ends_with(" 500+"), "title before the end: {title:?}");
    s.press(&[Key::Char('G')]);
    s.want_rows(0, &["chifle · main                        700"]);
    s.want_rows(10, &["▸ Commit 1                           5mo"]);
}
