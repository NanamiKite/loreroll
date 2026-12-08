//! Unified diffs as `git format-patch` writes them.

use crate::model::{DiffFile, DiffLine, DiffLineId, FileStatus, Hunk, LineKind};

/// The prose and the diff carried by one patch mail.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PatchBody {
    /// Commit message, one entry per line.
    pub message: Vec<String>,
    /// Text between the first `---` and the diff.
    pub notes: Vec<String>,
    pub files: Vec<DiffFile>,
}

/// Splits the lines of a patch mail into prose and files. Diff lines take their ids from
/// `next_id`, which is left on the id after the last one assigned.
pub fn parse_patch(lines: &[&str], next_id: &mut DiffLineId) -> PatchBody {
    let separator = lines.iter().position(|line| *line == "---");
    let diff_start = match separator {
        Some(separator) => find_diff_start(&lines[separator + 1..]) + separator + 1,
        None => find_diff_start(lines),
    };
    PatchBody {
        message: trimmed(&lines[..separator.unwrap_or(diff_start)]),
        notes: match separator {
            Some(separator) => trimmed(&lines[separator + 1..diff_start]),
            None => Vec::new(),
        },
        files: parse_diff(&lines[diff_start..], next_id),
    }
}

/// The changes of `files` as `git diff` writes them, for `git patch-id`. It goes by the file
/// names and by the lines of the hunks: not by blob names, line numbers or whitespace.
pub(crate) fn as_diff(files: &[DiffFile]) -> String {
    let mut diff = String::new();
    for file in files {
        let (before, after) = match file.status {
            FileStatus::Added => (String::from("/dev/null"), format!("b/{}", file.path)),
            FileStatus::Deleted => (format!("a/{}", file.path), String::from("/dev/null")),
            _ => (
                format!("a/{}", file.old_path.as_deref().unwrap_or(&file.path)),
                format!("b/{}", file.path),
            ),
        };
        diff.push_str(&format!(
            "diff --git {before} {after}\n--- {before}\n+++ {after}\n"
        ));
        for hunk in &file.hunks {
            diff.push_str(&format!(
                "@@ -{},{} +{},{} @@{}\n",
                hunk.old_start,
                hunk.old_count,
                hunk.new_start,
                hunk.new_count,
                hunk.section
                    .as_deref()
                    .map_or(String::new(), |section| format!(" {section}"))
            ));
            for line in &hunk.lines {
                let sigil = match line.kind {
                    LineKind::Context => ' ',
                    LineKind::Added => '+',
                    LineKind::Removed => '-',
                };
                diff.push_str(&format!("{sigil}{}\n", line.text));
            }
        }
    }
    diff
}

/// Blank lines around the prose are layout, not content.
fn trimmed(lines: &[&str]) -> Vec<String> {
    let end = lines
        .iter()
        .rposition(|line| !line.trim().is_empty())
        .map_or(0, |last| last + 1);
    lines[..end]
        .iter()
        .skip_while(|line| line.trim().is_empty())
        .map(|line| line.to_string())
        .collect()
}

fn find_diff_start(lines: &[&str]) -> usize {
    lines
        .iter()
        .enumerate()
        .position(|(index, line)| {
            line.starts_with("diff --git ")
                || (line.starts_with("--- ")
                    && lines
                        .get(index + 1)
                        .is_some_and(|next| next.starts_with("+++ ")))
        })
        .unwrap_or(lines.len())
}

struct HunkHeader {
    old_start: u32,
    old_count: u32,
    new_start: u32,
    new_count: u32,
    section: Option<String>,
}

fn parse_hunk_header(line: &str) -> Option<HunkHeader> {
    let rest = line.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let (new, tail) = rest.split_once(" @@")?;
    let (old_start, old_count) = parse_range(old)?;
    let (new_start, new_count) = parse_range(new)?;
    let section = tail.trim();
    Some(HunkHeader {
        old_start,
        old_count,
        new_start,
        new_count,
        section: (!section.is_empty()).then(|| section.to_string()),
    })
}

/// `-3` counts one line; `-3,4` counts four.
fn parse_range(range: &str) -> Option<(u32, u32)> {
    match range.split_once(',') {
        Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
        None => Some((range.parse().ok()?, 1)),
    }
}

/// The path of a `---` or `+++` line, without its `a/` or `b/` prefix and timestamp; `None`
/// for `/dev/null`.
fn parse_path(field: &str, prefix: &str) -> Option<String> {
    let path = field.split('\t').next().unwrap_or(field).trim_end();
    (path != "/dev/null").then(|| path.strip_prefix(prefix).unwrap_or(path).to_string())
}

/// Splits `a/old b/new`. A path with spaces in it makes the split ambiguous, so the split
/// whose two halves name the same file wins.
fn split_git_header(header: &str) -> (Option<String>, Option<String>) {
    fn side<'a>(part: &'a str, prefix: &str) -> &'a str {
        part.strip_prefix(prefix).unwrap_or(part)
    }
    for (index, _) in header.match_indices(" b/") {
        let (old, new) = (&header[..index], &header[index + 1..]);
        if side(old, "a/") == side(new, "b/") {
            return (
                Some(side(old, "a/").to_string()),
                Some(side(new, "b/").to_string()),
            );
        }
    }
    header.split_once(" b/").map_or((None, None), |(old, new)| {
        (
            Some(side(old, "a/").to_string()),
            Some(side(new, "b/").to_string()),
        )
    })
}

#[derive(Debug)]
struct FileBuilder {
    old_path: Option<String>,
    new_path: Option<String>,
    status: FileStatus,
    renamed_from: Option<String>,
    renamed_to: Option<String>,
    copied_from: Option<String>,
    copied_to: Option<String>,
    binary: bool,
    hunks: Vec<Hunk>,
}

impl FileBuilder {
    fn new(old_path: Option<String>, new_path: Option<String>) -> Self {
        Self {
            old_path,
            new_path,
            status: FileStatus::Modified,
            renamed_from: None,
            renamed_to: None,
            copied_from: None,
            copied_to: None,
            binary: false,
            hunks: Vec::new(),
        }
    }

    fn finish(self) -> DiffFile {
        let (status, old, new) =
            if let (Some(old), Some(new)) = (&self.renamed_from, &self.renamed_to) {
                (FileStatus::Renamed, Some(old.clone()), Some(new.clone()))
            } else if let (Some(old), Some(new)) = (&self.copied_from, &self.copied_to) {
                (FileStatus::Copied, Some(old.clone()), Some(new.clone()))
            } else {
                (self.status, self.old_path.clone(), self.new_path.clone())
            };
        let path = new.clone().or_else(|| old.clone()).unwrap_or_default();
        // Only a rename or a copy changes the name.
        let old_path = old.filter(|old| old.as_str() != path);
        DiffFile {
            path,
            old_path,
            status,
            binary: self.binary,
            hunks: if self.binary { Vec::new() } else { self.hunks },
        }
    }
}

/// The two paths of a quoted `diff --git a/x b/y` line.
pub(crate) fn quoted_files(line: &str) -> Option<(Option<String>, Option<String>)> {
    line.strip_prefix("diff --git ").map(split_git_header)
}

/// The paths of a quoted `--- a/x` or `+++ b/y` line.
pub(crate) fn quoted_file(line: &str) -> Option<(Option<String>, Option<String>)> {
    if let Some(old) = line.strip_prefix("--- ") {
        return Some((parse_path(old, "a/"), None));
    }
    let new = line.strip_prefix("+++ ")?;
    Some((None, parse_path(new, "b/")))
}

/// The counts of a quoted `@@` line.
pub(crate) fn quoted_hunk(line: &str) -> Option<(u32, u32, u32, u32)> {
    let header = parse_hunk_header(line)?;
    Some((
        header.old_start,
        header.old_count,
        header.new_start,
        header.new_count,
    ))
}

/// Git diff metadata lines between `diff --git` and the hunk header that are not patch content.
pub(crate) fn is_diff_meta(line: &str) -> bool {
    if let Some(rest) = line.strip_prefix("index ") {
        let range = rest.split_whitespace().next().unwrap_or("");
        if let Some((old, new)) = range.split_once("..") {
            return old.len() >= 4
                && new.len() >= 4
                && old.chars().all(|c| c.is_ascii_hexdigit())
                && new.chars().all(|c| c.is_ascii_hexdigit());
        }
    }
    [
        "new file mode ",
        "deleted file mode ",
        "old mode ",
        "new mode ",
        "similarity index ",
        "dissimilarity index ",
        "rename from ",
        "rename to ",
        "copy from ",
        "copy to ",
    ]
    .iter()
    .any(|prefix| line.starts_with(prefix))
}

/// The files of a diff: its lines only, with no prose before them.
pub fn parse_diff(lines: &[&str], next_id: &mut DiffLineId) -> Vec<DiffFile> {
    let mut files = Vec::new();
    let mut current: Option<FileBuilder> = None;
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if let Some(header) = line.strip_prefix("diff --git ") {
            files.extend(current.take().map(FileBuilder::finish));
            let (old, new) = split_git_header(header);
            current = Some(FileBuilder::new(old, new));
        } else if let Some(path) = line.strip_prefix("--- ") {
            // Diffs without `diff --git` headers are delimited by their `---` lines only, so a
            // `---` line behind a finished file opens the next one.
            if current.as_ref().is_none_or(|file| !file.hunks.is_empty()) {
                files.extend(current.take().map(FileBuilder::finish));
                current = Some(FileBuilder::new(None, None));
            }
            if let Some(file) = current.as_mut() {
                file.old_path = parse_path(path, "a/");
            }
        } else if let Some(path) = line.strip_prefix("+++ ") {
            if let Some(file) = current.as_mut() {
                file.new_path = parse_path(path, "b/");
            }
        } else if let Some(header) = parse_hunk_header(line) {
            if let Some(file) = current.as_mut() {
                let (hunk, end) = read_hunk(lines, index, header, next_id);
                file.hunks.push(hunk);
                index = end;
                continue;
            }
        } else if let Some(file) = current.as_mut() {
            if line.starts_with("new file mode") {
                file.status = FileStatus::Added;
            } else if line.starts_with("deleted file mode") {
                file.status = FileStatus::Deleted;
            } else if let Some(from) = line.strip_prefix("rename from ") {
                file.renamed_from = Some(from.to_string());
            } else if let Some(to) = line.strip_prefix("rename to ") {
                file.renamed_to = Some(to.to_string());
            } else if let Some(from) = line.strip_prefix("copy from ") {
                file.copied_from = Some(from.to_string());
            } else if let Some(to) = line.strip_prefix("copy to ") {
                file.copied_to = Some(to.to_string());
            } else if line == "GIT binary patch" || line.starts_with("Binary files ") {
                file.binary = true;
            }
        }
        index += 1;
    }
    files.extend(current.take().map(FileBuilder::finish));
    files
}

/// Reads the lines of the hunk whose header sits at `header_at`. The counts in the header say
/// where it ends, which keeps whatever follows the diff out of it. Returns where reading
/// stopped.
fn read_hunk(
    lines: &[&str],
    header_at: usize,
    header: HunkHeader,
    next_id: &mut DiffLineId,
) -> (Hunk, usize) {
    let HunkHeader {
        old_start,
        old_count,
        new_start,
        new_count,
        section,
    } = header;
    let mut old_left = old_count;
    let mut new_left = new_count;
    let (mut old_no, mut new_no) = (old_start, new_start);
    let mut out = Vec::new();
    let mut index = header_at + 1;
    while index < lines.len() && (old_left > 0 || new_left > 0) {
        let line = lines[index];
        let (kind, text) = match line.as_bytes().first() {
            // "\ No newline at end of file" describes the line before it.
            Some(b'\\') => {
                index += 1;
                continue;
            }
            Some(b' ') => (LineKind::Context, &line[1..]),
            Some(b'+') => (LineKind::Added, &line[1..]),
            Some(b'-') => (LineKind::Removed, &line[1..]),
            // A context line that was blank lost its only space somewhere on the way.
            None => (LineKind::Context, ""),
            _ => break,
        };
        let accepted = match kind {
            LineKind::Context => old_left > 0 && new_left > 0,
            LineKind::Added => new_left > 0,
            LineKind::Removed => old_left > 0,
        };
        if !accepted {
            break;
        }
        let (old_no_field, new_no_field) = match kind {
            LineKind::Context => (Some(old_no), Some(new_no)),
            LineKind::Added => (None, Some(new_no)),
            LineKind::Removed => (Some(old_no), None),
        };
        match kind {
            LineKind::Context => {
                old_left -= 1;
                new_left -= 1;
                old_no = old_no.saturating_add(1);
                new_no = new_no.saturating_add(1);
            }
            LineKind::Added => {
                new_left -= 1;
                new_no = new_no.saturating_add(1);
            }
            LineKind::Removed => {
                old_left -= 1;
                old_no = old_no.saturating_add(1);
            }
        }
        out.push(DiffLine {
            id: *next_id,
            kind,
            text: text.to_string(),
            old_no: old_no_field,
            new_no: new_no_field,
        });
        *next_id = next_id.next();
        index += 1;
    }
    (
        Hunk {
            old_start,
            old_count,
            new_start,
            new_count,
            section,
            lines: out,
        },
        index,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &[&str] = &[
        "Subject line of the message",
        "",
        "Signed-off-by: Dev <dev@example.org>",
        "---",
        " a.c | 2 ++",
        " 1 file changed, 2 insertions(+)",
        "",
        "diff --git a/a.c b/a.c",
        "index 1111111..2222222 100644",
        "--- a/a.c",
        "+++ b/a.c",
        "@@ -3,3 +3,5 @@ static int probe(void)",
        " \tint ret;",
        "",
        "+\tif (ret)",
        "+\t\treturn ret;",
        " \treturn 0;",
        "diff --git a/old name.c b/new name.c",
        "similarity index 90%",
        "rename from old name.c",
        "rename to new name.c",
        "--- a/old name.c",
        "+++ b/new name.c",
        "@@ -1 +1 @@",
        "-old",
        "+new",
        "diff --git a/gone.c b/gone.c",
        "deleted file mode 100644",
        "index 3330000..0000000",
        "--- a/gone.c",
        "+++ /dev/null",
        "@@ -1,2 +0,0 @@",
        "-one",
        "-two",
        "diff --git a/logo.png b/logo.png",
        "index 4444444..5555555 100644",
        "Binary files a/logo.png and b/logo.png differ",
        "diff --git a/mode.c b/mode.c",
        "old mode 100644",
        "new mode 100755",
        "-- ",
        "2.43.0",
    ];

    fn shape(file: &DiffFile) -> (String, Option<String>, FileStatus, bool, usize) {
        (
            file.path.clone(),
            file.old_path.clone(),
            file.status,
            file.binary,
            file.hunks.len(),
        )
    }

    fn numbered(line: &DiffLine) -> (Option<u32>, Option<u32>) {
        (line.old_no, line.new_no)
    }

    #[test]
    fn git_diff_is_split_into_prose_and_files() {
        let mut next_id = DiffLineId::FIRST;
        let body = parse_patch(PATCH, &mut next_id);
        assert_eq!(
            body.message,
            [
                "Subject line of the message",
                "",
                "Signed-off-by: Dev <dev@example.org>"
            ]
        );
        assert_eq!(
            body.notes,
            [" a.c | 2 ++", " 1 file changed, 2 insertions(+)"]
        );
        let files: Vec<_> = body.files.iter().map(shape).collect();
        assert_eq!(
            files,
            [
                ("a.c".into(), None, FileStatus::Modified, false, 1),
                (
                    "new name.c".into(),
                    Some("old name.c".into()),
                    FileStatus::Renamed,
                    false,
                    1
                ),
                ("gone.c".into(), None, FileStatus::Deleted, false, 1),
                ("logo.png".into(), None, FileStatus::Modified, true, 0),
                ("mode.c".into(), None, FileStatus::Modified, false, 0),
            ]
        );
    }

    #[test]
    fn hunk_lines_are_numbered_from_the_header() {
        let mut next_id = DiffLineId::FIRST;
        let body = parse_patch(PATCH, &mut next_id);
        let lines = &body.files[0].hunks[0].lines;
        let kinds: Vec<LineKind> = lines.iter().map(|line| line.kind).collect();
        assert_eq!(
            kinds,
            [
                LineKind::Context,
                LineKind::Context,
                LineKind::Added,
                LineKind::Added,
                LineKind::Context
            ]
        );
        assert_eq!(lines[1].text, "");
        assert_eq!(
            lines.iter().map(numbered).collect::<Vec<_>>(),
            [
                (Some(3), Some(3)),
                (Some(4), Some(4)),
                (None, Some(5)),
                (None, Some(6)),
                (Some(5), Some(7))
            ]
        );
        let deletion = &body.files[2].hunks[0];
        assert_eq!((deletion.old_start, deletion.new_start), (1, 0));
        assert_eq!(numbered(&deletion.lines[1]), (Some(2), None));
    }

    #[test]
    fn line_numbers_past_what_they_can_hold_stop_at_their_end() {
        const HUGE: &[&str] = &[
            "Subject line of the message",
            "---",
            " a.c | 3 +++",
            " 1 file changed, 3 insertions(+)",
            "",
            "--- a/a.c",
            "+++ b/a.c",
            "@@ -4294967294,3 +4294967294,3 @@",
            " \tint a;",
            " \tint b;",
            " \tint c;",
        ];
        let mut next_id = DiffLineId::FIRST;
        let body = parse_patch(HUGE, &mut next_id);

        let numbers: Vec<_> = body.files[0].hunks[0].lines.iter().map(numbered).collect();
        let top = u32::MAX;
        assert_eq!(
            numbers,
            [
                (Some(top - 1), Some(top - 1)),
                (Some(top), Some(top)),
                (Some(top), Some(top))
            ]
        );
    }

    #[test]
    fn line_ids_run_across_files_in_diff_order() {
        let mut next_id = DiffLineId::FIRST;
        let body = parse_patch(PATCH, &mut next_id);
        let ids: Vec<u32> = body
            .files
            .iter()
            .flat_map(|file| &file.hunks)
            .flat_map(|hunk| &hunk.lines)
            .map(|line| line.id.get())
            .collect();
        assert_eq!(ids, (0..9).collect::<Vec<_>>());
        assert_eq!(next_id.get(), 9);
    }

    #[test]
    fn diff_without_git_headers_is_split_on_double_dashes() {
        let mut next_id = DiffLineId::FIRST;
        let body = parse_patch(
            &[
                "--- a/one.c",
                "+++ b/one.c",
                "@@ -1 +1 @@",
                "-a",
                "+b",
                "--- a/two.c",
                "+++ b/two.c",
                "@@ -2,0 +3 @@",
                "+c",
            ],
            &mut next_id,
        );
        let files: Vec<_> = body.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(files, ["one.c", "two.c"]);
        assert_eq!(body.files[0].hunks[0].lines[1].new_no, Some(1));
        assert_eq!(body.files[1].hunks[0].lines[0].new_no, Some(3));
    }

    #[test]
    fn truncated_hunk_keeps_the_lines_it_has() {
        let mut next_id = DiffLineId::FIRST;
        // The header promises two old and four new lines; the mail ends after three.
        let body = parse_patch(
            &[
                "--- a/a.c",
                "+++ b/a.c",
                "@@ -1,2 +1,4 @@",
                "-old",
                "+new",
                "+extra",
            ],
            &mut next_id,
        );
        let hunk = &body.files[0].hunks[0];
        let texts: Vec<&str> = hunk.lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, ["old", "new", "extra"]);
        assert_eq!((hunk.old_count, hunk.new_count), (2, 4));
    }

    #[test]
    fn text_after_the_hunk_stays_out_of_it() {
        let mut next_id = DiffLineId::FIRST;
        let body = parse_patch(
            &[
                "--- a/a.c",
                "+++ b/a.c",
                "@@ -1 +1 @@",
                "-old",
                "+new",
                "-looks like a removal",
                " trailing remark",
            ],
            &mut next_id,
        );
        assert_eq!(body.files.len(), 1);
        assert_eq!(body.files[0].hunks[0].lines.len(), 2);
    }

    #[test]
    fn git_header_with_spaces_in_the_path_splits_where_both_sides_agree() {
        let path = Some("dir with space/f.c".to_string());
        assert_eq!(
            split_git_header("a/dir with space/f.c b/dir with space/f.c"),
            (path.clone(), path)
        );
        assert_eq!(
            split_git_header("a/f.c b/g.c"),
            (Some("f.c".to_string()), Some("g.c".to_string()))
        );
    }
}
