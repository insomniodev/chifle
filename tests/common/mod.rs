//! Throwaway git repositories for the integration tests. Every repository
//! runs under [`HOSTILE_CONFIG`], cut off from the configuration of the
//! machine, and nothing here changes the environment of the test process:
//! tests run side by side.

#![allow(dead_code)] // each test binary uses its own part of this

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use chifle::git::Repo;
use tempfile::TempDir;

/// Settings that change what git prints by default. Everything chifle reads
/// from git has to be immune to all of them: when a git invocation or a
/// parser is added, the setting that could break it is added here.
pub const HOSTILE_CONFIG: &str = "\
[user]
	name = Ana Example
	email = ana@example.com
[color]
	ui = always
[diff]
	noprefix = true
	mnemonicPrefix = true
	external = false
	context = 9
	renames = false
	relative = true
	ignoreSubmodules = all
[log]
	showSignature = true
	decorate = short
	showRoot = false
	date = relative
[format]
	pretty = fuller
[i18n]
	logOutputEncoding = latin1
[core]
	quotePath = true
[status]
	relativePaths = true
	showUntrackedFiles = no
[init]
	defaultBranch = main
";

/// The date of every commit made through [`TestRepo::git`].
pub const COMMIT_DATE: &str = "2026-01-02T03:04:05Z";

/// A git repository in a temporary directory, removed when dropped.
pub struct TestRepo {
    root: TempDir,
    dir: PathBuf,
}

impl TestRepo {
    /// Creates an empty repository on the branch `main`.
    pub fn new() -> Self {
        let root = tempfile::tempdir().expect("a temporary directory");
        fs::write(root.path().join("gitconfig"), HOSTILE_CONFIG).expect("write the git config");
        let dir = root.path().join("repo");
        fs::create_dir(&dir).expect("create the repository directory");
        let repo = Self { root, dir };
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    /// The work tree.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// A directory next to the repository that is not inside any, for what
    /// has to happen outside one. git's search for a repository stops there
    /// under [`TestRepo::env`].
    pub fn outside(&self) -> PathBuf {
        let dir = self.root.path().join("outside");
        fs::create_dir_all(&dir).expect("create a directory");
        dir
    }

    /// The environment that isolates git from the machine. It goes to
    /// [`Repo::open_with_env`], and to any process that runs chifle itself.
    pub fn env(&self) -> Vec<(OsString, OsString)> {
        let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
        vec![
            (
                "GIT_CONFIG_GLOBAL".into(),
                self.root.path().join("gitconfig").into(),
            ),
            ("GIT_CONFIG_SYSTEM".into(), null.into()),
            ("GIT_CEILING_DIRECTORIES".into(), self.root.path().into()),
        ]
    }

    /// Opens the repository the way chifle does, from its top.
    pub fn open(&self) -> Repo {
        self.open_at(".")
    }

    /// Opens the repository from a directory inside it.
    pub fn open_at(&self, sub: &str) -> Repo {
        Repo::open_with_env(self.dir.join(sub), self.env()).expect("open the repository")
    }

    /// Runs git in the repository and returns its trimmed output. A failing
    /// command fails the test.
    pub fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(&self.dir)
            .envs(self.env())
            .env("GIT_AUTHOR_DATE", COMMIT_DATE)
            .env("GIT_COMMITTER_DATE", COMMIT_DATE)
            .output()
            .expect("git is installed");
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_owned();
        assert!(
            out.status.success(),
            "git {}: {}\n{}",
            args.join(" "),
            out.status,
            text(&out.stderr)
        );
        text(&out.stdout)
    }

    /// Creates or replaces a file, with any directories it needs.
    pub fn write(&self, name: &str, content: impl AsRef<[u8]>) {
        let path = self.dir.join(name);
        fs::create_dir_all(path.parent().expect("a file has a parent"))
            .expect("create directories");
        fs::write(path, content).expect("write the file");
    }

    /// Stages everything in the work tree and commits it.
    pub fn commit(&self, message: &str) {
        self.git(&["add", "."]);
        self.git(&["commit", "-q", "--allow-empty", "-m", message]);
    }
}
