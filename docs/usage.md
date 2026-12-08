# CLI, TUI, and Data Contract Reference

Back to [README](../README.md) · See also [Anchoring and Cross-Version Projection](anchoring.md)

## CLI reference

### Synopsis

```text
loreroll [--refresh] [--cache-dir <dir>] [<branch>]
loreroll open [--json] [--refresh] [--cache-dir <dir>] <url | msgid>
loreroll open [--json] --file <thread.mbox>
loreroll open [--json] - < thread.mbox
loreroll status [--json] [--refresh] [--cache-dir <dir>]
loreroll trailers [--apply] [--json] [--refresh] [--cache-dir <dir>] [<branch>]
loreroll check [--json] [<branch>]
loreroll edit-cover [--collect] [--edit] [--json] [<branch>]
loreroll preview [--no-sign] [--json] [<branch>]
loreroll --help | -h | --version | -V
```

`loreroll` never sends mail. Running `loreroll send` exits with status `2` and points you to `loreroll preview`.

### Environment

- `LORE_BASE_URL` — Public-inbox base URL used for bare Message-ID lookups and for reading review threads of local `b4` series. Defaults to `https://lore.kernel.org`.
- `ALL_PROXY` / `HTTPS_PROXY` (and lowercase variants) — Proxy for non-loopback archive requests. See [Polite archive client](#polite-archive-client).
- `EDITOR` — Fallback editor when git's `core.editor` is unset; defaults to `vi` if both are unset.
- `XDG_CACHE_HOME` / `XDG_STATE_HOME` — Override default cache and state locations on Linux. See [XDG storage layout](#xdg-storage-layout).

### Workbench (default)

```text
loreroll [--refresh] [--cache-dir <dir>] [<branch>]
```

Opens the interactive TUI for the `b4 prep` series in the repository containing the current directory, starting on the branch committed to most recently (or `<branch>` if named). If `<branch>` is not a `b4 prep` branch, the workbench notes this and opens on the first series instead.

- `--refresh` — Revalidates cached review threads against the archive on start.
- `--cache-dir <dir>` — Stores cached thread blobs and parsed snapshots in `<dir>` instead of the default XDG cache directory (the user state file is still used).
- `--json` is refused for the workbench (exit `2`); use `loreroll status --json`.
- When stdout is not a terminal, the workbench prints the plain-text `status` report instead.

### `open`

```text
loreroll open [--json] [--refresh] [--cache-dir <dir>] <url | msgid>
loreroll open [--json] --file <thread.mbox>
loreroll open [--json] - < thread.mbox
```

Fetches or reads a single thread and anchors its review replies against the patches.

- `<url | msgid>` — Accepts a public-inbox URL (`https://lore.kernel.org/all/<msgid>/T/#u`, `/r/<msgid>`, `/t.mbox.gz`, `/raw`, or any inbox path) or a bare Message-ID (with or without `<...>`), looked up on `<LORE_BASE_URL>/all`. Prefix with `--` if a Message-ID starts with `-`.
- `--file <path>` — Reads an mbox or gzip-compressed `mbox.gz` file directly without touching the archive, cache, or state file.
- `-` — Reads an mbox or `mbox.gz` stream from stdin without touching the archive, cache, or state file. If stdin is a terminal, `open -` exits with status `2`.
- Output mode: `--json` prints one JSON document; without `--json`, a terminal opens the TUI (reading keys from `/dev/tty` when stdin is piped) and non-terminal stdout prints plain text wrapped to 100 columns for every patch of the newest series with cards expanded.

### `status`

```text
loreroll status [--json] [--refresh] [--cache-dir <dir>]
```

Read-only survey of every `b4 prep` series in the repository around the current directory (ordered most recently committed first). Inspects git commits, worktree status (`in a work tree of its own`, `with changes not committed`), `b4 prep --show-info` checks, and the projected review summary of each series' last sent version (`comments`, `ticked`, `outdated`, and trailer counts). Branches whose cover letter cannot be read are listed under `unreadable`.

Series whose cover letter is not the first commit of the branch (non-`commit` cover strategy) rely on `b4 prep --show-info` for their commit range; if `b4` cannot answer, `status` reports `patches not known` and skips review projection for that branch.

### `trailers`

```text
loreroll trailers [--apply] [--json] [--refresh] [--cache-dir <dir>] [<branch>]
```

Inspects or applies code-review trailers collected from the review thread of the last sent version of `<branch>` (or the most recently committed series).

- Fetches or reuses the cached thread copy via `loreroll`'s archive client, writes it to a temporary mailbox under `$TMPDIR` (deleted before exit), and invokes `b4` offline (`b4 [-n] --offline-mode --no-stdin trailers -u --use-local-mbox <mailbox> -- <Message-ID>`).
- Without `--apply`: passes `"n\n"` on stdin so `b4` stops before rewriting and prints the trailers it would add.
- With `--apply`: passes `-n` (`b4 -n --offline-mode --no-stdin trailers -u ...`) to rewrite commits on the branch (requires `git-filter-repo`).
- Requires `<branch>` to have at least one sent version, to be checked out in a worktree, and to have no uncommitted changes to tracked files (otherwise exits `1`).

### `check`

```text
loreroll check [--json] [<branch>]
```

Read-only wrapper around `b4 prep --check` (using `checkpatch` or the repository's `b4.prep-perpatch-check-cmd`) run in the worktree where `<branch>` is checked out. Reports each patch as `✓` (pass), `!` (warnings only), or `✗` (errors), with checker name, file, line, and message per finding.

- Checker findings do not cause a non-zero exit code; `check` exits `0` whenever `b4 prep --check` ran.
- Exits `1` if the branch is unknown, not checked out, dirty, or if `b4` finds no checker to run.
- Does not contact the archive or open the cache or state file.

### `edit-cover`

```text
loreroll edit-cover [--collect] [--edit] [--json] [<branch>]
```

Inspects or updates the cover letter's `To:` / `Cc:` recipients (the last non-empty paragraph before tracking metadata) and reports what `b4` says the letter still needs (`the letter to be edited`, `recipients to be named`, `recipients to be collected with --auto-to-cc`).

- Without flags: read-only, works whether or not the branch is checked out.
- `--collect`: runs `b4 prep --auto-to-cc` in the branch's clean worktree, rewriting the cover letter and subsequent commits (requires `git-filter-repo`).
- `--edit`: runs `b4 prep --edit-cover` on the terminal using the resolved editor (`core.editor` -> `EDITOR` -> `vi`), passed via `GIT_CONFIG_COUNT`/`GIT_CONFIG_KEY_n`/`GIT_CONFIG_VALUE_n` so existing `GIT_CONFIG_*` entries remain intact and no git config file is modified.
- When both `--collect` and `--edit` are given, `--collect` runs first and `--edit` opens the editor afterward.
- Does not contact the archive or open the cache or state file.

### `preview`

```text
loreroll preview [--no-sign] [--json] [<branch>]
```

Runs `b4 send -o <tempdir>` (plus `--no-sign` when passed) in the branch's clean worktree into a temporary directory under `$TMPDIR` that is removed before exit. Sends nothing and creates no tags or commits.

- Lists each outgoing `.eml` file, its subject, and its `to:` / `cc:` recipients, followed by the exact commands to run yourself in that worktree:
  - `b4 send --reflect` (or `b4 send --reflect --no-sign`) — send only to yourself first.
  - `b4 send` (or `b4 send --no-sign`) — send to all recipients, tag as sent, and reroll.
- Verifies that the worktree holds `<branch>` at the same commit without uncommitted changes both before and after `b4` runs; if the branch or HEAD changed mid-run, discards the output and exits `1`.
- If signing is configured (default) and no signing key is available, `b4` writes nothing and `preview` exits `1` with `b4`'s error on stderr; pass `--no-sign` to preview unsigned messages.
- Does not contact the archive or open the cache or state file.

### Exit codes

| Code | Meaning |
|---|---|
| `0` | Command succeeded (`open`, workbench, `status`, `trailers`, `check`, `edit-cover`, `preview`, `--help`, `--version`). |
| `1` | Runtime failure: thread load/archive/cache/state failure, missing repository or branch, unchecked-out or dirty worktree, worktree/branch moved during `preview`, or `git`/`b4` refusal. Printed as one line on stderr (for `open --json`, printed as a single-line JSON error object on stdout instead). |
| `2` | Invalid command-line usage (unknown option, `--json` on workbench, `loreroll send`, extra positional argument, or `open -` reading from a terminal). |
| `128 + N` | Terminated by signal `N`: `129` (`SIGHUP`, or terminal EOF/disconnect), `130` (`SIGINT`), `131` (`SIGQUIT`), `143` (`SIGTERM`). While `b4` or `$EDITOR` owns the terminal, rewrites commits, or writes into a temporary directory, signals are held until the subprocess finishes and temporary directories are cleaned up, then `loreroll` exits with `128 + N`. |

## Terminal interface

### Layout and action bar

The TUI renders a single column with four regions from top to bottom:

1. **Top bar:** series/branch, version, title, patch counter (`patch N of M`), review version (`review of vN` in workbench), and distinct trailer counts per tag.
2. **Body column:** top-level comments (`patch` / `series`), patch header, commit message, notes below `---`, and each changed file, hunk, and diff line with anchored comment cards directly beneath their target (hunk cards at hunk end; file cards at file end). Cards show author, UTC date (`YYYY-MM-DD`), confidence + reason, `↳` when replying to another comment in the thread, `[ ]` / `[x]` checkbox in the workbench, and outdated suffix when drifted.
3. **Status line:** total comments plus either confidence counts (`high`, `medium`, `low` in `open`) or checklist counts (`ticked`, `outdated` in workbench), alongside active background jobs, remarks, `b4 asks: ...`, or `top comments hidden, t shows them`.
4. **Action bar:** fixed 1–2 line bar at the bottom generated directly from the active screen's bindings. On narrow terminals it wraps to 2 lines and keeps essential controls (`y`, `Esc`, `?`) if space runs out.

Exact action bar strings per screen:

| Screen | Action bar |
|---|---|
| `open` (thread view) | `? commands · q quit` |
| Workbench page | `p before sending · T trailers · ? commands · q quit` |
| Pre-flight panel (`p`, all 3 tabs) | `Tab switch · Enter select · r refresh · ? commands · Esc back` |
| Outgoing `.eml` message reader | `j/k scroll · Enter back · ? commands · Esc close` |
| Trailers box (`T`, trailers available) | `y add · j/k scroll · ? commands · Esc close` |
| Trailers box (`T`, nothing to add / busy / error) | `j/k scroll · ? commands · Esc close` |
| Context command palette (`?`) | `j/k move · Enter do · Esc close` |

Overlays never cover the action bar, and terminal raw mode is always restored on exit or signal.

### Thread view keys

Keys active in `loreroll open`:

| Key | Action |
|---|---|
| `j` `k`, `↓` `↑` | Move selection down / up one row |
| `PgDn` `PgUp`, `J` `K`, `Space` | Page down / up |
| `g` `G`, `Home` `End` | Jump to top / bottom |
| `n` `N` | Next / previous comment card |
| `c` `C` | Fold or unfold card under mark (or cards hanging from selected line) / fold or unfold all cards |
| `t` | Show or hide top-level (`patch` / `series`) comments |
| `Tab` `Shift+Tab` | Next / previous patch |
| `[` `]` | Previous / next series version in the thread |
| `w` | Toggle long-line wrapping |
| `r` | Revalidate the thread against the archive (archive threads only) |
| `?` | Open the context command palette |
| `q` `Esc` `Ctrl+C` | Quit |

### Workbench keys

The workbench supports the thread view keys above with the following overrides and additions:

| Key | Action |
|---|---|
| `x` | Tick (`[x]`) or untick (`[ ]`) the comment under the mark (persisted in SQLite per series and sent version) |
| `[` `]` | Step to the previous / next sent version (`sent/*` tags and cover-letter history; stops at ends) |
| `h` `l`, `H` `L`, `←` `→` | Previous / next `b4 prep` series |
| `r` | Refresh `b4` metadata and revalidate review threads for every series |
| `T` | Open the trailers box for the shown sent version |
| `p` | Open the pre-flight panel for the current series |

### Context command palette

Pressing `?` on any screen (thread, workbench, pre-flight panel, message reader, or trailers box) opens a modal listing every command of the active screen:

- Available commands appear first; unavailable commands appear below a `── not now ──` divider with the reason each cannot run.
- `j` `k` (`↓` `↑`) move the mark; `Enter` executes the selected available command; `Esc`, `?`, or `q` closes the palette without forwarding keys underneath.
- Destructive or confirmation-only actions marked `by_key_alone` (such as `y` in the trailers box) display `— by its key alone, and not from here` and cannot be invoked from `?`.

### Trailers box

Pressing `T` in the workbench runs offline `b4 trailers -u --use-local-mbox <mailbox> -- <Message-ID>` against the cached review mbox (staged in `$TMPDIR`, removed on close or exit) and opens an overlay showing what `b4` would add along with the exact `b4 -n --offline-mode --no-stdin trailers -u ...` command and working directory.

| Key | Action |
|---|---|
| `y` | Run `b4 trailers -u` to add the listed trailers to the branch commits (offered once; requires pressing `y` directly, not via `?`) |
| `j` `k`, `↓` `↑` | Scroll the box |
| `?` | Open context commands for the trailers box |
| `Esc` `q` `T` | Close the box |

If you quit while `b4` is actively applying trailers, the workbench waits for `b4` to finish before exiting so commits are never left half-rewritten.

### Pre-flight panel

Pressing `p` in the workbench opens the 3-tab pre-flight overlay (`the checker's findings`, `the cover letter`, `what would go out`). `b4` tasks run one at a time; quitting waits for any in-flight cover rewrite or message preview to finish cleanly.

| Key | Tab(s) | Action |
|---|---|---|
| `Tab` `Shift+Tab` | All | Cycle forward / backward through the 3 tabs |
| `j` `k`, `↓` `↑` | All | Move mark to next / previous finding, recipient, or outgoing message |
| `J` `K`, `PgDn` `PgUp` | All | Scroll tab content |
| `r` | All | Re-run `b4 prep --check` (Checks), re-read series/letter (Cover), or re-run `b4 send -o` (Preview) |
| `Enter` | Checks | Detach HEAD at that patch, open `$EDITOR +<line> <file>`, amend modified tracked files into that patch, rebase later patches on top, and re-run checks (requires a clean tracked worktree; untracked files are left alone; rebase conflicts stop and show the worktree and `git rebase --continue` / `--abort` hint) |
| `Space` | Cover | Toggle `[x]` keep/drop for the marked `To:`/`Cc:` recipient |
| `Enter` | Cover | Rewrite the cover letter with the marked recipients via `b4` |
| `c` | Cover | Run `b4 prep --auto-to-cc` to collect recipients from patches |
| `e` | Cover | Open the cover letter in `$EDITOR` via `b4 prep --edit-cover` |
| `Enter` | Preview | Open the marked `.eml` file in the outgoing message reader |
| `c` | Preview | Copy `b4 send --reflect` (with `--no-sign` if active) to the terminal clipboard via OSC 52 |
| `C` | Preview | Copy `b4 send` (with `--no-sign` if active) to the terminal clipboard via OSC 52 |
| `S` | Preview | Toggle signing (`as configured` vs `--no-sign`) and regenerate the preview |
| `?` | All | Open context commands for the active tab |
| `q` `Esc` `p` | All | Close the panel |

In the Preview tab, the header permanently states `Nothing is sent: to send, run b4 yourself, in <worktree>:`. If the branch moves or checks out elsewhere after generation, the preview is invalidated and `r` regenerates it.

### Outgoing message reader

Pressing `Enter` on a message in the Preview tab displays the full `.eml` message written by `b4 send -o`, pinning its subject, filename, and `to:`/`cc:` headers above the scrollable body:

| Key | Action |
|---|---|
| `j` `k`, `↓` `↑` | Scroll one line |
| `J` `K`, `PgDn` `PgUp` | Scroll message |
| `Enter` | Return to the Preview message list |
| `?` | Open context commands for the message reader |
| `q` `Esc` `p` | Close the pre-flight panel |

## JSON output contract

### Versioning and encoding

Every successful `--json` command prints one JSON object containing:

- `schema_version`: `2` — increments on breaking JSON shape changes (changes within a version are strictly additive).
- `engine_revision`: `5` — increments when parsing or anchoring output changes for identical input (also keys cached parses).

Optional fields are always present with explicit `null` when absent. DEL (`0x7F`) and C1 control characters (`U+0080`–`U+009F`) are escaped as `\u00xx` so untrusted mail bytes cannot inject terminal escape sequences.

### `open --json`

```json
{
  "schema_version": 2,
  "engine_revision": 5,
  "loaded": { "error": null },
  "thread": {
    "origin": { "lore": { "base_url": "https://lore.kernel.org", "inbox": "all", "msgid": "<msgid>" } },
    "series": [
      {
        "root": "<cover-or-first-patch-msgid>",
        "change_id": null,
        "base_commit": null,
        "version": 1,
        "expected_patches": 1,
        "subject": "<subject without [PATCH ...] tag>",
        "patches": [
          {
            "patch_no": 1,
            "msgid": "<msgid>",
            "subject": "<subject>",
            "author": "Name <addr@example.org>",
            "date": 1772445600,
            "message": ["<commit message line>"],
            "notes": ["<line between --- and diff>"],
            "trailers": [
              { "tag": "Signed-off-by", "value": "Name <addr@example.org>", "from_msgid": "<msgid>", "author": "Name <addr@example.org>" }
            ],
            "files": [
              {
                "path": "drivers/frob.c",
                "old_path": null,
                "status": "modified",
                "binary": false,
                "hunks": [
                  {
                    "old_start": 41, "old_count": 7, "new_start": 41, "new_count": 7,
                    "section": "static int frob_probe(struct device *dev)",
                    "lines": [
                      { "id": 4, "kind": "added", "text": "\tfrob_poll(f->dev);", "old_no": null, "new_no": 44 }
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
        "msgid": "<reply-msgid>",
        "segment": 0,
        "comment_key": "<reply-msgid>#<16-hex>#0",
        "in_reply_to": "<parent-msgid>",
        "author": "Reviewer <rev@example.org>",
        "date": 1772449200,
        "anchor": {
          "target": { "line": { "series": 0, "patch_no": 1, "path": "drivers/frob.c", "line": 4 } },
          "confidence": "high",
          "reason": "unique_quote"
        },
        "text": "<new reply text>"
      }
    ]
  }
}
```

- `thread.origin` is `{ "lore": { base_url, inbox, msgid } }`, `{ "file": { path } }`, or `"stdin"`.
- `loaded.error` is `null`, or a string when the archive was unreachable/paused and a cached copy was served instead (exit code remains `0`).
- `files[].status` is `added`, `modified`, `deleted`, `renamed`, or `copied`. `lines[].kind` is `context`, `added`, or `removed`.
- `anchor.target` is one of 6 tagged objects: `line`, `commit_message_line`, `hunk`, `file`, `patch`, or `series` (see [Target hierarchy and display placement](anchoring.md#target-hierarchy-and-display-placement)).
- On failure (exit `1`), `open --json` prints a compact single-line error object on stdout:

```json
{"kind":"backoff","message":"fetching <url>: the archive asked for a pause (HTTP 503), retry after 120 s","status":503,"retry_after":120}
```

`kind` is one of `backoff`, `empty_thread`, `too_large`, `io`, `invalid_locator`, `fetch`, `state`, `branch`, `command`, `unrecorded`, `no_version`, `uncached`, or `refused`. `status` and `retry_after` are non-`null` only for `backoff`.

### `status --json`

```json
{
  "schema_version": 2,
  "engine_revision": 5,
  "root": "/path/to/repo",
  "current": "master",
  "series": [
    {
      "branch": "b4/frob",
      "change_id": "20261207-frob-dfecd3601f64",
      "title": "frob: reset the device once it is enabled",
      "revision": 2,
      "patches": [
        { "commit": "<full-sha>", "subject": "<subject>", "author": "<author>", "date": 1772445600, "files": ["drivers/frob.c"] }
      ],
      "patches_known": true,
      "elsewhere": false,
      "dirty": false,
      "b4": {
        "branch": "b4/frob",
        "cover_subject": "<subject>",
        "base_branch": null,
        "base_commit": "<sha>",
        "start_commit": "<sha>",
        "end_commit": "<sha>",
        "series_range": "<start>..<end>",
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
        "commits": [["44fb582", "<subject>"]]
      },
      "refused": null,
      "sent": 1,
      "review": {
        "version": 1,
        "msgid": "<cover-msgid>",
        "comments": 3,
        "ticked": 1,
        "outdated": 1,
        "trailers": { "Signed-off-by": 1 },
        "items": [
          {
            "comment_key": "<reply-msgid>#<16-hex>#0",
            "msgid": "<reply-msgid>",
            "segment": 0,
            "author": "Reviewer <rev@example.org>",
            "ticked": true,
            "place": { "line": { "local": 0, "path": "drivers/frob.c", "line": 4 } },
            "outdated": null
          }
        ]
      },
      "unreviewed": null,
      "notice": null
    }
  ],
  "unreadable": [
    { "branch": "b4/broken", "reason": "<why its cover letter could not be read>" }
  ]
}
```

On failure (exit `1`), nothing is written to stdout; one error line is written to stderr.

### `trailers --json`

```json
{
  "schema_version": 2,
  "engine_revision": 5,
  "branch": "b4/probe",
  "version": 1,
  "msgid": "p1@example.org",
  "result": "would_add",
  "b4": "<b4 trailers output>"
}
```

- `result` is `would_add`, `nothing_to_add` (`b4` is `null`), or `done` (with `--apply`).
- On failure (exit `1`), nothing is written to stdout; one error line is written to stderr.

### `check --json`

```json
{
  "schema_version": 2,
  "engine_revision": 5,
  "branch": "b4/probe",
  "version": 1,
  "checked": {
    "patches": [
      {
        "commit": "9ba3b5faa1c9",
        "subject": "frobnicator: add a comment",
        "findings": [
          { "level": "error", "checker": "check", "file": "a.c", "line": 6, "message": "ERROR: do not use C99 // comments" }
        ]
      }
    ],
    "counted": { "passed": 1, "warnings": 3, "errors": 1 },
    "said": "<full uncolored b4 output>"
  }
}
```

- `level` is `error` or `warning`. `file` and `line` are `null` when omitted by the checker. `counted` is `null` if `b4` did not reach its summary line.
- On failure (exit `1`), nothing is written to stdout; one error line is written to stderr.

### `edit-cover --json`

```json
{
  "schema_version": 2,
  "engine_revision": 5,
  "branch": "b4/probe",
  "version": 1,
  "recipients": [
    { "tag": "to", "address": "Series List <series@example.org>" }
  ],
  "wants": [],
  "done": [],
  "b4": null,
  "collect": {
    "title": "collect into the cover letter whom the series goes to",
    "steps": [
      {
        "argv": ["b4", "prep", "--auto-to-cc"],
        "stdin": null,
        "cwd": "/path/to/repo",
        "env": {},
        "risk": "local_mutate",
        "summary": "b4 prep --auto-to-cc: collects into the cover letter whom the patches name"
      }
    ]
  },
  "edit": {
    "argv": ["b4", "prep", "--edit-cover"],
    "stdin": null,
    "cwd": "/path/to/repo",
    "env": { "GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "core.editor", "GIT_CONFIG_VALUE_0": "vi" },
    "risk": "local_mutate",
    "summary": "b4 prep --edit-cover: opens the cover letter in the editor"
  }
}
```

- `recipients[].tag` is `to` or `cc`. `done` contains `"collect"` and/or `"edit"` for actions executed in this run.
- `collect` (`ActionPlan`) and `edit` (`ActionStep`) are `null` when the branch is not checked out in any worktree. `risk` is `read_only` or `local_mutate`.
- On failure (exit `1`), nothing is written to stdout; one error line is written to stderr.

### `preview --json`

```json
{
  "schema_version": 2,
  "engine_revision": 5,
  "branch": "b4/probe",
  "version": 1,
  "sign": "not",
  "messages": [
    {
      "name": "0001-frobnicator-check-the-return-value.eml",
      "subject": "[PATCH] frobnicator: check the return value",
      "to": ["Series List <series@example.org>"],
      "cc": [],
      "text": "<full .eml contents>"
    }
  ],
  "commands": {
    "cwd": "/path/to/repo",
    "to_myself": "b4 send --reflect --no-sign",
    "to_everyone": "b4 send --no-sign"
  },
  "b4": "<b4 send -o stderr>"
}
```

- `sign` is `as_configured` or `not` (with `--no-sign`). `commands` are spelled for manual execution and never run by `loreroll`.
- On failure (exit `1`), nothing is written to stdout; one error line is written to stderr.

## Archive client and storage

### Polite archive client

`loreroll` fetches one gzip-compressed thread mailbox per request (`<base>/<inbox>/<msgid>/t.mbox.gz`) and enforces strict rate-limiting invariants in `LoreClient`:

- **Concurrency = 1 & pacing:** All archive requests pass through a single serialized gate (`Gate`) held until the response body finishes reading. The next request waits at least `500 ms` (`PACE`) after the previous request completes. Global request timeout is `120 s`.
- **No background polling:** Requests happen only on explicit open, survey, or refresh. Idle TUI sessions send zero upstream traffic.
- **15-minute cooldown:** A cached thread confirmed within the last 15 minutes (`COOLDOWN`) is served locally without contacting the archive unless `--refresh` or `r` is requested.
- **Conditional requests & no retries:** Revalidation sends `If-None-Match` and `If-Modified-Since` to accept `304 Not Modified`. There are zero automatic retries; an unsolicited `304` answering a request without validators, or a `text/html` response, is returned as an error.
- **Persistent per-instance backoff:** HTTP `429`, `503`, or any response carrying `Retry-After` (delta seconds or HTTP date) halts requests to that `scheme://host[:port]` instance for the requested duration (default 15 minutes if omitted or unparseable, capped at 366 days). Pauses are stored in SQLite so subsequent processes honor them without blocking other public-inbox instances.
- **Safe redirects:** Follows up to 5 hops (`HOPS = 5`), each passing through the serialized pacing gate. Only redirects to the exact same host and effective port over an equal or safer scheme (`http -> http`, `http -> https`, `https -> https`) are allowed; cross-host redirects and HTTPS-to-HTTP downgrades fail immediately.
- **Honest `User-Agent`:** Always sends `loreroll/<version> (+https://github.com/NanamiKite/loreroll)`.
- **Decompressed size cap:** Rejects threads exceeding `64 MiB` once decompressed (`MAX_THREAD_BYTES`, returning `too_large`).
- **Proxy rules:** Uses `ALL_PROXY` / `all_proxy` / `HTTPS_PROXY` / `https_proxy` for remote instances. Ignores `HTTP_PROXY` alone and bypasses proxies for loopback/local addresses (`localhost`, `127.0.0.0/8`, `::1`, `0.0.0.0`, `::`).
- **Graceful offline fallback:** When the archive is unreachable or paused and a valid cached copy exists, `loreroll` serves the cached copy and surfaces the reason in `loaded.error` / `notice` / the TUI status line.

### XDG storage layout

`loreroll` separates rebuildable cache files from persistent user state:

| Path (Linux default) | Contents | Effect of deleting |
|---|---|---|
| `$XDG_CACHE_HOME/loreroll` (`~/.cache/loreroll`, overridable via `--cache-dir`) | `mbox/<key>.mbox.gz` (raw archive blobs) and `parsed/<key>.bin` (`postcard`-encoded `AnchoredThread` snapshots verified by `SCHEMA_VERSION`, `ENGINE_REVISION`, and SHA-256 of both blob and parse). Keys are validated 32-char hex digests; downloads stage on the same filesystem and abandoned temp files older than 10 minutes are pruned. Missing or damaged files degrade cleanly to cache misses. | Completely lossless; threads re-fetch and re-parse on demand. |
| `$XDG_STATE_HOME/loreroll/loreroll.db` (`~/.local/state/loreroll/loreroll.db`) | SQLite database (`WAL` mode, 5 s busy timeout, `PRAGMA user_version = 3`) with five tables: `thread` (ETag, `Last-Modified`, `fetched_at`, SHA-256 metadata), `msgid` (Message-ID to thread key index), `pause` (per-instance backoff deadlines), `checked` (personal `[x]` checklist ticks keyed by `(change-id or branch, version, comment_key)`), and `checked_legacy` (read-only fallback for pre-v3 whole-mail ticks expanded on first toggle). | Index metadata rebuilds automatically; personal `[x]` ticks (and active backoff records) are lost. |

Commands that never touch the cache or state file: `open --file`, `open -`, `check`, `edit-cover`, `preview`, `--help`, and `--version`.
