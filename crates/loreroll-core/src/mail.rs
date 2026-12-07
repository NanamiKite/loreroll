//! mboxrd threads decoded into lines a reply can be placed against.

use std::collections::HashMap;
use std::io::{self, BufRead, Read};
use std::sync::Arc;

use mail_parser::{Mailbox, MessageParser, mailbox::mbox::MessageIterator};

use crate::model::MsgId;
use crate::{Error, LimitExceeded, MAX_THREAD_BYTES, explain_io};

/// One line of a mail body with its quoting already counted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyLine {
    /// Number of `>` markers in front of the line.
    pub depth: u8,
    /// The line without its quote markers and without the one space after each of them.
    pub text: String,
}

/// One decoded mail of a thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mail {
    pub msgid: MsgId,
    pub in_reply_to: Option<MsgId>,
    /// Every identifier of the `References` header, oldest first.
    pub references: Vec<MsgId>,
    /// Display name and address, e.g. `Ada <ada@example.org>`.
    pub from: Arc<str>,
    /// `Date` header as unix seconds; absent when it does not parse.
    pub date: Option<i64>,
    /// Subject, decoded, tags intact.
    pub subject: String,
    /// The `text/plain` parts, in order, with flowed text unflowed.
    pub body: Vec<BodyLine>,
    /// Other `text/*` parts such as `text/x-patch`, decoded and with LF line endings.
    pub extra_text: Vec<String>,
}

/// Decodes an mboxrd thread. The reader is consumed once and only the mail being decoded is
/// held in memory; a thread larger than [`MAX_THREAD_BYTES`] is rejected.
pub fn parse_mbox(reader: impl BufRead) -> Result<Vec<Mail>, Error> {
    parse_mbox_within(reader, MAX_THREAD_BYTES)
}

fn parse_mbox_within(reader: impl BufRead, limit: u64) -> Result<Vec<Mail>, Error> {
    let parser = MessageParser::new();
    let mut authors = Authors::default();
    let mut mails = Vec::new();
    for (index, message) in MessageIterator::new(Limited::new(reader, limit)).enumerate() {
        let message = message.map_err(|error| explain_io(error, "thread"))?;
        let Some(parsed) = parser.parse(without_mbox_separator(message.contents())) else {
            continue;
        };
        let mbox_date = message.internal_date();
        mails.push(decode(&parsed, index, mbox_date, &mut authors));
    }
    Ok(mails)
}

fn decode(
    message: &mail_parser::Message<'_>,
    index: usize,
    mbox_date: u64,
    authors: &mut Authors,
) -> Mail {
    let root = message.root();
    let msgid = root
        .message_id()
        .and_then(clean_msgid)
        .unwrap_or_else(|| MsgId::new(format!("missing-{index}@loreroll.invalid")));
    let in_reply_to = root
        .in_reply_to()
        .and_then(|ids| ids.iter().find_map(clean_msgid));
    let references = root
        .references()
        .map(|ids| ids.iter().filter_map(clean_msgid).collect())
        .unwrap_or_default();
    let date = root
        .date()
        .filter(|date| date.is_valid())
        .map(|date| date.to_timestamp())
        .or_else(|| (mbox_date > 0).then_some(mbox_date as i64));
    let from = authors.intern(
        root.from()
            .and_then(|from| from.first())
            .map(display_name)
            .unwrap_or_default(),
    );
    let subject = root.subject().unwrap_or_default().to_string();
    let mut body = Vec::new();
    let mut extra_text = Vec::new();
    for part in root.parts() {
        if part.is_multipart() || part.is_message() || !part.is_text() {
            continue;
        }
        let Some(text) = part.text() else {
            continue;
        };
        let attribute = |name: &str| {
            part.content_type()
                .and_then(|type_| type_.attribute(name))
                .map(|value| value.to_ascii_lowercase())
        };
        let flowed = (attribute("format").as_deref() == Some("flowed"))
            .then_some(attribute("delsp").as_deref() == Some("yes"));
        // A part without a Content-Type is text/plain (RFC 2045, section 5.2).
        let plain = part.content_type().is_none() || part.is_content_type("text", "plain");
        if plain {
            body.extend(body_lines(&text, flowed));
        } else if !part.is_content_type("text", "html") {
            extra_text.push(text.replace("\r\n", "\n"));
        }
    }
    Mail {
        msgid,
        in_reply_to,
        references,
        from,
        date,
        subject,
        body,
        extra_text,
    }
}

/// Every mail of an mbox ends with one blank line before the next `From ` line, and that line
/// is not part of the mail.
fn without_mbox_separator(mail: &[u8]) -> &[u8] {
    match mail.strip_suffix(b"\n\n") {
        Some(body) => &mail[..body.len() + 1],
        None => mail,
    }
}

/// Splits text into body lines. Text declared `format=flowed` is unflowed on the way: a line
/// that ends in a space continues on the next line of the same quote depth (RFC 3676). The
/// flag says whether `DelSp` is `yes`, i.e. whether that space is dropped.
pub(crate) fn body_lines(text: &str, flowed: Option<bool>) -> Vec<BodyLine> {
    let text = text.strip_suffix('\n').unwrap_or(text);
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<BodyLine> = Vec::new();
    let mut open = false;
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let (depth, content) = strip_quote_marks(raw);
        let Some(delete_space) = flowed else {
            lines.push(BodyLine {
                depth,
                text: content.to_string(),
            });
            continue;
        };
        // Space-stuffing protects a leading space, "From " and ">" from being taken for markup.
        let content = content.strip_prefix(' ').unwrap_or(content);
        let separator = content == "-- ";
        let soft = !separator && content.ends_with(' ');
        let content = if soft && delete_space {
            &content[..content.len() - 1]
        } else {
            content
        };
        if let Some(last) = lines.last_mut()
            && open
            && last.depth == depth
            && !content.is_empty()
            && !separator
        {
            last.text.push_str(content);
            open = soft;
            continue;
        }
        lines.push(BodyLine {
            depth,
            text: content.to_string(),
        });
        open = soft;
    }
    lines
}

/// Takes off the quote markers. Mailers write each level as `>` followed by at most one space,
/// and the rest of the line keeps its own indentation.
pub(crate) fn strip_quote_marks(line: &str) -> (u8, &str) {
    let mut depth = 0u8;
    let mut rest = line;
    while let Some(after) = rest.strip_prefix('>') {
        depth = depth.saturating_add(1);
        rest = after.strip_prefix(' ').unwrap_or(after);
    }
    (depth, rest)
}

/// Accepts an identifier with or without its angle brackets.
pub(crate) fn clean_msgid(raw: &str) -> Option<MsgId> {
    let id = raw
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim();
    (!id.is_empty()
        && !id
            .chars()
            .any(|c| c.is_whitespace() || c == '<' || c == '>'))
    .then(|| MsgId::new(id))
}

pub(crate) fn display_name(mailbox: Mailbox<'_>) -> String {
    let name = mailbox.name().filter(|name| !name.is_empty());
    match (name, mailbox.address()) {
        (Some(name), Some(address)) => format!("{name} <{address}>"),
        (Some(name), None) => name.to_string(),
        (None, Some(address)) => address.to_string(),
        (None, None) => String::new(),
    }
}

/// Authors repeat across a thread; every mail of one author shares a single allocation.
#[derive(Default)]
struct Authors(HashMap<String, Arc<str>>);

impl Authors {
    fn intern(&mut self, author: String) -> Arc<str> {
        if let Some(shared) = self.0.get(&author) {
            return shared.clone();
        }
        let shared: Arc<str> = Arc::from(author.as_str());
        self.0.insert(author, shared.clone());
        shared
    }
}

/// A reader that fails with [`LimitExceeded`] once more than its limit has been read.
struct Limited<R> {
    inner: R,
    remaining: u64,
}

impl<R: BufRead> Limited<R> {
    fn new(inner: R, limit: u64) -> Self {
        Self {
            inner,
            remaining: limit,
        }
    }
}

impl<R: BufRead> Read for Limited<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let available = self.fill_buf()?;
        let len = available.len().min(buf.len());
        buf[..len].copy_from_slice(&available[..len]);
        self.consume(len);
        Ok(len)
    }
}

impl<R: BufRead> BufRead for Limited<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let buf = self.inner.fill_buf()?;
        let room = usize::try_from(self.remaining).unwrap_or(usize::MAX);
        // The limit may end exactly where a chunk of the reader does. Whether more follows
        // is for the reader to say: an empty slice would be taken for the end of the thread,
        // and the thread cut short given for a whole one.
        if buf.len() <= room {
            return Ok(buf);
        }
        if room == 0 {
            return Err(io::Error::other(LimitExceeded));
        }
        Ok(&buf[..room])
    }

    fn consume(&mut self, len: usize) {
        self.remaining = self.remaining.saturating_sub(len as u64);
        self.inner.consume(len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str, flowed: Option<bool>) -> Vec<String> {
        body_lines(text, flowed)
            .into_iter()
            .map(|line| format!("{}:{}", line.depth, line.text))
            .collect()
    }

    #[test]
    fn quote_markers_are_counted_however_tightly_they_are_written() {
        assert_eq!(strip_quote_marks("> +foo();"), (1, "+foo();"));
        assert_eq!(strip_quote_marks(">\t+foo();"), (1, "\t+foo();"));
        assert_eq!(strip_quote_marks(">>+foo();"), (2, "+foo();"));
        assert_eq!(strip_quote_marks("> > +foo();"), (2, "+foo();"));
        assert_eq!(strip_quote_marks(">   code"), (1, "  code"));
        assert_eq!(strip_quote_marks(">"), (1, ""));
        assert_eq!(strip_quote_marks("plain"), (0, "plain"));
    }

    #[test]
    fn fixed_text_keeps_its_lines() {
        assert_eq!(
            lines("a\r\n> b\n\n> \nc\n", None),
            ["0:a", "1:b", "0:", "1:", "0:c"]
        );
    }

    #[test]
    fn flowed_text_joins_soft_broken_lines_of_one_depth() {
        let text = "On Thursday, Dev wrote:\n> +probe(struct device *dev, struct frob_config *cfg, \n> struct platform_device *pdev)\nToo many arguments.\n";
        let joined =
            "1:+probe(struct device *dev, struct frob_config *cfg,struct platform_device *pdev)";
        assert_eq!(
            lines(text, Some(true)),
            ["0:On Thursday, Dev wrote:", joined, "0:Too many arguments."]
        );
        assert_eq!(
            lines(text, Some(false))[1],
            "1:+probe(struct device *dev, struct frob_config *cfg, struct platform_device *pdev)"
        );
    }

    #[test]
    fn flowed_text_ends_a_paragraph_at_a_depth_change() {
        assert_eq!(
            lines("> first\n> > second\n", Some(true)),
            ["1:first", "2:second"]
        );
    }

    #[test]
    fn flowed_text_keeps_signature_separators_and_stuffed_lines_apart() {
        assert_eq!(
            lines("-- \n> quoted\n > literal\n", Some(true)),
            ["0:-- ", "1:quoted", "0:> literal"]
        );
    }

    #[test]
    fn message_ids_lose_their_brackets_and_keep_their_shape() {
        assert_eq!(
            clean_msgid(" <a@example.org> ").map(|id| id.to_string()),
            Some("a@example.org".to_string())
        );
        assert_eq!(clean_msgid("<a b@example.org>"), None);
        assert_eq!(clean_msgid("<>"), None);
    }

    #[test]
    fn only_the_blank_line_that_ends_a_mail_is_dropped() {
        let text = |mbox: &str| -> Vec<String> {
            let mails = parse_mbox(mbox.as_bytes()).expect("mbox decodes");
            mails[0].body.iter().map(|line| line.text.clone()).collect()
        };
        let mail = "From mboxrd@z Thu Jan  1 00:00:00 1970\nSubject: s\n\nlast\n";
        assert_eq!(text(&format!("{mail}\n")), ["last"]);
        assert_eq!(text(&format!("{mail}\n\n")), ["last", ""]);
    }

    #[test]
    fn reader_passes_its_limit_through_and_fails_beyond_it() {
        let mbox = "From a Thu Jan  1 00:00:00 1970\nSubject: s\n\nbody\n";
        let len = mbox.len() as u64;
        assert!(parse_mbox_within(mbox.as_bytes(), len).is_ok());
        assert!(matches!(
            parse_mbox_within(mbox.as_bytes(), len - 1),
            Err(Error::TooLarge { .. })
        ));
    }

    /// A reader that gives its bytes in chunks of at most `size`, as a pipe does.
    struct Chunked {
        bytes: Vec<u8>,
        size: usize,
        at: usize,
    }

    impl Chunked {
        fn new(bytes: &[u8], size: usize) -> Self {
            Self {
                bytes: bytes.to_vec(),
                size,
                at: 0,
            }
        }
    }

    impl Read for Chunked {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let available = self.fill_buf()?;
            let len = available.len().min(buf.len());
            buf[..len].copy_from_slice(&available[..len]);
            self.consume(len);
            Ok(len)
        }
    }

    impl BufRead for Chunked {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            let end = (self.at + self.size).min(self.bytes.len());
            Ok(&self.bytes[self.at..end])
        }

        fn consume(&mut self, len: usize) {
            self.at += len;
        }
    }

    /// A reader with no buffer of its own, so that a `BufReader` over it fills its own.
    struct Plain(std::io::Cursor<Vec<u8>>);

    impl Read for Plain {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }

    /// Reads `reader` to its end as anything that reads a `BufRead` does: an empty buffer is
    /// the end.
    fn read_to_end(mut reader: impl BufRead) -> io::Result<u64> {
        let mut total = 0;
        loop {
            let len = reader.fill_buf()?.len();
            if len == 0 {
                return Ok(total);
            }
            reader.consume(len);
            total += len as u64;
        }
    }

    /// Whether `reader` refuses to go on past its limit.
    fn refused_for_limit(reader: impl BufRead) -> bool {
        matches!(
            read_to_end(reader),
            Err(error) if error.get_ref().is_some_and(|inner| inner.is::<LimitExceeded>())
        )
    }

    #[test]
    fn a_limit_met_exactly_where_a_chunk_of_the_reader_ends_is_no_end_of_the_thread() {
        let mbox = "From a Thu Jan  1 00:00:00 1970\nSubject: s\n\nbody\n";
        let whole = mbox.len() as u64;
        // The limit is met to the byte where a chunk ends, and more follows: an empty
        // buffer would be taken for the end of the thread.
        for size in [1, 7, whole as usize] {
            let reader = Limited::new(Chunked::new(format!("{mbox}\n").as_bytes(), size), whole);
            assert!(refused_for_limit(reader), "in chunks of {size}");
        }
        // Nothing follows where the limit is met: that is the end.
        for size in [1, 7, whole as usize] {
            let reader = Limited::new(Chunked::new(mbox.as_bytes(), size), whole);
            assert!(
                matches!(read_to_end(reader), Ok(read) if read == whole),
                "in chunks of {size}: the thread ends where its limit is"
            );
        }
    }

    #[test]
    fn a_thread_that_goes_past_the_buffer_of_a_buffered_reader_is_refused_where_the_buffer_ends() {
        use std::io::{BufReader, Cursor};

        // A mail as long as the buffer a `BufReader` reads into, to the byte.
        const ROOM: usize = 8 * 1024;
        let mut mail = String::from("From a Thu Jan  1 00:00:00 1970\nSubject: s\n\n");
        while mail.len() < ROOM - 1 {
            mail.push('x');
        }
        mail.push('\n');
        let buffered = |bytes: &[u8]| BufReader::new(Plain(Cursor::new(bytes.to_vec())));
        assert_eq!(buffered(mail.as_bytes()).capacity(), ROOM);
        let reader = Limited::new(buffered(mail.as_bytes()), ROOM as u64);
        assert!(
            matches!(read_to_end(reader), Ok(read) if read == ROOM as u64),
            "a thread that ends where its limit and the buffer do is whole"
        );

        // One byte more than the buffer holds comes in the chunk after it.
        let more = format!("{mail}\n");
        assert!(refused_for_limit(Limited::new(
            buffered(more.as_bytes()),
            ROOM as u64
        )));
        assert!(matches!(
            parse_mbox_within(buffered(more.as_bytes()), ROOM as u64),
            Err(Error::TooLarge { .. })
        ));
    }
}
