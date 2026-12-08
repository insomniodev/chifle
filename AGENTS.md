# chifle

A small, read-only terminal viewer for git history: a commit log and, one level
in, the diff of a commit. It exists because multi-panel git TUIs are unusable on
a phone over SSH, so every decision favours narrow screens and plain keys.

Rust, ratatui and crossterm. Git is read by running the `git` binary. It began
as a rewrite of the Go program in `../chifle-go` and has since grown past it:
the two no longer draw the same screens.

## Rules that shape every change

- **Read-only.** chifle never writes to a repository: no staging, checkout or
  rebase, and git runs with `--no-optional-locks` so even `git status` leaves
  the index alone. `git diff` refreshes the index on disk whatever it is told,
  so uncommitted changes are read with `git diff-index`. A test asserts the
  index is unchanged.
- **One screen at a time.** The log, a diff, or a list that belongs to one of
  them (the files of a diff, the keys) fills the window. Nothing shows two of
  them at once, at any width. Laying the two versions of a file side by side
  is still one diff.
- **A wide window is used, not filled.** More width buys more columns, more
  of each subject and more key hints, never distance: what belongs together
  stays together, so the columns of a wide log row come before the subject
  and the counts of a file list follow its longest name.
- **Nothing is wider than the window.** Every rendered row fits the width it
  was laid out for, including wide characters, emoji and tabs. Tests check this
  at every width from 8 to 130.
- **Plain keys only.** Every action is reachable with unmodified keys, because
  Ctrl and Esc are awkward on phone keyboards. Where `ctrl+c` or `esc` is
  bound, it is a shortcut for something plain keys can also do.
- **Output is independent of the user's git config.** See
  [Running git](#running-git).
- **Repository content is untrusted text.** Anything from a commit, a file, a
  ref name or git's error output goes through `clean` in `src/render/text.rs`
  before it is drawn, so escape sequences and bidi overrides cannot reach the
  terminal.
- **No `unsafe`.** The lint in `Cargo.toml` forbids it.

## Layout

```
src/main.rs      entry point: argument split, opens the repository
src/git/         runs git, parses its output into plain structs
src/render/      structs -> rows of styled text for a given width
src/ui/          the interface as a state machine: two screens, keys, mouse
src/worker.rs    carries out what the interface asks of git, on threads
src/terminal.rs  the event loop: crossterm events in, ratatui frames out
tests/           tests that need a repository, the binary or a terminal
```

Dependencies point one way: `ui` -> `render` -> `git`. `git` uses nothing from
the others and has no terminal code; `render` does no I/O and knows no keys;
`ui` does no I/O either. Only `worker` and `terminal` touch the outside, and
they hold no decisions. Keep it that way, since it is what lets each layer be
tested alone.

| File | Holds |
| --- | --- |
| `src/git/mod.rs` | `Repo`, `open`, `head`, `dirty`, status parsing, `Error`, the one place a git command is put together |
| `src/git/log.rs` | `Commit`, `Ref`, `LogStream` (pull-based `git log` reader), `Batch`, `Stat`, `stats` |
| `src/git/diff.rs` | `Diff`/`FileDiff`/`Hunk`/`DiffLine`, `show`, `uncommitted`, `parse_patch` |
| `src/render/text.rs` | `clean`, `wrap`, `cut`, `split_cells`, truncation, `age`, `width` |
| `src/render/theme.rs` | `Theme` |
| `src/render/log.rs` | `log_row` and its width tiers, `dirty_row`, `group_row`, `Calendar`/`DateGroup`, ref chips |
| `src/render/diff.rs` | `layout_diff` in both layouts, `Layout`, `DiffRow`, `changed_cells`, collapse rules, `file_title`, `file_row` |
| `src/ui/mod.rs` | `App`, `Msg`, `Effect`, `update` dispatch, `view`, framing, footer hints, help |
| `src/ui/log.rs` | log screen: loading, cursor, the window with its date headers, sizes, filter |
| `src/ui/diff.rs` | diff screen: loading, scrolling, collapse, context, layout choice, the list of files |

## How it works

### Running git

All git processes start in `Repo::command`, which pins the options that user
configuration could otherwise change. Each subcommand adds its own
(`patch_args`, the `--format` in `log.rs`). Every test repository runs under a
deliberately hostile config (`color.ui=always`, `diff.noprefix`,
`diff.relative`, `format.pretty`, ...); when you add a git invocation or parse
a new piece of output, add the setting that could break it to `HOSTILE_CONFIG`
in `tests/common/mod.rs`.

Records are separated with NUL and fields with `\x1f`, never by whitespace.
The fields git fills in come first and free text (author, subject) last, so a
separator inside a name cannot shift them.

git's output is bytes. It becomes `String` at this boundary, lossily, so every
layer above works with valid UTF-8. Paths that go back to the file system
(untracked files) keep their bytes.

### Log

`Repo::log` starts `git log` and returns a `LogStream`. Batches are pulled from
it with `next_batch(n)`, and git simply blocks on its pipe until more is
wanted. The interface asks for the next batch only when the cursor nears the
end of what is loaded (see `LOG_AHEAD`), or when `want_all` is set (the filter
and `G` need every commit). The count in the title carries a `+` until the
stream ends.

Arguments the user passes go to `git log` (revisions, filtering options, paths
after `--`). Options that change what git prints are not supported;
`parse_record` rejects such output instead of misreading it.

Commits are shown under date headers: one group for each of the last seven
days and one for each month before them (`render::Calendar`). The headers
exist only on screen. `cursor` and `top` count rows of the list, and
`window()` in `ui/log.rs` turns a top row into the lines the body shows, with
the header of the top row's group always first. The view, taps and scrolling
all go through it, so they agree on where everything is.

How much a commit changed is not part of the log: it would make git diff
every commit it lists. `Request::Stats` asks for the commits in and just below
the window, one request at a time (`want_stats`, called after every message),
and `Repo::stats` reads them with one `git show --numstat -z`. The answers are
kept by hash across reloads. A row draws its size as a one-cell meter, with the
line counts beside it from 72 cells (`log_row` documents the width tiers).

### Diff

`Repo::show` runs `git show` for a commit (a merge is compared with its first
parent); `Repo::uncommitted` runs `git diff-index HEAD` and appends untracked
files, read from disk as additions. `parse_patch` turns unified diff text into
structs and trusts the line counts in hunk headers to find where a hunk ends.

`render::layout_diff` produces every row of a diff for one width. Each
`DiffRow` carries what the interface needs to find things again:

- `seq` identifies a source line across re-layouts, so a resize or a wrap
  toggle keeps the same content at the top.
- `file` and the line numbers in `RowKind::Code` identify a line across
  reloads, so changing the amount of context keeps the place (`keep_place`).
- `kind` tells taps and Enter which rows are file headers or collapsed
  placeholders.

The whole diff is laid out again whenever the width or a display setting
changes. Large files start collapsed (`default_collapsed`), which is what keeps
that cheap.

Within a hunk a run of deleted lines pairs up, in order, with the run of added
lines after it. `changed_cells` finds the part of each line of a pair that
differs from the other, and it is drawn in a style of its own when the two are
alike enough to be one line edited. `split_cells` is how that style follows
the text through wrapping and panning.

Hunks have two layouts: unified, and side by side from `SPLIT_MIN_WIDTH`, where
the same pairs share a row. The window decides which until `s` does
(`AUTO_SPLIT_WIDTH`). A side-by-side row takes the `seq` the unified layout
gives its deleted line, or its added line when it has no deleted one, so either
layout finds the other's rows.

The list of files (`t`, or a tap on the pinned row) is part of the diff
screen's state and fills the window while it is open; `render::file_row` draws
its rows.

### UI

`App` is a state machine. `App::update` takes a `Msg`, which is either input
from the terminal or a reply from git, changes the state, and returns the
`Effect`s it wants carried out. `App::view` draws the state as rows.

- **No I/O in `update`.** A read of git is an `Effect::Git(Request)`. The
  `Worker` runs it on a thread and the answer comes back as a `Msg`. The clock
  is a message too (`Msg::Now`), so `view` draws from state alone.
- **Replies are tagged.** `LogState::generation` and `DiffState::request`
  number the requests; a reply with an old number is dropped. Bump them
  whenever the thing being waited for is no longer wanted.
- **Replies arrive in any order.** The log, the branch and the work tree
  status are read side by side, and a reload empties the list until its first
  batch lands. Anything that must survive that is kept by identity, not by
  row number (`LogState::reselect` holds a hash).
- **The first row of the log may be a pseudo-row** for uncommitted changes.
  Go through `log_rows` and `commit_at` instead of indexing `commits` by
  cursor.
- **`frame` is the safety net**: it forces exactly `height` rows, none wider
  than the window, whatever the screens returned.
- Screen rows are fixed: the log has a title bar, an error when the log ended
  in one (`log_bars`), and a footer; the diff has a title bar, a pinned row,
  and a footer. `body_height(bars)` gives the rest.
- The footer takes its hints most useful first and shows as many as fit, so a
  screen lists all of them and the width chooses.

`Worker` owns the running `git log`: one thread per generation, which reads a
batch each time it is asked and is stopped when the next generation starts.
`terminal::run` is the only loop: it waits for a terminal event or a reply,
feeds it to `update`, hands the effects on, and draws. A panic, an error or a
signal (SIGTERM, SIGHUP, SIGINT) ends it through the same door as `q`, so the
terminal is always given back: normal screen, cooked mode, mouse released.

Styling uses only the terminal's sixteen base colours and text attributes, so
there is no light/dark detection. A highlighted row is one span in one style
across its whole width, so the highlight has no gaps.

## Commands

```sh
make build     # target/release/chifle
make test      # cargo test
make check     # what to run before calling work done: fmt, clippy, tests
cargo test --lib                                      # no repository, no terminal
CHIFLE_SKIP_TERMINAL_TEST=1 cargo test                # without the tmux test
UPDATE_GOLDEN=1 cargo test --lib render::             # rewrite the snapshots
```

There is no CI yet.

## Testing

Each layer is tested at its own level:

- **`src/git`**: parsers against literal input (unit tests next to the code),
  and the real git binary against throwaway repositories
  (`tests/git_repo.rs`).
- **`src/render`**: table tests for the text helpers, and golden snapshots of
  log rows, diff layouts and file lists at several widths in
  `src/render/testdata/` (`src/render/tests.rs` holds what the tests share,
  `src/render/tests/` the tests by screen). Snapshots hold the text with
  styling stripped and a `|` marking the end of each row, so what is a matter
  of style, such as the changed part of a line, is asserted on spans.
- **`src/ui`**: `update` and `view` driven by constructed messages, with no
  repository and no terminal (`src/ui/tests.rs` holds the harness,
  `src/ui/tests/` the tests by screen). The tests never run the effects
  `update` returns: they send the message git would have produced, in
  whatever order they want to try. They check the frame invariants after
  every message.
- **`tests/ui_repo.rs`** is the complement: it runs the effects through a
  real `Worker` against a repository, which is what shows that they ask git
  for the right things.
- **`tests/cli.rs`** runs the binary without a terminal, and
  **`tests/terminal.rs`** drives it in tmux at phone size with real key, mouse
  and resize events, and checks that the terminal is given back on `q` and on
  a signal. The latter fails without tmux unless `CHIFLE_SKIP_TERMINAL_TEST=1`
  says to skip it.

`tests/common/mod.rs` builds the repositories. Tests run in parallel in one
process, so nothing may change the environment or the working directory of the
test process: the isolation from the machine's git config travels with the
`Repo` (`Repo::open_with_env`) and with each command that is spawned.

Property tests (proptest) hold what must survive any input: the patch parser,
the text helpers, and every row that shows repository text. Each also runs a
fixed list of cases on every `cargo test`, so add a case for every text that
once broke a width or a parser.

After `UPDATE_GOLDEN=1`, read the diff of `testdata/`. A snapshot that was
regenerated without being read asserts nothing.

To look at a screen yourself, run the binary in tmux and capture the pane:

```sh
tmux new-session -d -s chifle -x 40 -y 16 -c /path/to/a/repo /path/to/chifle
tmux send-keys -t chifle j Enter
tmux capture-pane -t chifle -p
tmux send-keys -t chifle -l $'\e[<65;10;5M'   # wheel down
tmux kill-session -t chifle
```

`capture-pane -p` shows text only. Colours need a look at a real terminal.

## Pitfalls

- Measure text in terminal cells, never in bytes or chars. Use the helpers in
  `render/text.rs`, which walk grapheme clusters and measure each one the way
  ratatui's buffer does when it draws. `Line::width` and `str::width` measure
  whole strings and disagree with the buffer on some sequences.
- ratatui's buffer drops any cluster that holds a control character, and any
  of zero width. That is a second net under `clean`, not a replacement for it:
  bidi controls are not control characters to Rust.
- ratatui is 0.30, which split into `ratatui-core`, `ratatui-widgets` and
  `ratatui-crossterm`. Much published code is for 0.2x. Check signatures in
  `~/.cargo/registry/src/*/ratatui-core-*` against the version in `Cargo.lock`.
- crossterm reports key releases on some terminals. `terminal::translate`
  drops them; a new key binding belongs in `ui::Key`, not in a second
  translation.
