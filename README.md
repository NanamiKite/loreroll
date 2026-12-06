# loreroll

Review replies from a mailing list, placed on the lines of the patch they talk about.

[Install](#install) · [Usage](#usage) · [Interface](#the-interface) · [JSON](#json-output) · [Exit codes](#exit-codes) · [The archive](#the-archive) · [Development](#development) · [Issues](https://github.com/NanamiKite/loreroll/issues)

A patch series is reviewed on the mailing list in plain text: a reviewer quotes the lines they mean with `>` and writes underneath. `loreroll open` fetches the thread from a public-inbox archive such as [lore.kernel.org](https://lore.kernel.org/), finds each quoted block in the patch, and puts the reviewer's words under the diff line, or the line of the commit message, that it names.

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
- `--json` and the plain-text form.
- The archive client and its cache: one request at a time, and a local copy of each thread.

loreroll reads: it runs no `git` or `b4` command and sends nothing.

Planned, not there yet:

- The local `b4` loop: the `b4 prep` checks, collecting trailers with `b4 trailers`, rerolls.
- A personal `[x]` checklist of review comments.
- The outdated-comment projection across rerolls: what becomes of a comment when the line it is about changes in the next version.
- An MCP server for coding agents.

## Install

Install from source with Cargo:

```sh
cargo install --git https://github.com/NanamiKite/loreroll
```

This puts the `loreroll` binary in Cargo's bin directory, `~/.cargo/bin` by default. It needs Rust 1.98 or newer; the `mail-parser` dependency sets that floor. There are no packaged releases.

## Usage

```text
loreroll open [--json] [--refresh] [--cache-dir <dir>] <url | msgid>
loreroll open --json --file <thread.mbox>
loreroll open --json < thread.mbox
loreroll --help | --version
```

`<url>` is a thread address on a public-inbox instance, for example `https://lore.kernel.org/all/<msgid>/T/#u`. A `<msgid>` on its own is looked up on lore.kernel.org/all; `--` before it takes it as it is, so that one starting with `-` can be given. `--file` reads the thread from an mbox or mbox.gz file and `-` from stdin; neither touches the archive. `-` needs the thread piped in: with the terminal as its input the command is refused and the exit code is 2, whatever the output.

A thread is shown in one of three ways:

- with `--json`, as one JSON document;
- without `--json`, when the output is a terminal, as the interface below;
- without `--json`, when the output is not a terminal, as plain text: every patch of the newest series with the cards open, 100 columns wide.

## The interface

The interface is one column. It opens on the newest series version, at its first patch. From the top: the comments that belong to no line, the patch title, its commit message and the notes below `---`, then every file, hunk and diff line. A comment about a line is a card right under that line. A comment about a whole file stands at the end of that file. A thread without a patch series shows its comments alone.

The bar above the column names the series version, the subject and the patch, and counts the values collected for each trailer tag (`Reviewed-by`, `Signed-off-by`, and so on). The bar below counts the comments by confidence and says what the program is doing. The terminal is left as it was, however the session ends.

### Keys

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

Inside the interface, `?` shows the same list without the alternative keys.

### Cards

An open card starts with the author, the date as `YYYY-MM-DD` (UTC), and the confidence with its reason in brackets, then shows the comment's new text. A comment at the top of a patch says `top of patch N`. A reply to another comment is marked `↳`; one that quotes the comment it answers sits where that comment sits. A folded card keeps one line: the author and the first line of the comment.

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

## JSON output

`--json` prints one document. Abbreviated here to one series, patch, file, hunk, diff line and comment, with placeholders in angle brackets:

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

## Exit codes

| Code | When |
|---|---|
| `0` | The thread was shown, or the help or the version was printed. |
| `1` | The thread could not be brought in or shown. With `--json` the reason is the document above; otherwise it is one sentence on stderr. |
| `2` | The command line made no sense, or the thread was to be read from the terminal itself. The reason is on stderr, with the help in the first case and with `--json` too. |
| `128 + N` | Signal `N` ended the interface: `130` for `SIGINT`, `143` for `SIGTERM`. |

## The archive

loreroll asks a public-inbox instance for one file per thread, `<base>/<inbox>/<message-id>/t.mbox.gz`, and treats it as a shared service:

- Every request goes through one client, one at a time. The next one starts at least 500 ms after the one before ended.
- Each request carries `User-Agent: loreroll/<version> (+https://github.com/NanamiKite/loreroll)`.
- A copy that the archive confirmed less than 15 minutes ago is not asked about again, unless `--refresh` or the `r` key asks. When loreroll does ask about a cached thread, it sends `If-None-Match` and `If-Modified-Since` with the validators the archive gave last time, so that the archive can answer `304 Not Modified`.
- A `429` or `503`, or any other answer that carries `Retry-After`, stops every request to that instance for as long as `Retry-After` names, or for 15 minutes when it names nothing. The refused request is not retried. The pause is kept in the state file, so the next run keeps it too; another instance is asked as usual, and a pause the archive makes longer than a year is kept as a year.
- A redirect is followed only when it stays on the same instance and does not go from HTTPS to HTTP.
- When the archive cannot be reached, or asks for a pause, and the cache holds the thread, that copy is shown and the reason is reported: in `loaded.error`, and on the status line of the interface.

A proxy named by `ALL_PROXY` or `HTTPS_PROXY` is used, except for an instance on this machine. `HTTP_PROXY` on its own is not: it names a proxy for plain HTTP, and the archive is reached over HTTPS.

Copies of threads are kept in the user's cache directory under `loreroll/` (`$XDG_CACHE_HOME/loreroll`, so `~/.cache/loreroll` by default, on Linux), or in the directory `--cache-dir` names. Everything in it is rebuilt from the archive, so deleting it is always safe. Which Message-ID leads to which copy, and what the archive last said of a copy, is kept in the state file `loreroll.db` in the user's state directory under `loreroll/` (`$XDG_STATE_HOME/loreroll`, so `~/.local/state/loreroll` by default, on Linux). A thread read from a file or from stdin is not cached. Nothing is cached on a platform that has no cache directory or no state directory, or when the state file cannot be opened.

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
