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

loreroll never sends mail. The workbench and `status` read only: to read a series they run `git` and `b4 prep --show-info`. `trailers` lists the trailers `b4` would add. `trailers --apply`, and `y` in the box of trailers, have `b4` rewrite the commits of the branch.

Planned, not there yet:

- The rest of the local `b4` loop: the `b4 prep` checks (`b4 prep --check`), collecting recipients, editing the cover letter, sending, rerolls end to end.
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
loreroll --help | --version
```

`<url>` is a thread address on a public-inbox instance, for example `https://lore.kernel.org/all/<msgid>/T/#u`. A `<msgid>` on its own is looked up on lore.kernel.org/all; `--` before it takes it as it is, so that one starting with `-` can be given. `--file` reads the thread from an mbox or mbox.gz file and `-` from stdin; neither touches the archive or the state file. `-` needs the thread piped in: with the terminal as its input the command is refused and the exit code is 2, whatever the output.

With no command, loreroll is the workbench: it shows the series that `b4 prep` manages in the repository around the current directory, and opens on the one committed to last, or on `<branch>` when it is named. `status` tells of the same series and takes no thread. `trailers` is about one series: the one on `<branch>`, or the one committed to last when no branch is named. With `--refresh`, the workbench and `status` ask the archive about every thread the cache holds, and `trailers` about the one it reads. `--json` is refused for the workbench, which draws on a terminal; `status --json` and `trailers --json` print as JSON.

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

## The interface

The interface is one column. It opens on the newest series version, at its first patch. From the top: the comments that belong to no line, the patch title, its commit message and the notes below `---`, then every file, hunk and diff line. A comment about a line is a card right under that line. A comment about a whole file stands at the end of that file. A thread without a patch series shows its comments alone.

The bar above the column names the series version, the subject and the patch, and counts the values collected for each trailer tag (`Reviewed-by`, `Signed-off-by`, and so on). The bar below counts the comments by confidence and says what the program is doing. The terminal is left as it was, however the session ends.

### The workbench

With no command the interface is the workbench. It shows the series that `b4 prep` manages in the repository around the current directory, one at a time, and opens on the one committed to last, or on the branch named on the command line. A branch so named that is none of them is said so, and the first series is shown instead. A repository with no such series says so.

Each series is shown as its branch holds it now: every patch as a column like `open` shows, with the review of the version it sent last placed on the patches. That review is the thread of the cover letter as it was sent, which the cover letter on the branch remembers the Message-ID of; it is read from lore.kernel.org/all, or from the instance `LORE_BASE_URL` names. `[` and `]` step through the versions the series sent, as the `sent/*` tags and the cover letter tell of them, and stop at the ends. A series that sent nothing says so in place of the column. A review that could not be read says why.

The bar above starts with the branch, the version the series works towards (one more than the last one sent) and the title. It goes on with `patch N of M` when the series has more than one patch, `review of vN`, and the trailer counts as for a thread. The bar below counts the comments, those ticked and those outdated, then says what `b4` asks of the series (`b4 asks: recipients to collect; patch checks to run`) or what the program is doing.

`x` ticks or unticks the comment under the mark. The ticks are a personal checklist of what was seen to. They are kept in the state file under the series, by its change-id or by its branch when it carries none, and under the version: a tick on v2 says nothing of v3. For that every card in the workbench starts with a `[ ]` box, `[x]` once the comment is ticked. A thread opened with `open` has no box.

`T` asks `b4` which trailers the review of the version shown collected. A box over the page says what came of it: the trailers `b4` would add, and the command that adds them, `b4 -n --offline-mode --no-stdin trailers -u --use-local-mbox <mailbox> <Message-ID>`, as it runs, in the work tree the branch is checked out in. `<mailbox>` is the thread written out of the cache into a temporary directory under `TMPDIR`; it is deleted when the workbench ends or is interrupted. Ending the workbench while `b4` is adding the trailers waits for `b4`: when it then says no trailer was added, that is on stderr once the workbench has ended, and the exit code is 1. `y` lets `b4` add them, which rewrites the commits of the branch; they are offered once. `j` `k` scroll the box and `Esc` closes it, as `q` and `T` do. The page under the box answers no key until the box is gone. After `b4` added them, the series are read again. When `b4` refused, the box says why.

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
| `?` | the key list |
| `q` `Esc` `Ctrl+C` | quit |

The workbench answers to the same keys, but `[` `]` and `r` do what follows, and `x`, `h` and `l` are added:

| Key | Does |
|---|---|
| `x` | tick the comment under the mark as seen to, or untick it |
| `[` `]` | previous, next version sent |
| `h` `H`, `l` `L` | previous, next series |
| `r` | ask `b4` and the archive about every series again |
| `T` | the trailers the review collected: ask `b4` which, and add them |

Inside the interface, `?` shows the keys of the page without the alternative keys.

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
| `its patch is gone from the series` | no patch of the series now is the one it was on | with the series as a whole |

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

## Exit codes

| Code | When |
|---|---|
| `0` | The thread or the workbench was shown, the status was printed, the trailers were listed or added, or the help or the version was printed. |
| `1` | The thread could not be brought in or shown. With `--json` the reason is the document above; otherwise it is one sentence on stderr. |
| `1` | The series of a repository could not be read, by the workbench or by `status`: the directory is in no repository, or `git` could not answer. One sentence is on stderr, with `--json` too. |
| `1` | The trailers could not be collected: no series is on the branch named, the series sent nothing, or `b4` refused to look or to add. One sentence is on stderr, with `--json` too. |
| `1` | The state file could not be opened, or the platform has no cache directory or state directory. Every command that needs one ends so before it asks `git`, `b4` or the archive for anything; `open` from a file or from stdin, `--help` and `--version` are not touched. One sentence is on stderr, with `--json` too; `open --json` prints a `state` document instead. |
| `2` | The command line made no sense (`--json` for the workbench, a thread for `status`), or the thread was to be read from the terminal itself. The reason is on stderr, with the help in the first case and with `--json` too. |
| `128 + N` | Signal `N` ended the interface: `130` for `SIGINT`, `143` for `SIGTERM`, `129` for `SIGHUP`. The interface also ends with `129` when the terminal it is drawn on goes away and no hang-up signal reaches the program. |

## The archive

loreroll asks a public-inbox instance for one file per thread, `<base>/<inbox>/<message-id>/t.mbox.gz`, and treats it as a shared service:

- Every request goes through one client, one at a time. The next one starts at least 500 ms after the one before ended.
- Each request carries `User-Agent: loreroll/<version> (+https://github.com/NanamiKite/loreroll)`.
- A copy that the archive confirmed less than 15 minutes ago is not asked about again, unless `--refresh` or the `r` key asks. When loreroll does ask about a cached thread, it sends `If-None-Match` and `If-Modified-Since` with the validators the archive gave last time, so that the archive can answer `304 Not Modified`.
- A `429` or `503`, or any other answer that carries `Retry-After`, stops every request to that instance for as long as `Retry-After` names, or for 15 minutes when it names nothing. The refused request is not retried. The pause is kept in the state file, so the next run keeps it too; another instance is asked as usual, and a pause the archive makes longer than a year is kept as a year.
- A redirect is followed only when it stays on the same instance and does not go from HTTPS to HTTP.
- When the archive cannot be reached, or asks for a pause, and the cache holds the thread, that copy is shown and the reason is reported: in `loaded.error`, and on the status line of the interface.

A proxy named by `ALL_PROXY` or `HTTPS_PROXY` is used, except for an instance on this machine. `HTTP_PROXY` on its own is not: it names a proxy for plain HTTP, and the archive is reached over HTTPS.

Copies of threads are kept in the user's cache directory under `loreroll/` (`$XDG_CACHE_HOME/loreroll`, so `~/.cache/loreroll` by default, on Linux), or in the directory `--cache-dir` names. Everything in it is rebuilt from the archive, so deleting it is always safe. Which Message-ID leads to which copy, and what the archive last said of a copy, is kept in the state file `loreroll.db` in the user's state directory under `loreroll/` (`$XDG_STATE_HOME/loreroll`, so `~/.local/state/loreroll` by default, on Linux). So are the ticks of the workbench. Those are personal and can be rebuilt from nowhere: deleting the state file loses them. A thread read from a file or from stdin is not cached and needs no state file. Every other command opens the state file before it asks `git`, `b4` or the archive for anything, and ends at once when the file cannot be opened or the platform has no cache directory or state directory: the sentence says which file and why, and the exit code is 1.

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
