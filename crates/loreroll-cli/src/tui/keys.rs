//! Input key bindings, key dispatch, and command palette rendering.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

use super::app::{Action, App, Input, Phase};
use super::flight::{Flight, Tab};
use super::render;
use super::term::copy;
use super::trailers::centered;
use super::view::View;
use super::worker::Letter;
use loreroll_core::model::AnchoredThread;

/// The commands of a mode, shown over it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Palette {
    /// Which command is under the mark, among those listed.
    pub(super) mark: usize,
    /// How far the list is scrolled, in lines.
    pub(super) top: u16,
}

/// A key of the mode under the commands shown, as they list it: with whether it can be run
/// from there.
#[derive(Clone)]
pub(super) struct Command {
    pub(super) binding: Binding,
    pub(super) ready: Ready,
}

/// Whether a command can be run from the commands shown, and if not, why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Ready {
    /// It runs from there as its key would.
    Now,
    /// Its key is answered by what is under, and not from here.
    ByKeyAlone,
    /// Nothing comes of it now, for the reason said.
    Not(String),
}
impl App {
    /// What answers the keys now: the commands shown over everything, else what is under
    /// them. While they are shown no key goes on to what is under them: the keys answered are
    /// theirs alone.
    pub(super) fn input(&self) -> Input {
        if self.palette.is_some() {
            Input::Palette
        } else {
            self.under()
        }
    }

    /// What is under the commands shown, or the page when none are. From it come the keys
    /// answered, what the action bar says of them and what the commands say of them.
    pub(super) fn under(&self) -> Input {
        if self.offer.is_some() {
            return Input::Trailers;
        }
        if let Some(flight) = &self.flight {
            if flight.is_opened() {
                return Input::Message;
            }
            return Input::Panel { tab: flight.tab() };
        }
        Input::Page
    }

    /// The keys of what is under the commands shown — the keys it answers, that the action
    /// bar and the commands say — in the order they are said.
    pub(super) fn bindings(&self) -> Vec<Binding> {
        match self.under() {
            Input::Page => page_keys(self.is_bench(), self.is_archived()),
            Input::Panel { tab } => panel_keys(tab),
            Input::Message => message_keys(),
            Input::Trailers => trailer_keys(
                self.offer
                    .as_ref()
                    .is_some_and(|offer| offer.apply.is_some()),
            ),
            Input::Palette => Vec::new(),
        }
    }

    /// The keys that answer now: the commands' own while they are shown, else those of what
    /// is under them.
    pub(super) fn keys(&self) -> Vec<Binding> {
        if self.palette.is_some() {
            palette_keys()
        } else {
            self.bindings()
        }
    }

    /// The commands of the mode under those shown: those that can be run from it, each with
    /// what it does, then those that cannot, each with why — what is possible is read before
    /// what is not. Both are in the order the mode lists them.
    pub(super) fn commands(&self) -> Vec<Command> {
        let mut commands: Vec<Command> = self
            .bindings()
            .into_iter()
            .map(|binding| {
                let ready = if binding.by_key_alone {
                    Ready::ByKeyAlone
                } else {
                    match (binding.ready)(self, binding.first()) {
                        Ok(()) => Ready::Now,
                        Err(why) => Ready::Not(why),
                    }
                };
                Command { binding, ready }
            })
            .collect();
        commands.sort_by_key(|command| matches!(command.ready, Ready::Not(_)));
        commands
    }

    /// The command under the mark of the commands shown.
    pub(super) fn command_under_the_mark(&self) -> Option<Command> {
        self.commands().get(self.palette.as_ref()?.mark).cloned()
    }

    /// Moves the mark to the next command, or the one before it.
    fn step_command(&mut self, by: i32) {
        let count = self.commands().len() as i32;
        let Some(palette) = &mut self.palette else {
            return;
        };
        if count > 0 {
            palette.mark = (palette.mark as i32 + by).clamp(0, count - 1) as usize;
        }
    }

    /// Does the command under the mark as its key would, and closes the commands. What cannot
    /// be run from there is not run.
    fn run_command(&mut self) -> Action {
        let Some(command) = self.command_under_the_mark() else {
            return Action::None;
        };
        if command.ready != Ready::Now {
            return Action::None;
        }
        self.palette = None;
        (command.binding.act)(self, command.binding.first())
    }
}
/// What a key does to the page.
pub(super) fn on_key(app: &mut App, key: KeyEvent) -> Action {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        return Action::Quit;
    }
    let pressed = key.modifiers == KeyModifiers::NONE || key.modifiers == KeyModifiers::SHIFT;
    if !pressed {
        return Action::None;
    }
    // A key is looked into after the last remark, which says no more; asking for the
    // commands is not such a key.
    if app.palette.is_none() && app.under() == Input::Page && key.code != KeyCode::Char('?') {
        app.remark = None;
    }
    let Some(binding) = app
        .keys()
        .into_iter()
        .find(|binding| binding.answers(key.code))
    else {
        return Action::None;
    };
    // What cannot be done now says why, as the commands shown say of it.
    match (binding.ready)(app, key.code) {
        Ok(()) => (binding.act)(app, key.code),
        Err(why) => {
            app.says(why);
            Action::None
        }
    }
}

/// What a key does in a mode: how the commands name it and what they say it does, how the
/// action bar names it, whether it can be answered now, and what it does.
#[derive(Clone, Copy)]
pub(super) struct Binding {
    /// The keys, as the commands name them.
    pub(super) keys: &'static str,
    /// Other keys that do the same, which the commands leave out.
    also: &'static str,
    /// What they do, as the commands say after the keys.
    pub(super) does: &'static str,
    /// How the action bar names them; `None` when what they do is said by the commands alone.
    pub(super) bar: Option<&'static str>,
    /// Whether a key of them can be answered now; `Err` says why not, as the commands do, and
    /// as the page does when the key is pressed all the same.
    ready: fn(&App, KeyCode) -> Result<(), String>,
    /// By its key alone, and never from the commands shown: what it does is not to be done
    /// by walking to it.
    by_key_alone: bool,
    act: fn(&mut App, KeyCode) -> Action,
}

impl Binding {
    fn new(keys: &'static str, does: &'static str, act: fn(&mut App, KeyCode) -> Action) -> Self {
        Self {
            keys,
            also: "",
            does,
            bar: None,
            ready: |_, _| Ok(()),
            by_key_alone: false,
            act,
        }
    }

    /// With other keys that do the same, which the commands leave out.
    fn also(self, also: &'static str) -> Self {
        Self { also, ..self }
    }

    /// Named in the action bar as `said`.
    fn in_bar(self, said: &'static str) -> Self {
        Self {
            bar: Some(said),
            ..self
        }
    }

    /// Answered only where `ready` says it can be.
    fn when(self, ready: fn(&App, KeyCode) -> Result<(), String>) -> Self {
        Self { ready, ..self }
    }

    /// By its key alone, and never run from the commands shown.
    fn by_key_alone(self) -> Self {
        Self {
            by_key_alone: true,
            ..self
        }
    }

    /// Whether `key` is one of them.
    pub(super) fn answers(&self, key: KeyCode) -> bool {
        self.named().any(|named| named.answers(key))
    }

    /// The key named first, as the commands run what they name: of `j k`, `j` — the one that
    /// goes on.
    fn first(&self) -> KeyCode {
        self.keys
            .split_whitespace()
            .next()
            .and_then(Named::of)
            .map_or(KeyCode::Enter, Named::key)
    }

    /// Whether the action bar keeps it where it has no room for all: a yes, a way out, and
    /// the commands.
    pub(super) fn keeps(&self) -> bool {
        [KeyCode::Char('y'), KeyCode::Esc, KeyCode::Char('?')]
            .iter()
            .any(|key| self.answers(*key))
    }

    /// The keys as named: those said, and those left out.
    fn named(&self) -> impl Iterator<Item = Named> + '_ {
        self.keys
            .split_whitespace()
            .chain(self.also.split_whitespace())
            .filter_map(Named::of)
    }
}

/// A key as keys are named here, with what stands with it: an arrow with the letter that goes
/// the same way, `j` with down and `k` with up, and `Shift+Tab` with `Tab`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Named {
    Tab,
    Esc,
    Enter,
    Space,
    PageDown,
    PageUp,
    Home,
    End,
    /// An arrow, and that one alone.
    Arrow(KeyCode),
    /// A character, and the arrow that goes the same way when it is one of `j k J K g G h l`.
    Letter(char),
}

impl Named {
    /// What `name` stands for: a character, or `Tab`, `Esc`, `Enter`, `Space`, `PgDn`,
    /// `PgUp`, `Home`, `End` or an arrow. `None` for a name that is no key.
    fn of(name: &str) -> Option<Self> {
        Some(match name {
            "Tab" => Self::Tab,
            "Esc" => Self::Esc,
            "Enter" => Self::Enter,
            "Space" => Self::Space,
            "PgDn" => Self::PageDown,
            "PgUp" => Self::PageUp,
            "Home" => Self::Home,
            "End" => Self::End,
            "Up" => Self::Arrow(KeyCode::Up),
            "Down" => Self::Arrow(KeyCode::Down),
            "Left" => Self::Arrow(KeyCode::Left),
            "Right" => Self::Arrow(KeyCode::Right),
            _ => {
                let mut letters = name.chars();
                match (letters.next(), letters.next()) {
                    (Some(letter), None) => Self::Letter(letter),
                    _ => return None,
                }
            }
        })
    }

    /// Whether `key` is it, or what stands with it.
    fn answers(self, key: KeyCode) -> bool {
        match self {
            Self::Tab => matches!(key, KeyCode::Tab | KeyCode::BackTab),
            Self::Esc => key == KeyCode::Esc,
            Self::Enter => key == KeyCode::Enter,
            Self::Space => key == KeyCode::Char(' '),
            Self::PageDown => matches!(
                key,
                KeyCode::PageDown | KeyCode::Char('J') | KeyCode::Char(' ')
            ),
            Self::PageUp => matches!(key, KeyCode::PageUp | KeyCode::Char('K')),
            Self::Home => matches!(key, KeyCode::Home | KeyCode::Char('g')),
            Self::End => matches!(key, KeyCode::End | KeyCode::Char('G')),
            Self::Arrow(arrow) => key == arrow,
            Self::Letter(letter) => {
                matches!(key, KeyCode::Char(pressed) if pressed == letter)
                    || matches!(
                        (letter, key),
                        ('j', KeyCode::Down)
                            | ('k', KeyCode::Up)
                            | ('J', KeyCode::PageDown)
                            | ('K', KeyCode::PageUp)
                            | ('g', KeyCode::Home)
                            | ('G', KeyCode::End)
                            | ('h', KeyCode::Left)
                            | ('l', KeyCode::Right)
                    )
            }
        }
    }

    /// The key itself, as what names it is run from the commands shown.
    fn key(self) -> KeyCode {
        match self {
            Self::Tab => KeyCode::Tab,
            Self::Esc => KeyCode::Esc,
            Self::Enter => KeyCode::Enter,
            Self::Space => KeyCode::Char(' '),
            Self::PageDown => KeyCode::PageDown,
            Self::PageUp => KeyCode::PageUp,
            Self::Home => KeyCode::Home,
            Self::End => KeyCode::End,
            Self::Arrow(arrow) => arrow,
            Self::Letter(letter) => KeyCode::Char(letter),
        }
    }
}

/// Whether `key` is the one of a pair that goes on — `j` among `j k`, `Tab` before
/// `Shift+Tab`, `l` among `h l` —, and so which way the pair steps.
fn onward(key: KeyCode) -> bool {
    !matches!(
        key,
        KeyCode::Char('k')
            | KeyCode::Char('K')
            | KeyCode::Char('N')
            | KeyCode::Char('h')
            | KeyCode::Char('g')
            | KeyCode::Char('[')
            | KeyCode::Up
            | KeyCode::PageUp
            | KeyCode::BackTab
            | KeyCode::Left
            | KeyCode::Home
    )
}

/// How far a key steps: one on, or one back.
fn step(key: KeyCode) -> i32 {
    if onward(key) { 1 } else { -1 }
}

/// The keys of the page under everything: the workbench's when `bench`, else a thread on its
/// own — asked about again when `archived` says the archive holds it. What is done there
/// comes first, and how the page is read after.
fn page_keys(bench: bool, archived: bool) -> Vec<Binding> {
    let mut keys = Vec::new();
    if bench {
        keys.extend([
            Binding::new(
                "p",
                "before sending: the checker's findings, whom the cover letter goes to, what would go out",
                |app, _| {
                    app.fly();
                    Action::None
                },
            )
            .when(|app, _| app.panel_opens())
            .in_bar("p before sending"),
            Binding::new(
                "T",
                "trailers the review collected: ask b4 which, and add them",
                |app, _| {
                    app.ask_trailers();
                    Action::None
                },
            )
            .when(|app, _| app.trailers_asked().map(|_| ()))
            .in_bar("T trailers"),
        ]);
    }
    if bench || archived {
        keys.push(
            Binding::new(
                "r",
                if bench {
                    "ask b4 and the archive about every series again"
                } else {
                    "ask the archive about the thread again"
                },
                |app, _| {
                    app.refresh();
                    Action::None
                },
            )
            .when(|app, _| app.refreshable()),
        );
    }
    if bench {
        keys.extend([
            Binding::new(
                "x",
                "tick the comment under the mark, or untick it",
                |app, _| {
                    app.tick();
                    Action::None
                },
            )
            .when(|app, _| {
                app.comment_under_the_mark()
                    .map(|_| ())
                    .ok_or_else(|| String::from("the mark is on no comment"))
            }),
            Binding::new("[ ]", "previous, next version sent", |app, key| {
                app.step_version(onward(key));
                Action::None
            }),
            Binding::new("h l", "previous, next series", |app, key| {
                app.step_series(matches!(
                    key,
                    KeyCode::Char('l') | KeyCode::Char('L') | KeyCode::Right
                ));
                Action::None
            })
            .also("H L"),
        ]);
    } else {
        keys.push(Binding::new(
            "[ ]",
            "the series before in the thread, the one after",
            |app, key| {
                viewing(app, |view, thread| view.show_series(thread, onward(key)));
                Action::None
            },
        ));
    }
    keys.extend([
        Binding::new("?", "the commands, and what each does now", show_commands)
            .in_bar("? commands"),
        Binding::new("q Esc", "quit", |_, _| Action::Quit).in_bar("q quit"),
        Binding::new("j k", "line down, up", |app, key| {
            viewing(app, |view, _| view.move_by(i64::from(step(key))));
            Action::None
        }),
        Binding::new("PgDn PgUp", "page down, up", |app, key| {
            viewing(app, |view, _| view.page(onward(key)));
            Action::None
        }),
        Binding::new("g G", "top, bottom", |app, key| {
            viewing(app, |view, _| view.jump(onward(key)));
            Action::None
        }),
        Binding::new("n N", "next comment, previous comment", |app, key| {
            viewing(app, |view, _| {
                if onward(key) {
                    view.next_comment();
                } else {
                    view.previous_comment();
                }
            });
            Action::None
        }),
        Binding::new(
            "c C",
            "fold the comment under the mark, or all of them",
            |app, key| {
                viewing(app, |view, thread| {
                    if key == KeyCode::Char('C') {
                        let open = view
                            .rows()
                            .iter()
                            .filter_map(|row| row.comment())
                            .any(|comment| !view.is_folded(comment));
                        view.fold_cards(thread, open);
                    } else {
                        view.toggle_card(thread);
                    }
                });
                Action::None
            },
        ),
        Binding::new(
            "t",
            "comments that belong to no line: show, hide",
            |app, _| {
                viewing(app, |view, thread| view.toggle_top_comments(thread));
                Action::None
            },
        ),
        Binding::new("Tab", "next patch", |app, key| {
            viewing(app, |view, thread| view.show_patch(thread, onward(key)));
            Action::None
        }),
        Binding::new("w", "wrap long lines, or cut them", |app, _| {
            viewing(app, |view, thread| view.toggle_wrap(thread));
            Action::None
        }),
    ]);
    keys
}

/// The keys of the panel before sending, on `tab`: how it is walked and left first, then what
/// the tab does.
fn panel_keys(tab: Tab) -> Vec<Binding> {
    let mut keys = vec![
        Binding::new(
            "Tab",
            "findings, the cover letter, what would go out",
            |app, key| {
                let mut written_out = false;
                with_flight(app, |flight| written_out = flight.step_tab(onward(key)));
                if written_out {
                    app.write_out();
                }
                Action::None
            },
        )
        .in_bar("Tab switch"),
    ];
    keys.extend(match tab {
        Tab::Checks => vec![
            Binding::new(
                "Enter",
                "opens the finding under the mark in the editor, at its line",
                fix_the_finding,
            )
            .when(|app, _| app.finding_openable())
            .in_bar("Enter select"),
            Binding::new("r", "asks b4 again what the checker said", asked_again)
                .when(idle)
                .in_bar("r refresh"),
        ],
        Tab::Cover => vec![
            Binding::new("Enter", "writes the letter as marked", |app, _| {
                app.with_the_letter(Letter::Write);
                Action::None
            })
            .when(|app, _| app.letter_askable(Letter::Write))
            .in_bar("Enter select"),
            Binding::new(
                "r",
                "reads the series again, and the letter with it",
                |app, _| {
                    app.read_again();
                    Action::None
                },
            )
            .in_bar("r refresh"),
            Binding::new(
                "Space",
                "keeps the recipient under the mark in the letter, or drops them",
                |app, _| {
                    with_flight(app, Flight::toggle_kept);
                    Action::None
                },
            )
            .when(|app, _| app.recipient_under_the_mark().map(|_| ())),
            Binding::new(
                "c",
                "has b4 collect whom the patches name into the letter",
                |app, _| {
                    app.with_the_letter(Letter::Collect);
                    Action::None
                },
            )
            .when(|app, _| app.letter_askable(Letter::Collect)),
            Binding::new("e", "opens the letter in the editor", |app, _| {
                app.edit_letter()
            })
            .when(idle),
        ],
        Tab::Send => vec![
            Binding::new(
                "Enter",
                "shows the message under the mark as b4 wrote it",
                |app, _| {
                    with_flight(app, Flight::open_message);
                    Action::None
                },
            )
            .when(|app, _| app.message_openable())
            .in_bar("Enter select"),
            Binding::new("r", "asks b4 again", |app, _| {
                app.write_out();
                Action::None
            })
            .in_bar("r refresh"),
            Binding::new(
                "c",
                "copies the command that sends the series to you alone",
                copied,
            )
            .when(|app, _| app.written_out()),
            Binding::new(
                "C",
                "copies the command that sends the series to everyone it is addressed to",
                copied,
            )
            .when(|app, _| app.written_out()),
            Binding::new("S", "has b4 sign as configured, or not at all", |app, _| {
                app.not_signing();
                Action::None
            })
            .when(idle),
        ],
    });
    keys.extend([
        Binding::new(
            "j k",
            "the next finding, recipient or message",
            |app, key| {
                with_flight(app, |flight| flight.step_mark(step(key)));
                Action::None
            },
        ),
        Binding::new("J K", "scroll", scrolling),
        Binding::new("?", "the commands, and what each does now", show_commands)
            .in_bar("? commands"),
        Binding::new("q Esc", "close the panel", |app, _| {
            app.flight = None;
            Action::None
        })
        .also("p")
        .in_bar("Esc back"),
    ]);
    keys
}

/// The keys of a message shown as b4 wrote it, over the panel.
fn message_keys() -> Vec<Binding> {
    vec![
        Binding::new("j k", "scroll the message", scrolling).in_bar("j/k scroll"),
        Binding::new("Enter", "leaves the message", |app, _| {
            with_flight(app, Flight::open_message);
            Action::None
        })
        .in_bar("Enter back"),
        Binding::new("J K", "scroll the message", scrolling),
        Binding::new("?", "the commands, and what each does now", show_commands)
            .in_bar("? commands"),
        Binding::new("q Esc", "close the panel", |app, _| {
            app.flight = None;
            Action::None
        })
        .also("p")
        .in_bar("Esc close"),
    ]
}

/// The keys of the box of the trailers the review collected: `y` among them when there are
/// some to add.
fn trailer_keys(to_add: bool) -> Vec<Binding> {
    let mut keys = Vec::new();
    if to_add {
        keys.push(
            Binding::new("y", "adds the trailers to the patches", |app, _| {
                app.add_trailers();
                Action::None
            })
            .by_key_alone()
            .in_bar("y add"),
        );
    }
    keys.extend([
        Binding::new("j k", "scroll", |app, key| {
            app.scroll_offer(i16::try_from(step(key)).unwrap_or(i16::MAX));
            Action::None
        })
        .in_bar("j/k scroll"),
        Binding::new("?", "the commands, and what each does now", show_commands)
            .in_bar("? commands"),
        Binding::new("Esc q T", "closes the box", |app, _| {
            app.offer = None;
            app.clear_room();
            Action::None
        })
        .in_bar("Esc close"),
    ]);
    keys
}

/// The keys of the commands shown over anything: the mark walks them, Enter does what is
/// under it, and nothing goes on to what is under them.
fn palette_keys() -> Vec<Binding> {
    vec![
        Binding::new(
            "j k",
            "move to the next command, the one before",
            |app, key| {
                app.step_command(step(key));
                Action::None
            },
        )
        .in_bar("j/k move"),
        Binding::new("Enter", "does the command under the mark", |app, _| {
            app.run_command()
        })
        .in_bar("Enter do"),
        Binding::new(
            "Esc ?",
            "closes the commands, and nothing else",
            |app, _| {
                app.palette = None;
                Action::None
            },
        )
        .also("q")
        .in_bar("Esc close"),
    ]
}

/// What a key does to the column, when a patch is shown.
fn viewing(app: &mut App, act: impl FnOnce(&mut View, &AnchoredThread)) {
    if let Phase::Showing { thread, view } = &mut app.phase {
        act(view, thread);
    }
}

/// Does `act` to the panel before sending, when it stands.
fn with_flight(app: &mut App, act: impl FnOnce(&mut Flight)) {
    if let Some(flight) = &mut app.flight {
        act(flight);
    }
}

/// The commands of what is shown are shown over it, from their first line, with the first of
/// them that can be run under the mark.
fn show_commands(app: &mut App, _: KeyCode) -> Action {
    let mark = app
        .commands()
        .iter()
        .position(|command| matches!(command.ready, Ready::Now))
        .unwrap_or(0);
    app.palette = Some(Palette { mark, top: 0 });
    Action::None
}

/// Whether b4 can be asked of: one thing at a time.
fn idle(app: &App, _: KeyCode) -> Result<(), String> {
    app.idle()
}

/// Scrolls what stands over the page: the panel, or a message.
fn scrolling(app: &mut App, key: KeyCode) -> Action {
    with_flight(app, |flight| {
        flight.scroll(i16::try_from(step(key)).unwrap_or(i16::MAX))
    });
    Action::None
}

fn fix_the_finding(app: &mut App, _: KeyCode) -> Action {
    app.fix_finding()
}

/// Asks b4 again what the checker said.
fn asked_again(app: &mut App, _: KeyCode) -> Action {
    app.check();
    Action::None
}

/// The command that would send the series is copied through the terminal — to the person
/// alone on `c`, to everyone on `C` —, and the tab says so of that command. loreroll sends
/// nothing itself.
fn copied(app: &mut App, key: KeyCode) -> Action {
    let to_everyone = key == KeyCode::Char('C');
    let Some(command) = app
        .flight
        .as_ref()
        .and_then(|flight| flight.command(to_everyone))
        .map(str::to_owned)
    else {
        return Action::None;
    };
    copy(&command);
    with_flight(app, |flight| flight.copied = Some(to_everyone));
    Action::None
}
/// The commands of the mode under them, over everything: those that can be run, each with
/// what it does; then those that cannot, each with why. The one under the mark is pointed at,
/// and kept in view.
pub(super) fn draw_commands(frame: &mut Frame, app: &mut App, over: Rect) {
    // Where what a command does is said, in cells from the left: the mark, the keys, and a
    // space after each.
    const AT: usize = 12;
    let commands = app.commands();
    let mark = app
        .palette
        .as_ref()
        .map_or(0, |palette| palette.mark)
        .min(commands.len().saturating_sub(1));
    let width = 78.min(over.width);
    let room = usize::from(width.saturating_sub(2));
    let mut lines: Vec<Line> = Vec::new();
    let mut starts = Vec::with_capacity(commands.len());
    let mut lengths = Vec::with_capacity(commands.len());
    let mut none_refused = true;
    for (at, command) in commands.iter().enumerate() {
        if matches!(command.ready, Ready::Not(_)) && none_refused {
            none_refused = false;
            if at > 0 {
                lines.push(Line::from(String::new()));
            }
            let rule = "─".repeat(room.saturating_sub("── not now ".len()));
            lines.push(Line::from(format!("── not now {rule}").dim()));
        }
        let text = match &command.ready {
            Ready::Now => command.binding.does.to_owned(),
            Ready::ByKeyAlone => format!(
                "{} — by its key alone, and not from here",
                command.binding.does
            ),
            Ready::Not(why) => format!("{}\n{why}", command.binding.does),
        };
        let style = match (&command.ready, at == mark) {
            (Ready::Not(_), _) => Style::new().add_modifier(Modifier::DIM),
            (_, true) => Style::new().add_modifier(Modifier::BOLD),
            (_, false) => Style::new(),
        };
        starts.push(lines.len());
        let pieces = render::wrap(&render::printable(&text), room.saturating_sub(AT));
        lengths.push(pieces.len());
        for (n, piece) in pieces.into_iter().enumerate() {
            let head = if n > 0 {
                " ".repeat(AT)
            } else if at == mark {
                format!("›{:>9}  ", command.binding.keys)
            } else {
                format!("  {:>9}  ", command.binding.keys)
            };
            lines.push(Line::from(vec![
                Span::styled(head, style),
                Span::styled(piece, style),
            ]));
        }
    }
    // The box leaves a line above and below it, and is no taller than what is over the page.
    let inner = usize::from(over.height.saturating_sub(2).saturating_sub(2));
    let shown = lines.len().min(inner);
    // Scrolled no further than its last line, and never off the command under the mark.
    let last = lines.len().saturating_sub(shown);
    let mut top = app
        .palette
        .as_ref()
        .map_or(0, |palette| usize::from(palette.top))
        .min(last);
    if let Some(start) = starts.get(mark).copied() {
        let length = lengths.get(mark).copied().unwrap_or(1);
        if start < top {
            top = start;
        }
        if start + length > top + shown {
            top = (start + length).saturating_sub(shown);
        }
    }
    if let Some(palette) = app.palette.as_mut() {
        palette.top = u16::try_from(top).unwrap_or(u16::MAX);
    }
    let area = centered(over, width, u16::try_from(shown + 2).unwrap_or(u16::MAX));
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines)
            .scroll((u16::try_from(top).unwrap_or(u16::MAX), 0))
            .block(Block::bordered().title(format!(" commands · {} ", commands_of(app)))),
        area,
    );
}

/// What the commands shown are the commands of, as their box says.
fn commands_of(app: &App) -> String {
    match app.under() {
        Input::Page => String::from(if app.is_bench() {
            "the workbench"
        } else {
            "the thread"
        }),
        Input::Panel { tab } => tab.named().to_owned(),
        Input::Message => String::from("a message as b4 wrote it"),
        Input::Trailers => app.offer.as_ref().map_or_else(String::new, |offer| {
            format!(
                "the trailers of the review of {} v{}",
                offer.branch, offer.version
            )
        }),
        Input::Palette => String::new(),
    }
}
