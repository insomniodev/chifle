use proptest::prelude::*;

use super::*;

/// A patch with one file of every kind git prints, as it prints them with
/// the options of `patch_args`. Its first hunk holds a blank context line
/// whose leading space an editor or mailer stripped.
const PATCH: &str = r#"diff --git a/main.go b/main.go
index 1111111..2222222 100644
--- a/main.go
+++ b/main.go
@@ -1,4 +1,5 @@ package main
 import "fmt"
-func old() {}
+func new1() {}
+func new2() {}

 // end
@@ -20 +21 @@ func tail() {
--- a/looks-like-a-header
+++ b/also-looks-like-one
diff --git a/added.txt b/added.txt
new file mode 100644
index 0000000..3333333
--- /dev/null
+++ b/added.txt
@@ -0,0 +1,2 @@
+one
+two
\ No newline at end of file
diff --git a/gone.txt b/gone.txt
deleted file mode 100644
index 3333333..0000000
--- a/gone.txt
+++ /dev/null
@@ -1 +0,0 @@
-bye
diff --git a/old name.txt b/new name.txt
similarity index 90%
rename from old name.txt
rename to new name.txt
index 4444444..5555555 100644
--- a/old name.txt
+++ b/new name.txt
@@ -1,2 +1,2 @@
 keep
-was
+is
diff --git a/moved.txt b/dir/moved.txt
similarity index 100%
rename from moved.txt
rename to dir/moved.txt
diff --git a/logo.png b/logo.png
index 6666666..7777777 100644
Binary files a/logo.png and b/logo.png differ
diff --git a/run.sh b/run.sh
old mode 100644
new mode 100755
diff --git "a/tab\there.txt" "b/tab\there.txt"
index 8888888..9999999 100644
--- "a/tab\there.txt"
+++ "b/tab\there.txt"
@@ -1 +1 @@
-a
+b
diff --git a/empty with space.txt b/empty with space.txt
new file mode 100644
index 0000000..e69de29
"#;

#[test]
fn every_kind_of_file_change_is_read() {
    use Status::*;
    let files = parse_patch(PATCH.as_bytes());
    let got: Vec<_> = files
        .iter()
        .map(|f| {
            let names = (f.old_name.as_deref(), f.new_name.as_deref());
            let counts = (f.added, f.deleted, f.hunks.len());
            (names, f.status, f.binary, counts, f.mode_change.as_deref())
        })
        .collect();
    let both = |name| (Some(name), Some(name));
    let two = |old, new| (Some(old), Some(new));
    #[rustfmt::skip]
    let want = [
        (both("main.go"),                       Modified, false, (3, 2, 2), None),
        ((None, Some("added.txt")),             Added,    false, (2, 0, 1), None),
        ((Some("gone.txt"), None),              Deleted,  false, (0, 1, 1), None),
        (two("old name.txt", "new name.txt"),   Renamed,  false, (1, 1, 1), None),
        (two("moved.txt", "dir/moved.txt"),     Renamed,  false, (0, 0, 0), None),
        (both("logo.png"),                      Modified, true,  (0, 0, 0), None),
        (both("run.sh"),                        Modified, false, (0, 0, 0), Some("100644 → 100755")),
        (both("tab\there.txt"),                Modified, false, (1, 1, 1), None),
        ((None, Some("empty with space.txt")),  Added,    false, (0, 0, 0), None),
    ];
    assert_eq!(got, want);
}

#[test]
fn a_hunk_keeps_its_header_and_its_lines() {
    let files = parse_patch(PATCH.as_bytes());
    let hunk = &files[0].hunks[0];
    assert_eq!(
        (hunk.old_start, hunk.new_start, hunk.section.as_str()),
        (1, 1, "package main")
    );
    assert_eq!(
        hunk.lines,
        [
            DiffLine::Context(r#"import "fmt""#.into()),
            DiffLine::Del("func old() {}".into()),
            DiffLine::Add("func new1() {}".into()),
            DiffLine::Add("func new2() {}".into()),
            DiffLine::Context(String::new()),
            DiffLine::Context("// end".into()),
        ]
    );
}

#[test]
fn changed_lines_that_look_like_a_file_header_stay_in_their_hunk() {
    let files = parse_patch(PATCH.as_bytes());
    let hunk = &files[0].hunks[1];
    assert_eq!((hunk.old_start, hunk.new_start), (20, 21));
    assert_eq!(
        hunk.lines,
        [
            DiffLine::Del("-- a/looks-like-a-header".into()),
            DiffLine::Add("++ b/also-looks-like-one".into()),
        ]
    );
}

#[test]
fn a_missing_final_newline_is_marked_after_the_last_line() {
    let files = parse_patch(PATCH.as_bytes());
    let lines = &files[1].hunks[0].lines;
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(lines[2], DiffLine::NoNewline);
}

#[test]
fn a_deleted_file_is_named_by_its_old_name() {
    let files = parse_patch(PATCH.as_bytes());
    assert_eq!(files[2].name(), "gone.txt");
}

#[test]
fn nothing_yields_no_files_and_garbage_a_file_without_hunks() {
    assert_eq!(parse_patch(b""), []);
    let garbage = "* Unmerged path x\n@@ nonsense @@\n+++ b/x\ndiff --git \n@@ -a,b +c @@\n";
    let files = parse_patch(garbage.as_bytes());
    assert_eq!(files.len(), 1, "{files:?}");
    assert!(files[0].hunks.is_empty(), "{files:?}");
}

/// What [`parse_patch`] promises for any input at all: it returns, no line
/// holds a line break, and the counts of a file agree with the lines it kept.
fn check_any_patch(patch: &[u8]) {
    for file in parse_patch(patch) {
        let (mut added, mut deleted) = (0, 0);
        for line in file.hunks.iter().flat_map(|h| &h.lines) {
            match line {
                DiffLine::Add(_) => added += 1,
                DiffLine::Del(_) => deleted += 1,
                DiffLine::Context(_) | DiffLine::NoNewline => {}
            }
            assert!(
                !line.text().contains('\n'),
                "a line holds a line break: {line:?}"
            );
        }
        assert_eq!(
            (added, deleted),
            (file.added, file.deleted),
            "{:?}: the lines kept against the counts",
            file.name()
        );
    }
}

#[test]
fn inputs_that_once_were_trouble_keep_the_promise() {
    for patch in [
        "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@ section\n one\n-two\n+2\n\\ No newline at end of file\n",
        "diff --git \"a/tab\\there\" \"b/tab\\there\"\nold mode 100644\nnew mode 100755\n",
        "diff --git a/a b b/a b\nrename from a b\nrename to c\n@@ -0,0 +1 @@\n+x\n@@ -9999999999999999999 +1 @@\n",
        "@@ -1 +1 @@\n+orphan\ndiff --git \n@@ -1,-5 +1,3 @@\n \n",
    ] {
        check_any_patch(patch.as_bytes());
    }
}

/// Lines that look like parts of a patch, so that random input reaches the
/// parser's states and not only its first test.
fn patch_like_line() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("diff --git a/x b/x".to_owned()),
        Just("diff --git \"a/q\\\"x\" \"b/q\\303\"".to_owned()),
        Just("new file mode 100644".to_owned()),
        Just("deleted file mode 100644".to_owned()),
        Just("old mode 100644".to_owned()),
        Just("new mode 100755".to_owned()),
        Just("rename from \"a\\".to_owned()),
        Just("copy to b".to_owned()),
        Just("--- a/x".to_owned()),
        Just("+++ /dev/null".to_owned()),
        Just("Binary files a/x and b/x differ".to_owned()),
        Just("\\ No newline at end of file".to_owned()),
        "@@ -[0-9]{0,3}(,[0-9]{0,2})? \\+[0-9]{0,3}(,[0-9]{0,2})? @@.{0,4}",
        "[ +\\-\\\\@a-z\"/]{0,8}",
    ]
}

proptest! {
    #[test]
    fn any_bytes_keep_the_promise(patch in proptest::collection::vec(any::<u8>(), 0..512)) {
        check_any_patch(&patch);
    }

    #[test]
    fn any_patch_like_text_keeps_the_promise(
        lines in proptest::collection::vec(patch_like_line(), 0..40),
    ) {
        check_any_patch(lines.join("\n").as_bytes());
    }
}
