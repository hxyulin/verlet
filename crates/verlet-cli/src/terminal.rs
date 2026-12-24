//! Styles belong only to the human renderers. Select them independently for
//! each stream so a piped command can still report errors to a terminal.
use clap::builder::styling::{AnsiColor, Style};
use std::{
    io::{self, IsTerminal, Write},
    sync::LazyLock,
};

#[derive(Default)]
pub(crate) struct Palette {
    pub title: Style,
    pub muted: Style,
    pub accent: Style,
    pub result: Style,
    pub warning: Style,
    pub error: Style,
}

impl Palette {
    fn new(terminal: bool) -> Self {
        if !terminal
            || cfg!(test)
            || anstyle_query::no_color()
            || anstyle_query::clicolor() == Some(false)
            || !anstyle_query::term_supports_color()
            || anstyle_query::windows::enable_ansi_colors() == Some(false)
        {
            return Self::default();
        }
        Self {
            title: Style::new().bold(),
            muted: Style::new().dimmed(),
            accent: AnsiColor::Cyan.on_default(),
            result: AnsiColor::Blue.on_default().bold(),
            warning: AnsiColor::Yellow.on_default(),
            error: AnsiColor::Red.on_default().bold(),
        }
    }
}

pub(crate) static OUT: LazyLock<Palette> =
    LazyLock::new(|| Palette::new(io::stdout().is_terminal()));
pub(crate) static ERR: LazyLock<Palette> =
    LazyLock::new(|| Palette::new(io::stderr().is_terminal()));

pub(crate) fn failure(out: &mut impl Write, error: &crate::CliError) -> io::Result<()> {
    let Palette {
        error: red, accent, ..
    } = *ERR;
    writeln!(out, "{red}error:{red:#} {error}")?;
    let hint = match error.code() {
        "unknown_capability" => {
            "Check the ID with 'verlet capabilities'. For a field, use 'read ID --select FIELD'."
        }
        "invalid_selection" => {
            "Check the fields under the capability in 'verlet capabilities'. Use --select field or --select 'items[0].field'."
        }
        "unknown_session" => "Run 'verlet sessions' to find a live session ID.",
        "probe_busy" => "Check 'verlet sessions' before opening a second connection to the probe.",
        _ => return Ok(()),
    };
    writeln!(out, "{accent}hint:{accent:#} {hint}")
}
