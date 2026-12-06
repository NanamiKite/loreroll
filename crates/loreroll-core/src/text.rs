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

/// `On Thursday, Dev wrote:` and its equivalents in other languages.
pub(crate) fn is_attribution(line: &str) -> bool {
    const VERBS: [&str; 14] = [
        "wrote",
        "napisal",
        "schrieb",
        "écrit",
        "escribió",
        "escreveu",
        "scritto",
        "scrisse",
        "писал",
        "書いた",
        "写道",
        "寫道",
        "썼",
        "yazdı",
    ];
    let line = line.trim();
    // Clients also write the separator of a forwarded mail without any quote marker.
    let is_forward_marker = |phrase: &str| {
        let lower = line.to_lowercase();
        lower.contains(phrase)
            && (line.starts_with(['-', '=', '_'])
                || (lower.starts_with(phrase) && line.ends_with(':')))
    };
    if [
        "original message",
        "forwarded message",
        "begin forwarded message",
        "原始邮件",
        "转发邮件",
    ]
    .iter()
    .any(|phrase| is_forward_marker(phrase))
    {
        return true;
    }
    // An attribution always carries a date, a time or an address, which a sentence of the
    // reviewer's own ("as you wrote:") does not.
    (line.ends_with(':') || line.ends_with('：'))
        && VERBS.iter().any(|verb| line.contains(verb))
        && (line.chars().any(|c| c.is_ascii_digit()) || line.contains('@'))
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
            "Please keep the original message short.",
            "The forwarded message bounced.",
            "Reviewed-by: Dev <dev@example.org>",
            "{",
        ] {
            assert!(!is_attribution(line), "{line}");
        }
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
