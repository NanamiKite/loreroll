//! Telling a reviewer's own words from the quoting, attributions and footers around them.

/// Reduces a line to what survives a copy between mail clients: runs of whitespace, padding
/// characters and curly quotes differ while the line stays the same.
pub(crate) fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        let c = match c {
            '\u{2018}' | '\u{2019}' | '\u{201B}' => '\'',
            '\u{201C}' | '\u{201D}' | '\u{201F}' => '"',
            _ => c,
        };
        if matches!(c, '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}') {
            continue;
        }
        if c.is_whitespace() {
            space = true;
        } else {
            if space && !out.is_empty() {
                out.push(' ');
            }
            space = false;
            out.push(c);
        }
    }
    out
}

/// Separators mail clients insert before a forwarded message without quote markers.
pub(crate) fn is_forward_marker(line: &str) -> bool {
    let line = line.trim();
    let lower = line.to_lowercase();
    [
        "original message",
        "forwarded message",
        "begin forwarded message",
        "原始邮件",
        "转发邮件",
    ]
    .iter()
    .any(|phrase| {
        lower.contains(phrase)
            && (line.starts_with(['-', '=', '_'])
                || (lower.starts_with(phrase) && line.ends_with(':')))
    })
}

/// Whether `line` contains a date or time pattern (a 4-digit year, or digits joined by `:`,
/// `/`, `.` or `-`), rather than an incidental version token like `v2`.
pub(crate) fn has_date_or_time(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut digits = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b.is_ascii_digit() {
            digits += 1;
            if digits >= 4 {
                return true;
            }
        } else {
            digits = 0;
            if matches!(b, b':' | b'/' | b'.' | b'-')
                && i > 0
                && i + 1 < bytes.len()
                && bytes[i - 1].is_ascii_digit()
                && bytes[i + 1].is_ascii_digit()
            {
                return true;
            }
        }
    }
    false
}

fn has_attribution_verb(line: &str) -> bool {
    const WORD_VERBS: [&str; 11] = [
        "wrote",
        "writes",
        "napisal",
        "schrieb",
        "écrit",
        "escribió",
        "escreveu",
        "scritto",
        "scrisse",
        "писал",
        "yazdı",
    ];
    const CJK_VERBS: [&str; 4] = ["書いた", "写道", "寫道", "썼"];
    if CJK_VERBS.iter().any(|verb| line.contains(verb)) {
        return true;
    }
    let lower = line.to_lowercase();
    WORD_VERBS.iter().any(|verb| {
        lower.match_indices(verb).any(|(start, matched)| {
            let before_ok = lower[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphabetic());
            let after_ok = lower[start + matched.len()..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphabetic());
            before_ok && after_ok
        })
    })
}

/// `On Thursday, Dev wrote:` and its equivalents in other languages. Used inside quoted text
/// where a strict date/address check keeps ordinary prose intact.
pub(crate) fn is_attribution(line: &str) -> bool {
    if is_forward_marker(line) {
        return true;
    }
    let line = line.trim();
    (line.ends_with(':') || line.ends_with('：'))
        && has_attribution_verb(line)
        && (line.contains('@') || has_date_or_time(line))
}

/// An attribution line or folded attribution span standing directly above a `>` quote block.
/// Allows address-only (`Name <a@b> writes:`) and plain-name (`Name writes:`) forms while
/// rejecting ordinary prose sentences (`As you wrote:`, `In v2 I wrote:`).
pub(crate) fn is_attribution_span(joined: &str) -> bool {
    const PROSE_STARTERS: [&str; 38] = [
        "as",
        "i",
        "we",
        "you",
        "he",
        "she",
        "they",
        "it",
        "what",
        "here",
        "note",
        "this",
        "that",
        "these",
        "those",
        "like",
        "since",
        "when",
        "where",
        "while",
        "if",
        "but",
        "and",
        "so",
        "or",
        "because",
        "earlier",
        "previously",
        "in",
        "for",
        "with",
        "from",
        "after",
        "before",
        "however",
        "then",
        "also",
        "still",
    ];
    let line = joined.trim();
    if !(line.ends_with(':') || line.ends_with('：')) || !has_attribution_verb(line) {
        return false;
    }
    if line.contains('@') || has_date_or_time(line) {
        return true;
    }
    let body = line.trim_end_matches([':', '：']).trim();
    let words: Vec<&str> = body.split_whitespace().collect();
    if !(2..=7).contains(&words.len()) || has_sentence_break(body) {
        return false;
    }
    let first = words[0]
        .trim_matches(|c: char| !c.is_alphabetic())
        .to_lowercase();
    !PROSE_STARTERS.contains(&first.as_str())
}

/// Whether the trailing line of an attribution starts mid-attribution (e.g. `<a@b> writes:`)
/// and should pull a preceding name line into the span.
pub(crate) fn attribution_starts_incomplete(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with('<') || trimmed.starts_with('(')
}

/// Whether a line looks like the date/time opening half of a wrapped attribution, e.g.
/// `On Fri, Oct 23, 2026 at 09:16:16PM +0200,`.
pub(crate) fn is_attribution_opener(line: &str) -> bool {
    const OPENERS: [&str; 10] = [
        "on ", "at ", "le ", "am ", "dne ", "em ", "el ", "il ", "w ", "在 ",
    ];
    let trimmed = line.trim();
    if trimmed.is_empty() || ends_like_sentence(trimmed) || !has_date_or_time(trimmed) {
        return false;
    }
    let lower = trimmed.to_lowercase();
    trimmed.ends_with(',') || OPENERS.iter().any(|prefix| lower.starts_with(prefix))
}

/// Whether a line looks like an author name wrapped directly above `<addr> writes:`.
pub(crate) fn is_name_lead(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty()
        && !ends_like_sentence(trimmed)
        && !trimmed.contains(':')
        && !trimmed.contains('：')
        && !trimmed.contains('@')
        && (1..=5).contains(&trimmed.split_whitespace().count())
}

/// Whether a line ends like a completed prose sentence (`.` after a multi-letter word, `?` or `!`).
pub(crate) fn ends_like_sentence(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.ends_with('?') || trimmed.ends_with('!') {
        return true;
    }
    let Some(before_dot) = trimmed.strip_suffix('.') else {
        return false;
    };
    let last_token = before_dot.split_whitespace().next_back().unwrap_or("");
    last_token.chars().count() >= 2 && !last_token.ends_with(|c: char| c.is_ascii_digit())
}

fn has_sentence_break(text: &str) -> bool {
    if text.contains('?') || text.contains('!') {
        return true;
    }
    let mut tokens = text.split_whitespace().peekable();
    while let Some(token) = tokens.next() {
        if tokens.peek().is_some()
            && let Some(stem) = token.strip_suffix('.')
            && stem.chars().count() >= 2
            && !stem.ends_with(|c: char| c.is_ascii_digit())
        {
            return true;
        }
    }
    false
}

const HEADER_NAMES: [&str; 13] = [
    "From",
    "Date",
    "To",
    "Cc",
    "CC",
    "Bcc",
    "Reply-To",
    "Subject",
    "Sent",
    "发件人",
    "发送时间",
    "收件人",
    "主题",
];

/// One line of the `From:`/`Date:`/`Subject:` block some clients paste in front of a mail they
/// quote. One such line alone can be prose; callers require a block of them.
pub(crate) fn is_header(line: &str) -> bool {
    let Some((name, rest)) = line.trim().split_once([':', '：']) else {
        return false;
    };
    HEADER_NAMES.contains(&name) && (rest.is_empty() || rest.starts_with(char::is_whitespace))
}

/// The RFC 3676 signature marker `-- `, or the same once a client dropped the trailing space.
pub(crate) fn is_signature(line: &str) -> bool {
    line.trim_end() == "--"
}

/// The line of underscores some clients put between the reply and the mail it answers, which
/// then follows without quote markers.
pub(crate) fn is_rule(line: &str) -> bool {
    let line = line.trim();
    line.len() >= 8 && line.chars().all(|c| c == '_')
}

/// `[...]`, `...` and the like: text was cut out of the quote here.
pub(crate) fn is_omission(line: &str) -> bool {
    let line = line.trim();
    matches!(
        line,
        "..." | "…" | "(...)" | "<...>" | "[…]" | "(…)" | "<…>" | "[snip]"
    ) || (line.starts_with("[...") && line.ends_with(']'))
        || (line.starts_with("[…") && line.ends_with(']'))
}

/// Takes a `...` off the front of a line that was cut there. The rest must be long enough to
/// name a line on its own.
pub(crate) fn without_leading_omission(line: &str) -> Option<&str> {
    const MARKERS: [&str; 6] = ["[...]", "[…]", "(...)", "<...>", "...", "…"];
    let rest = MARKERS
        .iter()
        .find_map(|marker| line.strip_prefix(marker))?
        .trim_start();
    (rest.len() >= 16).then_some(rest)
}

/// Splits a strict trailer line. Only the trailers a mailing list acts on are recognised, and
/// only whole lines: `Fixes: locking should be added` is a review comment, not a trailer.
pub(crate) fn split_trailer(line: &str) -> Option<(&str, &str)> {
    let (tag, value) = line.trim().split_once(':')?;
    let tag_is_word = tag.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && tag
            .chars()
            .skip(1)
            .all(|c| c.is_ascii_alphanumeric() || c == '-');
    let value = value.strip_prefix(' ')?.trim_end();
    (tag_is_word && is_accepted(tag, value)).then_some((tag, value))
}

fn is_accepted(tag: &str, value: &str) -> bool {
    let address = || {
        let Some((name, address)) = value.rsplit_once('<') else {
            return value.contains('@') && !value.contains(char::is_whitespace);
        };
        address.strip_suffix('>').is_some_and(|address| {
            address.contains('@') && !address.contains(char::is_whitespace) && !name.contains('>')
        })
    };
    let url = || {
        (value.starts_with("https://") || value.starts_with("http://"))
            && !value.contains(char::is_whitespace)
    };
    if tag.ends_with("-by") || tag.eq_ignore_ascii_case("cc") {
        return address();
    }
    if tag.eq_ignore_ascii_case("fixes") || tag.eq_ignore_ascii_case("closes") {
        let (id, subject) = value.split_once(' ').unwrap_or((value, ""));
        let id = (7..=40).contains(&id.len()) && id.chars().all(|c| c.is_ascii_hexdigit());
        let subject =
            subject.is_empty() || (subject.starts_with("(\"") && subject.ends_with("\")"));
        return (id && subject) || url();
    }
    ["link", "ref", "references"]
        .iter()
        .any(|name| tag.eq_ignore_ascii_case(name))
        && url()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn same(text: &str, expected: &str) {
        assert_eq!(normalize(text), expected);
    }

    #[test]
    fn whitespace_and_padding_do_not_distinguish_lines() {
        same("\tfoo(\tbar );\t", "foo( bar );");
        same("a\u{00a0}b\u{200b}", "a b");
        same(" \t ", "");
        same("f(“x”)", "f(\"x\")");
    }

    #[test]
    fn attributions_in_several_languages_are_recognised() {
        for line in [
            "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
            "At 2026-12-01 02:38:04, \"Jernej\" <j@example.org> wrote:",
            "Author <author@example.org> writes:",
            "Dne nedelja, 29. november 2026 ob 18:20:26 je Zunyi Hu napisal(a):",
            "Le 01/01/1970, Dev a écrit :",
            "Am 01.01.1970 schrieb Dev:",
            "在 2026-12-01 02:38:04, \"Jernej\" <j@example.org> 写道：",
            "-------- Original Message --------",
            "------------------ 原始邮件 ------------------",
            "Begin forwarded message:",
        ] {
            assert!(is_attribution(line), "{line}");
        }
        for line in [
            "As you wrote: this cannot work.",
            "In v2 I wrote:",
            "Please keep the original message short.",
            "The forwarded message bounced.",
            "Reviewed-by: Dev <dev@example.org>",
            "{",
        ] {
            assert!(!is_attribution(line), "{line}");
        }
        assert!(is_attribution_span("Author writes:"));
        assert!(is_attribution_span("On Thursday, Dev wrote:"));
        assert!(!is_attribution_span("As you wrote:"));
        assert!(!is_attribution_span("In v2 I wrote:"));
    }

    #[test]
    fn header_lines_are_told_apart_from_sentences() {
        assert!(is_header("From: Greg Kroah-Hartman <greg@example.org>"));
        assert!(is_header("CC: Rob Herring; Krzysztof Kozlowski"));
        assert!(is_header("主题: Re: [PATCH 1/2] x"));
        assert!(!is_header("To make this work: x"));
        assert!(!is_header("no colon here"));
        assert!(!is_header("wrote:"));
    }

    #[test]
    fn omission_markers_are_recognised_in_their_usual_spellings() {
        for line in [
            "[...]",
            "[…]",
            "(...)",
            "...",
            "…",
            "[... 8 lines ...]",
            "[snip]",
        ] {
            assert!(is_omission(line), "{line}");
        }
        for line in ["[PATCH]", "return;", "x... y"] {
            assert!(!is_omission(line), "{line}");
        }
        assert_eq!(
            without_leading_omission("... ret = frob_enable(f);"),
            Some("ret = frob_enable(f);")
        );
        assert_eq!(without_leading_omission("... ret = 1;"), None);
        assert_eq!(without_leading_omission("return 0;"), None);
    }

    #[test]
    fn only_trailers_a_list_acts_on_are_split() {
        let cases = [
            (
                "Signed-off-by: Dev <dev@example.org>",
                Some(("Signed-off-by", "Dev <dev@example.org>")),
            ),
            (
                "Cc: stable@vger.kernel.org",
                Some(("Cc", "stable@vger.kernel.org")),
            ),
            (
                "Fixes: eab35c4e6d95 (\"usb: gadget: fix\")",
                Some(("Fixes", "eab35c4e6d95 (\"usb: gadget: fix\")")),
            ),
            (
                "Link: https://lore.kernel.org/r/<a@b>",
                Some(("Link", "https://lore.kernel.org/r/<a@b>")),
            ),
            ("Fixes: locking should be added here", None),
            ("Reviewed-by: is fine by me", None),
            ("Acked-by: Dev <dev@example.org> but please redo it", None),
            ("Depends-on: 20261201-foo@bar", None),
            ("Reviewed-by:Dev <dev@example.org>", None),
            ("I think Fixes: abc1234 should be added", None),
        ];
        for (line, expected) in cases {
            assert_eq!(split_trailer(line), expected, "{line}");
        }
    }
}
