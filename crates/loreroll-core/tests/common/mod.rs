//! Mail written out by hand for the tests, in the shape an archive serves it.

use loreroll_core::Error;
use loreroll_core::mail::parse_mbox;
use loreroll_core::series::Thread;

const SEPARATOR: &str = "From mboxrd@z Thu Jan  1 00:00:00 1970\n";

pub fn mbox(mails: &[String]) -> String {
    mails
        .iter()
        .map(|mail| format!("{SEPARATOR}{mail}\n"))
        .collect()
}

pub fn mail(headers: &[(&str, &str)], body: &str) -> String {
    let mut text = String::new();
    for (name, value) in headers {
        text.push_str(&format!("{name}: {value}\n"));
    }
    text.push('\n');
    text.push_str(body);
    text
}

/// Joins body lines. Leading whitespace belongs to the content, so every line is written out
/// in full instead of hiding it behind a string continuation.
pub fn text(lines: &[&str]) -> String {
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

pub fn load(mails: &[String]) -> Result<Thread, Error> {
    let bytes = mbox(mails);
    Thread::new(parse_mbox(bytes.as_bytes())?)
}
