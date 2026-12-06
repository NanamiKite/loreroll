//! The command line.

use std::ffi::OsString;
use std::path::PathBuf;

use loreroll_core::lore::parse_locator;
use loreroll_core::model::ThreadOrigin;

pub const HELP: &str = "\
loreroll: review replies placed against the patch they talk about

Usage:
  loreroll open [--json] [--refresh] [--cache-dir <dir>] <url | msgid>
  loreroll open --json --file <thread.mbox>
  loreroll open --json < thread.mbox
  loreroll --help | --version

  <url | msgid>  A thread on a public-inbox instance: a lore.kernel.org address, or a
                Message-ID, which is looked up on lore.kernel.org/all.
  --file <path>  Read the thread from an mbox or mbox.gz file instead of the archive.
  -              Read the thread from stdin.

Options:
  --json            Print the placed thread as JSON and exit.
  --refresh         Ask the archive about a thread the cache holds.
  --cache-dir <dir> Keep copies of threads in <dir> instead of the user's cache directory.
  -h, --help        Print this help.
  -V, --version     Print the version.

Without a terminal to draw on, the thread is printed as text.";

#[derive(Debug)]
pub enum Command {
    Open(Open),
    Help,
    Version,
}

/// A thread to open, and how to show it.
#[derive(Debug)]
pub struct Open {
    pub source: ThreadOrigin,
    /// Print the thread as JSON instead of showing it.
    pub json: bool,
    /// Ask the archive about the thread although the cache holds it.
    pub refresh: bool,
    /// Where to keep copies of threads; the user's cache directory unless given.
    pub cache_dir: Option<PathBuf>,
}

/// Reads the arguments after the program's name. `Err` carries the sentence to show.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let mut opened = false;
    let mut target: Option<OsString> = None;
    let mut file: Option<OsString> = None;
    let mut json = false;
    let mut refresh = false;
    let mut cache_dir = None;
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            return Ok(Command::Help);
        }
        if arg == "--version" || arg == "-V" {
            return Ok(Command::Version);
        }
        if !opened {
            if arg != "open" {
                return Err(format!("unknown command `{}`", arg.to_string_lossy()));
            }
            opened = true;
            continue;
        }
        match arg.to_str() {
            Some("--json") => json = true,
            Some("--refresh") => refresh = true,
            Some("--cache-dir") => cache_dir = Some(PathBuf::from(take(&mut args, "--cache-dir")?)),
            Some("--file") => file = Some(take(&mut args, "--file")?),
            Some("-") => {
                if target.is_some() {
                    return Err(String::from("two threads were given"));
                }
                target = Some(arg);
            }
            Some(option) if option.starts_with('-') => {
                return Err(format!("unknown option `{option}`"));
            }
            _ => {
                if target.is_some() {
                    return Err(String::from("two threads were given"));
                }
                target = Some(arg);
            }
        }
    }
    let source = if let Some(file) = file {
        if target.is_some() {
            return Err(String::from(
                "`--file` and a thread address were both given",
            ));
        }
        ThreadOrigin::File {
            path: file
                .into_string()
                .map_err(|_| String::from("the file path is not valid Unicode"))?,
        }
    } else if target.as_deref().is_some_and(|target| target == "-") {
        ThreadOrigin::Stdin
    } else {
        let Some(target) = target else {
            return Err(String::from(
                "open needs a thread: a lore.kernel.org address, a Message-ID, `--file` or `-`",
            ));
        };
        ThreadOrigin::Lore(
            parse_locator(&target.to_string_lossy()).map_err(|error| error.to_string())?,
        )
    };
    Ok(Command::Open(Open {
        source,
        json,
        refresh,
        cache_dir,
    }))
}

fn take(args: &mut impl Iterator<Item = OsString>, option: &str) -> Result<OsString, String> {
    args.next()
        .ok_or_else(|| format!("`{option}` needs a value"))
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    const MSGID: &str = "20240101.123456-1-dev@example.org";

    fn parse_words(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(OsString::from))
    }

    fn open(args: &[&str]) -> Open {
        match parse_words(args) {
            Ok(Command::Open(open)) => open,
            other => panic!("{args:?} did not open a thread: {other:?}"),
        }
    }

    fn refused(args: &[&str]) -> String {
        parse_words(args).expect_err("the arguments are refused")
    }

    #[test]
    fn an_address_and_a_message_id_name_one_thread() {
        let by_id = open(&["open", MSGID]);
        let ThreadOrigin::Lore(locator) = &by_id.source else {
            panic!("a Message-ID is looked up on the archive");
        };
        assert_eq!(
            (
                locator.base_url.as_str(),
                locator.inbox.as_str(),
                locator.msgid.as_str()
            ),
            ("https://lore.kernel.org", "all", MSGID)
        );
        assert!(!by_id.json && !by_id.refresh && by_id.cache_dir.is_none());
        let by_address = open(&["open", &format!("https://lore.kernel.org/all/{MSGID}/T/#u")]);
        assert_eq!(by_address.source, by_id.source);
    }

    #[test]
    fn a_file_or_stdin_feed_a_thread_without_the_archive() {
        assert_eq!(
            open(&["open", "--file", "thread.mbox"]).source,
            ThreadOrigin::File {
                path: String::from("thread.mbox")
            }
        );
        assert_eq!(open(&["open", "-"]).source, ThreadOrigin::Stdin);
    }

    #[test]
    fn the_flags_are_read_whatever_their_order() {
        let open = open(&["open", "--json", MSGID, "--refresh", "--cache-dir", "cache"]);
        assert!(open.json && open.refresh);
        assert_eq!(open.cache_dir, Some(PathBuf::from("cache")));
    }

    #[test]
    fn help_and_version_are_answered_whatever_else_is_there() {
        assert!(matches!(
            parse_words(&["open", "--help"]),
            Ok(Command::Help)
        ));
        assert!(matches!(parse_words(&["-V"]), Ok(Command::Version)));
    }

    #[test]
    fn what_makes_no_sense_is_refused_with_a_sentence() {
        assert!(refused(&["open"]).contains("open needs a thread"));
        assert_eq!(refused(&["open", "--nope"]), "unknown option `--nope`");
        assert_eq!(refused(&["show", "x"]), "unknown command `show`");
        assert_eq!(refused(&["open", "a@b", "c@d"]), "two threads were given");
        assert_eq!(refused(&["open", "--file"]), "`--file` needs a value");
        assert_eq!(
            refused(&["open", "--file", "x", "a@b"]),
            "`--file` and a thread address were both given"
        );
        assert_eq!(
            refused(&["open", "not an address"]),
            "\"not an address\" is neither a URL into a public-inbox instance nor a Message-ID"
        );
    }
}
