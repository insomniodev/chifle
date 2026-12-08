//! The git layer against the real git binary, in repositories under a hostile
//! configuration.

mod common;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime};

use chifle::git::{
    Commit, Diff, DiffLine, FileDiff, Head, LogStream, Ref, RefKind, Repo, Stat, Status, Tail,
};
use common::TestRepo;

/// [`common::COMMIT_DATE`] in seconds since the Unix epoch.
const COMMIT_TIME: i64 = 1_767_323_045;

/// How long a test waits for something that should happen at once, before
/// it calls it a hang.
const PATIENCE: Duration = Duration::from_secs(10);

fn args(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}

/// Reads a log to its end in batches of `n`, failing the test if it ends in
/// an error or a batch holds more than was asked for.
fn read_all(stream: &mut LogStream, n: usize) -> Vec<Commit> {
    let mut commits = Vec::new();
    loop {
        let batch = stream.next_batch(n);
        let got = batch.commits.len();
        assert!(got <= n, "asked for {n}, got {got}");
        commits.extend(batch.commits);
        match batch.tail {
            Tail::More => {}
            Tail::Done => return commits,
            Tail::Failed(e) => panic!("the log failed: {e}"),
        }
    }
}

fn subjects(commits: &[Commit]) -> Vec<&str> {
    commits.iter().map(|c| c.subject.as_str()).collect()
}

fn names(diff: &Diff) -> Vec<&str> {
    diff.files.iter().map(FileDiff::name).collect()
}

#[test]
fn opening_outside_a_repository_reports_gits_own_words() {
    let repo = TestRepo::new();
    let e = Repo::open_with_env(repo.outside(), repo.env()).unwrap_err();
    assert!(e.to_string().contains("not a git repository"), "{e}");
}

#[test]
fn the_log_and_the_diffs_of_a_history_with_a_merge() {
    let repo = TestRepo::new();
    repo.write("a.txt", "one\ntwo\nthree\n");
    repo.write("naïve name.txt", "x\n");
    repo.git(&["add", "."]);
    repo.git(&[
        "commit",
        "-q",
        "-m",
        "First",
        "-m",
        "Body of the first commit, café.",
    ]);
    repo.git(&["tag", "v1"]);
    // A tag named like the branch makes the short name of HEAD ambiguous.
    repo.git(&["tag", "main"]);
    repo.git(&["checkout", "-q", "-b", "side"]);
    repo.write("side.txt", "side\n");
    repo.commit("Side work");
    repo.git(&["checkout", "-q", "main"]);
    repo.write("a.txt", "one\n2\nthree\n");
    repo.git(&["mv", "naïve name.txt", "renamed.txt"]);
    repo.commit("Second, naïvely");
    repo.git(&["merge", "-q", "--no-ff", "side", "-m", "Merge side"]);
    let r = repo.open();

    assert_eq!(
        r.head().unwrap(),
        Head::Branch {
            name: "main".into(),
            unborn: false
        }
    );

    let mut stream = r.log(&[]).unwrap();
    let commits = read_all(&mut stream, 3);
    // Second and Side work share a date, so only their set is fixed.
    let got = subjects(&commits);
    assert!(
        got == ["Merge side", "Second, naïvely", "Side work", "First"]
            || got == ["Merge side", "Side work", "Second, naïvely", "First"],
        "{got:?}"
    );
    let (merge, first) = (&commits[0], &commits[3]);
    assert!(merge.is_merge());
    assert_eq!(first.parents, 0);
    assert_eq!(merge.refs.first(), Some(&Ref::new(RefKind::Head, "main")));
    assert_eq!(
        first.refs,
        [Ref::new(RefKind::Tag, "v1"), Ref::new(RefKind::Tag, "main")]
    );
    assert_eq!(
        (first.author.as_str(), first.time),
        ("Ana Example", COMMIT_TIME)
    );
    // A stream that has ended keeps saying so.
    let after = stream.next_batch(1);
    assert_eq!((after.commits.len(), after.tail), (0, Tail::Done));
    drop(stream);

    // Arguments reach git log: a limit, and a path after "--".
    let mut stream = r.log(&args(&["-n", "1", "--", "side.txt"])).unwrap();
    assert_eq!(subjects(&read_all(&mut stream, 10)), ["Side work"]);

    // The root commit shows as additions, with its whole message.
    let d = r.show(&first.hash, 3, &[]).unwrap();
    let commit = d.commit.as_ref().unwrap();
    assert_eq!(commit.subject, "First");
    assert_eq!(d.message, "First\n\nBody of the first commit, café.");
    assert_eq!(commit.refs, first.refs, "the refs the log gave");
    assert_eq!(names(&d), ["a.txt", "naïve name.txt"]);
    assert_eq!(d.files[0].status, Status::Added);
    assert_eq!(d.files[1].new_name.as_deref(), Some("naïve name.txt"));

    // A rename is detected, and context follows the argument, not the
    // configuration.
    let second = commits
        .iter()
        .find(|c| c.subject == "Second, naïvely")
        .unwrap();
    let d = r.show(&second.hash, 0, &[]).unwrap();
    let [a, renamed] = d.files.as_slice() else {
        panic!("files of the second commit: {:?}", d.files);
    };
    assert_eq!((a.name(), a.added, a.deleted), ("a.txt", 1, 1));
    assert_eq!(a.hunks[0].lines.len(), 2, "{:?}", a.hunks);
    assert_eq!(renamed.status, Status::Renamed);
    assert_eq!(renamed.old_name.as_deref(), Some("naïve name.txt"));
    assert_eq!(renamed.new_name.as_deref(), Some("renamed.txt"));
    assert_eq!(d.stat(), (1, 1));

    // A merge shows what it brought into the first parent.
    let d = r.show(&merge.hash, 3, &[]).unwrap();
    assert_eq!(names(&d), ["side.txt"]);

    // Paths limit a diff. A commit that does not touch them, which a log
    // with --follow or --full-history can still list, shows as no changes.
    let d = r.show(&second.hash, 3, &args(&["a.txt"])).unwrap();
    assert_eq!(names(&d), ["a.txt"]);
    let d = r.show(&second.hash, 3, &args(&["side.txt"])).unwrap();
    assert!(d.files.is_empty(), "{:?}", d.files);
    assert_eq!(d.commit.unwrap().hash, second.hash);
}

/// From a subdirectory chifle still shows the whole repository, with paths
/// from its root.
#[test]
fn a_subdirectory_shows_the_whole_repository() {
    let repo = TestRepo::new();
    repo.write("top.txt", "top\n");
    repo.write("sub/inner.txt", "inner\n");
    repo.commit("First");
    repo.write("top.txt", "top\nmore\n");
    repo.write("sub/inner.txt", "inner\nmore\n");
    repo.write("loose.txt", "loose\n");
    repo.write("sub/loose.txt", "loose\n");
    let r = repo.open_at("sub");

    let d = r.uncommitted(0, &[]).unwrap();
    assert_eq!(
        names(&d),
        ["sub/inner.txt", "top.txt", "loose.txt", "sub/loose.txt"]
    );
    let loose = &d.files[3];
    assert_eq!((loose.note, loose.added), (None, 1), "read from disk");
    assert_eq!(r.dirty(&[]).unwrap(), 4);

    let d = r.show("HEAD", 0, &[]).unwrap();
    assert_eq!(names(&d), ["sub/inner.txt", "top.txt"]);
}

#[test]
fn a_bad_revision_ends_the_log_with_gits_words() {
    let repo = TestRepo::new();
    repo.write("a.txt", "one\n");
    repo.commit("First");
    let r = repo.open();

    let batch = r.log(&args(&["no-such-branch"])).unwrap().next_batch(10);
    assert!(batch.commits.is_empty(), "{:?}", batch.commits);
    let Tail::Failed(e) = batch.tail else {
        panic!("a bad revision gave {:?}", batch.tail);
    };
    assert!(e.to_string().contains("no-such-branch"), "{e}");
}

#[test]
fn an_option_that_prints_patches_is_caught_not_misread() {
    let repo = TestRepo::new();
    repo.write("a.txt", "one\n");
    repo.commit("First");
    let r = repo.open();

    let batch = r.log(&args(&["-p"])).unwrap().next_batch(10);
    assert!(
        matches!(batch.tail, Tail::Failed(_)),
        "-p gave {:?} and {:?}",
        batch.commits,
        batch.tail
    );
}

#[test]
fn a_stopped_stream_reads_no_further() {
    let repo = TestRepo::new();
    for n in ["1", "2", "3"] {
        repo.write("a.txt", n);
        repo.commit(&format!("Commit {n}"));
    }
    let mut stream = repo.open().log(&[]).unwrap();
    // Time for git to print the whole log, so that the commits after the
    // first are already read into the stream's buffer when it is stopped.
    thread::sleep(Duration::from_millis(300));
    let batch = stream.next_batch(1);
    assert_eq!((batch.commits.len(), batch.tail), (1, Tail::More));

    stream.stopper().stop();
    let batch = stream.next_batch(1);
    assert!(batch.commits.is_empty(), "{:?}", batch.commits);
    assert!(matches!(batch.tail, Tail::Failed(_)), "{:?}", batch.tail);
}

#[test]
fn dropping_a_stream_ends_git_while_it_waits_on_its_pipe() {
    let repo = TestRepo::new();
    // More than the pipe and the reader's buffer hold together, so git is
    // still writing when the first commit has been read.
    let long = "x".repeat(100_000);
    for _ in 0..4 {
        repo.commit(&long);
    }
    let mut stream = repo.open().log(&[]).unwrap();
    assert_eq!(stream.next_batch(1).tail, Tail::More);

    // Dropping reaps git, so it returns only once git has ended.
    let (done, dropped) = mpsc::channel();
    thread::spawn(move || {
        drop(stream);
        let _ = done.send(());
    });
    dropped
        .recv_timeout(PATIENCE)
        .expect("dropping the stream ends git");
}

#[cfg(unix)]
#[test]
fn stopping_from_another_thread_ends_a_read_that_waits_on_git() {
    use std::process::Command;

    let repo = TestRepo::new();
    repo.commit("First");
    // git opens its trace file before it prints anything, and opening a FIFO
    // to write waits for a reader: with none, git log hangs before its
    // first commit.
    let fifo = repo.outside().join("trace");
    let made = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(made.success(), "mkfifo: {made}");
    let mut env = repo.env();
    env.push(("GIT_TRACE".into(), fifo.clone().into()));
    // Held open for reading and writing, the FIFO lets the git runs of
    // opening the repository through.
    let held = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&fifo)
        .unwrap();
    let r = Repo::open_with_env(repo.dir(), env).unwrap();
    drop(held);

    let mut stream = r.log(&[]).unwrap();
    let stopper = stream.stopper();
    let (done, read) = mpsc::channel();
    let reader = thread::spawn(move || {
        let batch = stream.next_batch(10);
        let _ = done.send(());
        batch
    });
    assert!(
        read.recv_timeout(Duration::from_millis(300)).is_err(),
        "the read did not wait on git"
    );
    stopper.stop();
    read.recv_timeout(PATIENCE)
        .expect("stopping ends the waiting read");
    let batch = reader.join().unwrap();
    assert!(batch.commits.is_empty(), "{:?}", batch.commits);
    assert!(matches!(batch.tail, Tail::Failed(_)), "{:?}", batch.tail);
}

#[test]
fn uncommitted_changes_of_every_kind_leave_the_index_alone() {
    let repo = TestRepo::new();
    let r = repo.open();

    // Before the first commit, staged and untracked files are all new.
    repo.write("staged.txt", "s\n");
    repo.git(&["add", "staged.txt"]);
    repo.write("loose.txt", "l");
    assert_eq!(
        r.head().unwrap(),
        Head::Branch {
            name: "main".into(),
            unborn: true
        }
    );
    assert_eq!(r.dirty(&[]).unwrap(), 2);
    let d = r.uncommitted(3, &[]).unwrap();
    assert_eq!(d.commit, None);
    assert_eq!(names(&d), ["staged.txt", "loose.txt"]);
    let loose = &d.files[1];
    assert_eq!((loose.status, loose.added), (Status::Added, 1));
    assert_eq!(
        loose.hunks[0].lines,
        [DiffLine::Add("l".into()), DiffLine::NoNewline],
        "an untracked file without a final newline"
    );

    repo.commit("First");
    assert_eq!(r.dirty(&[]).unwrap(), 0);
    assert_eq!(r.uncommitted(0, &[]).unwrap().files, []);

    // Staged, unstaged and untracked changes all show; ignored files and
    // the index stay as they are.
    repo.write(".gitignore", "ignored.txt\n");
    repo.git(&["add", ".gitignore"]);
    repo.write("staged.txt", "s\nmore\n");
    repo.write("ignored.txt", "x\n");
    repo.write("sub/bin.dat", "a\0b");
    repo.write("sub/empty.txt", "");
    // A file whose content is as committed but whose timestamp is not is
    // what tempts git into refreshing the index.
    let later = SystemTime::now() + Duration::from_secs(3600);
    fs::File::options()
        .write(true)
        .open(repo.dir().join("loose.txt"))
        .and_then(|f| f.set_modified(later))
        .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("staged.txt", repo.dir().join("link")).unwrap();
    let index = repo.dir().join(".git/index");
    let index_before = fs::read(&index).unwrap();

    let d = r.uncommitted(3, &[]).unwrap();
    let files: BTreeMap<&str, &FileDiff> = d.files.iter().map(|f| (f.name(), f)).collect();
    let want = if cfg!(unix) { 5 } else { 4 };
    assert_eq!(files.len(), want, "{:?}", d.files);
    let file = |name| files[name];
    assert_eq!(
        (file(".gitignore").status, file(".gitignore").added),
        (Status::Added, 1)
    );
    assert_eq!(
        (file("staged.txt").status, file("staged.txt").added),
        (Status::Modified, 1)
    );
    let bin = file("sub/bin.dat");
    assert!(bin.binary && bin.hunks.is_empty(), "{bin:?}");
    let empty = file("sub/empty.txt");
    assert!(
        !empty.binary && empty.hunks.is_empty() && empty.note.is_none(),
        "{empty:?}"
    );
    if cfg!(unix) {
        let link = file("link");
        assert!(
            link.note.is_some(),
            "a symlink is not a regular file: {link:?}"
        );
    }
    assert_eq!(r.dirty(&[]).unwrap(), want);
    assert_eq!(r.dirty(&args(&["sub"])).unwrap(), 2);

    assert!(
        fs::read(&index).unwrap() == index_before,
        "reading the uncommitted changes rewrote the index"
    );
}

#[test]
fn sizes_of_commits_of_every_kind_in_one_call() {
    let repo = TestRepo::new();
    repo.write("a.txt", "one\ntwo\nthree\n");
    repo.write("logo.png", b"\x89PNG\0\0\0binary");
    repo.commit("Root, text and binary");
    repo.commit("Empty");
    let awkward = [
        "tab\there.txt",
        "line\nbreak.txt",
        "\"quoted\".txt",
        "caf\u{e9}.txt",
    ];
    for name in awkward {
        repo.write(name, "x\ny\n");
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::OsStr::from_bytes(b"latin1 \xe9.txt");
        fs::write(repo.dir().join(name), "x\ny\n").unwrap();
    }
    repo.commit("Awkward names");
    repo.git(&["checkout", "-q", "-b", "side"]);
    repo.write("side.txt", "s\n");
    repo.commit("Side work");
    repo.git(&["checkout", "-q", "main"]);
    repo.write("a.txt", "one\n2\nthree\nfour\n");
    repo.git(&["mv", "tab\there.txt", "moved\tname.txt"]);
    repo.commit("Edit and rename");
    repo.git(&["merge", "-q", "--no-ff", "side", "-m", "Merge side"]);
    let r = repo.open();

    let hash = |rev: &str| repo.git(&["rev-parse", rev]);
    let order = ["HEAD", "HEAD^1", "HEAD^2", "HEAD~2", "HEAD~3", "HEAD~4"];
    let hashes: Vec<String> = order.iter().map(|rev| hash(rev)).collect();
    let got: BTreeMap<String, Stat> = r.stats(&hashes, &[]).unwrap().into_iter().collect();
    let stat = |files, added, deleted| Stat {
        files,
        added,
        deleted,
    };
    let awkward_files = if cfg!(unix) { 5 } else { 4 };
    let want = [
        // The merge, against its first parent: what the side brought.
        stat(1, 1, 0),
        // A rename counts as one file with no lines, the edit as its own.
        stat(2, 2, 1),
        stat(1, 1, 0),
        stat(awkward_files, 2 * awkward_files, 0),
        stat(0, 0, 0),
        // The root is compared with nothing, and its binary file is a file
        // without lines.
        stat(2, 3, 0),
    ];
    for ((rev, hash), want) in order.iter().zip(&hashes).zip(want) {
        let got = got.get(hash).copied().unwrap_or_default();
        assert_eq!(got, want, "{rev}");
    }

    // Paths limit what is counted, and a commit that does not touch them
    // counts nothing.
    let paths = args(&["a.txt", "side.txt"]);
    let got: BTreeMap<String, Stat> = r.stats(&hashes, &paths).unwrap().into_iter().collect();
    for (rev, want) in [
        ("HEAD", stat(1, 1, 0)),
        ("HEAD^1", stat(1, 2, 1)),
        ("HEAD~2", stat(0, 0, 0)),
        ("HEAD~4", stat(1, 3, 0)),
    ] {
        let got = got.get(&hash(rev)).copied().unwrap_or_default();
        assert_eq!(got, want, "{rev} under {paths:?}");
    }

    // From a subdirectory, files outside it count as well.
    repo.write("sub/inner.txt", "i\n");
    repo.write("top.txt", "t\n");
    repo.commit("Inside and out");
    let head = hash("HEAD");
    let got = repo
        .open_at("sub")
        .stats(std::slice::from_ref(&head), &[])
        .unwrap();
    assert_eq!(got, [(head, stat(2, 2, 0))]);
}

#[test]
fn sizes_of_no_commits_run_no_git() {
    let repo = TestRepo::new();
    repo.write("a.txt", "one\n");
    repo.commit("First");
    let r = repo.open();
    let head = repo.git(&["rev-parse", "HEAD"]);
    fs::remove_dir_all(repo.dir()).unwrap();
    // Any git process would fail now that the repository is gone.
    assert_eq!(r.stats(&[], &[]).unwrap(), []);
    assert!(r.stats(&[head], &[]).is_err());
}
