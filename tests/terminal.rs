//! The built program in a real terminal: a tmux pane of phone size, sent
//! real key, mouse and resize events. It is the closest a test gets to a
//! phone over SSH.

mod common;

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use common::TestRepo;
use tempfile::TempDir;

/// Set to 1 to skip the test on a machine without tmux.
const SKIP: &str = "CHIFLE_SKIP_TERMINAL_TEST";

/// How long the screen may take to reach what a check waits for.
const PATIENCE: Duration = Duration::from_secs(10);

/// chifle running in a detached session of a tmux server of its own, which
/// keeps the test away from any tmux of the user's. The pane stays open
/// after chifle exits and then shows its exit status, back on the normal
/// screen. Dropping it stops the server and everything in it.
struct Terminal {
    socket: PathBuf,
    _dir: TempDir,
}

impl Terminal {
    /// Starts chifle in `dir` at `width` x `height`, with `env` added to its
    /// environment.
    fn start(dir: &Path, env: &[(OsString, OsString)], width: u16, height: u16) -> Self {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        let term = Self {
            socket: tmp.path().join("tmux"),
            _dir: tmp,
        };
        let (width, height) = (width.to_string(), height.to_string());
        let dir = dir.to_str().expect("a test directory is UTF-8");
        let mut args = vec!["-f", "/dev/null", "new-session", "-d"];
        args.extend(["-x", &width, "-y", &height, "-c", dir]);
        let env: Vec<String> = env
            .iter()
            .map(|(name, value)| {
                let (name, value) = (name.to_str(), value.to_str());
                format!(
                    "{}={}",
                    name.expect("a UTF-8 name"),
                    value.expect("a UTF-8 value")
                )
            })
            .collect();
        for var in &env {
            args.extend(["-e", var]);
        }
        args.extend([
            "sh",
            "-c",
            r#""$0"; echo "exit status $?"; exec cat"#,
            env!("CARGO_BIN_EXE_chifle"),
        ]);
        term.tmux(&args);
        term
    }

    fn tmux(&self, args: &[&str]) -> String {
        let out = Command::new("tmux")
            .arg("-S")
            .arg(&self.socket)
            .args(args)
            // Not a client of a tmux the test itself may be running in.
            .env_remove("TMUX")
            .output()
            .expect("tmux runs");
        assert!(
            out.status.success(),
            "tmux {}: {}\n{}",
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Presses keys by their tmux names: "j", "Enter", "Escape".
    fn keys(&self, names: &[&str]) {
        let mut args = vec!["send-keys"];
        args.extend(names);
        self.tmux(&args);
    }

    /// Sends the sequence a terminal reports a mouse event with in SGR mode.
    /// Button 0 is a left press, 64 and 65 are the wheel going up and down;
    /// `x` and `y` count from 1.
    fn mouse(&self, button: u8, x: u16, y: u16) {
        self.tmux(&["send-keys", "-l", &format!("\x1b[<{button};{x};{y}M")]);
    }

    /// Reads a tmux format variable of the pane, such as `alternate_on`.
    fn pane(&self, variable: &str) -> String {
        let format = format!("#{{{variable}}}");
        self.tmux(&["display-message", "-p", &format])
            .trim()
            .to_owned()
    }

    /// Asserts that the pane is as chifle found it: on the normal screen,
    /// with the mouse left to the terminal.
    #[track_caller]
    fn assert_given_back(&self) {
        let state = (self.pane("alternate_on"), self.pane("mouse_any_flag"));
        assert_eq!(
            state,
            ("0".to_owned(), "0".to_owned()),
            "alternate screen, mouse"
        );
    }

    fn screen(&self) -> Vec<String> {
        let text = self.tmux(&["capture-pane", "-p"]);
        text.trim_end_matches('\n')
            .split('\n')
            .map(str::to_owned)
            .collect()
    }

    /// Waits until row `row` of the screen starts with `want`, and returns
    /// the screen. chifle draws on its own schedule, so every check waits.
    #[track_caller]
    fn wait_for(&self, row: usize, want: &str) -> Vec<String> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let rows = self.screen();
            if rows.get(row).is_some_and(|r| r.starts_with(want)) {
                return rows;
            }
            if Instant::now() > deadline {
                panic!(
                    "row {row} never started with {want:?}:\n{}",
                    rows.join("\n")
                );
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = Command::new("tmux")
            .arg("-S")
            .arg(&self.socket)
            .arg("kill-server")
            .env_remove("TMUX")
            .output();
    }
}

/// Reports whether tmux can be run. A machine without it fails the test,
/// unless it is told to skip it.
fn have_tmux() -> bool {
    if std::env::var_os(SKIP).is_some_and(|v| v == "1") {
        println!("skipped: {SKIP}=1 is set");
        return false;
    }
    match Command::new("tmux").arg("-V").output() {
        Ok(out) if out.status.success() => true,
        Ok(out) => panic!("tmux -V: {}; set {SKIP}=1 to skip this test", out.status),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            panic!("tmux is not installed; set {SKIP}=1 to skip this test")
        }
        Err(e) => panic!("tmux cannot be run: {e}; set {SKIP}=1 to skip this test"),
    }
}

#[test]
fn chifle_in_a_terminal_answers_keys_the_mouse_and_resizes_and_quits_cleanly() {
    if !have_tmux() {
        return;
    }
    let repo = TestRepo::new();
    for i in 1..=30 {
        repo.write("notes.txt", "a line of notes\n".repeat(i));
        repo.commit(&format!("Commit number {i}"));
    }
    repo.write("notes.txt", "rewritten\n");

    let term = Terminal::start(repo.dir(), &repo.env(), 40, 16);
    // The branch, the uncommitted changes and the log are read side by side
    // and arrive in any order: wait for each.
    term.wait_for(0, "chifle · main");
    term.wait_for(3, "  [main] Commit number 30");
    // The commits of the test repositories are dated in January 2026, which
    // heads them.
    term.wait_for(2, "┄ January 2026 ┄");
    let rows = term.wait_for(1, "▸ ● Uncommitted · 1 file");
    assert!(
        rows.len() == 16 && rows[0].ends_with(" 30") && rows[15].starts_with("↵ open"),
        "first screen:\n{}",
        rows.join("\n")
    );

    // Keys: down two rows, open the commit, back.
    term.keys(&["j", "j"]);
    term.wait_for(4, "▸ Commit number 29");
    term.keys(&["Enter"]);
    let rows = term.wait_for(2, "Commit number 29");
    assert!(
        rows[1].starts_with("1 file +1"),
        "diff screen:\n{}",
        rows.join("\n")
    );
    term.keys(&["q"]);
    term.wait_for(4, "▸ Commit number 29");

    // The wheel moves three rows a notch, and a tap opens the row under it.
    term.mouse(65, 10, 5);
    term.wait_for(7, "▸ Commit number 26");
    term.mouse(0, 10, 2); // the second row of the screen
    term.wait_for(2, "notes.txt");
    term.mouse(65, 10, 5);
    let rows = term.wait_for(2, "- a line of notes");
    assert!(
        rows[0].starts_with("Uncommitted changes") && rows[1].starts_with("notes.txt"),
        "uncommitted changes, scrolled:\n{}",
        rows.join("\n")
    );

    // A resize lays everything out again for the new size.
    term.tmux(&["resize-window", "-x", "28", "-y", "9"]);
    let rows = term.wait_for(8, "n/p file");
    assert_eq!(rows.len(), 9, "after the resize:\n{}", rows.join("\n"));
    term.keys(&["q"]);
    term.wait_for(8, "↵ open");

    // In so short a window the help scrolls, and still says how to leave.
    term.keys(&["?"]);
    term.wait_for(8, "j/k scroll");
    term.keys(&["j", "j", "j", "j", "j", "j"]);
    term.wait_for(7, " q        quit");
    term.keys(&["x"]);
    term.wait_for(8, "↵ open");

    // q leaves, with the terminal back on its normal screen.
    term.keys(&["q"]);
    let rows = term.wait_for(0, "exit status 0");
    assert_eq!(
        rows.concat().trim(),
        "exit status 0",
        "after quitting, the terminal still shows:\n{}",
        rows.join("\n")
    );
    term.assert_given_back();
}

#[test]
#[cfg(unix)]
fn a_signal_ends_chifle_and_gives_the_terminal_back() {
    if !have_tmux() {
        return;
    }
    let repo = TestRepo::new();
    repo.write("notes.txt", "a line of notes\n");
    repo.commit("Only commit");

    let term = Terminal::start(repo.dir(), &repo.env(), 40, 16);
    term.wait_for(2, "▸ [main] Only commit");
    assert_eq!(term.pane("alternate_on"), "1");

    // The pane runs a shell, and chifle is its child.
    let shell = term.pane("pane_pid");
    let out = Command::new("pgrep")
        .args(["-P", &shell])
        .output()
        .expect("pgrep runs");
    let chifle = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert!(
        !chifle.is_empty() && !chifle.contains('\n'),
        "children of the pane's shell: {chifle:?}"
    );
    let killed = Command::new("kill")
        .args(["-TERM", &chifle])
        .status()
        .expect("kill runs");
    assert!(killed.success());

    let rows = term.wait_for(1, "exit status 1");
    assert_eq!(
        rows[0],
        "chifle: stopped by a signal",
        "{}",
        rows.join("\n")
    );
    term.assert_given_back();
}
