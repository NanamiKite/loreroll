# loreroll

Review replies from a mailing list, placed on the lines of the patch they talk about.

[Install](#install) · [Usage](#usage) · [Interface](#the-interface) · [JSON](#json-output) · [Exit codes](#exit-codes) · [The archive](#the-archive) · [Development](#development) · [Issues](https://github.com/NanamiKite/loreroll/issues)

A patch series is reviewed on the mailing list in plain text: a reviewer quotes the lines they mean with `>` and writes underneath. `loreroll open` fetches the thread from a public-inbox archive such as [lore.kernel.org](https://lore.kernel.org/), finds each quoted block in the patch, and puts the reviewer's words under the diff line, or the line of the commit message, that it names.

Run with no command, loreroll is a workbench for the series that `b4 prep` manages in a repository: each is shown as its branch holds it now, with the review of the version it sent last placed on the patches. A comment can be ticked once it is seen to. One that can no longer stand where it was sent says why. `loreroll status` tells the same as text or JSON.

loreroll is for contributors to projects that review on mailing lists (the Linux kernel, QEMU, U-Boot, Git) who already use [public-inbox](https://public-inbox.org/) and [b4](https://b4.docs.kernel.org/). Those show a thread as mail. loreroll shows the patch with the thread's replies attached to its lines, which they do not.

Each placed comment carries a confidence, `high`, `medium` or `low`, and the reason it sits where it does. A comment lands on a line only when what it quotes names that line, alone or together with its surroundings. Otherwise it stays with what is certain: the file, the top of the patch, or the series as a whole.

The plain-text form of an invented thread. Each diff line is preceded by its line numbers before and after the change. A comment that quotes no line sits at the top of the patch; one that quotes a line sits under that line, and a reply to it sits there too:

```text
  ╭ Chun Wei · 2026-03-02 · low (no quoted line) · top of patch 1
  │ Overall this looks good to me. Please add the hardware manual's reset
  │ timing to the commit message.
  ╰─────────────────────────────────────────────────────────────────────────────────────────────────
  ── [PATCH] frob: reset the device once it is enabled  Ada Stone <ada@example.org> · 2026-03-02
  ── commit message ────────────────────────────────────────────────────────────────────────────────
  │ Reset the device after it is enabled, so that a device left in an
  │ unknown state starts clean.
  │
  │ Signed-off-by: Ada Stone <ada@example.org>
  ── notes ─────────────────────────────────────────────────────────────────────────────────────────
  │  drivers/frob.c | 2 +-
  │  1 file changed, 1 insertion(+), 1 deletion(-)
  diff --git a/drivers/frob.c b/drivers/frob.c
  @@ -41,8 +41,8 @@ static int frob_probe(struct device *dev)
     41    41 │       int ret = frob_enable(f);
     42    42 │       if (ret)
     43    43 │           return ret;
     44       │ -     frob_reset(f->dev);
           44 │ +     frob_poll(f->dev);
  ╭ Ben Okafor · 2026-03-02 · high (unique quote)
  │ frob_poll() sleeps for up to 20 ms, and the caller still holds the
  │ device lock here.
  ╰─────────────────────────────────────────────────────────────────────────────────────────────────
  ╭ ↳ Ada Stone · 2026-03-02 · high (reply to a comment)
  │ Right. I will drop the lock around the call and take it again
  │ afterwards.
  ╰─────────────────────────────────────────────────────────────────────────────────────────────────
     45    45 │
     46    46 │       return 0;
     47    47 │   }
     48    48 │
```

## Status

Pre-release. What works:

- `loreroll open` with the terminal interface.
- The workbench, and `status`: the series `b4 prep` manages in a repository, each with what `b4` says of it and the review of the version it sent last.
- `--json` and the plain-text form.
- The archive client and its cache: one request at a time, and a local copy of each thread.
- A personal `[x]` checklist of review comments, kept in the state file.
- Outdated comments: a comment that cannot stand where it was sent says why.
- Collecting the trailers a review collected with `b4 trailers`: which `b4` would add, and adding them to the patches.
- `check`, `edit-cover` and `send`: what the checker said of each patch, whom the cover letter names, and the messages as they would go out.
- The panel the workbench opens with `p`: a finding fixed in the editor at its line, the cover letter taken as marked, and what would go out looked over before it is sent.

The workbench and `status` read only: to read a series they run `git` and `b4 prep --show-info`. `trailers` lists the trailers `b4` would add. `trailers --apply`, and `y` in the box of trailers, have `b4` rewrite the commits of the branch. `check` says what the checker found and rewrites nothing. `edit-cover` says whom the cover letter names; with `--collect`, as with `c` on its tab in the workbench, `b4` rewrites the letter, and with it every commit after it. `Enter` on a finding in the workbench rewrites the patch with what the editor left, and the patches after it. `send` has `b4` write the messages out to be looked over, and sends them only as follows.

Mail goes out only through `b4 send`, and only after a person says so on a terminal: with `send --reflect` or `send --live` on the command line and then a `y` there, whereupon `b4` asks once more itself; or in the workbench, with `s` on the tab of what would go out and then a second `y` in the box that asks. `send` alone sends nothing, `--json` never sends, and nothing is sent where no terminal can be asked. `--reflect` sends to the person alone, and is what stands under the mark first.

Planned, not there yet:

- Rerolls started from the workbench.
- An MCP server for coding agents.

## Install

Install from source with Cargo:

```sh
cargo install --git https://github.com/NanamiKite/loreroll
```

This puts the `loreroll` binary in Cargo's bin directory, `~/.cargo/bin` by default. It needs Rust 1.98 or newer; the `mail-parser` dependency sets that floor. There are no packaged releases.

## Usage

```text
loreroll [--refresh] [--cache-dir <dir>] [<branch>]
loreroll open [--json] [--refresh] [--cache-dir <dir>] <url | msgid>
loreroll open --json --file <thread.mbox>
loreroll open --json < thread.mbox
loreroll status [--json] [--refresh] [--cache-dir <dir>]
loreroll trailers [--apply] [--json] [--refresh] [--cache-dir <dir>] [<branch>]
loreroll check [--json] [<branch>]
loreroll edit-cover [--collect] [--edit] [--json] [<branch>]
loreroll send [--no-sign] [--json] [<branch>]
loreroll send --reflect | --live [--no-sign] [<branch>]
loreroll --help | --version
```

`<url>` is a thread address on a public-inbox instance, for example `https://lore.kernel.org/all/<msgid>/T/#u`. A `<msgid>` on its own is looked up on lore.kernel.org/all; `--` before it takes it as it is, so that one starting with `-` can be given. `--file` reads the thread from an mbox or mbox.gz file and `-` from stdin; neither touches the archive or the state file. `-` needs the thread piped in: with the terminal as its input the command is refused and the exit code is 2, whatever the output.

With no command, loreroll is the workbench: it shows the series that `b4 prep` manages in the repository around the current directory, and opens on the one committed to last, or on `<branch>` when it is named. `status` tells of the same series and takes no thread. `trailers` is about one series: the one on `<branch>`, or the one committed to last when no branch is named. With `--refresh`, the workbench and `status` ask the archive about every thread the cache holds, and `trailers` about the one it reads. `--json` is refused for the workbench, which draws on a terminal; `status --json`, `trailers --json`, `check --json`, `edit-cover --json` and `send --json` print as JSON.

`check`, `edit-cover` and `send` are about one series as `trailers` is: the one on `<branch>`, or the one committed to last when no branch is named. `check` and `send` have `b4` work in the work tree the branch is checked out in, and are refused, with the exit code 1, when the branch is checked out in no work tree or that work tree has changes not committed. `edit-cover` tells of the letter whatever the work tree holds; its `--collect` and `--edit` need the branch checked out in a work tree without changes not committed. The three take no `--refresh` and no `--cache-dir`, and ask neither the archive nor the state file. `check` has `b4` say what the checker found in each patch. `edit-cover` says whom the cover letter names, and has `b4` collect into the letter or opens it in the editor. `send` has `b4` write the messages out as they would go out and shows them; they are sent only with `--reflect` or `--live`, after the terminal is asked.

A thread is shown in one of three ways:

- with `--json`, as one JSON document;
- without `--json`, when the output is a terminal, as the interface below;
- without `--json`, when the output is not a terminal, as plain text: every patch of the newest series with the cards open, 100 columns wide.

Without a terminal to draw on, the workbench tells of the series as `status` does.

### `status`

`status` prints one block per series, in the order the workbench shows them, the series committed to last first. The first line names the repository and the branch checked out there. A block names the branch, the version the series works towards and how many patches it holds, then lists the patches by the first seven characters of their commit and by subject. It says what `b4` asks of the series, or why `b4` said nothing, and last what the review of the version sent last comes to, or why there is none to read:

```text
/home/ada/linux on master
b4/frob v2 1 patch
  44fb582 frob: reset the device once it is enabled
  b4: recipients to collect; patch checks to run
  review of v1: 3 comments, 1 ticked, 1 outdated, Signed-off-by: 1
b4/poll v1 0 patches
  b4 said nothing: `b4` works on a branch only in a work tree without uncommitted changes
  not sent yet
```

Both are said in brackets after the patch count: `in a work tree of its own` for a series checked out in another work tree, `with changes not committed` for one whose work tree has changes to tracked files that were not committed. What `b4` asks is a list joined with `; `: `cover letter to edit`, `recipients to collect`, `recipients to collect with --auto-to-cc`, `prerequisite series to be merged first`, `patch checks to run`, `dependencies to check`, `patch checks failing`. A series that sent nothing says `not sent yet`. One whose review could not be read says `the review of v1 could not be read:` and the reason. After the series come the branches `b4` manages whose cover letter cannot be read, each with the reason.

A series whose start only `b4` can say, because its cover letter is not the first commit of the branch, and which `b4` said nothing of, has `patches not known` in place of the count. Its review is not read either.

### `trailers`

`trailers` has `b4 trailers -u` say which trailers the review of the version a series sent last collected, and adds them with `--apply`. `b4` reads the thread from the copy loreroll keeps in its cache: the thread is brought in as `status` brings it, so the archive is asked only when the copy is stale, or always with `--refresh`. `b4` is asked for nothing else: it runs offline, on a mailbox written out of the cache. The mailbox is written into a temporary directory under `TMPDIR`, and is deleted once `b4` has answered.

Without `--apply`, `b4` is stopped short of changing anything and lists what it would add. The listing is printed as `b4` says it:

```text
b4/probe, review of v1: b4 would add:

Finding code-review trailers for 2 commits...
---
frobnicator: check the return value
  + Reviewed-by: Rev <rev@example.org>
    via: https://lore.kernel.org/all/r1@example.org

To add them to the patches, run `loreroll trailers --apply b4/probe`: b4 rewrites the commits of the branch.
```

When `b4` found none, the one line is `b4/probe, review of v1: b4 found no trailer to add.` With `--apply`, `b4` adds the trailers to the patches, rewriting the commits of the branch. That needs `git-filter-repo`, as `b4` does. What is printed then is `b4/probe, review of v1:`, an empty line, then what `b4` said, which ends in `Trailers updated.` or says `No trailer updates found.`

`b4` works on the branch where it is checked out, in a work tree without uncommitted changes. When that is not so, the exit code is 1 and one sentence is on stderr, with `--json` too. The same goes for a series that sent nothing and for a `<branch>` that is none of the series:

```text
loreroll: b4/probe: is checked out in no work tree, and `b4 trailers` works on the branch where it is checked out
loreroll: b4/probe: `b4` works on a branch only in a work tree without uncommitted changes
loreroll: b4/probe has not been sent yet: there is no review to collect trailers from
loreroll: no series b4 prep manages is on a branch named `b4/none`
```

With no branch named and no series in the repository, the sentence is `loreroll: no series b4 prep manages in /home/ada/linux`.

### `check`

`check` has `b4 prep --check` say of each patch what the checker found: checkpatch, or the command the repository names in `b4.prep-perpatch-check-cmd`, `check` in the sample below. It runs in the work tree the branch is checked out in and rewrites nothing. Each patch is listed with its mark, and under it every finding with the checker, the file and the line it is about:

```text
b4/probe, v1: what the checker said of 3 patches
  ✓ 67bfa7519d54 frobnicator: check the return value
  ✗ 9ba3b5faa1c9 frobnicator: add a comment
      check: a.c:6: ERROR: do not use C99 // comments
      check: a.c:7: WARNING: line over 100 characters
  ! e0ebc006c47e frobnicator: add b.c
      check: b.c:3: WARNING: missing a blank line after declarations
      check: b.c: does MAINTAINERS need updating?

  1 patch passed, 3 warnings, 1 error
```

A patch is marked `✓` when the checker said nothing of it, `!` when what it said was warnings only, and `✗` when it said an error. The last line counts the patches that passed, then the warnings and the errors, each finding one. What the checker found is no failure of the command: the exit code is 0. When `b4` said nothing of any patch, what it said is printed after `b4 could not check the patches:`.

When `b4` finds no checker to run, the exit code is 1 and one sentence is on stderr, with `--json` too:

```text
loreroll: b4/probe: b4 prep --check in /home/ada/linux: exited with status 1: Not able to find checkpatch and no custom command defined.
```

`b4` works on the branch where it is checked out, in a work tree without uncommitted changes, as for `trailers`. When it cannot, and when no series is on the branch named, the exit code is 1 and one sentence is on stderr, with `--json` too. The sentences are those of `trailers`, each said of its branch; no series needs to have been sent:

```text
loreroll: b4/probe: is checked out in no work tree, and `b4` works on a branch where it is checked out
loreroll: b4/probe: `b4` works on a branch only in a work tree without uncommitted changes
loreroll: no series b4 prep manages is on a branch named `b4/none`
loreroll: no series b4 prep manages in /home/ada/linux
```

### `edit-cover`

`edit-cover` says whom the cover letter names as it goes out: the `To:` and `Cc:` of its last paragraph, where `b4` and every mailing list read them. A letter that names no one says so. What `b4` says the letter wants comes next, when `b4` says anything, and what can be done with the letter comes last:

```text
b4/probe, v1: the cover letter names no one yet.
b4 says it wants: recipients to be named, recipients to be collected with --auto-to-cc.
To have b4 collect into the letter whom the patches name: `loreroll edit-cover --collect b4/probe`.
To open the letter in the editor: `loreroll edit-cover --edit b4/probe`.
```

What `b4` says the letter wants is a list joined with `, `: `the letter to be edited`, `recipients to be named`, `recipients to be collected with --auto-to-cc`.

With `--collect`, `b4 prep --auto-to-cc` collects into the letter whom the patches name; whom the letter names already stays. The letter is rewritten, and with it every commit after it, which needs `git-filter-repo`, as `b4` does. The list is printed as the letter is now, an empty line, then what `b4` said, then the line about the editor:

```text
b4/probe, v1: the cover letter names, as it goes out:
  To: Series List <series@example.org>

Collecting To/Cc addresses
    + To: Series List <series@example.org>
---
You can trim/expand this list with: b4 prep --edit-cover
Invoking git-filter-repo to update the cover letter.
New history written in 0.01 seconds...
Completely finished after 0.02 seconds.
To open the letter in the editor: `loreroll edit-cover --edit b4/probe`.
```

With `--edit`, `b4 prep --edit-cover` opens the letter in the editor, with the terminal to it. The editor is the one `core.editor` names in the repository, else `EDITOR`, else `vi`; it is handed to `b4` through git's configuration for that one run, and nothing is written to any configuration. A `GIT_CONFIG_*` the person exported stays whole: the editor is added to it, numbered after their entries, and being numbered last is the one git goes by. What `b4` says of it is said on the terminal by `b4` itself and taken down nowhere; once the editor ended, the list is printed as the letter is then. With both, `b4` collects first and the editor opens after.

Both are offered only when the branch is checked out in a work tree; without one the letter is told of all the same. With `--collect` or `--edit`, a work tree that has changes not committed is refused by `b4` itself, and the exit code is 1. With `--collect` the sentence names the command as it ran and says what `b4` said of it:

```text
loreroll: b4 prep --auto-to-cc in /home/ada/linux: exited with status 1: CRITICAL: Repository contains uncommitted changes.
          Stash or commit them first.
```

A `<branch>` that is none of the series, a repository with none, and a directory in none are refused as for `check`.

### `send`

`send` has `b4 send -o` write the messages of the series out as they would go out, the cover letter first and then each patch, into a temporary directory under `TMPDIR` that goes with the command. Nothing is sent and no tag is made. The messages are listed by the file `b4` wrote each in and by subject, each with whom it is to, and whom it copies:

```text
b4/probe, v1: 1 message as they would go out, not signed as asked
  0001-frobnicator-check-the-return-value.eml  [PATCH] frobnicator: check the return value
    to: Series List <series@example.org>

Nothing was sent.
To send them to you alone first: `loreroll send --reflect --no-sign b4/probe`.
To send them to everyone they are addressed to: `loreroll send --live --no-sign b4/probe`.
```

A single patch goes out with no cover letter. `b4` signs the messages as the person has it configured, and sends nothing it cannot sign: with no key to sign with the exit code is 1, and the last of what `b4` said is on stderr, with `--json` too. `--no-sign` has `b4` not sign, and the listing says so:

```text
loreroll: b4/probe: b4 send -o <dir> in /home/ada/linux: exited with status 1: CRITICAL: Error signing: no key configured
          Run "patatt genkey" or configure "user.signingKey" to use PGP
          As a last resort, rerun with --no-sign
CRITICAL: patatt.signingkey is not set
```

With `--reflect` the series goes to the person alone, as `b4 send --reflect` sends it; with `--live`, to everyone it is addressed to. The messages are written out and listed first; then the command is spelled on the terminal and a `y` is needed, and `b4` asks once more itself:

```text
They go to you alone:
    b4 send --reflect --no-sign

b4 asks once more before anything leaves.
Send? [y/N]
```

Any other answer ends the command with `loreroll: nothing was sent` and the exit code 1. Without a terminal to ask nothing is sent either: the exit code is 1, and the sentence on stderr begins `sending needs the terminal, to ask first: nothing was sent.` `--reflect` with `--live` is refused, and so is either with `--json`, which never sends: the exit code is 2, and the sentence comes with the help. A break typed at either question, the command's own or the one `b4` asks, ends the command with the exit code `130`, and what was written out went with it: nothing is left under `TMPDIR`.

Said `y`, the series is looked at once more before `b4` is asked to send, for what goes out is what was written out. `b4` sends the branch the work tree has checked out, so the work tree is looked at as well as the branch. When the branch moved on since the messages were written out, when its work tree has changes not committed, or when it has another branch checked out since, or none, with `HEAD` detached, nothing is sent: the exit code is 1, and the sentence on stderr is `loreroll: nothing was sent: the series changed since b4 wrote the messages out`, ``loreroll: nothing was sent: the work tree has `b4/another` checked out since b4 wrote the messages out, and not `b4/probe` ``, or names the work tree or `HEAD`. The work tree is looked at before `b4` is asked to write them out and once it is done as well, for `b4` writes out whichever branch it has checked out: a series that moved meanwhile is refused before anything is asked, the same way and with the same exit code, saying `loreroll: b4/probe: the series changed while b4 wrote the messages out`, and one whose work tree has another branch checked out, or none, ``loreroll: b4/probe: the work tree has `b4/another` checked out, and not `b4/probe` `` or `loreroll: b4/probe: the work tree has no branch checked out: HEAD is detached`. `loreroll send` with neither `--reflect` nor `--live` is refused the same way, showing nothing of what `b4` wrote, which goes with the command. Each look is at where the branch and its work tree are, not at the messages themselves: a branch moved on and moved back between two looks is not told from one that stood still.

The rest is refused as for `check`: no series on the branch named or in the repository, a branch checked out in no work tree, a work tree with changes not committed.

## The interface

The interface is one column. It opens on the newest series version, at its first patch. From the top: the comments that belong to no line, the patch title, its commit message and the notes below `---`, then every file, hunk and diff line. A comment about a line is a card right under that line. A comment about a whole file stands at the end of that file. A thread without a patch series shows its comments alone.

The bar above the column names the series version, the subject and the patch, and counts the values collected for each trailer tag (`Reviewed-by`, `Signed-off-by`, and so on). The status line under the column counts the comments by confidence and says what the program is doing or what the last key did; with nothing to say of that, only `loreroll` and the counts stand. At the very bottom stands the action bar, in the workbench as over a thread, which names the keys of whatever is shown — the page, the panel, a message, the box that asks whether anything goes out, the box of the trailers, the commands — from the same place those keys are answered by, so that it names no key that does nothing. It takes one line where its keys fit and two where they do not; where two lines do not hold them all, the yes, the no, the way out and the commands stay, and the rest goes first. A box drawn over the page never covers the status line or the action bar. The terminal is left as it was, however the session ends.

### The workbench

With no command the interface is the workbench. It shows the series that `b4 prep` manages in the repository around the current directory, one at a time, and opens on the one committed to last, or on the branch named on the command line. A branch so named that is none of them is said so, and the first series is shown instead. A repository with no such series says so.

Each series is shown as its branch holds it now: every patch as a column like `open` shows, with the review of the version it sent last placed on the patches. That review is the thread of the cover letter as it was sent, which the cover letter on the branch remembers the Message-ID of; it is read from lore.kernel.org/all, or from the instance `LORE_BASE_URL` names. `[` and `]` step through the versions the series sent, as the `sent/*` tags and the cover letter tell of them, and stop at the ends. A series that sent nothing says so in place of the column. A review that could not be read says why.

The bar above starts with the branch, the version the series works towards (one more than the last one sent) and the title. It goes on with `patch N of M` when the series has more than one patch, `review of vN`, and the trailer counts as for a thread. The status line counts the comments, those ticked and those outdated, then says what the program is doing, what the last key did, or what `b4` asks of the series (`b4 asks: recipients to collect; patch checks to run`); with nothing to say of that, only `loreroll` and the counts stand.

`x` ticks or unticks the comment under the mark. The ticks are a personal checklist of what was seen to. They are kept in the state file under the series, by its change-id or by its branch when it carries none, and under the version: a tick on v2 says nothing of v3. For that every card in the workbench starts with a `[ ]` box, `[x]` once the comment is ticked. A thread opened with `open` has no box.

`T` asks `b4` which trailers the review of the version shown collected. A box over the page says what came of it: the trailers `b4` would add, and the command that adds them, `b4 -n --offline-mode --no-stdin trailers -u --use-local-mbox <mailbox> <Message-ID>`, as it runs, in the work tree the branch is checked out in. `<mailbox>` is the thread written out of the cache into a temporary directory under `TMPDIR`; it is deleted when the workbench ends or is interrupted. Ending the workbench while `b4` is adding the trailers waits for `b4`: when it then says no trailer was added, that is on stderr once the workbench has ended, and the exit code is 1. `y` lets `b4` add them, which rewrites the commits of the branch; they are offered once. `j` `k` scroll the box, `?` shows the commands of the box over it — the yes among them as by its key alone, and not from there — and `Esc` closes it, as `q` and `T` do. The page under the box answers no key until the box is gone. After `b4` added them, the series are read again. When `b4` refused, the box says why.

`p` opens a panel over the page for the series shown: what is to be done before it is sent. A series not sent yet has no review to place, and says so on its page, with what `p` does there: `p  before sending: the checker's findings, whom the cover letter goes to, what would go out`. Three tabs are walked round with `Tab` and `Shift+Tab`: the checker's findings, the cover letter, and what would go out. `b4` is asked one thing at a time; while it is at work the panel says so, and a key that would ask it something else says that `b4` is being asked something else. `j` `k` move the mark, `J` `K` scroll, `r` has `b4` say the tab again, and `q`, `Esc` or `p` close the panel. The page under it stays, and answers nothing until the panel is gone. The panel's title says the branch, whether `b4` signs, and the tab — on a narrow terminal, without the tab's number —; what the tab shows scrolls under the title, with what was last done, or why nothing was, at its end. The panel's keys stand in the action bar, under the box, and `?` opens the commands there as everywhere.

The checker's findings are listed as `check` lists them, and the mark stands on the findings. `Enter` stops the series at the patch as the checker saw it, so that the line is where the finding says, and opens the editor on the file at that line; the editor is chosen as for `edit-cover --edit`. When the editor ends, what it changed in the files the patch holds is folded into the patch, the patches after it are put back on top, and `b4` is asked to check again. The work tree must hold no change to a tracked file that is not committed: otherwise the panel says so, naming what would end up in the patch, and nothing is opened. A file no commit tracks is left as it is, whoever put it there — a backup the editor leaves among them — and what is done to the branch meanwhile names it. Where the fix and a later patch meet the same lines, git stops: the panel says in which work tree, and that `git rebase --continue` or `git rebase --abort` is the way on or back.

The tab of the cover letter says whom the letter names as it goes out, each with an `[x]` box: all are kept. `Space` keeps or drops the one under the mark. `Enter` has `b4` take the letter as marked, which rewrites it and every commit after it, and what the branch holds is then checked against what was marked, not what `b4` said. `c` has `b4` collect into the letter whom the patches name, and what `b4` said stays under the list. `e` opens the letter in the editor by way of `b4`. When every recipient is kept, `Enter` says the letter is as it goes out. A recipient the letter names twice is one in each place: the box under the mark keeps or drops that one.

The tab of what would go out has `b4` write the messages out, as `send` does, into a temporary directory under `TMPDIR` that is taken away as soon as they are read in; they are listed with subject and `to:`. `Enter` shows a message as `b4` wrote it: its subject, its name and whom it goes to (`to:`, `cc:`) stay over the text, which scrolls with `j` `k`, `J` `K`, `PgDn` and `PgUp`; `Enter` leaves it for the list, and `q`, `Esc` and `p` close the panel, as before. While it is shown the tab answers none of its keys. When `b4` cannot sign, the panel says why and that `S` has `b4` not sign: `S` has `b4` write them out without a signature, and `S` again as configured. Ending the workbench while `b4` is still writing them out waits for `b4`, so that the directory goes with the work that made it. What was written out stands for the series as the repository held it then, in the work tree that had it checked out: taken in again changed, or with its work tree on another branch or on none, the tab says the messages are not written out for the series as it is now, and `r` has `b4` write them out again. The work tree is looked at before `b4` is asked and once it is done, for `b4` writes out whichever branch it has checked out: with another branch checked out, or none, the tab says `b4 wrote nothing` and why, nothing of what `b4` wrote is kept, and `r` has `b4` write them out again once the series stands in its work tree.

`s` asks, in a box over the panel, whether anything goes out. The box has a fixed frame. Its title says `sending <branch> · sign`, or `sending <branch> · --no-sign` when `b4` was asked not to sign. Under the title stays how many patches and messages would go out, and whom they go to, `to:` and `cc:`. The messages scroll between; a command too long for its own row stands among them, and `c` copies the command under the mark wherever it stands, through the terminal. Under all of it stays `what would go out for <branch>, and to whom:`, the two places — `to you alone` over `b4 send --reflect` and `to everyone` over `b4 send`, each with `--no-sign` when `b4` was asked not to sign — with the mark on one, and what a yes does, a warning where the mark is on `to everyone`. On a small terminal the messages give way first, down to nothing; the places and what a yes does are the last to go, and the action bar stays. In the box `Tab` moves the mark (`Shift+Tab`, the arrows and `h` `l` do as well), `j` `k` scroll, `Esc`, `n` and `q` send nothing, and no other key does anything. What was typed before the box was drawn is dropped, and so is what comes in the first moments after it: a yes answers what is seen. `?` shows the commands of the box over it, where the yes is listed as by its key alone, and not from there: `Enter` on it does nothing, so that the commands are never a way to send. Nothing is sent that was not written out and looked over first, nor for another series, nor from a work tree that has another branch checked out since, or none: changed since, in loreroll or in another terminal, the messages are written out again before anything is asked, on the second `y` as on `s`.

The first `y` asks once more. The second leaves the alternate screen at once — nothing more is asked on it — and on the terminal itself loreroll says, before `b4` runs:

```text
loreroll hands <branch> over to b4, which runs:
  <the b4 command, as the box showed it>
b4 is asking below · Ctrl-C belongs to b4
```

What was typed ahead is dropped. The series is looked at once more, as before the box came up; changed since, loreroll says `loreroll sends nothing: …` on the terminal, sends nothing, and has the messages written out again. Otherwise `b4` runs, and asks once more itself.

A break (`Ctrl+C`) typed while the editor or `b4` has the terminal is theirs: the workbench goes on. Ending the workbench while `b4` is rewriting the letter waits for `b4`, as it does for the trailers. The editor and `b4` read what the person answers on the terminal, whatever loreroll's standard input is: a workbench started with it redirected, as `loreroll < /dev/null`, is answered on the terminal all the same.

### Keys

A thread opened with `open` answers to:

| Key | Does |
|---|---|
| `j` `k`, `↑` `↓` | line down, up |
| `PgDn` `PgUp`, `J` `K`, `Space` | page down, up |
| `g` `G`, `Home` `End` | top, bottom |
| `n` `N` | next comment, previous comment |
| `c` `C` | fold the card under the mark, or all of them |
| `t` | comments that belong to no line: show, hide |
| `Tab` `Shift+Tab` | next patch, previous patch |
| `[` `]` | previous, next series version |
| `w` | wrap long lines, or cut them |
| `r` | ask the archive about the thread again, for a thread that came from the archive |
| `?` | the commands of what is shown |
| `q` `Esc` `Ctrl+C` | quit |

The workbench answers to the same keys, but `[` `]` and `r` do what follows, and `x`, `h` and `l` are added:

| Key | Does |
|---|---|
| `x` | tick the comment under the mark as seen to, or untick it |
| `[` `]` | previous, next version sent |
| `h` `H`, `l` `L` | previous, next series |
| `r` | ask `b4` and the archive about every series again |
| `T` | the trailers the review collected: ask `b4` which, and add them |
| `p` | before sending: the checker's findings, whom the cover letter goes to, what would go out |

Over each of them — the page, the panel, a message, the box that asks and the box of the trailers — `?` shows the commands of what is under, over it: first those that can be run now, each with its key and what it does; then, under a rule that says `not now`, those that cannot, each with why — `s` with `b4 has not written the messages out`, while `b4` has not. `j` `k` move the mark, `Enter` does the command under the mark, and `Esc` or `?` closes them (`q` too) back onto what was shown, which stands as it stood. Nothing that cannot be run now is run from there, and no key goes on to what is under them. Longer than the terminal, they scroll with the mark kept in view.

The action bar at the very bottom says, by what is shown: over a thread opened with `open`, `? commands · q quit`; over the page of the workbench, `p before sending · T trailers · ? commands · q quit`; over the panel, `Tab switch · Enter select · r refresh · ? commands · Esc back`; over a message, `j/k scroll · Enter back · ? commands · Esc close`; over the box that asks, `y continue · Tab change target · c copy command · Esc cancel` before yes was said, and after it `y send to you alone · n cancel` or `y send to everyone · n cancel`, written as a warning, yellow and bold, where the yes sends to everyone, as the line in the box that says what a yes does; over the box of the trailers, `y add · j/k scroll · ? commands · Esc close`, without `y add` when there is nothing to add; and over the commands themselves, `j/k move · Enter do · Esc close`.

The panel answers to these alone while it stands:

| Key | Does |
|---|---|
| `Tab` `Shift+Tab` | next tab, previous tab: the checker's findings, the cover letter, what would go out |
| `j` `k` | the next finding, recipient or message; the previous one |
| `J` `K` | scroll |
| `Enter` | on a finding: open it in the editor at its line. On the cover letter: write it as marked. On what would go out: show the message as `b4` wrote it |
| `Space` | keep the recipient under the mark, or drop them |
| `r` | ask `b4` again for what the tab shows |
| `c` | on the cover letter: collect whom the patches name |
| `e` | open the cover letter in the editor |
| `s` | send: asked first, in a box over the panel |
| `S` | sign as configured, or not at all |
| `?` | the commands of the tab |
| `q` `Esc` `p` | close the panel |

A message shown as `b4` wrote it answers to these alone while it is shown:

| Key | Does |
|---|---|
| `j` `k`, `↑` `↓` | scroll the message |
| `J` `K`, `PgDn` `PgUp` | scroll the message |
| `Enter` | leave it |
| `?` | the commands of the message |
| `q` `Esc` `p` | close the panel |

The box that asks whether anything goes out answers to:

| Key | Does |
|---|---|
| `Tab` `Shift+Tab`, `←` `→`, `h` `l` | move the mark: to you alone, or to everyone |
| `y` | yes; a second `y` sends what is under the mark |
| `c` | copy the command under the mark through the terminal |
| `j` `k` | scroll |
| `?` | the commands of the box |
| `Esc` `n` `q` | send nothing; the box is gone |

### Cards

An open card starts with the author, the date as `YYYY-MM-DD` (UTC), and the confidence with its reason in brackets, then shows the comment's new text. A comment at the top of a patch says `top of patch N`. A reply to another comment is marked `↳`; one that quotes the comment it answers sits where that comment sits. A folded card keeps one line: the author and the first line of the comment.

In the workbench a card starts with a `[ ]` box before the author, `[x]` once the comment is ticked as seen to, and a folded card keeps its box.

The confidence says where a comment sits:

| Confidence | Sits on |
|---|---|
| `high` | a diff line, or a line of the commit message or of the notes |
| `medium` | a diff line, a line of the commit message or of the notes, or a file |
| `low` | the top of a patch, or the series as a whole |

The reason says why:

| `reason` | The card says | Because |
|---|---|---|
| `unique_quote` | unique quote | the quoted text occurs once in the whole patch |
| `resolved_by_context` | placed by context | review order, the hunk under discussion, or several ambiguous lines taken together, settled it |
| `context_truncated` | quote cut with `[...]` | the quote ends in a `[...]` marker, so the comment may be about text that was cut |
| `same_file_ambiguity` | several matching lines in this file | the quoted text occurs several times, in one file only |
| `reply_to_comment` | reply to a comment | it answers an earlier comment, and sits where that one sits |
| `top_posting` | no quoted line | the comment has no quoted text above it |
| `quote_not_found` | quote not found in the patch | the quoted text matches nothing in the patch |
| `ambiguous_quote` | several matching lines | the quoted text occurs in several places, in more than one file |
| `unbound` | the series as a whole | the reply is attached to no patch |

A reply that quotes the comment it answers takes the confidence and the place of that comment, whatever they are. A reply that quotes nothing is placed like any comment that quotes no line.

### Outdated comments

In the workbench a comment that cannot stand where it was sent is counted as outdated, and the end of its card's head says why. It stands as high as it can:

| The head says | Because | The comment stands |
|---|---|---|
| `the line it was on is gone` | the line it was on is no longer a line of the patch | at the end of its file; at the top of its patch when it was on a line of the commit message or of the notes |
| `several lines read like the one it was on` | several lines read the same, and nothing tells them apart | at the end of its file |
| `its file is no longer changed` | the patch no longer changes the file | at the top of its patch |
| `its patch is gone from the series` | no patch of the series now can be told for the one it was on: not by its patch-id, nor by a title or files that name it and no other | with the series as a whole |

## JSON output

`open --json` prints one document. Abbreviated here to one series, patch, file, hunk, diff line and comment, with placeholders in angle brackets:

```json
{
  "schema_version": 1,
  "engine_revision": 2,
  "loaded": { "error": null },
  "thread": {
    "origin": { "lore": { "base_url": "https://lore.kernel.org", "inbox": "all", "msgid": "<message-id>" } },
    "series": [
      {
        "root": "<message-id of the cover letter>",
        "change_id": null,
        "base_commit": null,
        "version": 1,
        "expected_patches": 1,
        "subject": "<subject without the [PATCH …] tag>",
        "patches": [
          {
            "patch_no": 1,
            "msgid": "<message-id>",
            "subject": "<subject without the [PATCH …] tag>",
            "author": "<name and address>",
            "date": 1772442720,
            "message": ["<commit message, one entry per line>"],
            "notes": [],
            "trailers": [
              {
                "tag": "Signed-off-by",
                "value": "<name and address>",
                "from_msgid": "<message-id>",
                "author": "<name and address>"
              }
            ],
            "files": [
              {
                "path": "<path after the change>",
                "old_path": null,
                "status": "modified",
                "binary": false,
                "hunks": [
                  {
                    "old_start": 41, "old_count": 6, "new_start": 41, "new_count": 6,
                    "section": "<text after the second @@>",
                    "lines": [
                      { "id": 4, "kind": "added", "text": "<line without its +>", "old_no": null, "new_no": 44 }
                    ]
                  }
                ]
              }
            ]
          }
        ],
        "trailers": []
      }
    ],
    "comments": [
      {
        "msgid": "<message-id>",
        "in_reply_to": "<message-id>",
        "author": "<name and address>",
        "date": 1772445780,
        "anchor": {
          "target": { "line": { "series": 0, "patch_no": 1, "path": "<path after the change>", "line": 4 } },
          "confidence": "high",
          "reason": "unique_quote"
        },
        "text": "<the new text of the reply>"
      }
    ]
  }
}
```

- `thread.origin` says where the bytes came from: a `lore` address, a `file` path, or `stdin`. `thread.series` holds the series versions in ascending order, the newest last. `thread.comments` holds the replies in thread order, depth-first from the root.
- Each comment is one run of new text between a mail's quoted blocks. `text` holds that text alone: quoted lines, attribution lines, signatures and trailers are removed.
- `loaded.error` is `null`, or a sentence saying that the archive could not be asked and an older copy from the cache was used instead. The exit code is 0 either way.
- `date` is the `Date` header as unix seconds. A value that is absent is `null`; no field is left out.
- In a target, `series` is the index of an entry in `thread.series`, `patch_no` is the number from `[PATCH n/m]`, and `line` is the `id` of a diff line under `files`, `hunks`, `lines`. A target is `line`, `commit_message_line`, `file`, `patch` or `series`; a `series` target has `null` for its `series` when the thread holds no patch series.
- `files[].status` is `added`, `modified`, `deleted`, `renamed` or `copied`, and `old_path` is set when it differs from `path`. `lines[].kind` is `context`, `added` or `removed`; `old_no` and `new_no` are the line numbers before and after the change, `null` where the line does not exist on that side.
- `schema_version` changes when the shape changes; within one schema version only additive changes are made. `engine_revision` changes when parsing or placing starts producing different output for the same input.

When the thread cannot be brought in or shown, the document is one line instead and the exit code is 1:

```json
{"kind":"backoff","message":"fetching <url>: the archive asked for a pause (HTTP 503), retry after 120 s","status":503,"retry_after":120}
```

`kind` is `backoff`, `empty_thread`, `too_large` (the thread is over 64 MiB once decompressed), `io`, `invalid_locator`, `fetch`, `state` (the state file could not be opened), `branch` (a branch cannot be read as a series) or `command` (`git` or `b4` could not answer). `status` and `retry_after` are set for `backoff` only.

### `status`

`status --json` prints the series of the repository as one document. Abbreviated here to two series, the second with no patch and nothing sent, and to one branch that cannot be read:

```json
{
  "schema_version": 1,
  "engine_revision": 2,
  "root": "/home/ada/linux",
  "current": "master",
  "series": [
    {
      "branch": "b4/frob",
      "change_id": "20261207-frob-dfecd3601f64",
      "title": "frob: reset the device once it is enabled",
      "revision": 2,
      "patches": [
        {
          "commit": "44fb58269b3d1f0c8e2a7d5b6c4f0e9a1d3c5b7f",
          "subject": "frob: reset the device once it is enabled",
          "author": "Ada Stone <ada@example.org>",
          "date": 1772442720,
          "files": ["drivers/frob.c"]
        }
      ],
      "patches_known": true,
      "elsewhere": false,
      "dirty": false,
      "b4": {
        "branch": "b4/frob",
        "cover_subject": "frob: reset the device once it is enabled",
        "base_branch": null,
        "base_commit": "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4",
        "start_commit": "030276629742a21cd9c0b2b356d4c66cee6ee5c3",
        "end_commit": "44fb58269b3d1f0c8e2a7d5b6c4f0e9a1d3c5b7f",
        "series_range": "030276629742a21cd9c0b2b356d4c66cee6ee5c3..44fb58269b3d1f0c8e2a7d5b6c4f0e9a1d3c5b7f",
        "prefixes": null,
        "change_id": "20261207-frob-dfecd3601f64",
        "revision": 2,
        "cover_strategy": "commit",
        "needs_editing": false,
        "needs_recipients": true,
        "has_prerequisites": false,
        "needs_auto_to_cc": false,
        "needs_checking": true,
        "needs_checking_deps": false,
        "preflight_checks_failing": false,
        "commits": [["44fb582", "frob: reset the device once it is enabled"]]
      },
      "refused": null,
      "sent": 1,
      "review": {
        "version": 1,
        "msgid": "<msgid of the cover letter of v1>",
        "comments": 3,
        "ticked": 1,
        "outdated": 1,
        "trailers": { "Signed-off-by": 1 }
      },
      "unreviewed": null,
      "notice": null
    },
    {
      "branch": "b4/poll",
      "change_id": null,
      "title": "frob: poll the device instead",
      "revision": 1,
      "patches": [],
      "patches_known": true,
      "elsewhere": true,
      "dirty": true,
      "b4": null,
      "refused": "`b4` works on a branch only in a work tree without uncommitted changes",
      "sent": null,
      "review": null,
      "unreviewed": null,
      "notice": null
    }
  ],
  "unreadable": [
    { "branch": "b4/old", "reason": "<why its cover letter cannot be read>" }
  ]
}
```

- `root` is the top level of the work tree loreroll was started in, and `current` the branch checked out there, `null` when none is.
- `series` holds the series in the order the workbench shows them, the one committed to last first. `revision` is the version the series works towards, one more than the last one sent. `patches` holds the patches as the branch holds them, oldest first; `date` is the author date as unix seconds.
- `patches_known` says whether the patches are known: `b4` said where the series starts and ends, or the cover letter is the first commit of the branch. While it is false `patches` is empty and the review is not read; `refused` and `unreviewed` say why.
- `elsewhere` says that the branch is checked out in a work tree other than the one loreroll was started in, and `dirty` that that work tree has changes to tracked files that were not committed.
- `b4` is what `b4 prep --show-info` said of the branch, one field per line it answered. It is `null` when `b4` said nothing, and `refused` then says why.
- `sent` is the version sent last, `null` when none was. `review` is what the review of that version comes to: `comments` is how many were made on it, `ticked` and `outdated` how many of them are ticked and cannot stand where they were sent, and `trailers` per tag how many different values were collected. `review` is `null` when nothing was sent or the review could not be read; `unreviewed` says why in the latter case.
- `notice` says why the thread the review was read from is not the archive's latest word, as `loaded.error` does for a thread.
- `unreadable` holds the branches `b4` manages whose cover letter cannot be read, each with the reason.

When the repository cannot be read, nothing is printed as JSON: the exit code is 1 and one sentence is on stderr, as without `--json`.

### `trailers`

`trailers --json` prints one document:

```json
{
  "schema_version": 1,
  "engine_revision": 2,
  "branch": "b4/probe",
  "version": 1,
  "msgid": "p1@example.org",
  "result": "would_add",
  "b4": "Finding code-review trailers for 2 commits...\n---\nfrobnicator: check the return value\n  + Reviewed-by: Rev <rev@example.org>"
}
```

- `result` is `would_add` when `b4` lists trailers it would add, `nothing_to_add` when it found none, and `done` when it was let to add them.
- `version` is the sent version whose review collected the trailers, and `msgid` the Message-ID its thread is under.
- `b4` is what `b4` said: `null` when there was nothing to add.

When the trailers could not be collected, nothing is printed as JSON: the exit code is 1 and one sentence is on stderr, as without `--json`.

### `check`

`check --json` prints one document. Abbreviated here to one patch with one finding:

```json
{
  "schema_version": 1,
  "engine_revision": 2,
  "branch": "b4/probe",
  "version": 1,
  "checked": {
    "patches": [
      {
        "commit": "9ba3b5faa1c9",
        "subject": "frobnicator: add a comment",
        "findings": [
          {
            "level": "error",
            "checker": "check",
            "file": "a.c",
            "line": 6,
            "message": "ERROR: do not use C99 // comments"
          }
        ]
      }
    ],
    "counted": { "passed": 1, "warnings": 3, "errors": 1 },
    "said": "<what b4 said, whole>"
  }
}
```

- `version` is the version the series works towards, as `revision` is for `status`. `checked.patches` holds one entry per patch, in the order `b4` checked them; `commit` is the first twelve characters of the commit's hash, as `b4` writes it, and `findings` is empty when the patch passed.
- `level` is `error` or `warning`. `checker` is the name of the program `b4` ran. `file` is `null` when the checker names a line alone; `file` and `line` are both `null` when it names neither.
- `counted` says how many patches passed and how many warnings and errors the checker raised, each finding one. It is `null` when `b4` did not get as far as counting, and the text form then counts the patches by how they came out.
- `said` is what `b4` said, whole, without the colour it paints its marks with.

When `b4` refused, nothing is printed as JSON: the exit code is 1 and one sentence is on stderr, as without `--json`.

### `edit-cover`

`edit-cover --json` prints one document, with the commands as they would run. Abbreviated here to one recipient:

```json
{
  "schema_version": 1,
  "engine_revision": 2,
  "branch": "b4/probe",
  "version": 1,
  "recipients": [{ "tag": "to", "address": "Series List <series@example.org>" }],
  "wants": [],
  "done": [],
  "b4": null,
  "collect": {
    "title": "collect into the cover letter whom the series goes to",
    "steps": [
      {
        "argv": ["b4", "prep", "--auto-to-cc"],
        "stdin": null,
        "cwd": "/home/ada/linux",
        "env": {},
        "risk": "local_mutate",
        "summary": "b4 prep --auto-to-cc: collects into the cover letter whom the patches name"
      }
    ]
  },
  "edit": {
    "argv": ["b4", "prep", "--edit-cover"],
    "stdin": null,
    "cwd": "/home/ada/linux",
    "env": { "GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "core.editor", "GIT_CONFIG_VALUE_0": "<the editor>" },
    "risk": "local_mutate",
    "summary": "b4 prep --edit-cover: opens the cover letter in the editor"
  }
}
```

- `version` is the version the series works towards. `recipients` is whom the letter names as it goes out: `tag` is `to` or `cc`, and `address` is as the letter writes it, `Name <address>` or the address alone.
- `wants` is what `b4` says the letter wants before the series is sent: `the letter to be edited`, `recipients to be named`, `recipients to be collected with --auto-to-cc`. It is empty when `b4` said nothing.
- `done` says what was done: `collect` when `b4` collected into the letter, `edit` when the editor was opened. `b4` is what `b4` said of collecting: `null` unless `--collect` was given.
- `collect` is a plan of one step, `title` and `steps`; `edit` is one step. A step says `argv`, the program and its arguments as they run, with no shell in between; `stdin`, what is written to its standard input, `null` here; `cwd`, the work tree it runs in; `env`, what it is given beyond what every program loreroll runs gets; `risk`, what it may change, here `local_mutate`; and `summary`, what it does. Both are `null` when the series is checked out in no work tree. `edit.env` is how the editor is handed to `b4`.

### `send`

`send --json` prints one document. Abbreviated here to one message:

```json
{
  "schema_version": 1,
  "engine_revision": 2,
  "branch": "b4/probe",
  "version": 1,
  "sign": "not",
  "messages": [
    {
      "name": "0001-frobnicator-check-the-return-value.eml",
      "subject": "[PATCH] frobnicator: check the return value",
      "to": ["Series List <series@example.org>"],
      "cc": [],
      "text": "<the message as b4 wrote it, headers and all>"
    }
  ],
  "to_myself": { "argv": ["b4", "send", "--reflect", "--no-sign"], "stdin": null, "cwd": "/home/ada/linux", "env": {}, "risk": "send", "summary": "b4 send --reflect: sends the series to you alone" },
  "to_everyone": { "argv": ["b4", "send", "--no-sign"], "stdin": null, "cwd": "/home/ada/linux", "env": {}, "risk": "send", "summary": "b4 send: sends the series to everyone it is addressed to" },
  "b4": "<what b4 said of writing them out>"
}
```

- `version` is the version the series works towards. `sign` is `as_configured`, or `not` with `--no-sign`.
- `messages` holds the messages in the order they go out: `name` is the file `b4` wrote the message in, `subject` its subject with its tags, `to` and `cc` whom it names, and `text` the message as `b4` wrote it.
- `to_myself` and `to_everyone` are the steps that would send, in the shape of the steps of `edit-cover`, of risk `send`. They are shown and never run: nothing is sent with `--json`.
- `b4` is what `b4` said of writing them out.

When `b4` could not write them out, nothing is printed as JSON: the exit code is 1 and the last of what `b4` said is on stderr, as without `--json`.

## Exit codes

| Code | When |
|---|---|
| `0` | The thread or the workbench was shown, the status was printed, the trailers were listed or added, the checks, whom the cover letter names or the messages were printed, the cover letter was collected into or opened in the editor, the series was sent, or the help or the version was printed. |
| `1` | The thread could not be brought in or shown. With `--json` the reason is the document above; otherwise it is one sentence on stderr. |
| `1` | The series of a repository could not be read, by the workbench, `status`, `check`, `edit-cover` or `send`: the directory is in no repository, or `git` could not answer. One sentence is on stderr, with `--json` too. |
| `1` | The trailers could not be collected: no series is on the branch named, the series sent nothing, or `b4` refused to look or to add. One sentence is on stderr, with `--json` too. |
| `1` | `check`, `edit-cover` or `send` could not do what was asked: no series is on the branch named or in the repository, the branch is checked out in no work tree, its work tree has changes not committed, or `b4` refused or could not, as with no checker to run or no key to sign with. One sentence is on stderr, with `--json` too. |
| `1` | `send --reflect` or `send --live` sent nothing: there was no terminal to ask, the answer was not `y`, or `b4` did not send. One sentence is on stderr. |
| `1` | The state file could not be opened, or the platform has no cache directory or state directory. Every command that needs one ends so before it asks `git`, `b4` or the archive for anything; `open` from a file or from stdin, `check`, `edit-cover`, `send`, `--help` and `--version` are not touched. One sentence is on stderr, with `--json` too; `open --json` prints a `state` document instead. |
| `2` | The command line made no sense (`--json` for the workbench, a thread for `status`, `--reflect` with `--live` for `send`, or `--json` with either), or the thread was to be read from the terminal itself. The reason is on stderr, with the help in the first case and with `--json` too. |
| `128 + N` | Signal `N` ended the interface: `130` for `SIGINT`, `143` for `SIGTERM`, `129` for `SIGHUP`. The interface also ends with `129` when the terminal it is drawn on goes away and no hang-up signal reaches the program. A signal that lands while `b4` or the editor has the terminal, or while `b4` rewrites the commits, ends the command with the same code once they ended, and nothing it wrote is left behind: so a break typed at a question of `send --reflect` or `send --live`, or while `trailers` is at work or `edit-cover` collects or opens the letter. |

## The archive

loreroll asks a public-inbox instance for one file per thread, `<base>/<inbox>/<message-id>/t.mbox.gz`, and treats it as a shared service:

- Every request goes through one client, one at a time. The next one starts at least 500 ms after the one before ended.
- Each request carries `User-Agent: loreroll/<version> (+https://github.com/NanamiKite/loreroll)`.
- A copy that the archive confirmed less than 15 minutes ago is not asked about again, unless `--refresh` or the `r` key asks. When loreroll does ask about a cached thread, it sends `If-None-Match` and `If-Modified-Since` with the validators the archive gave last time, so that the archive can answer `304 Not Modified`.
- A `429` or `503`, or any other answer that carries `Retry-After`, stops every request to that instance for as long as `Retry-After` names, or for 15 minutes when it names nothing. The refused request is not retried. The pause is kept in the state file, so the next run keeps it too; another instance is asked as usual, and a pause the archive makes longer than a year is kept as a year.
- A redirect is followed only when it stays on the same instance and does not go from HTTPS to HTTP.
- When the archive cannot be reached, or asks for a pause, and the cache holds the thread, that copy is shown and the reason is reported: in `loaded.error`, and on the status line of the interface.

A proxy named by `ALL_PROXY` or `HTTPS_PROXY` is used, except for an instance on this machine. `HTTP_PROXY` on its own is not: it names a proxy for plain HTTP, and the archive is reached over HTTPS.

Copies of threads are kept in the user's cache directory under `loreroll/` (`$XDG_CACHE_HOME/loreroll`, so `~/.cache/loreroll` by default, on Linux), or in the directory `--cache-dir` names. Everything in it is rebuilt from the archive, so deleting it is always safe. Which Message-ID leads to which copy, and what the archive last said of a copy, is kept in the state file `loreroll.db` in the user's state directory under `loreroll/` (`$XDG_STATE_HOME/loreroll`, so `~/.local/state/loreroll` by default, on Linux). So are the ticks of the workbench. Those are personal and can be rebuilt from nowhere: deleting the state file loses them. A thread read from a file or from stdin is not cached and needs no state file; neither do `check`, `edit-cover` and `send`, which ask neither the archive nor the state file. Every other command opens the state file before it asks `git`, `b4` or the archive for anything, and ends at once when the file cannot be opened or the platform has no cache directory or state directory: the sentence says which file and why, and the exit code is 1.

## Development

`crates/loreroll-core` is the headless engine: it fetches, decodes and places. `crates/loreroll-cli` is the `loreroll` binary.

```sh
cargo build
cargo test
```

`cargo test` runs offline: the tests write their own mail and put a stand-in archive on this machine, so they never reach lore.kernel.org.

A change is expected to pass:

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

Clippy denies `unwrap()` and `expect()` outside tests, and the workspace forbids `unsafe`. `cargo doc --no-deps -p loreroll-core` renders the engine's documentation from its source.

Problems and questions go to [GitHub issues](https://github.com/NanamiKite/loreroll/issues). Pull requests are welcome.
