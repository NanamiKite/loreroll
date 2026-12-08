//! Patch mails grouped into series versions, and replies bound to them.

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use crate::Error;
use crate::diff::parse_patch;
use crate::mail::{Mail, clean_msgid};
use crate::model::{DiffLineId, MsgId, PatchSnapshot, SeriesSnapshot};

/// Every mail of a thread, with the reply structure its headers describe.
#[derive(Debug, Clone)]
pub struct Thread {
    /// Message-ID of the first mail in the mbox: the thread root as the archive serves it.
    pub root: MsgId,
    pub mails: Vec<Mail>,
    positions: HashMap<MsgId, usize>,
    /// The parent of each mail, found once: the ancestry of the mails is walked many times
    /// over, and every walk reads the `References` headers again.
    parents: OnceLock<Vec<Option<usize>>>,
}

/// Which series a mail belongs to, and which patch of that series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    /// Absent when the thread holds no patch series, or more than one and nothing tells them
    /// apart.
    pub series: Option<u16>,
    /// Absent when the mail replies to the cover letter: it belongs to the series as a whole.
    pub patch_no: Option<u16>,
}

/// What the subject line of a mail says the mail is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    /// Starts with `Re:` or a forwarding or translated equivalent.
    Reply,
    /// Carries a `[PATCH …]` tag.
    Patch(PatchTag),
    Other,
}

/// The `[PATCH …]` tag of a subject.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchTag {
    /// 1 unless the tag says `vN`.
    pub version: u32,
    /// `n` from `[PATCH n/m]`: 0 for a cover letter, 1 for a patch sent on its own.
    pub position: u16,
    /// `m`, or 1 for a patch sent on its own.
    pub total: u16,
    /// Subject with the tag removed.
    pub subject: String,
}

impl Thread {
    pub fn new(mails: Vec<Mail>) -> Result<Self, Error> {
        // Cross-posted threads in a multi-list inbox carry duplicate copies of the same mail
        // (often with a list footer added on the second copy); keep the first occurrence after
        // normalizing Message-IDs so each reply anchors once.
        let mut unique = Vec::with_capacity(mails.len());
        let mut positions = HashMap::with_capacity(mails.len());
        for mut mail in mails {
            if let Some(cleaned) = clean_msgid(mail.msgid.as_str()) {
                mail.msgid = cleaned;
            }
            if let Some(ref mut parent) = mail.in_reply_to
                && let Some(cleaned) = clean_msgid(parent.as_str())
            {
                *parent = cleaned;
            }
            for reference in &mut mail.references {
                if let Some(cleaned) = clean_msgid(reference.as_str()) {
                    *reference = cleaned;
                }
            }
            if positions.contains_key(&mail.msgid) {
                continue;
            }
            let pos = unique.len();
            positions.insert(mail.msgid.clone(), pos);
            unique.push(mail);
        }
        let Some(first) = unique.first() else {
            return Err(Error::EmptyThread);
        };
        Ok(Self {
            root: first.msgid.clone(),
            mails: unique,
            positions,
            parents: OnceLock::new(),
        })
    }

    pub fn position(&self, msgid: &MsgId) -> Option<usize> {
        self.positions.get(msgid).copied()
    }

    /// The mail this one replies to, as far as the thread knows it. `In-Reply-To` wins; a
    /// `References` entry that is missing from the thread is skipped.
    pub fn parent(&self, pos: usize) -> Option<usize> {
        let parents = self.parents.get_or_init(|| {
            (0..self.mails.len())
                .map(|pos| self.find_parent(pos))
                .collect()
        });
        parents.get(pos).copied().flatten()
    }

    fn find_parent(&self, pos: usize) -> Option<usize> {
        let mail = &self.mails[pos];
        mail.in_reply_to
            .iter()
            .chain(mail.references.iter().rev())
            .find_map(|id| self.positions.get(id))
            .copied()
            .filter(|parent| *parent != pos)
    }

    /// The parent of the mail, then its parent, and so on up to the root.
    pub fn ancestors(&self, pos: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(self.parent(pos), |&pos| self.parent(pos)).take(self.mails.len())
    }

    /// Mails in reading order: depth-first from the mail the thread was opened with, then the
    /// other roots and all siblings by date.
    pub fn order(&self) -> Vec<usize> {
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); self.mails.len()];
        let mut roots = Vec::new();
        for pos in 0..self.mails.len() {
            match self.parent(pos) {
                Some(parent) => children[parent].push(pos),
                None => roots.push(pos),
            }
        }
        // Mails without a date sort last, and ties fall back to mbox order.
        let key = |&pos: &usize| (self.mails[pos].date.unwrap_or(i64::MAX), pos);
        for siblings in &mut children {
            siblings.sort_by_key(key);
        }
        roots.sort_by_key(key);
        // The mail the thread was opened with leads, however late it is; the other roots
        // keep their order behind it.
        if let Some(index) = roots.iter().position(|&pos| pos == 0) {
            roots[..=index].rotate_right(1);
        }
        let mut order = Vec::with_capacity(self.mails.len());
        let mut stack = roots.into_iter().rev().collect::<Vec<_>>();
        while let Some(pos) = stack.pop() {
            order.push(pos);
            stack.extend(children[pos].iter().rev().copied());
        }
        // A cycle between `References` headers leaves mails unreachable from any root.
        let mut reached = vec![false; self.mails.len()];
        for pos in &order {
            reached[*pos] = true;
        }
        order.extend((0..self.mails.len()).filter(|pos| !reached[*pos]));
        order
    }

    /// Groups the patch mails by version. Every version found in the thread becomes a series,
    /// oldest first.
    pub fn build_series(&self, next_id: &mut DiffLineId) -> Vec<SeriesSnapshot> {
        let mut groups: BTreeMap<(u32, u16), Group> = BTreeMap::new();
        for (pos, mail) in self.mails.iter().enumerate() {
            let Subject::Patch(tag) = parse_subject(&mail.subject) else {
                continue;
            };
            let group = groups.entry((tag.version, tag.total)).or_default();
            if tag.position == 0 {
                group.cover = Some((pos, tag));
            } else {
                // A patch mailed twice under the same number: the later one is the one in force.
                let is_newer = group
                    .patches
                    .get(&tag.position)
                    .is_none_or(|&(old, _)| mail.date >= self.mails[old].date);
                if is_newer {
                    group.patches.insert(tag.position, (pos, tag));
                }
            }
        }
        groups
            .into_iter()
            .map(|((version, expected_patches), group)| {
                group.into_series(version, expected_patches, self, next_id)
            })
            .collect()
    }

    /// Finds the series and patch every mail belongs to. A patch mail is bound to itself, a
    /// reply to the nearest patch among its ancestors; a mail whose ancestors reach the cover
    /// letter first belongs to the series as a whole.
    pub fn binding(&self, series: &[SeriesSnapshot]) -> Vec<Binding> {
        let mut owners = HashMap::new();
        for (index, snapshot) in series.iter().enumerate() {
            // A series past what an anchor can name is left unnamed: a mail bound to it
            // would be shown against another series.
            let index = u16::try_from(index).ok();
            for patch in &snapshot.patches {
                owners.insert(
                    patch.msgid.clone(),
                    Binding {
                        series: index,
                        patch_no: Some(patch.patch_no),
                    },
                );
            }
            // A root that is not itself a patch is the cover letter.
            owners.entry(snapshot.root.clone()).or_insert(Binding {
                series: index,
                patch_no: None,
            });
        }
        // With one series in the thread every mail belongs to it, whatever it replies to.
        let lone_series = Binding {
            series: (series.len() == 1).then_some(0),
            patch_no: None,
        };
        (0..self.mails.len())
            .map(|pos| {
                std::iter::once(pos)
                    .chain(self.ancestors(pos))
                    .find_map(|candidate| owners.get(&self.mails[candidate].msgid).copied())
                    .unwrap_or(lone_series)
            })
            .collect()
    }
}

#[derive(Default)]
struct Group {
    cover: Option<(usize, PatchTag)>,
    patches: BTreeMap<u16, (usize, PatchTag)>,
}

impl Group {
    fn into_series(
        self,
        version: u32,
        expected_patches: u16,
        thread: &Thread,
        next_id: &mut DiffLineId,
    ) -> SeriesSnapshot {
        let mut patches = Vec::with_capacity(self.patches.len());
        for (patch_no, (pos, tag)) in self.patches {
            let mail = &thread.mails[pos];
            let body = parse_patch(&patch_lines(mail), next_id);
            patches.push(PatchSnapshot {
                patch_no,
                msgid: mail.msgid.clone(),
                subject: tag.subject,
                author: mail.from.clone(),
                date: mail.date,
                message: body.message,
                notes: body.notes,
                trailers: Vec::new(),
                files: body.files,
            });
        }
        let root = match &self.cover {
            Some((pos, _)) => thread.mails[*pos].msgid.clone(),
            None => patches
                .first()
                .map_or_else(|| thread.root.clone(), |patch| patch.msgid.clone()),
        };
        let subject = self
            .cover
            .as_ref()
            .filter(|(_, tag)| !tag.subject.is_empty())
            .map(|(_, tag)| tag.subject.clone())
            .or_else(|| patches.first().map(|patch| patch.subject.clone()))
            .unwrap_or_default();
        let cover = self
            .cover
            .map(|(pos, _)| thread.mails[pos].body.iter().map(|line| line.text.as_str()));
        let first_patch = patches
            .first()
            .map(|patch| patch.message.iter().chain(&patch.notes).map(String::as_str));
        // A series says what it is on its cover letter, or on its only patch when it was sent
        // without one: b4 keeps what the cover letter would say under the `---` of such a patch.
        let named = |tag: &str| {
            cover
                .clone()
                .and_then(|lines| named_in(lines, tag))
                .or_else(|| first_patch.clone().and_then(|lines| named_in(lines, tag)))
        };
        SeriesSnapshot {
            root,
            change_id: named("change-id"),
            base_commit: named("base-commit"),
            version,
            expected_patches: u32::from(expected_patches),
            subject,
            patches,
            trailers: Vec::new(),
        }
    }
}

fn patch_lines(mail: &Mail) -> Vec<&str> {
    let mut lines: Vec<&str> = mail.body.iter().map(|line| line.text.as_str()).collect();
    lines.extend(mail.extra_text.iter().flat_map(|text| text.split('\n')));
    lines
}

/// The value of the trailer named `tag` in the text. b4 writes `change-id` and `base-commit`,
/// Gerrit `Change-Id`; the spelling asked for wins over the other one. What follows the tag is
/// one word, which tells a trailer from a sentence such as `Change-Id: the cover has one`.
fn named_in<'a>(lines: impl Iterator<Item = &'a str>, tag: &str) -> Option<String> {
    let mut other_spelling = None;
    for line in lines {
        let Some((name, value)) = line.trim().split_once(':') else {
            continue;
        };
        let value = value.trim();
        if !name.eq_ignore_ascii_case(tag)
            || value.is_empty()
            || value.contains(char::is_whitespace)
        {
            continue;
        }
        if name == tag {
            return Some(value.to_string());
        }
        other_spelling = Some(value);
    }
    other_spelling.map(str::to_string)
}

/// Reads a subject: `Re:` and its equivalents mark a reply, other leading bracketed tags
/// belong to the mailing list, and the first bracket that mentions `PATCH` is the patch tag.
pub fn parse_subject(subject: &str) -> Subject {
    const REPLIES: [&str; 10] = [
        "re", "fw", "fwd", "aw", "antw", "sv", "res", "回复", "转发", "轉發",
    ];
    let reply = subject
        .split_once([':', '：'])
        .is_some_and(|(prefix, _)| REPLIES.contains(&prefix.trim().to_ascii_lowercase().as_str()));
    if reply {
        return Subject::Reply;
    }
    let mut rest = subject.trim();
    while let Some(after) = rest.strip_prefix('[') {
        let Some(end) = after.find(']') else {
            break;
        };
        let (tag, subject) = (&after[..end], after[end + 1..].trim().trim_matches('"'));
        let is_tag = tag
            .split_whitespace()
            .any(|token| token.to_ascii_uppercase().contains("PATCH"));
        if is_tag {
            return Subject::Patch(PatchTag::parse(tag, subject));
        }
        rest = after[end + 1..].trim_start();
    }
    Subject::Other
}

impl PatchTag {
    fn parse(tag: &str, subject: &str) -> Self {
        let tokens: Vec<&str> = tag.split_whitespace().collect();
        let mut parsed = Self {
            version: 1,
            position: 1,
            total: 1,
            subject: subject.to_string(),
        };
        for token in tokens {
            if let Some(version) = token
                .strip_prefix(['v', 'V'])
                .and_then(|version| version.parse().ok())
            {
                parsed.version = version;
            } else if let Some((position, total)) = token
                .split_once('/')
                .and_then(|(position, total)| Some((position.parse().ok()?, total.parse().ok()?)))
            {
                parsed.position = position;
                parsed.total = total;
            }
        }
        parsed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::body_lines;

    fn mail(msgid: &str, parent: Option<&str>, subject: &str, date: i64, body: &str) -> Mail {
        Mail {
            msgid: MsgId::new(msgid),
            in_reply_to: parent.map(MsgId::new),
            references: Vec::new(),
            from: "Dev <dev@example.org>".into(),
            date: Some(date),
            subject: subject.into(),
            body: body_lines(body, None),
            extra_text: Vec::new(),
        }
    }

    fn patch(msgid: &str, parent: Option<&str>, subject: &str, date: i64) -> Mail {
        let diff = "--- a/a.c\n+++ b/a.c\n@@ -1 +1,2 @@\n x\n+y\n";
        mail(
            msgid,
            parent,
            subject,
            date,
            &format!("Do the thing.\n---\n{diff}"),
        )
    }

    fn tag(version: u32, position: u16, total: u16, subject: &str) -> Subject {
        Subject::Patch(PatchTag {
            version,
            position,
            total,
            subject: subject.into(),
        })
    }

    #[test]
    fn subject_tags_are_read_in_their_usual_spellings() {
        let cases = [
            ("[PATCH] foo", tag(1, 1, 1, "foo")),
            ("[PATCH 1/2] foo", tag(1, 1, 2, "foo")),
            ("[PATCH v2 1/3] bar", tag(2, 1, 3, "bar")),
            ("[PATCH net-next v3 02/12] x", tag(3, 2, 12, "x")),
            ("[RFC PATCH RESEND] y", tag(1, 1, 1, "y")),
            ("[RFC PATCH v2 0/5] cover", tag(2, 0, 5, "cover")),
            ("[PATCH v3 RESEND 4/4] w", tag(3, 4, 4, "w")),
            ("[U-Boot] [PATCH 1/3] z", tag(1, 1, 3, "z")),
            (
                "[EXTERNAL] [PATCH v2 2/2] \"quoted\"",
                tag(2, 2, 2, "quoted"),
            ),
            ("[RFC/PATCH v2 1/1] slash", tag(2, 1, 1, "slash")),
        ];
        for (subject, expected) in cases {
            assert_eq!(parse_subject(subject), expected, "{subject}");
        }
    }

    #[test]
    fn replies_and_everything_else_are_not_patches() {
        for subject in [
            "Re: [PATCH 1/2] foo",
            "RE: [PATCH] foo",
            "回复: [PATCH 1/2] foo",
            "回复：[PATCH 1/2] foo",
            "FWD: [PATCH] x",
            "Aw: [PATCH] x",
        ] {
            assert_eq!(parse_subject(subject), Subject::Reply, "{subject}");
        }
        for subject in [
            "[GIT PULL] foo",
            "[net] fix thing",
            "no tag here",
            "[",
            "[unclosed",
        ] {
            assert_eq!(parse_subject(subject), Subject::Other, "{subject}");
        }
    }

    #[test]
    fn versions_are_series_and_missing_patches_keep_their_numbers() {
        let thread = Thread::new(vec![
            patch("v1-3", None, "[PATCH 3/3] a", 10),
            mail(
                "c2",
                None,
                "[PATCH v2 0/2] a",
                20,
                "Cover.\n\nChange-Id: I-abc\n---\n",
            ),
            patch("v2-1", Some("c2"), "[PATCH v2 1/2] a", 21),
            patch("v2-2", Some("c2"), "[PATCH v2 2/2] a", 22),
            patch("v2-1-again", Some("c2"), "[PATCH v2 1/2] a", 21),
        ])
        .expect("thread");
        let mut next_id = DiffLineId::FIRST;
        let series = thread.build_series(&mut next_id);
        let numbers: Vec<Vec<u16>> = series
            .iter()
            .map(|snapshot| {
                snapshot
                    .patches
                    .iter()
                    .map(|patch| patch.patch_no)
                    .collect()
            })
            .collect();
        assert_eq!(numbers, [vec![3], vec![1, 2]]);
        assert_eq!(series[1].root.as_str(), "c2");
        assert_eq!(series[1].change_id.as_deref(), Some("I-abc"));
        assert_eq!(series[0].root.as_str(), "v1-3");
        assert_eq!(series[1].patches[1].subject, "a");
        // Both mails claim patch 1 of v2; the one read later in the mbox stays.
        assert_eq!(series[1].patches[0].msgid.as_str(), "v2-1-again");
        // Line ids continue from one series into the next.
        assert_eq!(series[1].patches[1].files[0].hunks[0].lines[0].id.get(), 4);
    }

    #[test]
    fn a_series_names_itself_on_its_cover_letter_or_on_its_first_patch() {
        const DIFF: &str = "--- a/a.c\n+++ b/a.c\n@@ -1 +1,2 @@\n x\n+y\n";
        const B4: &str = "base-commit: 29beb21c21ada7207692b2d69fc58dcd15dab6e9\nchange-id: 20261206-frob-a5741cbe43ac\n";
        const GERRIT: &str = "Change-Id: I8e3d2c1b0a99887766554433221100ff00112233\n";
        let build = |mails: Vec<Mail>| {
            let mut next_id = DiffLineId::FIRST;
            Thread::new(mails)
                .expect("mails")
                .build_series(&mut next_id)
                .remove(0)
        };

        // Sent through Gerrit as well, the cover letter carries both spellings. b4's is the
        // series' own.
        let cover = mail(
            "c",
            None,
            "[PATCH 0/1] a",
            20,
            &format!("Cover.\n\n{GERRIT}---\n\n a.c | 1 +\n\n{B4}"),
        );
        let with_cover = build(vec![cover, patch("p", Some("c"), "[PATCH 1/1] a", 21)]);
        assert_eq!(
            with_cover.change_id.as_deref(),
            Some("20261206-frob-a5741cbe43ac")
        );
        assert_eq!(
            with_cover.base_commit.as_deref(),
            Some("29beb21c21ada7207692b2d69fc58dcd15dab6e9")
        );

        // Without a cover letter the trailers sit under the `---` of the patch.
        let alone = mail(
            "p",
            None,
            "[PATCH] a",
            10,
            &format!("Do the thing.\n\n{GERRIT}---\n{B4}{DIFF}"),
        );
        assert_eq!(
            build(vec![alone]).change_id.as_deref(),
            Some("20261206-frob-a5741cbe43ac")
        );

        let gerrit = mail(
            "p",
            None,
            "[PATCH] a",
            10,
            &format!("Do the thing.\n\n{GERRIT}---\n{DIFF}"),
        );
        assert_eq!(
            build(vec![gerrit]).change_id.as_deref(),
            Some("I8e3d2c1b0a99887766554433221100ff00112233")
        );

        // A sentence that starts like a trailer is not one.
        let prose = mail(
            "p",
            None,
            "[PATCH] a",
            10,
            &format!("Do the thing.\n\nChange-Id: the cover letter has one.\n---\n{DIFF}"),
        );
        let series = build(vec![prose]);
        assert_eq!(series.change_id, None);
        assert_eq!(series.base_commit, None);
    }

    #[test]
    fn the_mail_the_thread_was_opened_with_leads_and_the_other_roots_keep_their_order() {
        let thread = Thread::new(vec![
            // Opened with the one that arrived last.
            mail("late@b", None, "first", 5, "x"),
            mail("early@b", None, "second", 3, "x"),
            mail("middle@b", None, "third", 4, "x"),
        ])
        .expect("mails");

        assert_eq!(thread.order(), [0, 1, 2]);
    }

    #[test]
    fn replies_bind_to_the_nearest_patch_or_the_cover_letter() {
        let thread = Thread::new(vec![
            mail("c", None, "[PATCH 0/2] s", 1, ""),
            patch("p1", Some("c"), "[PATCH 1/2] a", 2),
            patch("p2", Some("c"), "[PATCH 2/2] b", 3),
            mail("alice", Some("p2"), "Re: [PATCH 2/2] b", 4, "nit"),
            mail("bob", Some("alice"), "Re: [PATCH 2/2] b", 5, "wontfix"),
            mail("on-cover", Some("c"), "Re: [PATCH 0/2] s", 6, "overall"),
            mail("orphan", Some("gone"), "Re: [PATCH 2/2] b", 7, "?"),
        ])
        .expect("thread");
        let bound = |series: u16, patch_no: u16| Binding {
            series: Some(series),
            patch_no: Some(patch_no),
        };
        let mut next_id = DiffLineId::FIRST;
        assert_eq!(
            thread.binding(&thread.build_series(&mut next_id)),
            [
                Binding {
                    series: Some(0),
                    patch_no: None
                },
                bound(0, 1),
                bound(0, 2),
                bound(0, 2),
                bound(0, 2),
                Binding {
                    series: Some(0),
                    patch_no: None
                },
                Binding {
                    series: Some(0),
                    patch_no: None
                },
            ]
        );
    }

    #[test]
    fn reading_order_follows_the_reply_tree() {
        let thread = Thread::new(vec![
            mail("c", None, "[PATCH 0/1] s", 1, ""),
            patch("p1", Some("c"), "[PATCH 1/1] a", 2),
            mail("late", Some("p1"), "Re: [PATCH 1/1] a", 9, ""),
            mail("early", Some("p1"), "Re: [PATCH 1/1] a", 3, ""),
            mail("undated", Some("early"), "Re: [PATCH 1/1] a", 4, ""),
        ])
        .expect("thread");
        let names: Vec<&str> = thread
            .order()
            .into_iter()
            .map(|pos| thread.mails[pos].msgid.as_str())
            .collect();
        assert_eq!(names, ["c", "p1", "early", "undated", "late"]);
        let ancestors: Vec<&str> = thread
            .ancestors(4)
            .map(|pos| thread.mails[pos].msgid.as_str())
            .collect();
        assert_eq!(ancestors, ["early", "p1", "c"]);
    }

    #[test]
    fn reference_fallback_finds_a_parent_missing_from_in_reply_to() {
        let mut orphan = mail("orphan", Some("gone"), "Re: a", 2, "");
        orphan.references = vec![MsgId::new("c"), MsgId::new("gone")];
        let thread =
            Thread::new(vec![mail("c", None, "[PATCH 0/1] s", 1, ""), orphan]).expect("thread");
        assert_eq!(thread.parent(1), Some(0));
        assert_eq!(thread.parent(0), None);
    }

    #[test]
    fn duplicate_message_ids_keep_the_first_copy_after_normalizing_brackets() {
        let first = mail(" <dup@example.org> ", None, "[PATCH 0/1] s", 1, "first");
        let second = mail("dup@example.org", None, "[PATCH 0/1] s", 1, "second");
        let reply_a = mail(
            "<r@example.org>",
            Some("<dup@example.org>"),
            "Re: s",
            2,
            "ok",
        );
        let reply_b = mail(
            "r@example.org",
            Some("dup@example.org"),
            "Re: s",
            2,
            "ok + footer",
        );
        let thread = Thread::new(vec![first, reply_a, second, reply_b]).expect("thread");
        assert_eq!(thread.mails.len(), 2);
        assert_eq!(thread.root.as_str(), "dup@example.org");
        assert_eq!(thread.mails[0].body[0].text, "first");
        assert_eq!(thread.mails[1].msgid.as_str(), "r@example.org");
        assert_eq!(thread.mails[1].body[0].text, "ok");
        assert_eq!(thread.parent(1), Some(0));
    }
}
