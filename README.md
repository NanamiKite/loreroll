# loreroll

[![CI](https://github.com/NanamiKite/loreroll/actions/workflows/ci.yml/badge.svg)](https://github.com/NanamiKite/loreroll/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/NanamiKite/loreroll)](https://github.com/NanamiKite/loreroll/releases)
[![License: GPL-3.0-only](https://img.shields.io/badge/license-GPL--3.0--only-blue.svg)](LICENSE)
[![Rust 1.98+](https://img.shields.io/badge/rust-1.98%2B-orange.svg)](Cargo.toml)

A companion to `b4` for mailing-list contributors that turns `lore.kernel.org` review threads into code-anchored reroll checklists.

[Install](#install) · [Quick start](#quick-start) · [b4 and loreroll](#b4-and-loreroll) · [Documentation](#documentation) · [Development](#development) · [Issues](https://github.com/NanamiKite/loreroll/issues)

Mailing-list review happens in plain text: reviewers quote lines from a patch with `>` and write underneath. `loreroll` fetches threads from a [public-inbox](https://public-inbox.org/) archive, anchors each quoted reply to the diff line, commit message line, or hunk it refers to, and projects the last sent version's review onto your local `b4 prep` branch so you can work through comments as a `[x]` checklist.

`loreroll` never sends mail. It runs only read-only `b4 send -o` into a temporary directory to preview outgoing messages, and prints or copies the `b4 send` commands for you to run in your own terminal.

Plain-text output from `loreroll open -` on a single-patch thread (diff line numbers appear before and after the change; inline replies sit under their line, replies to comments inherit that anchor, and long block quotes attach to their hunk):

```text
  ── [PATCH] frob: reset the device once it is enabled  Ada Stone <ada@example.org> · 2026-03-02
  ── commit message ────────────────────────────────────────────────────────────────────────────────
  │ Reset the device after it is enabled so a device left in an unknown
  │ state starts clean.
  │
  │ Signed-off-by: Ada Stone <ada@example.org>
  ── notes ─────────────────────────────────────────────────────────────────────────────────────────
  │  drivers/frob.c | 2 +-
  │  1 file changed, 1 insertion(+), 1 deletion(-)
  diff --git a/drivers/frob.c b/drivers/frob.c
  @@ -41,7 +41,7 @@ static int frob_probe(struct device *dev)
     41    41 │       int ret = frob_enable(f);
     42    42 │       if (ret)
     43    43 │           return ret;
     44       │ -     frob_reset(f->dev);
           44 │ +     frob_poll(f->dev);
  ╭ Ben Okafor · 2026-03-02 · high (unique quote)
  │ frob_poll() sleeps for up to 20 ms while the caller still holds the
  │ device lock.
  ╰─────────────────────────────────────────────────────────────────────────────────────────────────
  ╭ ↳ Ada Stone · 2026-03-02 · high (reply to a comment)
  │ Good catch. I will release the lock around frob_poll() in v2.
  ╰─────────────────────────────────────────────────────────────────────────────────────────────────
     45    45 │
     46    46 │       return 0;
     47    47 │   }
  ╭ Chun Wei · 2026-03-02 · medium (quoted block)
  │ This whole probe path can return early via devm_add_action_or_reset().
  ╰─────────────────────────────────────────────────────────────────────────────────────────────────
```

## Install

Requires `git` and [`b4`](https://b4.docs.kernel.org/) (`0.14` or newer). Applying collected trailers or rewriting cover letters also requires `git-filter-repo`, as `b4` does.

**Prebuilt binaries** (published on [GitHub Releases](https://github.com/NanamiKite/loreroll/releases) for Linux `x86_64` / `aarch64` and macOS `aarch64`):

```sh
# Cross-platform via cargo-binstall or mise
cargo binstall --git https://github.com/NanamiKite/loreroll loreroll-cli
mise use -g github:NanamiKite/loreroll

# Fedora / RHEL (.rpm) or Debian / Ubuntu (.deb) from a release tag
sudo dnf install https://github.com/NanamiKite/loreroll/releases/download/<tag>/loreroll-<version>-1.x86_64.rpm
```

**From source** (requires Rust `1.98` or newer; `mail-parser` sets the floor):

```sh
cargo install --git https://github.com/NanamiKite/loreroll
```

This installs `loreroll` into `~/.cargo/bin` by default.

## Quick start

1. **Open any public-inbox thread.** Pass a thread URL or bare Message-ID (looked up on `lore.kernel.org/all` unless `LORE_BASE_URL` is set):

   ```sh
   loreroll open https://lore.kernel.org/all/<msgid>/T/#u
   loreroll open --file thread.mbox.gz
   ```

   On a terminal this opens the single-column TUI; when piped it prints plain text, and `--json` emits structured output.

2. **Open the local `b4` workbench.** Inside a repository with `b4 prep` branches, run `loreroll` with no subcommand (or `loreroll <branch>`):

   ```sh
   loreroll
   loreroll status
   ```

   The workbench projects the review of the last sent version onto the current branch, flags comments whose line, hunk, file, or patch changed or disappeared, and lets you tick comments off with `x`.

3. **Prepare a reroll before sending.** Inside the workbench, press `T` to inspect and optionally apply trailers via offline `b4 trailers -u`, or press `p` to open the pre-flight panel:
   - **Checks:** run `b4 prep --check` and press `Enter` on a finding to check out that patch, open `$EDITOR` at the reported line, fold your fix back into the patch, and rebase the rest of the series.
   - **Cover letter:** toggle `To:` / `Cc:` recipients, run `b4 prep --auto-to-cc`, or open the cover letter in `$EDITOR`.
   - **Preview:** inspect the `.eml` files written by `b4 send -o` into a temporary directory, then press `c` or `C` to copy `b4 send --reflect` or `b4 send` to your terminal clipboard.

## b4 and loreroll

Git and `b4` remain the source of truth for commits, cover letters, recipients, and sending mail. `loreroll` sits beside them rather than replacing them:

| Tool | Role |
|---|---|
| `b4` | Branch tracking (`b4 prep`), cover letters, trailer rewriting (`b4 trailers`), patch checks, and sending (`b4 send`). |
| `$EDITOR` / `$PAGER` | Editing source files and cover letters; browsing arbitrary diffs outside review threads. |
| `loreroll` | Polite archive fetching and caching, quote-to-diff anchoring, `sent/vN` to `HEAD` drift projection, personal `[x]` checklist state, and transparent pre-flight command assembly. |

## Documentation

| I want to... | Read |
|---|---|
| Look up CLI subcommands, flags, environment variables, and exit codes | [CLI reference](docs/usage.md#cli-reference) |
| Learn TUI keybindings, action bars, the `?` command palette, `T` trailers box, and `p` pre-flight tabs | [Terminal interface](docs/usage.md#terminal-interface) |
| Consume `--json` output (`schema_version: 2`, `engine_revision: 4`) from scripts or tools | [JSON output contract](docs/usage.md#json-output-contract) |
| Check `lore.kernel.org` rate-limiting, proxy behavior, and XDG cache/state paths | [Archive client and storage](docs/usage.md#archive-client-and-storage) |
| Understand confidence tiers, anchor targets, all 10 anchor reasons, and block fallback rules | [Confidence, targets, and reasons](docs/anchoring.md#confidence-tiers-and-targets) |
| Understand how reviews project from `sent/vN` onto `HEAD` and why comments are marked outdated | [Cross-version projection](docs/anchoring.md#cross-version-projection) |

## Development

The workspace has two crates: `crates/loreroll-core` (headless fetch, decode, anchor, projection, and action-plan engine with zero terminal dependencies) and `crates/loreroll-cli` (CLI, TUI, and JSON/text formatters).

`cargo test` runs offline against local fixtures and mock HTTP servers; it never contacts `lore.kernel.org` or touches your XDG cache or state directories.

Run the full check suite before submitting changes:

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

## License

Licensed under the [GNU General Public License v3.0](LICENSE) (`GPL-3.0-only`).
