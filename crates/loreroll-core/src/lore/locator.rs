//! Where a thread is: its instance, its inbox and the Message-ID that leads to it.

use crate::Error;
use crate::lore::{DEFAULT_BASE_URL, DEFAULT_INBOX};
use crate::mail::clean_msgid;
use crate::model::{LoreLocator, MsgId};

/// Reads a thread address: a URL into a public-inbox instance, or a bare Message-ID.
pub fn parse_locator(input: &str) -> Result<LoreLocator, Error> {
    let input = input.trim();
    let invalid = || Error::InvalidLocator {
        input: input.to_string(),
    };
    if let Some((scheme, rest)) = input.split_once("://") {
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let mut inbox = None;
        let mut msgid = None;
        for segment in path
            .split(['/', '?', '#'])
            .filter(|segment| !segment.is_empty())
        {
            // The instance also answers `/r/<Message-ID>`, which names no inbox.
            if let Some(id) = msgid_in(segment) {
                msgid = Some(id);
                break;
            }
            if inbox.is_none() && segment != "r" {
                inbox = Some(segment.to_string());
            }
        }
        return msgid
            .map(|msgid| LoreLocator {
                base_url: format!(
                    "{}://{}",
                    scheme.to_ascii_lowercase(),
                    authority.to_ascii_lowercase()
                ),
                inbox: inbox.unwrap_or_else(|| DEFAULT_INBOX.to_string()),
                msgid,
            })
            .ok_or_else(invalid);
    }
    // Without a scheme, anything with a path in it is not a Message-ID.
    let msgid = msgid_in(input).filter(|_| !input.contains('/'));
    msgid
        .map(|msgid| LoreLocator {
            base_url: DEFAULT_BASE_URL.to_string(),
            inbox: DEFAULT_INBOX.to_string(),
            msgid,
        })
        .ok_or_else(invalid)
}

/// The Message-ID in a path segment or on its own. A Message-ID always carries an `@`: the name
/// of an inbox and a `T` do not. In a URL its characters may arrive percent-encoded.
fn msgid_in(text: &str) -> Option<MsgId> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        rest = after;
        if first == b'%' {
            let digits = std::str::from_utf8(rest.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(digits, 16).ok()?);
            rest = &rest[2..];
        } else {
            bytes.push(first);
        }
    }
    let text = String::from_utf8(bytes).ok()?;
    clean_msgid(&text).filter(|id| id.as_str().contains('@'))
}

impl LoreLocator {
    /// Where the archive serves the whole thread, as a gzip-compressed mbox.
    pub fn thread_url(&self) -> String {
        let mut msgid = String::with_capacity(self.msgid.as_str().len());
        for byte in self.msgid.as_str().bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~@+=:".contains(&byte) {
                msgid.push(byte as char);
            } else {
                msgid.push_str(&format!("%{byte:02X}"));
            }
        }
        format!(
            "{}/{}/{msgid}/t.mbox.gz",
            self.base_url.trim_end_matches('/'),
            self.inbox.trim_matches('/')
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locator(input: &str) -> (String, String, String) {
        let found = parse_locator(input).expect("locator parses");
        (found.base_url, found.inbox, found.msgid.to_string())
    }

    #[test]
    fn urls_and_bare_message_ids_name_the_same_thread() {
        const MSGID: &str = "20261118-324f82bd41-usb-gadget-1@mail.sdu.edu.cn";
        let expected = (
            "https://lore.kernel.org".to_string(),
            "all".to_string(),
            MSGID.to_string(),
        );
        for input in [
            format!("https://lore.kernel.org/all/{MSGID}/T/#u"),
            format!("https://lore.kernel.org/all/{MSGID}/"),
            format!("https://lore.kernel.org/all/{MSGID}/t.mbox.gz"),
            format!("https://lore.kernel.org/r/{MSGID}"),
            format!("https://LORE.kernel.org/all/{MSGID}/raw"),
            format!("<{MSGID}>"),
            MSGID.to_string(),
            format!("  {MSGID}  "),
        ] {
            assert_eq!(locator(&input), expected, "{input}");
        }
        assert_eq!(
            locator("https://lore.kernel.org/git/20260101120000.1234567-1-a@b.org/T/"),
            (
                "https://lore.kernel.org".to_string(),
                "git".to_string(),
                "20260101120000.1234567-1-a@b.org".to_string()
            )
        );
        // A `+` that a link percent-encodes is still the `+` of the Message-ID.
        assert_eq!(
            locator("https://lore.kernel.org/all/a%2Bb@example.org/").2,
            "a+b@example.org"
        );
    }

    #[test]
    fn what_names_no_thread_is_rejected() {
        for input in [
            "",
            "not-a-message-id",
            "git/20260101120000.1234567-1-a@b.org",
            "https://lore.kernel.org/all/",
            "https://lore.kernel.org/all/%zz@example.org/",
        ] {
            assert!(
                matches!(parse_locator(input), Err(Error::InvalidLocator { .. })),
                "{input}"
            );
        }
    }

    #[test]
    fn the_thread_url_keeps_what_the_archive_expects_and_encodes_the_rest() {
        let plain = parse_locator("20260101120000.1234567-1-a@b.org").expect("locator parses");
        assert_eq!(
            plain.thread_url(),
            "https://lore.kernel.org/all/20260101120000.1234567-1-a@b.org/t.mbox.gz"
        );
        let odd = LoreLocator {
            base_url: "https://lore.example.org/".to_string(),
            inbox: "git".to_string(),
            msgid: MsgId::new("a b/c+d@example.org"),
        };
        assert_eq!(
            odd.thread_url(),
            "https://lore.example.org/git/a%20b%2Fc+d@example.org/t.mbox.gz"
        );
    }
}
