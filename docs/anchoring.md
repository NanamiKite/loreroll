# Anchoring and Cross-Version Projection

Back to [README](../README.md) · See also [CLI, TUI, and Data Contract Reference](usage.md)

This document specifies how `loreroll-core` places plain-text mailing-list review replies onto patch snapshots (`anchor.rs`, `model/anchored.rs`) and how the local workbench projects comments from a sent version onto a working branch (`project.rs`, `review.rs`).

## Confidence tiers and targets

Every anchored comment carries a `(target, confidence, reason)` triple. Confidence and target move together; `Anchor::is_valid` enforces the exact allowed pairs.

### Valid confidence and target pairs

| `confidence` | Allowed `target` variants |
|---|---|
| `high` | `line`, `commit_message_line` |
| `medium` | `line`, `commit_message_line`, `hunk`, `file` |
| `low` | `patch`, `series` |

A line-level anchor is `high` only when the quoted line uniquely identifies that spot on its own (or inherits from a `high`-confidence ancestor comment). A `hunk` or `file` anchor is always `medium`. A `patch` or `series` anchor is always `low`.

### Target hierarchy and display placement

| `target` (JSON) | Fields | Meaning | TUI / plain-text card placement |
|---|---|---|---|
| `line` | `series`, `patch_no`, `path`, `line` | Specific diff line (`DiffLineId`) in a file hunk | Directly under that diff line |
| `commit_message_line` | `series`, `patch_no`, `section`, `line_no` | Specific 0-based line in `message` or `notes` (below `---`) | Directly under that prose line |
| `hunk` | `series`, `patch_no`, `path`, `hunk` | 0-based hunk index within `DiffFile::hunks` | At the end of that hunk |
| `file` | `series`, `patch_no`, `path` | Whole changed file | At the end of that file |
| `patch` | `series`, `patch_no` | Whole patch | Above the patch header, labelled `top of patch N` |
| `series` | `series` (`u16` or `null`) | Whole series, or thread without a patch series (`null`) | Above the patch header (or standalone in a non-patch thread) |

### Patch-level fallbacks

When a comment bound to a patch cannot be anchored to a line, hunk, or file, `Anchor::patch` maps one of four `PatchFallback` causes to a `low`-confidence `patch` target:

- `PatchFallback::TopPosting` -> `top_posting`
- `PatchFallback::QuoteNotFound` -> `quote_not_found`
- `PatchFallback::AmbiguousQuote` -> `ambiguous_quote`
- `PatchFallback::QuotedBlock` -> `quoted_block`

## Anchor reasons

All 10 `AnchorReason` variants, their exact TUI card labels, and their trigger conditions:

| `reason` (JSON) | TUI card label | Confidence | Target(s) | Trigger condition |
|---|---|---|---|---|
| `unique_quote` | `unique quote` | `high` | `line`, `commit_message_line` | The last matched quoted line itself occurs once in the patch scope, without leading truncation (`[...]`), without tie-breaking, and with no unmatched code line directly above or below the contiguous matched run. |
| `resolved_by_context` | `placed by context` | `medium` | `line`, `commit_message_line` | Surrounding quoted lines, diff/hunk header locks, same-hunk / same-file / monotonic cursor tie-breaking, leading-omission tail matching, or cross-patch lookup in the same series settled the line. |
| `reply_to_comment` | `reply to a comment` | Inherited | Inherited | The reply quotes an earlier review comment rather than a patch line; it inherits the ancestor comment's exact `target` and `confidence`. |
| `context_truncated` | `quote cut with [...]` | `medium` | `line`, `commit_message_line` | An omission marker (`[...]`) appears after the matched line in the quoted block, so the comment may refer to elided lines. |
| `quoted_block` | `quoted block` | `medium` or `low` | `hunk`, `file`, `patch` | The quote contains more than 4 uninterrupted code lines or covers at least two-thirds of a hunk; placed on `hunk` (`medium`), `file` (`medium`), or `patch` (`low`) depending on span. |
| `same_file_ambiguity` | `several matching lines in this file` | `medium` | `file` | Multiple lines score equally well and cannot be separated by context, but every tied candidate lies in the same file. |
| `top_posting` | `no quoted line` | `low` | `patch` | The comment has no quoted text (or no quoted code lines) above it. |
| `quote_not_found` | `quote not found in the patch` | `low` | `patch` | The quoted block contains non-empty quoted text, but none of its lines match any line of the series or any ancestor comment. |
| `ambiguous_quote` | `several matching lines` | `low` | `patch` | Multiple equally scoring candidates span more than one file, or include commit-message/notes lines that cannot collapse to a single file. |
| `unbound` | `the series as a whole` | `low` | `series` | The reply is attached to the cover letter or series rather than a patch, or the thread contains no patch series. |

## Anchoring rules

`loreroll` follows conservative degradation: when a quote does not unambiguously identify a line, it drops to `hunk`, `file`, `patch`, or `series` instead of guessing a line number.

### Sent snapshots and input normalization

- Replies are anchored against immutable sent patch snapshots from the thread (never directly against a dirty working tree).
- Each reply is segmented into alternating quoted blocks and runs of new text; each non-empty run becomes one `AnchoredComment` anchored to the quoted block immediately above it.
- `format=flowed` bodies (RFC 3676, including `DelSp`) are unflowed before line splitting.
- Line comparison normalizes whitespace runs, curly quotes (`'` / `"`), and zero-width characters (`U+200B`, `U+200C`, `U+200D`, `U+FEFF`).
- Mail signatures (`-- `), forward separators, horizontal rules, pasted multi-line header blocks (`From:`/`Date:`/`Subject:`), and trailing trailer-only paragraphs are stripped from comment text. Extracted trailers are attached to their patch or series snapshot.
- If a client dropped `>` quote prefixes, `take_borrowed` recognizes at least two consecutive non-empty lines copied from up to 8 non-self ancestor messages (`MAX_BORROWED_FROM = 8`) and treats them as quoted text.
- Leading omissions (`[...] <tail>`) match lines by their last 16 characters (`TAIL_KEY = 16`, `MIN_TAIL_LEN = 16`) at half weight (`0.5 / count`), never yielding `unique_quote`.
- Bare punctuation lines (no alphanumeric or `_`, such as `{` or `};`) can confirm neighboring lines during lockstep matching (`MAX_SKIPS = 2`), but never serve as a standalone anchor line.

### Attribution stripping and cross-list deduplication

- **Attribution stripping:** `attribution_mask` removes single-line and 2–3 line wrapped quote attributions (across English, German, French, Spanish, Portuguese, Italian, Czech, Russian, Turkish, and CJK attribution verbs) only when they stand immediately above a `>` or borrowed quote block (with at most one blank line between them). Ordinary prose lines (such as `As you wrote:` or `In v2 I wrote:`) are preserved.
- **Cross-list `Message-ID` deduplication:** In multi-list inboxes such as `lore.kernel.org/all`, cross-posted mails can appear multiple times in `t.mbox.gz` (sometimes with list footers added to later copies). `Thread::new` normalizes angle brackets on `Message-ID`, `In-Reply-To`, and `References` and keeps only the first copy of each `Message-ID`, so each reply anchors once.

### No cross-line uniqueness transfer

When a quoted block has multiple lines, `locate` walks forward and backward from candidate positions of the last non-bare code line (`lockstep`, allowing up to 2 skipped diff lines in each direction) and sums inverse-frequency weights (`1 / matches`).

However, `is_unique_tail` grants `high` / `unique_quote` **only** if all of the following hold:

1. The anchored last line itself has `found == 1` in scope and is not a leading-omission tail (`!line.tail`).
2. No unmatched code line follows `anchor_at` in the quoted block.
3. No unmatched code line sits immediately above the contiguous line-for-line matched run ending at `anchor_at`.
4. The match did not fall outside the reply's bound patch (`!elsewhere`) and did not require tie-breaking (`!settled`).

An earlier unique line in the same quoted block helps narrow the candidate set during `lockstep`, but its uniqueness is never transferred to a repeated closing line (such as `return ret;`) to produce `high (unique quote)`.

### Whole-block and whole-hunk downgrade

Reviewers often quote an entire block or hunk before making a general structural comment. Pinning such a comment to the final line of the quoted block is misleading.

`is_whole_block` classifies a matched quote as a block comment (`quoted_block`) when either condition holds:

1. **Long unsplit quote:** the uninterrupted quoted code run containing `anchor_at` (bounded by `[...]` omissions) has more than `MAX_INLINE_QUOTE_LINES` (`4`) code lines.
2. **Whole-hunk coverage:** the quote has at least 2 uninterrupted code lines in a diff hunk that has at least 4 non-blank lines, and the quoted lines cover at least two-thirds (`covered * 3 >= hunk_non_blank * 2`) of that hunk's non-blank lines.

`block_anchor` then chooses the tightest safe target:

- **`hunk` (`medium`, `quoted_block`):** the match is in a diff hunk, there was no multi-hunk tie before tie-breaking, no quoted `@@` header or code line points to another hunk, and no code line precedes the first quoted `@@` header.
- **`file` (`medium`, `quoted_block`):** the quote spans multiple hunks (or hits a multi-hunk tie) but stays inside a single changed file with no multi-file tie, no foreign file header, and no code preceding the first quoted file header.
- **`patch` (`low`, `quoted_block`):** the quote spans multiple files, hits a multi-file tie, or quotes commit message / notes prose.

### Monotonic cursor isolation

Each mail keeps a `MailState` recording the last anchored index (`cursor`) and location (`last`). When `locate` encounters tied highest-scoring candidates, `settle` breaks ties in order:

1. Unique candidate in the same hunk as `state.last`.
2. Unique candidate in the same file as `state.last`.
3. Unique candidate at or after `state.cursor` (`id >= cursor`).

If none yields a single winner, the candidates remain tied (`Found::Tied`) and `tied_anchor` falls back to `file` (`same_file_ambiguity`) if all tied diff lines belong to one file, or `patch` (`ambiguous_quote`) otherwise.

`state.cursor` and `state.last` advance **only** on concrete line anchors (`line`, `commit_message_line`) or on a uniquely resolved `hunk` anchor. They never advance on `file` or `patch` fallbacks (`tied_anchor` or non-hunk `block_anchor`), so an ambiguous fallback cannot bias later `resolved_by_context` tie-breaking in the same mail.

### Reply inheritance

When walking backward from the end of a quoted block, if a quoted line matches no line in the series, `prose_hits` checks up to 16 ancestor mails that already carry placed comments (`MAX_QUOTED_COMMENTS = 16`). Lines must be at least 12 characters (`MIN_PROSE_LEN = 12`); lines of at least 24 bytes (`MIN_REWRAP_LEN = 24`) also match as substrings inside normalized comment text to handle client rewrapping. On a hit, `Anchor::inherited` copies the ancestor comment's exact `target` and `confidence` with reason `reply_to_comment`.

## Cross-version projection

In the local workbench (`loreroll`) and `loreroll status`, comments anchored on a sent series (`sent/vN`) are projected onto the commits currently on the branch (`HEAD`) by `project::project`.

### Two-tier patch matching

`match_patches` pairs each sent patch with at most one local patch, producing a `PatchPlace` per sent patch:

1. **`PatchPlace::Same` (tier 1 — `git patch-id --stable`):** exact match on the diff's stable patch-id. The patch's diff lines are unchanged.
2. **`PatchPlace::Changed` (tier 2 — normalized subject, then file overlap):**
   - **Unique subject match:** subjects are normalized by collapsing whitespace and lowercasing. A sent patch matches a local patch if that normalized title occurs once among unmatched sent patches and once among unmatched local patches.
   - **Unique file-overlap match (`closest`):** patches are compared by the union of `path` and `old_path` across their `DiffFile` entries. An unmatched pair `(sent, local)` matches greedily when they share at least half of the files touched by the larger patch (`shared * 2 >= max(|sent|, |local|)`) and strictly more files than either shares with any other unmatched candidate.
3. **`PatchPlace::Gone`:** any sent patch remaining unmatched is marked `Gone`. `loreroll` never pairs patches by index/position alone.

### Comment projection

Each comment on the sent series is projected onto a local `Place` (`line`, `commit_message`, `hunk`, `file`, `patch`, `series`) and an optional `Outdated` flag:

- **Diff `Line`:**
  - If the patch is `Gone`: `Place::Patch { local: None }`, `patch_gone`.
  - If the file (`path` or `old_path`) is no longer changed by the local patch: `Place::Patch { local: Some(idx) }`, `file_gone`.
  - Lines in the local file with identical `(kind, text)` are gathered:
    - 1 match -> `Place::Line`, not outdated.
    - 0 matches -> `Place::File`, `line_gone`.
    - 2+ matches -> if the patch is `Same`, take the exact line offset in the file; if `Changed`, score each candidate by consecutive matching neighbor lines up to `REACH = 5` on each side within the hunk. A strictly unique maximum score `> 0` keeps `Place::Line` (not outdated); otherwise it degrades to `Place::File` with `line_ambiguous`.
- **Prose `CommitMessageLine` (`message` or `notes`):**
  - If the same line index in the same section has identical text -> `Place::CommitMessage`, not outdated.
  - Else if exactly one line in that section has identical text -> moved to that line, not outdated.
  - Otherwise -> `Place::Patch { local: Some(idx) }`, `line_gone`.
- **`Hunk`:**
  - Never invents a line number.
  - If the file is gone -> `Place::Patch { local: Some(idx) }`, `file_gone`.
  - If the patch is `Same` and the hunk at the same index has identical `(kind, text)` lines, or if exactly one hunk in the local file has identical `(kind, text)` lines -> `Place::Hunk`, not outdated.
  - If multiple hunks in the local file are exact matches -> `Place::File`, `hunk_gone`.
  - Otherwise `corresponding_hunk` searches for an edited hunk sharing at least `min(2, sent_non_empty_lines)` distinct trimmed non-empty lines with a strictly unique best overlap (breaking ties by matching non-empty `@@` section header). If uniquely found -> stays on `Place::Hunk` marked `hunk_gone`; otherwise -> falls back to `Place::File` marked `hunk_gone`.
- **`File`:** if the file (`path` or `old_path`) is still changed -> `Place::File`, not outdated; else `Place::Patch { local: Some(idx) }`, `file_gone`.
- **`Patch`:** if the patch matched a local patch -> `Place::Patch { local: Some(idx) }`, not outdated; else `Place::Patch { local: None }`, `patch_gone`.
- **`Series`:** stays `Place::Series`, never outdated.

### Outdated reasons

All 5 `Outdated` variants, their exact TUI card suffix, and where the comment is shown:

| `outdated` (JSON / model) | TUI card suffix | Cause | Fallback placement |
|---|---|---|---|
| `line_gone` | `the line it was on is gone` | The diff or commit-message/notes line no longer exists in the local patch. | End of its file (diff line), or top of its patch (commit message / notes line). |
| `line_ambiguous` | `several lines read like the one it was on` | Multiple lines in the local file match the original line and surrounding context (`REACH = 5`) does not uniquely separate them. | End of its file. |
| `hunk_gone` | `its hunk changed or is gone` | The hunk was edited, duplicated identically, or removed. | On the uniquely corresponding edited hunk if one exists, otherwise at the end of its file. |
| `file_gone` | `its file is no longer changed` | The local patch no longer touches the file (under either `path` or `old_path`). | Top of its patch. |
| `patch_gone` | `its patch is gone from the series` | No local patch matches the sent patch by `patch-id`, unique normalized subject, or unique file overlap. | Above the series as a whole (`Place::Patch { local: None }`, rendered at series level). |
