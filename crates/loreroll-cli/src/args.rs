//! The command line.

use std::ffi::OsString;
use std::path::PathBuf;

use loreroll_core::lore::parse_locator;
use loreroll_core::model::ThreadOrigin;

pub const HELP: &str = "\
loreroll: review replies placed against the patch they talk about

Usage:
  loreroll [--refresh] [--cache-dir <dir>] [<branch>]
  loreroll open [--json] [--refresh] [--cache-dir <dir>] <url | msgid>
  loreroll open --json --file <thread.mbox>
  loreroll open --json < thread.mbox
  loreroll status [--json] [--refresh] [--cache-dir <dir>]
  loreroll trailers [--apply] [--json] [--refresh] [--cache-dir <dir>] [<branch>]
  loreroll --help | --version

  <branch>       The series to open on, among those b4 prep manages in the repository
                 around the current directory. The one committed to last is opened when
                 no branch is named.
  <url | msgid>  A thread on a public-inbox instance: a lore.kernel.org address, or a
                Message-ID, which is looked up on lore.kernel.org/all.
  --file <path>  Read the thread from an mbox or mbox.gz file instead of the archive.
  -              Read the thread from stdin.
  status         The series b4 prep manages in the repository around the current directory,
                each with what b4 says of it and the review of the version it sent last.
  trailers       The trailers the review of the version a series sent last collected, as b4
                 finds them: which it would add, or with --apply, adds to the patches.

Options:
  --json            Print the placed thread, the status or the trailers as JSON and exit.
  --apply           Have b4 add the trailers to the patches, rewriting the commits of the
                    branch. The branch has to be checked out in a work tree without
                    uncommitted changes.
  --refresh         Ask the archive about a thread the cache holds.
  --cache-dir <dir> Keep copies of threads in <dir> instead of the user's cache directory.
  --                Take the next argument as the thread, even when it starts with `-`.
  -h, --help        Print this help.
  -V, --version     Print the version.

Environment:
  LORE_BASE_URL     The public-inbox instance a Message-ID is looked up on, and the threads
                    of a series are read from. lore.kernel.org unless set.

Without a terminal to draw on, the thread is printed as text, and the workbench tells of
the series as `status` does.";

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Bench(Bench),
    Open(Open),
    Status(Status),
    Trailers(Trailers),
    Help,
    Version,
}

/// A thread to open, and how to show it.
#[derive(Debug, PartialEq, Eq)]
pub struct Open {
    pub source: ThreadOrigin,
    /// Print the thread as JSON instead of showing it.
    pub json: bool,
    /// Ask the archive about the thread although the cache holds it.
    pub refresh: bool,
    /// Where to keep copies of threads; the user's cache directory unless given.
    pub cache_dir: Option<PathBuf>,
}

/// The series of the repository, and how to tell of them.
#[derive(Debug, PartialEq, Eq)]
pub struct Status {
    /// Print the status as JSON instead of as text.
    pub json: bool,
    /// Ask the archive about threads the cache holds.
    pub refresh: bool,
    /// Where to keep copies of threads; the user's cache directory unless given.
    pub cache_dir: Option<PathBuf>,
}

/// The trailers the review of a series collected, and what is done with them.
#[derive(Debug, PartialEq, Eq)]
pub struct Trailers {
    /// Have b4 add them to the patches; it only says which it would add otherwise.
    pub apply: bool,
    /// Print what came of it as JSON instead of as text.
    pub json: bool,
    /// Ask the archive about the thread the cache holds.
    pub refresh: bool,
    /// Where to keep copies of threads; the user's cache directory unless given.
    pub cache_dir: Option<PathBuf>,
    /// The series; the one committed to last when `None`.
    pub branch: Option<String>,
}

/// The workbench: the series of the repository, each with the review of what it sent.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Bench {
    /// The branch whose series to open on; the one committed to last when `None`.
    pub branch: Option<String>,
    /// Ask b4 and the archive about every series again.
    pub refresh: bool,
    /// Where to keep copies of threads; the user's cache directory unless given.
    pub cache_dir: Option<PathBuf>,
}

/// The options `open` and `status` share.
#[derive(Default)]
struct Options {
    json: bool,
    refresh: bool,
    cache_dir: Option<PathBuf>,
}

impl Options {
    /// Takes `arg` when it is one of the shared options, with what follows it. `Ok(false)`
    /// when `arg` is something else, and the options are left as they were.
    fn absorb(
        &mut self,
        args: &mut impl Iterator<Item = OsString>,
        arg: OsString,
    ) -> Result<bool, String> {
        match arg.to_str() {
            Some("--json") => self.json = true,
            Some("--refresh") => self.refresh = true,
            Some("--cache-dir") => {
                self.cache_dir = Some(PathBuf::from(take(args, "--cache-dir")?));
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

/// Reads the arguments after the program's name; with none, or with a branch, it is the
/// workbench. `Err` carries the sentence to show.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let Some(first) = args.next() else {
        return Ok(Command::Bench(Bench::default()));
    };
    if first == "--help" || first == "-h" {
        return Ok(Command::Help);
    }
    if first == "--version" || first == "-V" {
        return Ok(Command::Version);
    }
    match first.to_str() {
        Some("open") => parse_open(args),
        Some("status") => parse_status(args),
        Some("trailers") => parse_trailers(args),
        // Anything else is the branch to open the workbench on, or one of its options.
        _ => parse_bench(first, args),
    }
}

/// `open`: a thread to bring in, and how to show it.
fn parse_open(mut args: impl Iterator<Item = OsString>) -> Result<Command, String> {
    let mut options = Options::default();
    let mut target: Option<OsString> = None;
    let mut file: Option<OsString> = None;
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            return Ok(Command::Help);
        }
        if arg == "--version" || arg == "-V" {
            return Ok(Command::Version);
        }
        if options.absorb(&mut args, arg.clone())? {
            continue;
        }
        match arg.to_str() {
            Some("--file") => file = Some(take(&mut args, "--file")?),
            Some("-") => {
                if target.is_some() {
                    return Err(String::from("two threads were given"));
                }
                target = Some(arg);
            }
            Some("--") => {
                let next = args
                    .next()
                    .ok_or_else(|| String::from("`--` needs the thread after it"))?;
                if target.is_some() {
                    return Err(String::from("two threads were given"));
                }
                target = Some(address(next)?);
            }
            Some(option) if option.starts_with('-') => {
                return Err(format!("unknown option `{option}`"));
            }
            _ => {
                if target.is_some() {
                    return Err(String::from("two threads were given"));
                }
                target = Some(address(arg)?);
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
        json: options.json,
        refresh: options.refresh,
        cache_dir: options.cache_dir,
    }))
}

/// `status`: the series of the repository around the current directory, and how to tell of
/// them. It takes no thread.
fn parse_status(mut args: impl Iterator<Item = OsString>) -> Result<Command, String> {
    let mut options = Options::default();
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            return Ok(Command::Help);
        }
        if arg == "--version" || arg == "-V" {
            return Ok(Command::Version);
        }
        if options.absorb(&mut args, arg.clone())? {
            continue;
        }
        return Err(match arg.to_str() {
            Some(option) if option.starts_with('-') => format!("unknown option `{option}`"),
            _ => String::from(
                "status takes no thread: it reads the repository around the current directory",
            ),
        });
    }
    Ok(Command::Status(Status {
        json: options.json,
        refresh: options.refresh,
        cache_dir: options.cache_dir,
    }))
}

/// `trailers`: the trailers the review of a series collected, and whether to add them. The
/// series is the one on `branch`, or the one committed to last.
fn parse_trailers(mut rest: impl Iterator<Item = OsString>) -> Result<Command, String> {
    let mut options = Options::default();
    let mut apply = false;
    let mut branch: Option<String> = None;
    while let Some(arg) = rest.next() {
        if arg == "--help" || arg == "-h" {
            return Ok(Command::Help);
        }
        if arg == "--version" || arg == "-V" {
            return Ok(Command::Version);
        }
        if arg == "--apply" {
            apply = true;
        } else if options.absorb(&mut rest, arg.clone())? {
            continue;
        } else {
            match arg.to_str() {
                Some(option) if option.starts_with('-') => {
                    return Err(format!("unknown option `{option}`"));
                }
                Some(name) => {
                    if branch.replace(name.to_string()).is_some() {
                        return Err(String::from("trailers takes one branch at most"));
                    }
                }
                None => return Err(String::from("the branch name is not valid Unicode")),
            }
        }
    }
    Ok(Command::Trailers(Trailers {
        apply,
        json: options.json,
        refresh: options.refresh,
        cache_dir: options.cache_dir,
        branch,
    }))
}

/// The workbench: the series of the repository around the current directory, on `branch`
/// when one is named.
fn parse_bench(first: OsString, rest: impl Iterator<Item = OsString>) -> Result<Command, String> {
    let mut options = Options::default();
    let mut branch: Option<String> = None;
    let mut rest = Some(first).into_iter().chain(rest);
    while let Some(arg) = rest.next() {
        if arg == "--help" || arg == "-h" {
            return Ok(Command::Help);
        }
        if arg == "--version" || arg == "-V" {
            return Ok(Command::Version);
        }
        if arg == "--json" {
            return Err(String::from(
                "the workbench draws on a terminal: `status --json` prints the series as JSON",
            ));
        }
        if options.absorb(&mut rest, arg.clone())? {
            continue;
        }
        match arg.to_str() {
            Some(option) if option.starts_with('-') => {
                return Err(format!("unknown option `{option}`"));
            }
            Some(name) => {
                if branch.replace(name.to_string()).is_some() {
                    return Err(String::from("the workbench takes one branch at most"));
                }
            }
            None => return Err(String::from("the branch name is not valid Unicode")),
        }
    }
    Ok(Command::Bench(Bench {
        branch,
        refresh: options.refresh,
        cache_dir: options.cache_dir,
    }))
}

/// The thread's address, which has to be text.
fn address(arg: OsString) -> Result<OsString, String> {
    if arg.to_str().is_none() {
        return Err(String::from("the thread address is not valid Unicode"));
    }
    Ok(arg)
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
    fn what_comes_after_a_double_dash_is_the_thread() {
        let open = open(&["open", "--", "-odd@example.org"]);
        let ThreadOrigin::Lore(locator) = &open.source else {
            panic!("a Message-ID is looked up on the archive");
        };
        assert_eq!(locator.msgid.as_str(), "-odd@example.org");
        assert_eq!(refused(&["open", "--"]), "`--` needs the thread after it");
        assert_eq!(
            refused(&["open", "--", "-odd@example.org", "c@d"]),
            "two threads were given"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_thread_address_that_is_not_text_is_refused() {
        use std::os::unix::ffi::OsStringExt;

        for args in [
            vec![OsString::from("open"), OsString::from_vec(vec![b'-', 0xff])],
            vec![
                OsString::from("open"),
                OsString::from("--"),
                OsString::from_vec(vec![0xff]),
            ],
        ] {
            assert_eq!(
                parse(args).expect_err("not text"),
                "the thread address is not valid Unicode"
            );
        }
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

    #[test]
    fn status_takes_the_options_open_does_and_nothing_else() {
        let status = match parse_words(&["status", "--json", "--refresh", "--cache-dir", "cache"]) {
            Ok(Command::Status(status)) => status,
            other => panic!("{other:?}"),
        };
        assert!(status.json && status.refresh);
        assert_eq!(status.cache_dir, Some(PathBuf::from("cache")));
        assert!(matches!(
            parse_words(&["status"]),
            Ok(Command::Status(Status {
                json: false,
                refresh: false,
                cache_dir: None
            }))
        ));
        assert_eq!(
            refused(&["status", "x"]),
            "status takes no thread: it reads the repository around the current directory"
        );
        assert_eq!(refused(&["status", "--nope"]), "unknown option `--nope`");
        assert!(matches!(
            parse_words(&[]),
            Ok(Command::Bench(Bench {
                branch: None,
                refresh: false,
                cache_dir: None
            }))
        ));
    }

    #[test]
    fn a_branch_opens_the_workbench_on_its_series() {
        let bench = match parse_words(&["b4/probe", "--refresh", "--cache-dir", "cache"]) {
            Ok(Command::Bench(bench)) => bench,
            other => panic!("{other:?}"),
        };
        assert_eq!(bench.branch.as_deref(), Some("b4/probe"));
        assert!(bench.refresh);
        assert_eq!(bench.cache_dir, Some(PathBuf::from("cache")));
        assert_eq!(refused(&["--nope"]), "unknown option `--nope`");
        assert_eq!(
            refused(&["a", "b"]),
            "the workbench takes one branch at most"
        );
    }

    #[test]
    fn trailers_takes_a_branch_and_says_whether_to_add_them() {
        let trailers = match parse_words(&[
            "trailers",
            "--apply",
            "--json",
            "b4/probe",
            "--refresh",
            "--cache-dir",
            "cache",
        ]) {
            Ok(Command::Trailers(trailers)) => trailers,
            other => panic!("{other:?}"),
        };
        assert!(trailers.apply && trailers.json && trailers.refresh);
        assert_eq!(trailers.branch.as_deref(), Some("b4/probe"));
        assert_eq!(trailers.cache_dir, Some(PathBuf::from("cache")));
        assert!(matches!(
            parse_words(&["trailers"]),
            Ok(Command::Trailers(Trailers {
                apply: false,
                json: false,
                refresh: false,
                cache_dir: None,
                branch: None,
            }))
        ));
        assert_eq!(refused(&["trailers", "--nope"]), "unknown option `--nope`");
        assert_eq!(
            refused(&["trailers", "a", "b"]),
            "trailers takes one branch at most"
        );
    }
}
