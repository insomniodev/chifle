//! The built program run without a terminal: what it prints, and that it
//! refuses to draw the interface into a file or a pipe.

mod common;

use std::fs::{self, File};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

use common::TestRepo;

/// How a run of chifle ended.
struct Run {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

/// Runs chifle in `dir` with `args`, its standard output going to a file,
/// which is not a terminal, and its standard input empty.
fn run_to_file(repo: &TestRepo, dir: &Path, args: &[&str]) -> Run {
    let out_dir = tempfile::tempdir().expect("a temporary directory");
    let out_path = out_dir.path().join("stdout");
    let out = File::create(&out_path).expect("create the output file");
    let run = command(repo, dir, args)
        .stdout(out)
        .output()
        .expect("chifle runs");
    Run {
        status: run.status,
        stdout: fs::read_to_string(&out_path).expect("read the output file"),
        stderr: String::from_utf8_lossy(&run.stderr).into_owned(),
    }
}

/// Like [`run_to_file`], with standard output going to a pipe.
fn run_to_pipe(repo: &TestRepo, dir: &Path, args: &[&str]) -> Run {
    let run = command(repo, dir, args).output().expect("chifle runs");
    Run {
        status: run.status,
        stdout: String::from_utf8_lossy(&run.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&run.stderr).into_owned(),
    }
}

fn command(repo: &TestRepo, dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_chifle"));
    cmd.args(args)
        .current_dir(dir)
        .envs(repo.env())
        .stdin(Stdio::null());
    cmd
}

#[test]
fn help_and_version_are_printed_anywhere() {
    let repo = TestRepo::new();
    let outside = repo.outside();

    for args in [["--help"], ["-h"]] {
        let run = run_to_file(&repo, &outside, &args);
        assert!(run.status.success(), "{args:?}: {}", run.status);
        assert!(
            run.stdout.starts_with("chifle shows a git log"),
            "{args:?}: {:?}",
            run.stdout
        );
        assert!(run.stdout.contains("Usage:"), "{args:?}: {:?}", run.stdout);
        assert_eq!(run.stderr, "", "{args:?}");
    }

    let run = run_to_file(&repo, &outside, &["--version"]);
    assert!(run.status.success(), "--version: {}", run.status);
    assert_eq!(
        run.stdout,
        format!("chifle {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(run.stderr, "");
}

#[test]
fn outside_a_repository_chifle_says_so_and_fails() {
    let repo = TestRepo::new();
    let run = run_to_file(&repo, &repo.outside(), &[]);
    assert_eq!(run.status.code(), Some(1), "{}", run.stderr);
    assert_eq!(run.stdout, "");
    assert!(
        run.stderr.starts_with("chifle: ") && run.stderr.contains("not a git repository"),
        "{:?}",
        run.stderr
    );
}

#[test]
fn in_a_repository_the_interface_is_not_drawn_into_a_file_or_a_pipe() {
    // It would fill them with escape sequences.
    let repo = TestRepo::new();
    repo.write("a.txt", "a\n");
    repo.commit("First");

    for (into, run) in [
        ("a file", run_to_file(&repo, repo.dir(), &[])),
        ("a pipe", run_to_pipe(&repo, repo.dir(), &[])),
    ] {
        assert_eq!(run.status.code(), Some(1), "into {into}: {}", run.stderr);
        assert_eq!(run.stdout, "", "into {into}");
        assert_eq!(
            run.stderr, "chifle: standard output is not a terminal\n",
            "into {into}"
        );
    }
}
