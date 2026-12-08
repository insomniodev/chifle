//! The interface driven by constructed messages, with no repository and no
//! terminal. A test sends the messages git would have produced, in whatever
//! order it wants to try, and never carries out the effects it gets back: it
//! looks at them, and at what is drawn.

mod diff;
mod log;
mod screen;

use jiff::tz::TimeZone;

use super::{App, Effect, Key, Msg, Options, Request, Screen, Target, Wheel};
use crate::git::{self, Batch, Commit, Diff, Head, Tail};
use crate::render::{self, Theme};

/// 2026-06-15T12:00:00Z, the time every frame is drawn at.
const NOW: i64 = 1_781_524_800;
const HOUR: i64 = 3600;

/// An [`App`] and what it has asked git for so far.
#[derive(Clone)]
struct Ui {
    app: App,
    requests: Vec<Request>,
    /// A log read has been asked for and not answered.
    reading: bool,
}

impl Ui {
    fn new() -> Self {
        let app = App::new(Options {
            theme: Theme::default(),
            tz: TimeZone::UTC,
            now: NOW,
        });
        let mut ui = Self {
            app,
            requests: Vec::new(),
            reading: false,
        };
        let first = ui.app.start();
        ui.record(&first);
        ui
    }

    /// Hands one message to the app, checks the frame it draws now, and
    /// returns the effects it asked for.
    fn send(&mut self, msg: Msg) -> Vec<Effect> {
        if let Msg::Log { generation, .. } = &msg
            && *generation == self.generation()
        {
            self.reading = false;
        }
        let effects = self.app.update(msg);
        self.record(&effects);
        self.check_frame();
        effects
    }

    fn send_all(&mut self, msgs: impl IntoIterator<Item = Msg>) -> Vec<Effect> {
        msgs.into_iter().flat_map(|msg| self.send(msg)).collect()
    }

    /// Presses keys named as in [`keys`].
    fn press(&mut self, names: &str) -> Vec<Effect> {
        self.send_all(keys(names))
    }

    fn record(&mut self, effects: &[Effect]) {
        for effect in effects {
            let Effect::Git(request) = effect else {
                continue;
            };
            match request {
                Request::StartLog { .. } => self.reading = true,
                Request::NextLog { .. } => {
                    assert!(!self.reading, "asked for a batch while one is in flight");
                    self.reading = true;
                }
                _ => {}
            }
            self.requests.push(request.clone());
        }
    }

    /// Asserts what every frame promises once the size is known: it fills
    /// the window exactly and no row is wider than it.
    fn check_frame(&self) {
        let (width, height) = self.app.size();
        if height == 0 {
            return;
        }
        let lines = self.app.view();
        assert_eq!(
            lines.len(),
            height,
            "frame rows in a window of {width}x{height}:\n{}",
            self.screen()
        );
        for (i, line) in lines.iter().enumerate() {
            let w = render::line_width(line);
            assert!(
                w <= width,
                "row {i} is {w} cells in a window of {width}: {:?}",
                render::plain(line)
            );
        }
    }

    /// The rows drawn, without styling or trailing spaces.
    fn rows(&self) -> Vec<String> {
        let lines = self.app.view();
        let rows = lines.iter().map(|line| render::plain(line));
        rows.map(|row| row.trim_end().to_owned()).collect()
    }

    fn row(&self, i: usize) -> String {
        self.rows().swap_remove(i)
    }

    /// The whole screen, for failure messages.
    fn screen(&self) -> String {
        self.rows().join("\n")
    }

    /// The generation of the log the app last started.
    fn generation(&self) -> u64 {
        let starts = self.requests.iter().rev().find_map(|r| match r {
            Request::StartLog { generation } => Some(*generation),
            _ => None,
        });
        starts.expect("the log was never started")
    }

    /// Answers the last log request with a batch.
    fn answer_log(&mut self, batch: Batch) -> Vec<Effect> {
        let generation = self.generation();
        self.send(Msg::Log { generation, batch })
    }

    /// The last diff the app asked for: its request number, target and
    /// amount of context.
    fn last_diff(&self) -> (u64, Target, u32) {
        let diffs = self.requests.iter().rev().find_map(|r| match r {
            Request::Diff {
                request,
                target,
                context,
            } => Some((*request, target.clone(), *context)),
            _ => None,
        });
        diffs.expect("no diff was asked for")
    }

    /// Answers the last diff request.
    fn answer_diff(&mut self, result: Result<Diff, git::Error>) -> Vec<Effect> {
        let (request, ..) = self.last_diff();
        self.send(Msg::Diff { request, result })
    }

    /// Presses a key that loads the open diff again, and answers with `d`.
    fn reload(&mut self, key: &str, d: Diff) {
        self.press(key);
        self.answer_diff(Ok(d));
    }

    fn selected_subject(&self) -> Option<String> {
        self.app.selected_commit().map(|c| c.subject.clone())
    }

    fn cursor(&self) -> usize {
        self.app.log_cursor()
    }
}

/// Turns names separated by spaces, such as `"j G enter esc"`, into key
/// presses. Any other name is the one character it consists of.
fn keys(names: &str) -> Vec<Msg> {
    let key = |name| match name {
        "enter" => Key::Enter,
        "esc" => Key::Esc,
        "backspace" => Key::Backspace,
        "space" => Key::Char(' '),
        "ctrl+c" => Key::CtrlC,
        _ => {
            let mut chars = name.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Key::Char(c),
                _ => panic!("no key is called {name:?}"),
            }
        }
    };
    names.split_whitespace().map(key).map(Msg::Key).collect()
}

fn size(width: u16, height: u16) -> Msg {
    Msg::Resize { width, height }
}

fn dirty(files: usize) -> Msg {
    Msg::Dirty(Ok(files))
}

fn branch(name: &str) -> Msg {
    Msg::Head(Ok(Head::Branch {
        name: name.to_owned(),
        unborn: false,
    }))
}

fn wheel(direction: Wheel) -> Msg {
    Msg::Wheel(direction)
}

fn click(row: u16) -> Msg {
    Msg::Click { row }
}

fn error(sub: &str, what: &str) -> git::Error {
    git::Error::new(sub, what)
}

/// The `n`th commit of the log, counted from 1, made `n` hours before
/// [`NOW`]. The third has a subject and author of its own to search for.
fn commit(n: usize) -> Commit {
    let (subject, author) = match n {
        3 => ("Fix the parser".to_owned(), "Björn"),
        _ => (format!("Commit number {n}"), "Ana Example"),
    };
    Commit {
        hash: format!("{n:040x}"),
        short: format!("{n:07x}"),
        subject,
        author: author.to_owned(),
        time: NOW - HOUR * i64::try_from(n).unwrap(),
        parents: 1,
        refs: Vec::new(),
    }
}

/// The first `n` commits of the log.
fn commits(n: usize) -> Vec<Commit> {
    (1..=n).map(commit).collect()
}

/// A batch after which git has more.
fn more(commits: &[Commit]) -> Batch {
    Batch {
        commits: commits.to_vec(),
        tail: Tail::More,
    }
}

/// The last batch of a log.
fn done(commits: &[Commit]) -> Batch {
    Batch {
        commits: commits.to_vec(),
        tail: Tail::Done,
    }
}

/// A 40 by 10 window showing a log of `n` commits that is fully loaded.
fn loaded(n: usize) -> Ui {
    let mut ui = Ui::new();
    ui.send(size(40, 10));
    ui.answer_log(done(&commits(n)));
    ui
}

/// Three files: code with a line too long for a phone, a lockfile, which
/// starts hidden, and a new file.
const SAMPLE_PATCH: &str = "\
diff --git a/main.go b/main.go
index 1111111..2222222 100644
--- a/main.go
+++ b/main.go
@@ -10,6 +10,7 @@ func main() {
 \tone()
 \ttwo()
-\tthree()
+\tthree(withALongArgumentList, thatKeepsGoing, andGoing, pastAnyPhoneScreen)
+\tfour()
 \tfive()
 \tsix()
 \tseven()
diff --git a/go.sum b/go.sum
index 3333333..4444444 100644
--- a/go.sum
+++ b/go.sum
@@ -1,2 +1,2 @@
 example.com/a v1.0.0 h1:aaaa
-example.com/b v1.0.0 h1:bbbb
+example.com/b v1.1.0 h1:cccc
diff --git a/notes.txt b/notes.txt
new file mode 100644
index 0000000..5555555
--- /dev/null
+++ b/notes.txt
@@ -0,0 +1,3 @@
+first note
+second note
+third note
";

fn sample_diff(c: &Commit) -> Diff {
    Diff {
        commit: Some(c.clone()),
        message: format!("{}\n\nA body.", c.subject),
        files: git::parse_patch(SAMPLE_PATCH.as_bytes()),
    }
}

/// Opens the diff of the first commit of a loaded log.
fn open_first(mut ui: Ui) -> Ui {
    let effects = ui.press("enter");
    let first = Target::Commit(commit(1).hash);
    assert!(
        matches!(&effects[..], [Effect::Git(Request::Diff { target, .. })] if *target == first),
        "enter asked for {effects:?}"
    );
    assert!(ui.row(2).contains("Loading"), "waiting:\n{}", ui.screen());
    ui.answer_diff(Ok(sample_diff(&commit(1))));
    ui
}
